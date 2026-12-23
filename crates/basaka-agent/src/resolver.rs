//! Observation priority resolver, degradation tracker, and signal-to-state
//! mapping.
//!
//! Priority is derived from [`SignalSource`] via [`observed_level`]:
//! `Hook` (FullHook) > `Transcript` > `Pty` (PtyTitle) > `Process`
//! (LaunchOnly). One [`ObservationTracker`] exists per run.
//!
//! Rules:
//! - A signal from the current observation level is accepted and resets the
//!   channel silence timer.
//! - A signal from a lower level is ignored while a higher level is healthy:
//!   it produces no state change, is not forwarded in `emit_signals`, and
//!   does not reset the silence timer.
//! - A signal from a higher level recovers the tracker (`recovered` is set),
//!   resets the silence timer, and is processed normally.
//! - [`ObservationTracker::tick`] / [`ObservationTracker::tick_at`] checks
//!   whether the current channel has been silent longer than
//!   [`ResolverConfig::silence_threshold`] (default 120s). If so, the tracker
//!   degrades to the next lower *available* level and reports `degraded`
//!   once. Repeated ticks do not re-emit degradation; another full threshold
//!   of silence after the degradation may cascade to the next lower level.
//!   `LaunchOnly` has no lower level and never degrades further.
//! - `on_signal` never degrades on its own; the caller ticks periodically
//!   while the run is live.
//!
//! `ResolverOutput::emit_signals` carries the accepted signals (in order) for
//! downstream event emission or logging.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use basaka_core::agent::{ObservationLevel, RunState};
use basaka_core::ids::Timestamp;
use serde::{Deserialize, Serialize};

use crate::adapter::AgentCapabilities;
use crate::signal::{observed_level, AgentSignal, SignalSource};

/// Default silence threshold before a channel degrades (120 seconds).
pub const DEFAULT_SILENCE_THRESHOLD: Duration = Duration::from_secs(120);

/// Configuration for [`ObservationTracker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolverConfig {
    /// How long the current channel may stay silent before degrading.
    pub silence_threshold: Duration,
    /// State reported for `AgentSignal::TurnCompleted`.
    ///
    /// Defaults to `NeedsReview` (interactive run finished a turn). Set to
    /// `Completed` for `-p`/headless runs where a completed turn ends the run.
    pub turn_completed_state: RunState,
}

impl Default for ResolverConfig {
    fn default() -> Self {
        Self {
            silence_threshold: DEFAULT_SILENCE_THRESHOLD,
            turn_completed_state: RunState::NeedsReview,
        }
    }
}

impl ResolverConfig {
    /// Config for headless/`-p` runs: `TurnCompleted` yields `Completed`.
    pub fn print_mode() -> Self {
        Self {
            turn_completed_state: RunState::Completed,
            ..Self::default()
        }
    }

    pub fn with_silence_threshold(mut self, threshold: Duration) -> Self {
        self.silence_threshold = threshold;
        self
    }
}

/// Time source for silence tracking. Tests inject a [`ManualClock`].
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// Real wall clock used by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        chrono::Utc::now()
    }
}

/// Deterministic clock advanced explicitly by the caller or by tests.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<Timestamp>,
}

impl ManualClock {
    pub fn new(now: Timestamp) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }

    pub fn set(&self, now: Timestamp) {
        *self.now.lock().expect("manual clock poisoned") = now;
    }

    pub fn advance(&self, delta: Duration) {
        let delta = chrono::Duration::from_std(delta).expect("delta fits chrono::Duration");
        let mut guard = self.now.lock().expect("manual clock poisoned");
        *guard += delta;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().expect("manual clock poisoned")
    }
}

/// Report that the tracker degraded from `from` to `to`.
///
/// The engine pairs this with the run id to build
/// `SessionObservationDegradedPayload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DegradeEvent {
    pub from: ObservationLevel,
    pub to: ObservationLevel,
    pub reason: String,
}

/// Report that a higher-priority channel came back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RecoverEvent {
    pub from: ObservationLevel,
    pub to: ObservationLevel,
}

