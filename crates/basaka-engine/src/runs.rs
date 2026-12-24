//! Conversation/run lifecycle manager: spawns agent PTYs, applies normalized
//! signals through the observation tracker, ingests hooks, polls transcripts,
//! and records every state transition as an event (EVENT_SPEC section 3.4).
//!
//! Carry-in notes:
//! - The `ObservationTracker` is ticked by a periodic task per live run (and
//!   exposed via `tick_run` for deterministic tests) so hook silence produces
//!   `session.observation_degraded` / `session.observation_recovered`.
//! - State transitions always respect `RunState::can_transition`; when a legal
//!   transition requires passing through `Running` (for example
//!   `Starting -> WaitingForInput`), the intermediate `Running` transition is
//!   emitted first.
//! - `basaka_agent::transcript_records_to_signals` keeps tool-call state per
//!   call; the incremental transcript poller here carries the tool id -> name
//!   map across batches instead (`transcript_batch_signals`).
//! - Hook tokens live only in memory and in the agent child environment; they
//!   are never written to events, the store, or logs.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use basaka_agent::claude::{
    tool_input_digest, validate_hook_command, TranscriptContent, TranscriptRecordKind,
};
use basaka_agent::{
    cwd_slug, find_session_file, hook_event_to_signals, parse_hook_envelope, AgentAdapter,
    AgentSignal, ClaudeAdapter, Clock, HookWiring, LaunchContext, ObservationTracker,
    ResolverConfig, SignalSource, SystemClock, TranscriptRecord, TranscriptTail,
    DEFAULT_SILENCE_THRESHOLD,
};
use basaka_core::agent::{
    AgentProfile, Conversation, ConversationKind, ConversationState, IsolationMode,
    ObservationLevel, Run, RunState, SessionRecord,
};
use basaka_core::event::{
    AgentExitedPayload, AgentStartedPayload, ConversationStateChangedPayload, EventEnvelope,
    EventPayload, EventSource, MemoryChangedFile, MemoryChangedPayload, RunCreatedPayload,
    RunExitedPayload, RunStartedPayload, RunStateChangedPayload, SessionBoundPayload,
    SessionObservationDegradedPayload, SessionObservationRecoveredPayload, SessionOutputPayload,
    SessionResumedPayload,
};
use basaka_core::ids::{RunId, WorktreeId};
use basaka_core::{BasakaError, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

use crate::config::{config_dir_in, memory_baseline_in};
use crate::conversations::ConversationStore;
use crate::hooks::{constant_time_eq, HookIngestError, HOOK_TOKEN_ENV, HOOK_URL_ENV};
use crate::import::{self, ImportOptions, ImportPlan, ImportReport};
use crate::logging::log_line;
use crate::memory::{self, MemoryApplyResult, MemoryChanges};
use crate::projection::DEFAULT_CONVERSATION_PROFILE;
use crate::pty::{
    spawn_pty, OutputRing, PtyExit, PtySession, PtySpawnSpec, DEFAULT_COLS, DEFAULT_ROWS,
};
use crate::store::{EventStore, NewEvent};

const DEFAULT_TICK_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_OUTPUT_THROTTLE: Duration = Duration::from_millis(250);
const DEFAULT_TRANSCRIPT_POLL: Duration = Duration::from_secs(1);
const DEFAULT_STOP_GRACE: Duration = Duration::from_millis(1500);
const MAX_PENDING_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_OUTPUT_EXCERPT_CHARS: usize = 4000;
const FINISHED_OUTPUT_RINGS: usize = 16;
const STOP_KILL_WAIT: Duration = Duration::from_secs(5);

/// Configuration for [`RunManager`]. Production callers use
/// [`RunManagerConfig::new`]; tests override the adapter, profiles, home, and
/// timings.
pub struct RunManagerConfig {
    pub repo_id: String,
    pub repo_root: PathBuf,
    /// Override for the Basaka home; resolved from `BASAKA_HOME` / platform
    /// app-data at construction when `None`.
    pub basaka_home: Option<PathBuf>,
    pub adapter: Arc<dyn AgentAdapter>,
    /// Named agent profiles; overrides the built-in `claude-default`.
    pub profiles: BTreeMap<String, AgentProfile>,
    /// Hook endpoint URL available at construction (the server also sets it
    /// later through `RunManager::set_hook_base_url` once it knows its port).
    pub initial_hook_base_url: Option<String>,
    /// Explicit hook command override; resolved from `BASAKA_HOOK_BIN` /
    /// sibling binary / PATH when `None`.
    pub hook_command: Option<String>,
    pub silence_threshold: Duration,
    pub tick_interval: Duration,
    pub output_throttle: Duration,
    pub transcript_poll_interval: Option<Duration>,
    pub stop_grace: Duration,
    pub clock: Option<Arc<dyn Clock>>,
    /// Default isolation mode for conversations whose profile does not set
    /// one. `Isolated` (A) is the default; `Shared` (B) reuses the user's real
    /// Claude config dir.
    pub isolation: IsolationMode,
    /// Override for the user's Claude config dir (shared mode B, memory
    /// apply target, default import source). `None` resolves
    /// `CLAUDE_CONFIG_DIR` or `<home>/.claude`.
    pub user_config_dir: Option<PathBuf>,
    /// Test-only delay after PTY spawn and before the startup event appends,
    /// used by the early-hook regression test to widen the startup window.
    #[doc(hidden)]
    pub startup_delay: Option<Duration>,
}

impl RunManagerConfig {
    pub fn new(repo_id: impl Into<String>, repo_root: PathBuf) -> Self {
        Self {
            repo_id: repo_id.into(),
            repo_root,
            basaka_home: None,
            adapter: Arc::new(ClaudeAdapter::new()),
            profiles: BTreeMap::new(),
            initial_hook_base_url: None,
            hook_command: None,
            silence_threshold: DEFAULT_SILENCE_THRESHOLD,
            tick_interval: DEFAULT_TICK_INTERVAL,
            output_throttle: DEFAULT_OUTPUT_THROTTLE,
            transcript_poll_interval: Some(DEFAULT_TRANSCRIPT_POLL),
            stop_grace: DEFAULT_STOP_GRACE,
            clock: None,
            isolation: crate::config::isolation_from_env(),
            user_config_dir: None,
            startup_delay: None,
        }
    }
}

/// Result of a successful `POST /hook` ingest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookIngestResult {
    pub run_id: RunId,
    pub accepted_signals: usize,
}

/// Result of `run.attach`: recent output plus run state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachResult {
    pub run_id: RunId,
    pub live: bool,
    pub state: RunState,
    pub observation: ObservationLevel,
    pub pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    pub output: String,
    pub truncated: bool,
    /// Cumulative PTY byte offset covered by `output`. Live chunks forwarded
    /// after this snapshot have strictly greater `end_offset`.
    #[serde(default)]
    pub output_total_bytes: u64,
}

/// Capacity of the per-manager raw PTY output broadcast channel.
pub const OUTPUT_CHANNEL_CAPACITY: usize = 1024;

/// Raw PTY output chunk broadcast to WebSocket subscribers. `end_offset` is
/// the cumulative byte count through the end of `bytes`, so consumers can
/// drop chunks already covered by an `attach` snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutputChunk {
    pub run_id: String,
    pub end_offset: u64,
    pub bytes: Vec<u8>,
}

/// Public launch-profile metadata for `profiles.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProfileSummary {
    pub id: String,
    pub provider_id: String,
    pub model: Option<String>,
    pub isolation: Option<IsolationMode>,
    pub is_default: bool,
}

#[derive(Clone)]
pub struct RunManager {
    inner: Arc<Inner>,
}

struct Inner {
    config: RunManagerConfig,
    store: EventStore,
    conversations: ConversationStore,
    home: PathBuf,
    hook_base_url: RwLock<Option<String>>,
    live: Mutex<HashMap<RunId, Arc<LiveRun>>>,
    finished: Mutex<VecDeque<(RunId, Arc<OutputRing>)>>,
    start_lock: tokio::sync::Mutex<()>,
    output_tx: broadcast::Sender<RunOutputChunk>,
}

struct LiveRun {
    run_id: RunId,
    conversation_id: String,
    worktree_id: WorktreeId,
    worktree_path: PathBuf,
    config_dir: PathBuf,
    isolation: IsolationMode,
    memory_baseline: Option<PathBuf>,
    provider_id: String,
    token: String,
    is_resume: bool,
    /// Filled immediately after the PTY spawn; the run is registered with its
    /// hook token before spawn so early hooks are accepted.
    pty: OnceLock<Arc<PtySession>>,
    started_instant: Instant,
    state: Mutex<LiveState>,
}

struct LiveState {
    state: RunState,
    observation: ObservationLevel,
    tracker: ObservationTracker,
    session_bound: bool,
    provider_session_id: Option<String>,
    plan_session_id: Option<String>,
    transcript_path: Option<PathBuf>,
    transcript_tail: Option<TranscriptTail>,
    transcript_tool_names: HashMap<String, String>,
    pending_output: String,
    pending_truncated: bool,
    last_output_event: Option<Instant>,
    stdout_tail: String,
    cols: u16,
    rows: u16,
    stop_requested: bool,
    exited: bool,
    /// Cumulative bytes observed by `on_output`; drives `RunOutputChunk.end_offset`.
    output_total: u64,
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: u32 = 5;
    if pid == 0 {
        return false;
    }
    // [pending verification] a recycled pid can look alive; v0.1 reports it
    // as still running instead of risking killing an unrelated process.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const EPERM: i32 = 1;
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 only checks existence/permission, sends nothing.
    let rc = unsafe { kill(pid as i32, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(EPERM)
}

#[cfg(not(any(windows, unix)))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// Retains at most `max_bytes` bytes from the tail of `text`, moving the cut
/// point forward to the next UTF-8 character boundary.
fn trim_to_tail(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    if start >= text.len() {
        text.clear();
    } else {
        text.drain(..start);
    }
}

fn event_source_for(source: SignalSource) -> EventSource {
    match source {
        SignalSource::Hook => EventSource::Hook,
        SignalSource::Transcript => EventSource::Transcript,
        SignalSource::Pty => EventSource::Pty,
        SignalSource::Process => EventSource::Engine,
    }
}

fn source_label(source: SignalSource) -> &'static str {
    match source {
        SignalSource::Hook => "hook",
        SignalSource::Transcript => "transcript",
        SignalSource::Pty => "pty",
        SignalSource::Process => "process",
    }
}

fn signal_label(signal: &AgentSignal) -> &'static str {
    match signal {
        AgentSignal::SessionStarted { .. } => "session_started",
        AgentSignal::TurnStarted => "turn_started",
        AgentSignal::ToolRequested { .. } => "tool_requested",
        AgentSignal::ToolFinished { .. } => "tool_finished",
        AgentSignal::PermissionRequested { .. } => "permission_requested",
        AgentSignal::SubagentStarted { .. } => "subagent_started",
        AgentSignal::SubagentStopped => "subagent_stopped",
        AgentSignal::TurnCompleted => "turn_completed",
        AgentSignal::SessionEnded { .. } => "session_ended",
        AgentSignal::WaitingForInput => "waiting_for_input",
        AgentSignal::Raw { .. } => "raw",
    }
}

fn generate_hook_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Extracts a Claude session UUID from session summary lines printed to the
/// terminal (e.g. `Resume this session with: claude --resume <uuid>` or a
/// `--session-id <uuid>` echo). [pending verification] interactive output
/// format; ClaudeAdapter pre-assigns the id so this is a fallback only.
pub(crate) fn extract_session_id_from_output(text: &str) -> Option<String> {
    for marker in [
        "--resume ",
        "--session-id ",
        "\"session_id\":\"",
        "\"session_id\": \"",
    ] {
        let mut rest = text;
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos + marker.len()..];
            let candidate: String = after
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
                .collect();
            if candidate.len() >= 32 && Uuid::parse_str(&candidate).is_ok() {
                return Some(candidate);
            }
            rest = after;
        }
    }
    None
}

/// Stateful transcript batch converter. Mirrors
/// `basaka_agent::transcript_records_to_signals` but persists the
/// tool_use id -> name map across batches so incremental polling can still
/// emit `ToolFinished` for a `tool_result` in a later batch.
pub(crate) fn transcript_batch_signals(
    records: &[TranscriptRecord],
    tool_names: &mut HashMap<String, String>,
) -> Vec<AgentSignal> {
    let mut signals = Vec::new();
    for record in records {
        match record.kind {
            TranscriptRecordKind::User => {
                let has_text = record
                    .content
                    .iter()
                    .any(|block| matches!(block, TranscriptContent::Text { .. }));
                if has_text {
                    signals.push(AgentSignal::TurnStarted);
                }
                for block in &record.content {
                    if let TranscriptContent::ToolResult { tool_use_id, .. } = block {
                        if let Some(name) = tool_names.get(tool_use_id) {
                            signals.push(AgentSignal::ToolFinished { name: name.clone() });
                        }
                    }
                }
            }
            TranscriptRecordKind::Assistant => {
                for block in &record.content {
                    if let TranscriptContent::ToolUse { id, name, input } = block {
                        tool_names.insert(id.clone(), name.clone());
                        signals.push(AgentSignal::ToolRequested {
                            name: name.clone(),
                            input_digest: tool_input_digest(input),
                        });
                    }
                }
                if record.stop_reason.as_deref() == Some("end_turn") {
                    signals.push(AgentSignal::TurnCompleted);
                }
            }
            TranscriptRecordKind::System => {
                signals.push(AgentSignal::Raw {
                    kind: "system".into(),
                    summary: record
                        .subtype
                        .clone()
                        .unwrap_or_else(|| "system".to_string()),
                });
            }
        }
    }
    signals
}

impl RunManager {
    /// Create a manager over `store` for one repository.
    pub fn new(store: EventStore, config: RunManagerConfig) -> Result<Self> {
        let home = match config.basaka_home.clone() {
            Some(home) => home,
            None => crate::config::basaka_home()?,
        };
        let hook_base_url = RwLock::new(config.initial_hook_base_url.clone());
        let conversations = ConversationStore::new(store.clone());
        let (output_tx, _) = broadcast::channel(OUTPUT_CHANNEL_CAPACITY);
        let manager = Self {
            inner: Arc::new(Inner {
                config,
                store,
                conversations,
                home,
                hook_base_url,
                live: Mutex::new(HashMap::new()),
                finished: Mutex::new(VecDeque::new()),
                start_lock: tokio::sync::Mutex::new(()),
                output_tx,
            }),
        };
        manager.reconcile_orphaned_runs()?;
        Ok(manager)
    }

    /// Mark runs left in a live state by a crashed previous engine as failed
    /// (`orphaned`), close them with `run.exited`, and return their
    /// conversation to `idle`. A process that is still alive is reported but
    /// never killed. Idempotent: a second call reconciles 0 runs.
    pub fn reconcile_orphaned_runs(&self) -> Result<usize> {
        let mut reconciled = 0;
        for run in self.inner.conversations.list_runs(None)? {
            if !run.state.is_live() {
                continue;
            }
            let reason = match run.pid {
                Some(pid) if process_alive(pid) => {
                    format!("orphaned: process still running (pid {pid}); not killed")
                }
                _ => "orphaned: engine restarted".to_string(),
            };
            let mut state_event = NewEvent::engine(EventPayload::RunStateChanged(
                RunStateChangedPayload {
                    run_id: run.id.clone(),
                    state: RunState::Failed,
                    reason: Some(reason.clone()),
                },
            ))
            .with_repo(self.inner.config.repo_id.clone())
            .with_conversation(run.conversation_id.clone())
            .with_run(run.id.clone());
            let mut exit_event = NewEvent::engine(EventPayload::RunExited(RunExitedPayload {
                run_id: run.id.clone(),
                exit_code: None,
                signal: Some("orphaned".to_string()),
                duration_ms: 0,
            }))
            .with_repo(self.inner.config.repo_id.clone())
            .with_conversation(run.conversation_id.clone())
            .with_run(run.id.clone());
            if !run.worktree_id.is_empty() {
                state_event = state_event.with_worktree(run.worktree_id.clone());
                exit_event = exit_event.with_worktree(run.worktree_id.clone());
            }
            self.inner.store.append(state_event)?;
            self.inner.store.append(exit_event)?;
            if let Some(conversation) = self
                .inner
                .conversations
                .get_conversation(&run.conversation_id)?
            {
                if conversation.state == ConversationState::Active {
                    self.append_conversation_state(&run.conversation_id, ConversationState::Idle)?;
                }
            }
            log_line("warn", "run", &format!("{reason} run={}", run.id));
            reconciled += 1;
        }
        Ok(reconciled)
    }