/// Result of one resolver step.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolverOutput {
    /// Target run state implied by an accepted signal, if any. The caller
    /// applies `RunState::can_transition` and dedupes no-op changes.
    pub state_change: Option<RunState>,
    /// Set when a silence threshold degraded the observation level.
    pub degraded: Option<DegradeEvent>,
    /// Set when a higher-priority signal restored the observation level.
    pub recovered: Option<RecoverEvent>,
    /// Accepted signals to forward downstream (empty when ignored).
    pub emit_signals: Vec<AgentSignal>,
}

/// Mapping table from normalized signals to run states.
///
/// | Signal | RunState |
/// |---|---|
/// | `SessionStarted` | `WaitingForInput` (session up, awaiting first prompt) |
/// | `TurnStarted` | `Running` |
/// | `ToolRequested` | `Running` |
/// | `ToolFinished` | `Running` |
/// | `PermissionRequested` | `WaitingForInput` |
/// | `SubagentStarted` | `Running` |
/// | `SubagentStopped` | `Running` |
/// | `WaitingForInput` | `WaitingForInput` |
/// | `TurnCompleted` (Claude `Stop`) | `config.turn_completed_state` (`NeedsReview` by default; `Completed` for `-p`) |
/// | `SessionEnded` | `None` (process exit decides `Completed`/`Failed`) |
/// | `Raw` | `None` |
///
/// PTY title fallback is mapped by the caller before reaching the resolver:
/// an idle title is translated to `WaitingForInput` and a busy title to
/// `TurnStarted` (which yields `Running`); `RunState` has no separate `Idle`.
pub fn map_signal(signal: &AgentSignal, config: &ResolverConfig) -> Option<RunState> {
    match signal {
        AgentSignal::SessionStarted { .. } => Some(RunState::WaitingForInput),
        AgentSignal::TurnStarted => Some(RunState::Running),
        AgentSignal::ToolRequested { .. } => Some(RunState::Running),
        AgentSignal::ToolFinished { .. } => Some(RunState::Running),
        AgentSignal::PermissionRequested { .. } => Some(RunState::WaitingForInput),
        AgentSignal::SubagentStarted { .. } => Some(RunState::Running),
        AgentSignal::SubagentStopped => Some(RunState::Running),
        AgentSignal::TurnCompleted => Some(config.turn_completed_state),
        AgentSignal::SessionEnded { .. } => None,
        AgentSignal::WaitingForInput => Some(RunState::WaitingForInput),
        AgentSignal::Raw { .. } => None,
    }
}

/// Per-run observation level tracker implementing priority resolution.
pub struct ObservationTracker {
    current: ObservationLevel,
    /// Available levels sorted highest priority first, deduplicated.
    available: Vec<ObservationLevel>,
    config: ResolverConfig,
    last_activity_at: Timestamp,
    clock: Arc<dyn Clock>,
}

impl ObservationTracker {
    /// Creates a tracker starting at the highest level in `available_levels`.
    /// An empty slice falls back to `[LaunchOnly]`.
    pub fn new(available_levels: &[ObservationLevel], config: ResolverConfig) -> Self {
        Self::with_clock(available_levels, config, Arc::new(SystemClock))
    }

    pub fn with_clock(
        available_levels: &[ObservationLevel],
        config: ResolverConfig,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let mut available = available_levels.to_vec();
        if available.is_empty() {
            available.push(ObservationLevel::LaunchOnly);
        }
        available.sort_by(|a, b| b.cmp(a));
        available.dedup();
        let current = available[0];
        let last_activity_at = clock.now();
        Self {
            current,
            available,
            config,
            last_activity_at,
            clock,
        }
    }

    /// Creates a tracker from adapter capabilities: `hooks` -> FullHook,
    /// `transcript` -> Transcript, `pty_status` -> PtyTitle, plus LaunchOnly.
    pub fn from_capabilities(caps: &AgentCapabilities, config: ResolverConfig) -> Self {
        Self::from_capabilities_with_clock(caps, config, Arc::new(SystemClock))
    }