    /// Subscribe to raw PTY output chunks for every run of this manager.
    /// Subscribe before `attach` so no chunk between the snapshot and the
    /// first forwarded frame is missed.
    pub fn subscribe_output(&self) -> broadcast::Receiver<RunOutputChunk> {
        self.inner.output_tx.subscribe()
    }

    /// Update the hook endpoint URL used for future launches.
    pub fn set_hook_base_url(&self, url: Option<String>) {
        let mut guard = self
            .inner
            .hook_base_url
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = url;
    }

    pub fn hook_base_url(&self) -> Option<String> {
        self.inner
            .hook_base_url
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn repo_id(&self) -> &str {
        &self.inner.config.repo_id
    }

    pub fn store(&self) -> &EventStore {
        &self.inner.store
    }

    pub fn basaka_home(&self) -> &Path {
        &self.inner.home
    }

    /// User's Claude config dir: explicit config override, `CLAUDE_CONFIG_DIR`,
    /// or `<home>/.claude`.
    pub fn user_config_dir(&self) -> Result<PathBuf> {
        match &self.inner.config.user_config_dir {
            Some(dir) => Ok(dir.clone()),
            None => crate::config::user_claude_config_dir(),
        }
    }

    fn resolve_isolation(&self, profile: &AgentProfile) -> IsolationMode {
        profile.isolation.unwrap_or(self.inner.config.isolation)
    }

    pub fn conversation_isolation(&self, conversation_id: &str) -> Result<IsolationMode> {
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        let profile_id = self
            .inner
            .conversations
            .conversation_profile(&conversation.id)?
            .unwrap_or_else(|| DEFAULT_CONVERSATION_PROFILE.to_string());
        let profile = self.resolve_profile(&profile_id, &conversation.provider_id)?;
        Ok(self.resolve_isolation(&profile))
    }

    pub fn conversation_worktree_path(&self, conversation_id: &str) -> Result<PathBuf> {
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        Ok(self.resolve_worktree(&conversation)?.1)
    }

    fn ensure_memory_baseline(&self, conversation: &Conversation) -> Result<()> {
        let profile_id = self
            .inner
            .conversations
            .conversation_profile(&conversation.id)?
            .unwrap_or_else(|| DEFAULT_CONVERSATION_PROFILE.to_string());
        let profile = self.resolve_profile(&profile_id, &conversation.provider_id)?;
        if self.resolve_isolation(&profile) != IsolationMode::Isolated {
            return Ok(());
        }
        let (_, worktree_path) = self.resolve_worktree(conversation)?;
        let config_dir = config_dir_in(&self.inner.home, &conversation.id)?;
        let baseline = memory_baseline_in(&self.inner.home, &conversation.id)?;
        memory::ensure_baseline(&config_dir, &worktree_path, &baseline)?;
        Ok(())
    }

    /// Lists pending auto-memory changes for a conversation. Shared-mode
    /// conversations have no baseline and report an empty list.
    pub fn memory_list_changes(&self, conversation_id: &str) -> Result<MemoryChanges> {
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        let profile_id = self
            .inner
            .conversations
            .conversation_profile(&conversation.id)?
            .unwrap_or_else(|| DEFAULT_CONVERSATION_PROFILE.to_string());
        let profile = self.resolve_profile(&profile_id, &conversation.provider_id)?;
        let isolation = self.resolve_isolation(&profile);
        let (_, worktree_path) = self.resolve_worktree(&conversation)?;
        let slug = basaka_agent::cwd_slug(&worktree_path.to_string_lossy());
        if isolation == IsolationMode::Shared {
            return Ok(MemoryChanges {
                conversation_id: conversation_id.to_string(),
                isolation,
                slug,
                changed: Vec::new(),
            });
        }
        let config_dir = config_dir_in(&self.inner.home, conversation_id)?;
        let baseline = memory_baseline_in(&self.inner.home, conversation_id)?;
        let changed = memory::list_memory_changes(&config_dir, &worktree_path, &baseline)?;
        Ok(MemoryChanges {
            conversation_id: conversation_id.to_string(),
            isolation,
            slug,
            changed,
        })
    }

    /// Plans (`apply=false`) or applies (`apply=true`) copying confirmed memory
    /// files back to the user's `~/.claude/projects/<slug>/memory/`.
    pub fn memory_apply_to_user(
        &self,
        conversation_id: &str,
        paths: &[String],
        apply: bool,
    ) -> Result<MemoryApplyResult> {
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        let profile_id = self
            .inner
            .conversations
            .conversation_profile(&conversation.id)?
            .unwrap_or_else(|| DEFAULT_CONVERSATION_PROFILE.to_string());
        let profile = self.resolve_profile(&profile_id, &conversation.provider_id)?;
        let isolation = self.resolve_isolation(&profile);
        if isolation == IsolationMode::Shared {
            return Err(BasakaError::Internal(
                "shared isolation mode keeps memory in the user area; nothing to apply".into(),
            ));
        }
        let (_, worktree_path) = self.resolve_worktree(&conversation)?;
        let config_dir = config_dir_in(&self.inner.home, conversation_id)?;
        let baseline = memory_baseline_in(&self.inner.home, conversation_id)?;
        let user_config_dir = self.user_config_dir()?;
        let outcome = memory::apply_memory_changes(
            &config_dir,
            &worktree_path,
            &baseline,
            &user_config_dir,
            paths,
            apply,
        )?;
        Ok(MemoryApplyResult {
            conversation_id: conversation_id.to_string(),
            isolation,
            dry_run: !apply,
            applied: apply,
            files: outcome.files,
            remaining: outcome.remaining,
        })
    }

    /// Plans an import of user-global items into the conversation's isolated
    /// config dir (shared-mode conversations cannot import).
    pub fn import_plan(
        &self,
        conversation_id: &str,
        source_dir: Option<&Path>,
        options: &ImportOptions,
    ) -> Result<ImportPlan> {
        let isolation = self.conversation_isolation(conversation_id)?;
        if isolation == IsolationMode::Shared {
            return Err(BasakaError::Internal(
                "import is not applicable in shared isolation mode; the conversation uses \
                 the user's config dir directly"
                    .into(),
            ));
        }
        let dest_dir = config_dir_in(&self.inner.home, conversation_id)?;
        let source = match source_dir {
            Some(dir) => dir.to_path_buf(),
            None => self.user_config_dir()?,
        };
        import::plan_import(&source, &dest_dir, options)
    }

    pub fn import_apply(
        &self,
        conversation_id: &str,
        source_dir: Option<&Path>,
        options: &ImportOptions,
    ) -> Result<ImportReport> {
        let plan = self.import_plan(conversation_id, source_dir, options)?;
        import::apply_import(&plan)
    }

    pub fn get_conversation(&self, conversation_id: &str) -> Result<Option<Conversation>> {
        self.inner.conversations.get_conversation(conversation_id)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Option<Run>> {
        self.inner.conversations.get_run(run_id)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>> {
        self.inner.conversations.list_conversations()
    }

    pub fn list_runs(&self, conversation_id: Option<&str>) -> Result<Vec<Run>> {
        self.inner.conversations.list_runs(conversation_id)
    }

    pub fn list_sessions(&self, conversation_id: Option<&str>) -> Result<Vec<SessionRecord>> {
        self.inner.conversations.list_sessions(conversation_id)
    }

    pub fn create_conversation(
        &self,
        kind: ConversationKind,
        worktree_id: Option<String>,
        provider: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Conversation> {
        let provider_id = provider
            .map(str::to_string)
            .unwrap_or_else(|| self.inner.config.adapter.id().to_string());
        if provider_id != self.inner.config.adapter.id() {
            return Err(BasakaError::Internal(format!(
                "unsupported provider: {provider_id}"
            )));
        }
        let profile_id = profile
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_CONVERSATION_PROFILE);
        if profile_id != DEFAULT_CONVERSATION_PROFILE
            && !self.inner.config.profiles.contains_key(profile_id)
        {
            return Err(BasakaError::Internal(format!(
                "unknown profile: {profile_id}"
            )));
        }
        let conversation = self.inner.conversations.create_conversation(
            &self.inner.config.repo_id,
            kind,
            worktree_id,
            &provider_id,
            Some(profile_id),
        )?;
        // Capture the memory baseline at conversation creation (best effort;
        // start_run also ensures it before spawning).
        let _ = self.ensure_memory_baseline(&conversation);
        Ok(conversation)
    }

    pub fn archive_conversation(&self, conversation_id: &str) -> Result<Conversation> {
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        if self.live_run_for_conversation(conversation_id).is_some() {
            return Err(BasakaError::Internal(format!(
                "conversation {conversation_id} has an active run"
            )));
        }
        match conversation.state {
            ConversationState::Archived => return Ok(conversation),
            ConversationState::Active => {
                self.append_conversation_state(conversation_id, ConversationState::Idle)?;
                self.append_conversation_state(conversation_id, ConversationState::Archived)?;
            }
            ConversationState::Idle => {
                self.append_conversation_state(conversation_id, ConversationState::Archived)?;
            }
        }
        self.inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!(
                    "conversation {conversation_id} missing after archive"
                ))
            })
    }