    pub fn from_capabilities_with_clock(
        caps: &AgentCapabilities,
        config: ResolverConfig,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let mut levels = Vec::new();
        if caps.hooks {
            levels.push(ObservationLevel::FullHook);
        }
        if caps.transcript {
            levels.push(ObservationLevel::Transcript);
        }
        if caps.pty_status {
            levels.push(ObservationLevel::PtyTitle);
        }
        levels.push(ObservationLevel::LaunchOnly);
        Self::with_clock(&levels, config, clock)
    }

    pub fn current_level(&self) -> ObservationLevel {
        self.current
    }

    pub fn available_levels(&self) -> &[ObservationLevel] {
        &self.available
    }

    pub fn config(&self) -> &ResolverConfig {
        &self.config
    }

    /// Processes a signal using the tracker's clock.
    pub fn on_signal(&mut self, signal: AgentSignal, source: SignalSource) -> ResolverOutput {
        let now = self.clock.now();
        self.on_signal_at(signal, source, now)
    }

    /// Processes a signal at an explicit timestamp.
    pub fn on_signal_at(
        &mut self,
        signal: AgentSignal,
        source: SignalSource,
        now: Timestamp,
    ) -> ResolverOutput {
        let level = observed_level(source);
        let mut out = ResolverOutput::default();
        if level < self.current {
            return out;
        }
        if level > self.current {
            out.recovered = Some(RecoverEvent {
                from: self.current,
                to: level,
            });
            self.current = level;
        }
        self.last_activity_at = now;
        out.state_change = map_signal(&signal, &self.config);
        out.emit_signals.push(signal);
        out
    }

    /// Checks for silence using the tracker's clock.
    pub fn tick(&mut self) -> ResolverOutput {
        let now = self.clock.now();
        self.tick_at(now)
    }

    /// Checks for silence at an explicit timestamp, degrading at most one
    /// level per tick.
    pub fn tick_at(&mut self, now: Timestamp) -> ResolverOutput {
        let mut out = ResolverOutput::default();
        let Some(next) = self.next_lower_available() else {
            return out;
        };
        if !self.silence_exceeded(now) {
            return out;
        }
        let from = self.current;
        self.current = next;
        self.last_activity_at = now;
        out.degraded = Some(DegradeEvent {
            from,
            to: next,
            reason: silent_reason(from).to_string(),
        });
        out
    }

    fn next_lower_available(&self) -> Option<ObservationLevel> {
        self.available
            .iter()
            .copied()
            .find(|level| *level < self.current)
    }

    fn silence_exceeded(&self, now: Timestamp) -> bool {
        match now.signed_duration_since(self.last_activity_at).to_std() {
            Ok(elapsed) => elapsed >= self.config.silence_threshold,
            Err(_) => false,
        }
    }
}