    fn live_run_for_conversation(&self, conversation_id: &str) -> Option<Arc<LiveRun>> {
        let live = lock_unpoisoned(&self.inner.live);
        live.values()
            .find(|run| run.conversation_id == conversation_id)
            .cloned()
    }

    fn live_run(&self, run_id: &str) -> Option<Arc<LiveRun>> {
        lock_unpoisoned(&self.inner.live).get(run_id).cloned()
    }

    fn is_live(&self, run_id: &str) -> bool {
        lock_unpoisoned(&self.inner.live).contains_key(run_id)
    }

    /// Public summary of a launch profile for `profiles.list`; never
    /// includes env values or extra args.
    pub fn list_profiles(&self) -> Vec<ProfileSummary> {
        let mut summaries: Vec<ProfileSummary> = Vec::new();
        let mut has_default = false;
        for (id, profile) in &self.inner.config.profiles {
            let is_default = id == DEFAULT_CONVERSATION_PROFILE;
            has_default |= is_default;
            summaries.push(ProfileSummary {
                id: id.clone(),
                provider_id: profile.provider_id.clone(),
                model: profile.model.clone(),
                isolation: profile.isolation,
                is_default,
            });
        }
        if !has_default {
            summaries.push(ProfileSummary {
                id: DEFAULT_CONVERSATION_PROFILE.to_string(),
                provider_id: "claude".to_string(),
                model: None,
                isolation: None,
                is_default: true,
            });
        }
        summaries.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.id.cmp(&b.id)));
        summaries
    }

    fn resolve_profile(&self, profile_id: &str, provider_id: &str) -> Result<AgentProfile> {
        if let Some(profile) = self.inner.config.profiles.get(profile_id) {
            return Ok(profile.clone());
        }
        if profile_id.is_empty() || profile_id == DEFAULT_CONVERSATION_PROFILE {
            return Ok(AgentProfile {
                id: DEFAULT_CONVERSATION_PROFILE.to_string(),
                provider_id: provider_id.to_string(),
                model: None,
                extra_args: Vec::new(),
                env: BTreeMap::new(),
                isolation: None,
            });
        }
        Err(BasakaError::Internal(format!(
            "unknown profile: {profile_id}"
        )))
    }

    fn resolve_worktree(&self, conversation: &Conversation) -> Result<(WorktreeId, PathBuf)> {
        let worktrees = self.inner.store.worktrees(&self.inner.config.repo_id)?;
        if let Some(worktree_id) = &conversation.worktree_id {
            if let Some(worktree) = worktrees.iter().find(|wt| &wt.id == worktree_id) {
                return Ok((worktree.id.clone(), worktree.path.clone()));
            }
            return Err(BasakaError::Internal(format!(
                "unknown worktree_id: {worktree_id}"
            )));
        }
        let root = &self.inner.config.repo_root;
        if let Some(worktree) = worktrees.iter().find(|wt| same_path(&wt.path, root)) {
            return Ok((worktree.id.clone(), worktree.path.clone()));
        }
        // Top-level conversations run in the repository root; when the
        // projection has not recorded a worktree row yet (standalone stores),
        // fall back to a synthetic main worktree id. [pending verification]
        Ok(("main".to_string(), root.clone()))
    }

    /// Start a new run for a conversation.
    ///
    /// New conversations pre-assign a UUID session id (`--session-id`);
    /// conversations with a bound provider session resume it (`--resume <id>`)
    /// and emit `session.resumed`.
    pub async fn start_run(&self, conversation_id: &str) -> Result<Run> {
        let _start_guard = self.inner.start_lock.lock().await;
        let conversation = self
            .inner
            .conversations
            .get_conversation(conversation_id)?
            .ok_or_else(|| {
                BasakaError::Internal(format!("unknown conversation_id: {conversation_id}"))
            })?;
        if conversation.state == ConversationState::Archived {
            return Err(BasakaError::Internal(format!(
                "conversation {conversation_id} is archived"
            )));
        }
        if self.live_run_for_conversation(conversation_id).is_some() {
            return Err(BasakaError::Internal(format!(
                "conversation {conversation_id} already has an active run"
            )));
        }
        let (worktree_id, worktree_path) = self.resolve_worktree(&conversation)?;
        let profile_id = self
            .inner
            .conversations
            .conversation_profile(&conversation.id)?
            .unwrap_or_else(|| DEFAULT_CONVERSATION_PROFILE.to_string());
        let profile = self.resolve_profile(&profile_id, &conversation.provider_id)?;
        let isolation = self.resolve_isolation(&profile);
        let (config_dir, hook_settings_dir, memory_baseline) = match isolation {
            IsolationMode::Isolated => {
                let dir = config_dir_in(&self.inner.home, &conversation.id)?;
                std::fs::create_dir_all(&dir)?;
                let baseline = memory_baseline_in(&self.inner.home, &conversation.id)?;
                (dir, None, Some(baseline))
            }
            IsolationMode::Shared => {
                let shared = self.user_config_dir()?;
                if !shared.is_dir() {
                    return Err(BasakaError::Internal(format!(
                        "shared Claude config dir does not exist: {}",
                        shared.display()
                    )));
                }
                let scratch = config_dir_in(&self.inner.home, &conversation.id)?;
                std::fs::create_dir_all(&scratch)?;
                (shared, Some(scratch), None)
            }
        };
        if let Some(baseline) = &memory_baseline {
            memory::ensure_baseline(&config_dir, &worktree_path, baseline)?;
        }

        let resume_session_id = conversation.provider_session_id.clone();
        let new_session_id = if resume_session_id.is_none() {
            Some(Uuid::new_v4().to_string())
        } else {
            None
        };
        let token = generate_hook_token();
        let capabilities = self.inner.config.adapter.capabilities();
        let hook_url = self.hook_base_url();
        let hook_wiring = match hook_url.as_deref() {
            Some(url) if capabilities.hooks => {
                let launch =
                    crate::hooks::resolve_hook_launch(self.inner.config.hook_command.as_deref())?;
                validate_hook_command(&launch.command)?;
                let mut env = BTreeMap::new();
                env.insert(HOOK_URL_ENV.to_string(), url.to_string());
                env.insert(HOOK_TOKEN_ENV.to_string(), token.clone());
                Some(HookWiring {
                    command: launch.command,
                    env,
                    shim_dir: launch.shim_dir,
                })
            }
            _ => None,
        };
        let launch_ctx = LaunchContext {
            worktree_path: worktree_path.clone(),
            config_dir: config_dir.clone(),
            conversation_id: conversation.id.clone(),
            resume_session_id: resume_session_id.clone(),
            new_session_id: new_session_id.clone(),
            hook: hook_wiring.clone(),
            isolation,
            hook_settings_dir: hook_settings_dir.clone(),
            user_config_dir: self.inner.config.user_config_dir.clone(),
        };
        let plan = self
            .inner
            .config
            .adapter
            .build_launch(&profile, &launch_ctx)?;

        let run_id = format!("run_{}", Uuid::new_v4().simple());

        let activated = conversation.state != ConversationState::Active;
        if activated {
            self.append_conversation_state(&conversation.id, ConversationState::Active)?;
        }
        self.append_run_event(
            EventPayload::RunCreated(RunCreatedPayload {
                run_id: run_id.clone(),
                conversation_id: conversation.id.clone(),
                worktree_id: worktree_id.clone(),
            }),
            EventSource::Engine,
            &run_id,
            &conversation.id,
            &worktree_id,
            None,
        )?;
        self.append_run_event(
            EventPayload::RunStateChanged(RunStateChangedPayload {
                run_id: run_id.clone(),
                state: RunState::Starting,
                reason: Some("spawn".into()),
            }),
            EventSource::Engine,
            &run_id,
            &conversation.id,
            &worktree_id,
            None,
        )?;

        // Build the observation tracker and transcript state before spawn so
        // the run (and its hook token) can be registered before any hooks can
        // arrive from the child process.
        let mut levels = Vec::new();
        if hook_wiring.is_some() && capabilities.hooks {
            levels.push(ObservationLevel::FullHook);
        }
        let transcript_enabled =
            self.inner.config.transcript_poll_interval.is_some() && capabilities.transcript;
        if transcript_enabled {
            levels.push(ObservationLevel::Transcript);
        }
        if capabilities.pty_status {
            levels.push(ObservationLevel::PtyTitle);
        }
        levels.push(ObservationLevel::LaunchOnly);
        let clock: Arc<dyn Clock> = self
            .inner
            .config
            .clock
            .clone()
            .unwrap_or_else(|| Arc::new(SystemClock));
        let resolver_config = ResolverConfig {
            silence_threshold: self.inner.config.silence_threshold,
            turn_completed_state: RunState::NeedsReview,
        };
        let tracker = ObservationTracker::with_clock(&levels, resolver_config, clock);
        let initial_observation = tracker.current_level();
        let plan_session_id = plan.session_id.clone();
        let (transcript_path, transcript_tail) = if transcript_enabled {
            match &plan_session_id {
                Some(session_id) => {
                    let path = find_session_file(
                        &config_dir,
                        &cwd_slug(&worktree_path.to_string_lossy()),
                        session_id,
                    );
                    let mut tail = TranscriptTail::new(path.clone());
                    if resume_session_id.is_some() {
                        let _ = tail.seek_to_end();
                    }
                    (Some(path), Some(tail))
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let session_bound = conversation.provider_session_id.is_some();
        let provider_session_id = resume_session_id
            .clone()
            .or_else(|| plan_session_id.clone());

        let live_run = Arc::new(LiveRun {
            run_id: run_id.clone(),
            conversation_id: conversation.id.clone(),
            worktree_id: worktree_id.clone(),
            worktree_path: worktree_path.clone(),
            config_dir: config_dir.clone(),
            isolation,
            memory_baseline,
            provider_id: conversation.provider_id.clone(),
            token,
            is_resume: resume_session_id.is_some(),
            pty: OnceLock::new(),
            started_instant: Instant::now(),
            state: Mutex::new(LiveState {
                state: RunState::Starting,
                observation: initial_observation,
                tracker,
                session_bound,
                provider_session_id,
                plan_session_id,
                transcript_path,
                transcript_tail,
                transcript_tool_names: HashMap::new(),
                pending_output: String::new(),
                pending_truncated: false,
                last_output_event: None,
                stdout_tail: String::new(),
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
                stop_requested: false,
                exited: false,
                output_total: 0,
            }),
        });
        // Hold the state lock while spawning and recording the startup
        // events: hooks that arrive immediately after spawn find the token in
        // `live`, block on this mutex, then apply against a Running run with
        // its run.started/agent.started events already projected.
        let mut st = lock_unpoisoned(&live_run.state);
        lock_unpoisoned(&self.inner.live).insert(run_id.clone(), live_run.clone());

        let mut spec = PtySpawnSpec::from_launch_plan(&plan);
        spec.cols = DEFAULT_COLS;
        spec.rows = DEFAULT_ROWS;
        let spawned = match spawn_pty(&spec) {
            Ok(spawned) => spawned,
            Err(err) => {
                lock_unpoisoned(&self.inner.live).remove(&run_id);
                drop(st);
                let _ = self.append_run_event(
                    EventPayload::RunStateChanged(RunStateChangedPayload {
                        run_id: run_id.clone(),
                        state: RunState::Failed,
                        reason: Some("spawn_failed".into()),
                    }),
                    EventSource::Engine,
                    &run_id,
                    &conversation.id,
                    &worktree_id,
                    None,
                );
                if let Ok(Some(current)) =
                    self.inner.conversations.get_conversation(&conversation.id)
                {
                    if current.state == ConversationState::Active {
                        let _ = self
                            .append_conversation_state(&conversation.id, ConversationState::Idle);
                    }
                }
                return Err(err);
            }
        };
        let pid = spawned.session.pid();
        let _ = live_run.pty.set(spawned.session.clone());
        if let Some(delay) = self.inner.config.startup_delay {
            std::thread::sleep(delay);
        }

        let startup: Result<()> = (|| {
            self.append_run_event(
                EventPayload::RunStarted(RunStartedPayload {
                    run_id: run_id.clone(),
                    pid,
                }),
                EventSource::Engine,
                &run_id,
                &conversation.id,
                &worktree_id,
                None,
            )?;
            self.append_run_event(
                EventPayload::AgentStarted(AgentStartedPayload {
                    run_id: run_id.clone(),
                    provider_id: conversation.provider_id.clone(),
                    pid,
                }),
                EventSource::Engine,
                &run_id,
                &conversation.id,
                &worktree_id,
                None,
            )?;
            self.append_run_event(
                EventPayload::RunStateChanged(RunStateChangedPayload {
                    run_id: run_id.clone(),
                    state: RunState::Running,
                    reason: Some("spawned".into()),
                }),
                EventSource::Engine,
                &run_id,
                &conversation.id,
                &worktree_id,
                None,
            )?;
            if let Some(session_id) = &resume_session_id {
                self.append_run_event(
                    EventPayload::SessionResumed(SessionResumedPayload {
                        conversation_id: conversation.id.clone(),
                        provider_session_id: session_id.clone(),
                        run_id: run_id.clone(),
                    }),
                    EventSource::Engine,
                    &run_id,
                    &conversation.id,
                    &worktree_id,
                    Some(session_id.as_str()),
                )?;
            }
            if initial_observation != ObservationLevel::FullHook {
                self.append_run_event(
                    EventPayload::SessionObservationDegraded(SessionObservationDegradedPayload {
                        run_id: run_id.clone(),
                        from: ObservationLevel::FullHook,
                        to: initial_observation,
                        reason: "hooks_unavailable".into(),
                    }),
                    EventSource::Engine,
                    &run_id,
                    &conversation.id,
                    &worktree_id,
                    None,
                )?;
            }
            Ok(())
        })();
        if let Err(err) = startup {
            lock_unpoisoned(&self.inner.live).remove(&run_id);
            drop(st);
            spawned.session.kill_tree();
            return Err(err);
        }
        st.state = RunState::Running;
        drop(st);

        let manager = self.clone();
        let driven = live_run.clone();
        let output_rx = spawned.output_rx;
        let exit_rx = spawned.exit_rx;
        tokio::spawn(async move {
            manager.drive_run(driven, output_rx, exit_rx).await;
        });

        let run = self
            .inner
            .conversations
            .get_run(&run_id)?
            .ok_or_else(|| BasakaError::Internal(format!("run {run_id} missing after start")))?;
        // Log after reading the projected run so the start log never widens
        // the race window against early hooks.
        log_line(
            "info",
            "run",
            &format!(
                "started run={run_id} conversation={} pid={pid}",
                conversation.id
            ),
        );
        Ok(run)
    }

    async fn drive_run(
        self,
        run: Arc<LiveRun>,
        mut output_rx: mpsc::UnboundedReceiver<Vec<u8>>,
        mut exit_rx: oneshot::Receiver<PtyExit>,
    ) {
        let tick_period = self
            .inner
            .config
            .tick_interval
            .max(Duration::from_millis(1));
        let flush_period = self
            .inner
            .config
            .output_throttle
            .max(Duration::from_millis(1));
        let transcript_enabled = self.transcript_enabled();
        let transcript_period = self
            .inner
            .config
            .transcript_poll_interval
            .unwrap_or(Duration::from_secs(3600))
            .max(Duration::from_millis(1));
        let mut tick = tokio::time::interval(tick_period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut flush = tokio::time::interval(flush_period);
        flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut transcript_tick = tokio::time::interval(transcript_period);
        transcript_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut output_open = true;
        loop {
            tokio::select! {
                chunk = output_rx.recv(), if output_open => {
                    match chunk {
                        Some(bytes) => self.on_output(&run, &bytes),
                        None => output_open = false,
                    }
                }
                _ = flush.tick() => self.on_output_flush(&run),
                _ = tick.tick() => self.on_tick(&run),
                _ = transcript_tick.tick(), if transcript_enabled => self.on_transcript_poll(&run),
                exit = &mut exit_rx => {
                    let exit = exit.unwrap_or_default();
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
                    while let Ok(Some(bytes)) =
                        tokio::time::timeout_at(deadline, output_rx.recv()).await
                    {
                        self.on_output(&run, &bytes);
                    }
                    self.finalize_exit(&run, exit);
                    break;
                }
            }
        }
    }

    fn transcript_enabled(&self) -> bool {
        self.inner.config.transcript_poll_interval.is_some()
            && self.inner.config.adapter.capabilities().transcript
    }

    fn on_output(&self, run: &LiveRun, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(bytes);
        let end_offset = {
            let mut st = lock_unpoisoned(&run.state);
            if st.exited {
                return;
            }
            st.output_total = st.output_total.saturating_add(bytes.len() as u64);
            let total = st.pending_output.len() + text.len();
            if total > MAX_PENDING_OUTPUT_BYTES {
                st.pending_truncated = true;
            }
            st.pending_output.push_str(&text);
            trim_to_tail(&mut st.pending_output, MAX_PENDING_OUTPUT_BYTES);

            if !st.session_bound {
                let mut scan = std::mem::take(&mut st.stdout_tail);
                scan.push_str(&text);
                if let Some(session_id) = extract_session_id_from_output(&scan) {
                    let _ = self.bind_session_locked(run, &mut st, &session_id, EventSource::Pty);
                }
                if scan.len() > 1024 {
                    let start = scan.len() - 1024;
                    let boundary = scan
                        .char_indices()
                        .find(|(index, _)| *index >= start)
                        .map(|(index, _)| index)
                        .unwrap_or(0);
                    scan.drain(..boundary);
                }
                st.stdout_tail = scan;
            }
            st.output_total
        };
        // Broadcast outside the state lock so a slow subscriber never blocks
        // PTY draining.
        let _ = self.inner.output_tx.send(RunOutputChunk {
            run_id: run.run_id.clone(),
            end_offset,
            bytes: bytes.to_vec(),
        });
    }

    fn on_output_flush(&self, run: &LiveRun) {
        let mut st = lock_unpoisoned(&run.state);
        if st.exited || st.pending_output.is_empty() {
            return;
        }
        let now = Instant::now();
        if let Some(last) = st.last_output_event {
            if now.duration_since(last) < self.inner.config.output_throttle {
                return;
            }
        }
        st.last_output_event = Some(now);
        let excerpt_raw = std::mem::take(&mut st.pending_output);
        let mut truncated = std::mem::take(&mut st.pending_truncated);
        let mut text_excerpt =
            String::with_capacity(excerpt_raw.len().min(MAX_OUTPUT_EXCERPT_CHARS));
        for (index, ch) in excerpt_raw.chars().enumerate() {
            if index >= MAX_OUTPUT_EXCERPT_CHARS {
                truncated = true;
                break;
            }
            text_excerpt.push(ch);
        }
        let payload = EventPayload::SessionOutput(SessionOutputPayload {
            run_id: run.run_id.clone(),
            text_excerpt,
            truncated,
        });
        let _ = self.append_live_event(&mut st, run, EventSource::Pty, payload, None);
    }

    fn on_tick(&self, run: &LiveRun) {
        let mut st = lock_unpoisoned(&run.state);
        if st.exited {
            return;
        }
        let out = st.tracker.tick();
        if let Some(degraded) = out.degraded {
            let payload =
                EventPayload::SessionObservationDegraded(SessionObservationDegradedPayload {
                    run_id: run.run_id.clone(),
                    from: degraded.from,
                    to: degraded.to,
                    reason: degraded.reason,
                });
            let _ = self.append_live_event(&mut st, run, EventSource::Engine, payload, None);
            st.observation = degraded.to;
        }
    }

    /// Run one observation tick for a live run. The per-run background task
    /// calls this periodically; tests may call it directly with a manual
    /// clock.
    pub fn tick_run(&self, run_id: &str) -> Result<()> {
        if let Some(run) = self.live_run(run_id) {
            self.on_tick(&run);
        }
        Ok(())
    }

    fn on_transcript_poll(&self, run: &LiveRun) {
        let mut st = lock_unpoisoned(&run.state);
        if st.exited {
            return;
        }
        let records = match st.transcript_tail.as_mut() {
            Some(tail) => tail.read_new().unwrap_or_default(),
            None => Vec::new(),
        };
        if records.is_empty() {
            return;
        }
        for record in &records {
            if !st.session_bound {
                if let Some(session_id) = record.session_id.as_deref() {
                    let _ =
                        self.bind_session_locked(run, &mut st, session_id, EventSource::Transcript);
                }
            }
            if st.provider_session_id.is_none() {
                if let Some(session_id) = record.session_id.clone() {
                    st.provider_session_id = Some(session_id);
                }
            }
        }
        let tool_names = &mut st.transcript_tool_names;
        let signals = transcript_batch_signals(&records, tool_names);
        for signal in signals {
            let _ = self.apply_signal_locked(run, &mut st, signal, SignalSource::Transcript);
        }
    }

    fn bind_session_locked(
        &self,
        run: &LiveRun,
        st: &mut LiveState,
        session_id: &str,
        source: EventSource,
    ) -> Result<()> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return Ok(());
        }
        if st.session_bound {
            return Ok(());
        }
        let payload = EventPayload::SessionBound(SessionBoundPayload {
            conversation_id: run.conversation_id.clone(),
            provider_session_id: session_id.to_string(),
        });
        let event = self.new_run_event(source, payload, run, Some(session_id));
        self.inner.store.append(event)?;
        st.session_bound = true;
        st.provider_session_id = Some(session_id.to_string());
        Ok(())
    }

    fn apply_signal_locked(
        &self,
        run: &LiveRun,
        st: &mut LiveState,
        signal: AgentSignal,
        source: SignalSource,
    ) -> Result<()> {
        let out = st.tracker.on_signal(signal.clone(), source);
        let event_source = event_source_for(source);
        if let Some(recovered) = out.recovered {
            let payload =
                EventPayload::SessionObservationRecovered(SessionObservationRecoveredPayload {
                    run_id: run.run_id.clone(),
                    from: recovered.from,
                    to: recovered.to,
                });
            self.append_live_event(st, run, event_source, payload, None)?;
            st.observation = recovered.to;
        }
        if let Some(target) = out.state_change {
            let reason = format!("{}:{}", source_label(source), signal_label(&signal));
            self.apply_state_locked(run, st, target, &reason, event_source)?;
        }
        Ok(())
    }

    fn apply_state_locked(
        &self,
        run: &LiveRun,
        st: &mut LiveState,
        target: RunState,
        reason: &str,
        source: EventSource,
    ) -> Result<()> {
        if st.state == target {
            return Ok(());
        }
        if RunState::can_transition(st.state, target) {
            return self.emit_run_state_locked(run, st, target, reason, source);
        }
        if st.state != RunState::Running
            && RunState::can_transition(st.state, RunState::Running)
            && RunState::can_transition(RunState::Running, target)
        {
            self.emit_run_state_locked(run, st, RunState::Running, "runner:auto_running", source)?;
            return self.emit_run_state_locked(run, st, target, reason, source);
        }
        Ok(())
    }

    fn emit_run_state_locked(
        &self,
        run: &LiveRun,
        st: &mut LiveState,
        target: RunState,
        reason: &str,
        source: EventSource,
    ) -> Result<()> {
        let payload = EventPayload::RunStateChanged(RunStateChangedPayload {
            run_id: run.run_id.clone(),
            state: target,
            reason: Some(reason.to_string()),
        });
        self.append_live_event(st, run, source, payload, None)?;
        st.state = target;
        Ok(())
    }

    fn finalize_exit(&self, run: &LiveRun, exit: PtyExit) {
        let mut st = lock_unpoisoned(&run.state);
        if st.exited {
            return;
        }
        st.exited = true;
        let clean_exit = exit.signal.is_none() && exit.exit_code == Some(0);
        // Fallback session binding only when there is evidence that the agent
        // actually created a session (hook/transcript/stdout ids already bind
        // earlier), the transcript file exists, or the process exited cleanly.
        // A failed launch must not leave a bogus session id for --resume.
        let transcript_present = st
            .transcript_path
            .as_ref()
            .map(|path| path.is_file())
            .unwrap_or(false);
        if !st.session_bound && (clean_exit || transcript_present) {
            if let Some(session_id) = st
                .provider_session_id
                .clone()
                .or_else(|| st.plan_session_id.clone())
            {
                let _ = self.bind_session_locked(run, &mut st, &session_id, EventSource::Engine);
            }
        }
        let stop_requested = st.stop_requested;
        let (target, reason) = if stop_requested {
            (RunState::Completed, "stopped")
        } else if clean_exit {
            (RunState::Completed, "exit_zero")
        } else {
            (RunState::Failed, "exit_nonzero")
        };
        let _ = self.apply_state_locked(run, &mut st, target, reason, EventSource::Engine);
        let duration_ms = run.started_instant.elapsed().as_millis() as u64;
        let _ = self.append_live_event(
            &mut st,
            run,
            EventSource::Engine,
            EventPayload::RunExited(RunExitedPayload {
                run_id: run.run_id.clone(),
                exit_code: exit.exit_code,
                signal: exit.signal.clone(),
                duration_ms,
            }),
            None,
        );
        let _ = self.append_live_event(
            &mut st,
            run,
            EventSource::Engine,
            EventPayload::AgentExited(AgentExitedPayload {
                run_id: run.run_id.clone(),
                provider_id: run.provider_id.clone(),
                exit_code: exit.exit_code,
            }),
            None,
        );
        if run.isolation == IsolationMode::Isolated {
            if let Some(baseline) = &run.memory_baseline {
                if let Ok(changes) =
                    memory::list_memory_changes(&run.config_dir, &run.worktree_path, baseline)
                {
                    if !changes.is_empty() {
                        let payload = EventPayload::MemoryChanged(MemoryChangedPayload {
                            conversation_id: run.conversation_id.clone(),
                            changes: changes
                                .into_iter()
                                .map(|change| MemoryChangedFile {
                                    path: change.path,
                                    kind: change.kind,
                                })
                                .collect(),
                        });
                        let _ = self.append_live_event(
                            &mut st,
                            run,
                            EventSource::Engine,
                            payload,
                            None,
                        );
                    }
                }
            }
        }
        if let Ok(Some(conversation)) = self
            .inner
            .conversations
            .get_conversation(&run.conversation_id)
        {
            if conversation.state == ConversationState::Active {
                let _ =
                    self.append_conversation_state(&run.conversation_id, ConversationState::Idle);
            }
        }
        {
            let mut finished = lock_unpoisoned(&self.inner.finished);
            if let Some(pty) = run.pty.get() {
                finished.push_back((run.run_id.clone(), pty.ring()));
                while finished.len() > FINISHED_OUTPUT_RINGS {
                    finished.pop_front();
                }
            }
        }
        drop(st);
        log_line(
            "info",
            "run",
            &format!(
                "exited run={} state={target:?} reason={reason} exit_code={:?}",
                run.run_id, exit.exit_code
            ),
        );
        lock_unpoisoned(&self.inner.live).remove(&run.run_id);
    }

    fn new_run_event(
        &self,
        source: EventSource,
        payload: EventPayload,
        run: &LiveRun,
        session: Option<&str>,
    ) -> NewEvent {
        let mut event = NewEvent::new(source, payload)
            .with_repo(&self.inner.config.repo_id)
            .with_conversation(&run.conversation_id)
            .with_worktree(&run.worktree_id)
            .with_run(&run.run_id);
        if let Some(session) = session {
            event = event.with_session(session);
        }
        event
    }

    fn append_live_event(
        &self,
        st: &mut LiveState,
        run: &LiveRun,
        source: EventSource,
        payload: EventPayload,
        session: Option<&str>,
    ) -> Result<EventEnvelope> {
        let session = session.or(st.provider_session_id.as_deref());
        let event = self.new_run_event(source, payload, run, session);
        self.inner.store.append(event)
    }

    #[allow(clippy::too_many_arguments)]
    fn append_run_event(
        &self,
        payload: EventPayload,
        source: EventSource,
        run_id: &str,
        conversation_id: &str,
        worktree_id: &str,
        session: Option<&str>,
    ) -> Result<EventEnvelope> {
        let mut event = NewEvent::new(source, payload)
            .with_repo(&self.inner.config.repo_id)
            .with_conversation(conversation_id)
            .with_worktree(worktree_id)
            .with_run(run_id);
        if let Some(session) = session {
            event = event.with_session(session);
        }
        self.inner.store.append(event)
    }

    fn append_conversation_state(
        &self,
        conversation_id: &str,
        state: ConversationState,
    ) -> Result<EventEnvelope> {
        let payload = EventPayload::ConversationStateChanged(ConversationStateChangedPayload {
            conversation_id: conversation_id.to_string(),
            state,
        });
        self.inner.store.append(
            NewEvent::engine(payload)
                .with_repo(&self.inner.config.repo_id)
                .with_conversation(conversation_id),
        )
    }

    /// Ingest one hook envelope authenticated by a per-run bearer token.
    pub fn ingest_hook(
        &self,
        bearer_token: &str,
        raw_body: &str,
    ) -> std::result::Result<HookIngestResult, HookIngestError> {
        if bearer_token.is_empty() {
            return Err(HookIngestError::Unauthorized);
        }
        let found = {
            let live = lock_unpoisoned(&self.inner.live);
            let mut matched: Option<Arc<LiveRun>> = None;
            for candidate in live.values() {
                if constant_time_eq(candidate.token.as_bytes(), bearer_token.as_bytes()) {
                    matched = Some(candidate.clone());
                }
            }
            matched
        };
        let Some(run) = found else {
            return Err(HookIngestError::Unauthorized);
        };
        let envelope = parse_hook_envelope(raw_body)
            .map_err(|err| HookIngestError::InvalidPayload(err.to_string()))?;
        let mut st = lock_unpoisoned(&run.state);
        if st.exited {
            return Err(HookIngestError::Internal("run is exiting".into()));
        }
        if !st.session_bound && !envelope.session_id.trim().is_empty() {
            self.bind_session_locked(&run, &mut st, &envelope.session_id, EventSource::Hook)
                .map_err(|err| HookIngestError::Internal(err.to_string()))?;
        }
        if let Some(path) = &envelope.transcript_path {
            let adopt =
                path.exists() || path.parent().map(|parent| parent.is_dir()).unwrap_or(false);
            if adopt && st.transcript_path.as_ref() != Some(path) {
                st.transcript_path = Some(path.clone());
                if self.transcript_enabled() {
                    let mut tail = TranscriptTail::new(path.clone());
                    if run.is_resume {
                        let _ = tail.seek_to_end();
                    }
                    st.transcript_tail = Some(tail);
                }
            }
        }
        let signals = hook_event_to_signals(&envelope);
        let accepted_signals = signals.len();
        for signal in signals {
            self.apply_signal_locked(&run, &mut st, signal, SignalSource::Hook)
                .map_err(|err| HookIngestError::Internal(err.to_string()))?;
        }
        Ok(HookIngestResult {
            run_id: run.run_id.clone(),
            accepted_signals,
        })
    }

    /// Stop a live run: send Ctrl-C, wait up to `stop_grace`, then kill the
    /// process tree. Idempotent for already-exited runs.
    pub async fn stop_run(&self, run_id: &str) -> Result<Run> {
        let Some(run) = self.live_run(run_id) else {
            if let Some(existing) = self.inner.conversations.get_run(run_id)? {
                return Ok(existing);
            }
            return Err(BasakaError::Internal(format!("unknown run_id: {run_id}")));
        };
        log_line("info", "run", &format!("stop requested run={run_id}"));
        {
            let mut st = lock_unpoisoned(&run.state);
            if !st.exited {
                st.stop_requested = true;
            }
        }
        let pty = run
            .pty
            .get()
            .ok_or_else(|| BasakaError::Internal(format!("run {run_id} is still starting")))?;
        let _ = pty.write_input(b"\x03");
        let deadline = tokio::time::Instant::now() + self.inner.config.stop_grace;
        while tokio::time::Instant::now() < deadline {
            if !self.is_live(run_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        if self.is_live(run_id) {
            pty.kill_tree();
            let kill_deadline = tokio::time::Instant::now() + STOP_KILL_WAIT;
            while tokio::time::Instant::now() < kill_deadline {
                if !self.is_live(run_id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
        if self.is_live(run_id) {
            return Err(BasakaError::Internal(format!(
                "run {run_id} did not exit after kill"
            )));
        }
        self.inner
            .conversations
            .get_run(run_id)?
            .ok_or_else(|| BasakaError::Internal(format!("run {run_id} missing after exit")))
    }

    /// Stop every live run managed by this instance. Used before a server
    /// switches repositories so old agent processes do not become orphaned
    /// behind an unreachable hook endpoint.
    pub async fn stop_all_runs(&self) -> Result<()> {
        let run_ids: Vec<String> = lock_unpoisoned(&self.inner.live).keys().cloned().collect();
        let mut first_error = None;
        for run_id in run_ids {
            if let Err(err) = self.stop_run(&run_id).await {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Write terminal input to a live run. When `submit` is true a carriage
    /// return is appended (Enter in the agent TUI).
    pub fn input(&self, run_id: &str, text: &str, submit: bool) -> Result<usize> {
        let run = self
            .live_run(run_id)
            .ok_or_else(|| BasakaError::Internal(format!("run is not live: {run_id}")))?;
        {
            let st = lock_unpoisoned(&run.state);
            if st.exited {
                return Err(BasakaError::Internal(format!("run is not live: {run_id}")));
            }
        }
        let mut data = text.as_bytes().to_vec();
        if submit {
            data.push(b'\r');
        }
        let pty = run
            .pty
            .get()
            .ok_or_else(|| BasakaError::Internal(format!("run {run_id} is still starting")))?;
        pty.write_input(&data)
    }

    pub fn resize(&self, run_id: &str, cols: u16, rows: u16) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Err(BasakaError::Internal("pty size must be non-zero".into()));
        }
        let run = self
            .live_run(run_id)
            .ok_or_else(|| BasakaError::Internal(format!("run is not live: {run_id}")))?;
        {
            let mut st = lock_unpoisoned(&run.state);
            if st.exited {
                return Err(BasakaError::Internal(format!("run is not live: {run_id}")));
            }
            st.cols = cols;
            st.rows = rows;
        }
        let pty = run
            .pty
            .get()
            .ok_or_else(|| BasakaError::Internal(format!("run {run_id} is still starting")))?;
        pty.resize(cols, rows)
    }

    /// Recent output (last 256 KiB ring) plus live state for attach/replay.
    pub fn attach(&self, run_id: &str) -> Result<AttachResult> {
        if let Some(run) = self.live_run(run_id) {
            let st = lock_unpoisoned(&run.state);
            let pty = run
                .pty
                .get()
                .ok_or_else(|| BasakaError::Internal(format!("run {run_id} is still starting")))?;
            let snapshot = pty.output_snapshot();
            let pid = pty.pid();
            return Ok(AttachResult {
                run_id: run_id.to_string(),
                live: !st.exited,
                state: st.state,
                observation: st.observation,
                pid: Some(pid),
                cols: st.cols,
                rows: st.rows,
                output: String::from_utf8_lossy(&snapshot.bytes).into_owned(),
                truncated: snapshot.truncated,
                // The snapshot bytes come from the PTY ring, so report the
                // ring's byte total: it can run one chunk ahead of
                // `on_output`, and using it keeps snapshot bytes and the
                // chunk filter (`end_offset > output_total_bytes`) exact.
                output_total_bytes: snapshot.total_bytes,
            });
        }
        let run = self
            .inner
            .conversations
            .get_run(run_id)?
            .ok_or_else(|| BasakaError::Internal(format!("unknown run_id: {run_id}")))?;
        let (output, truncated, output_total_bytes) = {
            let finished = lock_unpoisoned(&self.inner.finished);
            finished
                .iter()
                .find(|(id, _)| id == run_id)
                .map(|(_, ring)| {
                    let snapshot = ring.snapshot();
                    (
                        String::from_utf8_lossy(&snapshot.bytes).into_owned(),
                        snapshot.truncated,
                        snapshot.total_bytes,
                    )
                })
                .unwrap_or_else(|| (String::new(), false, 0))
        };
        Ok(AttachResult {
            run_id: run_id.to_string(),
            live: false,
            state: run.state,
            observation: run.observation,
            pid: run.pid,
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            output,
            truncated,
            output_total_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID_STR: &str = "e49465a1-2e15-4212-a0de-b621e8ac8158";

    #[test]
    fn extract_session_id_finds_resume_and_json_forms() {
        let text = format!("Resume this session with: claude --resume {UUID_STR}\r\n");
        assert_eq!(
            extract_session_id_from_output(&text).as_deref(),
            Some(UUID_STR)
        );
        let json = format!("{{\"session_id\":\"{UUID_STR}\",\"result\":\"OK\"}}");
        assert_eq!(
            extract_session_id_from_output(&json).as_deref(),
            Some(UUID_STR)
        );
        assert_eq!(extract_session_id_from_output("nothing here"), None);
    }

    #[test]
    fn transcript_batch_signals_carries_tool_names_across_batches() {
        let use_line = r#"{"type":"assistant","sessionId":"s","uuid":"u1","message":{"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","id":"call_1","name":"Write","input":{"file_path":"a.txt"}}]}}"#;
        let result_line = r#"{"type":"user","sessionId":"s","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok"}]}}"#;
        let end_line = r#"{"type":"assistant","sessionId":"s","uuid":"u3","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"DONE"}]}}"#;
        let first: Vec<TranscriptRecord> =
            vec![basaka_agent::claude::parse_transcript_line(use_line)
                .unwrap()
                .unwrap()];
        let second: Vec<TranscriptRecord> = vec![
            basaka_agent::claude::parse_transcript_line(result_line)
                .unwrap()
                .unwrap(),
            basaka_agent::claude::parse_transcript_line(end_line)
                .unwrap()
                .unwrap(),
        ];
        let mut tool_names = HashMap::new();
        let signals1 = transcript_batch_signals(&first, &mut tool_names);
        assert!(matches!(
            signals1.as_slice(),
            [AgentSignal::ToolRequested { name, .. }] if name == "Write"
        ));
        let signals2 = transcript_batch_signals(&second, &mut tool_names);
        assert!(matches!(
            signals2.first(),
            Some(AgentSignal::ToolFinished { name }) if name == "Write"
        ));
        assert_eq!(signals2.last(), Some(&AgentSignal::TurnCompleted));
    }

    #[test]
    fn trim_to_tail_respects_char_boundaries() {
        let mut text = "\u{4e2d}\u{6587}abc\u{1f600}".to_string();
        let original_len = text.len();
        trim_to_tail(&mut text, original_len);
        assert_eq!(text.len(), original_len);

        let mut text = "\u{4e2d}\u{6587}abc".to_string();
        trim_to_tail(&mut text, 5);
        assert!(text.len() <= 5);
        assert!(text.ends_with("abc"));
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());

        let mut text = "\u{4e2d}\u{6587}".to_string();
        trim_to_tail(&mut text, 4);
        assert!(text.len() <= 4);
        assert_eq!(text, "\u{6587}");
    }

    #[test]
    fn signal_labels_and_sources_are_stable() {
        assert_eq!(source_label(SignalSource::Hook), "hook");
        assert_eq!(source_label(SignalSource::Transcript), "transcript");
        assert_eq!(signal_label(&AgentSignal::TurnStarted), "turn_started");
        assert_eq!(event_source_for(SignalSource::Hook), EventSource::Hook);
        assert_eq!(event_source_for(SignalSource::Process), EventSource::Engine);
    }
}