fn silent_reason(level: ObservationLevel) -> &'static str {
    match level {
        ObservationLevel::FullHook => "hook_silent",
        ObservationLevel::Transcript => "transcript_silent",
        ObservationLevel::PtyTitle => "pty_silent",
        ObservationLevel::LaunchOnly => "process_silent",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> Timestamp {
        chrono::DateTime::<chrono::Utc>::UNIX_EPOCH + chrono::Duration::seconds(1_800_000_000)
    }

    fn all_levels() -> Vec<ObservationLevel> {
        vec![
            ObservationLevel::FullHook,
            ObservationLevel::Transcript,
            ObservationLevel::PtyTitle,
            ObservationLevel::LaunchOnly,
        ]
    }

    fn setup(threshold_secs: u64) -> (Arc<ManualClock>, ObservationTracker) {
        let clock = Arc::new(ManualClock::new(t0()));
        let tracker = ObservationTracker::with_clock(
            &all_levels(),
            ResolverConfig::default().with_silence_threshold(Duration::from_secs(threshold_secs)),
            clock.clone(),
        );
        (clock, tracker)
    }

    #[test]
    fn signal_mapping_table() {
        let cfg = ResolverConfig::default();
        assert_eq!(
            map_signal(
                &AgentSignal::SessionStarted {
                    source: "startup".into()
                },
                &cfg
            ),
            Some(RunState::WaitingForInput)
        );
        assert_eq!(
            map_signal(&AgentSignal::TurnStarted, &cfg),
            Some(RunState::Running)
        );
        assert_eq!(
            map_signal(
                &AgentSignal::ToolRequested {
                    name: "Write".into(),
                    input_digest: "d".into()
                },
                &cfg
            ),
            Some(RunState::Running)
        );
        assert_eq!(
            map_signal(
                &AgentSignal::ToolFinished {
                    name: "Write".into()
                },
                &cfg
            ),
            Some(RunState::Running)
        );
        assert_eq!(
            map_signal(
                &AgentSignal::PermissionRequested {
                    tool: "Write".into()
                },
                &cfg
            ),
            Some(RunState::WaitingForInput)
        );
        assert_eq!(
            map_signal(
                &AgentSignal::SubagentStarted {
                    agent_id: "a".into(),
                    parent: None
                },
                &cfg
            ),
            Some(RunState::Running)
        );
        assert_eq!(
            map_signal(&AgentSignal::SubagentStopped, &cfg),
            Some(RunState::Running)
        );
        assert_eq!(
            map_signal(&AgentSignal::WaitingForInput, &cfg),
            Some(RunState::WaitingForInput)
        );
        assert_eq!(
            map_signal(&AgentSignal::TurnCompleted, &cfg),
            Some(RunState::NeedsReview)
        );
        assert_eq!(
            map_signal(
                &AgentSignal::SessionEnded {
                    reason: "other".into()
                },
                &cfg
            ),
            None
        );
        assert_eq!(
            map_signal(
                &AgentSignal::Raw {
                    kind: "x".into(),
                    summary: "y".into()
                },
                &cfg
            ),
            None
        );
    }

    #[test]
    fn turn_completed_maps_to_completed_in_print_mode() {
        let cfg = ResolverConfig::print_mode();
        assert_eq!(
            map_signal(&AgentSignal::TurnCompleted, &cfg),
            Some(RunState::Completed)
        );
        assert_eq!(
            ObservationTracker::with_clock(&all_levels(), cfg, Arc::new(ManualClock::new(t0())))
                .on_signal(AgentSignal::TurnCompleted, SignalSource::Hook)
                .state_change,
            Some(RunState::Completed)
        );
    }

    #[test]
    fn default_config_has_120s_threshold() {
        let cfg = ResolverConfig::default();
        assert_eq!(cfg.silence_threshold, Duration::from_secs(120));
        assert_eq!(cfg.turn_completed_state, RunState::NeedsReview);
    }

    #[test]
    fn priority_hook_outranks_transcript_pty_process() {
        let (_clock, mut tracker) = setup(120);
        assert_eq!(tracker.current_level(), ObservationLevel::FullHook);

        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Transcript);
        assert_eq!(out.state_change, None);
        assert!(out.emit_signals.is_empty());

        let out = tracker.on_signal(
            AgentSignal::PermissionRequested {
                tool: "Write".into(),
            },
            SignalSource::Pty,
        );
        assert_eq!(out.state_change, None);
        assert!(out.emit_signals.is_empty());

        let out = tracker.on_signal(AgentSignal::TurnCompleted, SignalSource::Process);
        assert_eq!(out.state_change, None);
        assert!(out.emit_signals.is_empty());

        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Hook);
        assert_eq!(out.state_change, Some(RunState::Running));
        assert_eq!(out.emit_signals, vec![AgentSignal::TurnStarted]);
        assert!(out.recovered.is_none());
        assert!(out.degraded.is_none());
    }

    #[test]
    fn degraded_tracker_accepts_transcript_and_ignores_pty() {
        let (clock, mut tracker) = setup(120);
        clock.advance(Duration::from_secs(120));
        assert!(tracker.tick().degraded.is_some());
        assert_eq!(tracker.current_level(), ObservationLevel::Transcript);

        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Pty);
        assert_eq!(out.state_change, None);
        assert!(out.recovered.is_none());
        assert!(out.emit_signals.is_empty());

        let out = tracker.on_signal(AgentSignal::TurnCompleted, SignalSource::Transcript);
        assert_eq!(out.state_change, Some(RunState::NeedsReview));
        assert!(out.recovered.is_none());
        assert_eq!(out.emit_signals, vec![AgentSignal::TurnCompleted]);
    }

    #[test]
    fn degrades_after_silence_threshold_with_injected_clock() {
        let (clock, mut tracker) = setup(120);

        clock.advance(Duration::from_secs(119));
        let out = tracker.tick();
        assert_eq!(out.degraded, None);
        assert_eq!(tracker.current_level(), ObservationLevel::FullHook);

        clock.advance(Duration::from_secs(1));
        let out = tracker.tick();
        assert_eq!(
            out.degraded,
            Some(DegradeEvent {
                from: ObservationLevel::FullHook,
                to: ObservationLevel::Transcript,
                reason: "hook_silent".into(),
            })
        );
        assert_eq!(tracker.current_level(), ObservationLevel::Transcript);
        assert_eq!(out.state_change, None);
        assert!(out.recovered.is_none());
        assert!(out.emit_signals.is_empty());
    }

    #[test]
    fn silence_threshold_is_configurable() {
        let (clock, mut tracker) = setup(5);
        clock.advance(Duration::from_secs(4));
        assert!(tracker.tick().degraded.is_none());
        clock.advance(Duration::from_secs(1));
        assert!(tracker.tick().degraded.is_some());
    }

    #[test]
    fn degradation_skips_unavailable_levels() {
        let clock = Arc::new(ManualClock::new(t0()));
        let levels = [
            ObservationLevel::FullHook,
            ObservationLevel::PtyTitle,
            ObservationLevel::LaunchOnly,
        ];
        let mut tracker =
            ObservationTracker::with_clock(&levels, ResolverConfig::default(), clock.clone());
        clock.advance(Duration::from_secs(120));
        let out = tracker.tick();
        assert_eq!(
            out.degraded,
            Some(DegradeEvent {
                from: ObservationLevel::FullHook,
                to: ObservationLevel::PtyTitle,
                reason: "hook_silent".into(),
            })
        );
        assert_eq!(tracker.current_level(), ObservationLevel::PtyTitle);
    }

    #[test]
    fn no_duplicate_degradation_events() {
        let (clock, mut tracker) = setup(120);
        clock.advance(Duration::from_secs(120));
        assert!(tracker.tick().degraded.is_some());

        // Repeated ticks at the same instant and before the next threshold are silent.
        for _ in 0..3 {
            assert!(tracker.tick().degraded.is_none());
        }
        clock.advance(Duration::from_secs(60));
        assert!(tracker.tick().degraded.is_none());
        clock.advance(Duration::from_secs(59));
        assert!(tracker.tick().degraded.is_none());

        // Only another full threshold cascades to the next lower level.
        clock.advance(Duration::from_secs(1));
        let out = tracker.tick();
        assert_eq!(
            out.degraded,
            Some(DegradeEvent {
                from: ObservationLevel::Transcript,
                to: ObservationLevel::PtyTitle,
                reason: "transcript_silent".into(),
            })
        );
        clock.advance(Duration::from_secs(120));
        let out = tracker.tick();
        assert_eq!(
            out.degraded,
            Some(DegradeEvent {
                from: ObservationLevel::PtyTitle,
                to: ObservationLevel::LaunchOnly,
                reason: "pty_silent".into(),
            })
        );

        // LaunchOnly never degrades further.
        clock.advance(Duration::from_secs(1000));
        assert!(tracker.tick().degraded.is_none());
        assert_eq!(tracker.current_level(), ObservationLevel::LaunchOnly);
    }

    #[test]
    fn recovery_on_higher_priority_signal() {
        let (clock, mut tracker) = setup(120);
        clock.advance(Duration::from_secs(120));
        assert!(tracker.tick().degraded.is_some());
        assert_eq!(tracker.current_level(), ObservationLevel::Transcript);

        // Lower and equal priority signals do not recover.
        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Pty);
        assert!(out.recovered.is_none());
        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Transcript);
        assert!(out.recovered.is_none());

        let out = tracker.on_signal(AgentSignal::TurnCompleted, SignalSource::Hook);
        assert_eq!(
            out.recovered,
            Some(RecoverEvent {
                from: ObservationLevel::Transcript,
                to: ObservationLevel::FullHook,
            })
        );
        assert_eq!(out.state_change, Some(RunState::NeedsReview));
        assert_eq!(out.emit_signals, vec![AgentSignal::TurnCompleted]);
        assert_eq!(tracker.current_level(), ObservationLevel::FullHook);
        assert!(tracker.tick().degraded.is_none());

        // After recovery, lower-priority signals are ignored again.
        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Transcript);
        assert_eq!(out.state_change, None);
    }

    #[test]
    fn accepted_signal_resets_silence_timer() {
        let (clock, mut tracker) = setup(120);
        clock.advance(Duration::from_secs(100));
        assert!(tracker.tick().degraded.is_none());

        let out = tracker.on_signal(
            AgentSignal::ToolRequested {
                name: "Write".into(),
                input_digest: "d".into(),
            },
            SignalSource::Hook,
        );
        assert_eq!(out.state_change, Some(RunState::Running));

        clock.advance(Duration::from_secs(119));
        assert!(tracker.tick().degraded.is_none());
        clock.advance(Duration::from_secs(1));
        assert!(tracker.tick().degraded.is_some());
    }

    #[test]
    fn outranked_signal_does_not_reset_silence_timer() {
        let (clock, mut tracker) = setup(120);
        clock.advance(Duration::from_secs(100));
        let out = tracker.on_signal(AgentSignal::TurnStarted, SignalSource::Hook);
        assert_eq!(out.state_change, Some(RunState::Running));

        clock.advance(Duration::from_secs(100));
        let out = tracker.on_signal(AgentSignal::TurnCompleted, SignalSource::Transcript);
        assert_eq!(out.state_change, None);
        assert!(out.emit_signals.is_empty());

        clock.advance(Duration::from_secs(20));
        let out = tracker.tick();
        assert_eq!(
            out.degraded,
            Some(DegradeEvent {
                from: ObservationLevel::FullHook,
                to: ObservationLevel::Transcript,
                reason: "hook_silent".into(),
            })
        );
    }

    #[test]
    fn starts_at_highest_available_capability() {
        let no_hooks = AgentCapabilities {
            hooks: false,
            transcript: true,
            pty_status: false,
            resume: true,
            session_id_preassign: true,
        };
        let tracker = ObservationTracker::from_capabilities(&no_hooks, ResolverConfig::default());
        assert_eq!(tracker.current_level(), ObservationLevel::Transcript);
        assert_eq!(
            tracker.available_levels(),
            &[ObservationLevel::Transcript, ObservationLevel::LaunchOnly]
        );

        let launch_only = AgentCapabilities {
            hooks: false,
            transcript: false,
            pty_status: false,
            resume: false,
            session_id_preassign: false,
        };
        let tracker =
            ObservationTracker::from_capabilities(&launch_only, ResolverConfig::default());
        assert_eq!(tracker.current_level(), ObservationLevel::LaunchOnly);
        assert_eq!(tracker.available_levels(), &[ObservationLevel::LaunchOnly]);

        let all = AgentCapabilities {
            hooks: true,
            transcript: true,
            pty_status: true,
            resume: true,
            session_id_preassign: true,
        };
        let tracker = ObservationTracker::from_capabilities(&all, ResolverConfig::default());
        assert_eq!(tracker.current_level(), ObservationLevel::FullHook);
        assert_eq!(tracker.available_levels(), &all_levels()[..]);
    }

    #[test]
    fn empty_available_levels_fall_back_to_launch_only() {
        let tracker = ObservationTracker::new(&[], ResolverConfig::default());
        assert_eq!(tracker.current_level(), ObservationLevel::LaunchOnly);
        assert_eq!(tracker.available_levels(), &[ObservationLevel::LaunchOnly]);
    }

    #[test]
    fn tracker_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ObservationTracker>();
    }
}
