//! Projection tables derived from the event log.
//!
//! Every projection row is updated in the same SQLite transaction as the
//! event that caused it, so rebuilding from the log reproduces the same
//! state. `lanes_display` is user configuration and is not event-sourced.

use std::path::PathBuf;

use basaka_core::event::{
    EventEnvelope, EventPayload, MergeGateMergedPayload, MergeGateRecoveredPayload,
};
use basaka_core::git::RefKind;
use basaka_core::ids::{MergeGateId, RefName, RepoId, Sha, WorktreeId};
use basaka_core::lane::LaneDisplayConfig;
use basaka_core::merge::{MergeGateState, MergeStrategy};
use basaka_core::worktree::HeadState;
use basaka_core::{BasakaError, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// Bump when projection table shapes change; `EventStore::open` rebuilds.
pub const PROJECTION_VERSION: &str = "4";

/// Default profile id stored for conversations created without one.
pub const DEFAULT_CONVERSATION_PROFILE: &str = "claude-default";
/// Default title for conversations created via `conversation.created`.
pub const DEFAULT_CONVERSATION_TITLE: &str = "New conversation";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRow {
    pub id: RepoId,
    pub root_path: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_unborn: bool,
    pub git_version: String,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRow {
    pub id: WorktreeId,
    pub repo_id: RepoId,
    pub path: PathBuf,
    pub branch_checked_out: Option<RefName>,
    pub head: HeadState,
    pub staged: u32,
    pub conflicted: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefRow {
    pub repo_id: RepoId,
    pub name: RefName,
    pub kind: RefKind,
    pub target_oid: Sha,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRow {
    pub oid: Sha,
    pub repo_id: RepoId,
    pub parents: Vec<Sha>,
    pub author_ts: i64,
    pub committer_ts: i64,
    pub subject: String,
    pub refs: Vec<RefName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeGateRow {
    pub id: MergeGateId,
    pub repo_id: RepoId,
    pub source_ref: RefName,
    pub target_ref: RefName,
    pub strategy: MergeStrategy,
    pub state: MergeGateState,
    pub approved_by: Option<String>,
    pub result_oid: Option<Sha>,
    pub failure_code: Option<String>,
    pub failure_message: Option<String>,
}

pub(crate) fn sql_err(err: rusqlite::Error) -> BasakaError {
    BasakaError::Internal(format!("sqlite: {err}"))
}

pub(crate) fn enum_str<T: Serialize>(value: &T) -> Result<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(s) => Ok(s),
        other => Err(BasakaError::Internal(format!(
            "enum did not serialize to string: {other}"
        ))),
    }
}

pub(crate) fn enum_from_str<T: serde::de::DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(value.to_string())).map_err(Into::into)
}

fn path_str(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

fn require_repo_id(env: &EventEnvelope) -> Result<&str> {
    env.repo_id
        .as_deref()
        .ok_or_else(|| BasakaError::Internal("repo-scoped event missing repo_id".into()))
}

fn ts_str(ts: &basaka_core::ids::Timestamp) -> String {
    ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn apply_session_binding(
    conn: &Connection,
    seq: i64,
    ts: &str,
    conversation_id: &str,
    provider_session_id: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions (provider_session_id, conversation_id, provider_id, created_at, resumable, updated_seq)
         VALUES (?1, ?2, (SELECT provider_id FROM conversations WHERE id = ?2), ?3, 1, ?4)
         ON CONFLICT(provider_session_id) DO UPDATE SET
           conversation_id = excluded.conversation_id,
           provider_id = COALESCE(NULLIF(sessions.provider_id, ''), excluded.provider_id),
           updated_seq = excluded.updated_seq",
        params![provider_session_id, conversation_id, ts, seq],
    )
    .map_err(sql_err)?;
    conn.execute(
        "UPDATE conversations SET provider_session_id = ?1, last_active_at = ?2, updated_seq = ?3 WHERE id = ?4",
        params![provider_session_id, ts, seq, conversation_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// Branch checked out in a worktree, derived from HEAD state.
/// `Detached` and `Unborn` carry no checked-out branch in the projection.
pub fn branch_from_head(head: &HeadState) -> Option<RefName> {
    match head {
        HeadState::Branch { ref_name, .. } => Some(ref_name.clone()),
        HeadState::Detached { .. } | HeadState::Unborn { .. } => None,
    }
}

/// Apply one event to the projection tables. Must run inside the same
/// transaction as the event insert.
pub fn apply(conn: &Connection, env: &EventEnvelope) -> Result<()> {
    let seq = env.seq;
    match &env.payload {
        EventPayload::RepoOpened(p) => {
            let repo_id = require_repo_id(env)?;
            conn.execute(
                "INSERT INTO repos (id, root_path, git_dir, common_dir, is_bare, is_unborn, git_version, problem, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   root_path = excluded.root_path,
                   git_dir = excluded.git_dir,
                   common_dir = excluded.common_dir,
                   is_bare = excluded.is_bare,
                   is_unborn = excluded.is_unborn,
                   git_version = excluded.git_version,
                   problem = excluded.problem,
                   updated_seq = excluded.updated_seq",
                params![
                    repo_id,
                    path_str(&p.root_path),
                    path_str(&p.git_dir),
                    path_str(&p.common_dir),
                    p.is_bare as i64,
                    p.is_unborn as i64,
                    p.git_version,
                    p.problem,
                    seq
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::RefUpdated(p) => {
            let repo_id = require_repo_id(env)?;
            match &p.new_oid {
                Some(new_oid) => {
                    let kind = enum_str(&p.kind)?;
                    conn.execute(
                        "INSERT INTO refs (repo_id, name, kind, target_oid, updated_seq)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(repo_id, name) DO UPDATE SET
                           kind = excluded.kind,
                           target_oid = excluded.target_oid,
                           updated_seq = excluded.updated_seq",
                        params![repo_id, p.ref_name, kind, new_oid, seq],
                    )
                    .map_err(sql_err)?;
                }
                None => {
                    conn.execute(
                        "DELETE FROM refs WHERE repo_id = ?1 AND name = ?2",
                        params![repo_id, p.ref_name],
                    )
                    .map_err(sql_err)?;
                }
            }
        }
        EventPayload::WorktreeCreated(p) => {
            let repo_id = require_repo_id(env)?;
            let head = serde_json::to_string(&p.head)?;
            conn.execute(
                "INSERT INTO worktrees (id, repo_id, path, branch_checked_out, head, staged, conflicted, unstaged, untracked, dirty, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 0, 0, 0, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   path = excluded.path,
                   branch_checked_out = excluded.branch_checked_out,
                   head = excluded.head,
                   staged = 0, conflicted = 0, unstaged = 0, untracked = 0, dirty = 0,
                   updated_seq = excluded.updated_seq",
                params![
                    p.worktree_id,
                    repo_id,
                    path_str(&p.path),
                    p.branch,
                    head,
                    seq
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::WorktreeRemoved(p) => {
            conn.execute(
                "DELETE FROM worktrees WHERE id = ?1",
                params![p.worktree_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::WorktreeHeadChanged(p) => {
            let head = serde_json::to_string(&p.head)?;
            let branch = branch_from_head(&p.head);
            conn.execute(
                "UPDATE worktrees SET head = ?1, branch_checked_out = ?2, updated_seq = ?3 WHERE id = ?4",
                params![head, branch, seq, p.worktree_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::CommitCreated(p) => {
            let repo_id = require_repo_id(env)?;
            let parents = serde_json::to_string(&p.parents)?;
            let refs = serde_json::to_string(&p.refs)?;
            conn.execute(
                "INSERT INTO commits (oid, repo_id, parents, author_ts, committer_ts, subject, refs, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(oid) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   parents = excluded.parents,
                   author_ts = excluded.author_ts,
                   committer_ts = excluded.committer_ts,
                   subject = excluded.subject,
                   refs = excluded.refs,
                   updated_seq = excluded.updated_seq",
                params![
                    p.oid,
                    repo_id,
                    parents,
                    p.author_ts,
                    p.committer_ts,
                    p.subject,
                    refs,
                    seq
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::WorktreeDirtyChanged(p) => {
            conn.execute(
                "UPDATE worktrees SET dirty = ?1, staged = ?2, unstaged = ?3, untracked = ?4, conflicted = ?5, updated_seq = ?6 WHERE id = ?7",
                params![
                    p.dirty as i64,
                    p.staged,
                    p.unstaged,
                    p.untracked,
                    p.conflicted,
                    seq,
                    p.worktree_id
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGateCreated(p) => {
            let repo_id = require_repo_id(env)?;
            let strategy = enum_str(&p.strategy)?;
            let state = enum_str(&MergeGateState::Draft)?;
            conn.execute(
                "INSERT INTO merge_gates (id, repo_id, source_ref, target_ref, strategy, state, approved_by, result_oid, failure_code, failure_message, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, NULL, NULL, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   source_ref = excluded.source_ref,
                   target_ref = excluded.target_ref,
                   strategy = excluded.strategy,
                   state = excluded.state,
                   approved_by = NULL,
                   result_oid = NULL,
                   failure_code = NULL,
                   failure_message = NULL,
                   updated_seq = excluded.updated_seq",
                params![p.gate_id, repo_id, p.source_ref, p.target_ref, strategy, state, seq],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGatePreflighted(p) => {
            conn.execute(
                "UPDATE merge_gates SET approved_by = NULL, failure_code = NULL, failure_message = NULL, updated_seq = ?1 WHERE id = ?2",
                params![seq, p.gate_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGateConflict(p) => {
            set_gate_state_cleared(conn, seq, &p.gate_id, MergeGateState::Conflict)?;
        }
        EventPayload::MergeGateStale(p) => {
            set_gate_state_cleared(conn, seq, &p.gate_id, MergeGateState::Stale)?;
        }
        EventPayload::MergeGateReady(p) => {
            conn.execute(
                "UPDATE merge_gates SET state = ?1, approved_by = NULL, failure_code = ?2, failure_message = NULL, updated_seq = ?3 WHERE id = ?4",
                params![
                    enum_str(&MergeGateState::Ready)?,
                    p.failure_code,
                    seq,
                    p.gate_id
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGateApproved(p) => {
            conn.execute(
                "UPDATE merge_gates SET state = ?1, approved_by = ?2, failure_code = NULL, failure_message = NULL, updated_seq = ?3 WHERE id = ?4",
                params![
                    enum_str(&MergeGateState::Approved)?,
                    p.approved_by,
                    seq,
                    p.gate_id
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGateMerging(p) => {
            set_gate_state(conn, seq, &p.gate_id, MergeGateState::Merging)?;
        }
        EventPayload::MergeGateMerged(p) => {
            apply_gate_merged(conn, seq, p)?;
        }
        EventPayload::MergeGateFailed(p) => {
            conn.execute(
                "UPDATE merge_gates SET state = ?1, failure_code = ?2, failure_message = ?3, updated_seq = ?4 WHERE id = ?5",
                params![
                    enum_str(&MergeGateState::Failed)?,
                    p.error_code,
                    p.message,
                    seq,
                    p.gate_id
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::MergeGateCancelled(p) => {
            set_gate_state_cleared(conn, seq, &p.gate_id, MergeGateState::Cancelled)?;
        }
        EventPayload::MergeGateRejected(p) => {
            set_gate_state_cleared(conn, seq, &p.gate_id, MergeGateState::Rejected)?;
        }
        EventPayload::MergeGateRecovered(p) => {
            apply_gate_recovered(conn, seq, p)?;
        }
        EventPayload::ConversationCreated(p) => {
            let repo_id = require_repo_id(env)?;
            let ts = ts_str(&env.ts);
            conn.execute(
                "INSERT INTO conversations (id, repo_id, kind, provider_id, provider_session_id, worktree_id, profile_id, title, state, created_at, last_active_at, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   kind = excluded.kind,
                   provider_id = excluded.provider_id,
                   worktree_id = excluded.worktree_id,
                   profile_id = excluded.profile_id,
                   updated_seq = excluded.updated_seq",
                params![
                    p.conversation_id,
                    repo_id,
                    enum_str(&p.kind)?,
                    p.provider_id,
                    p.worktree_id,
                    p.profile_id
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or(DEFAULT_CONVERSATION_PROFILE),
                    DEFAULT_CONVERSATION_TITLE,
                    enum_str(&basaka_core::agent::ConversationState::Active)?,
                    ts,
                    seq
                ],
            )
            .map_err(sql_err)?;
        }
        EventPayload::ConversationStateChanged(p) => {
            let ts = ts_str(&env.ts);
            conn.execute(
                "UPDATE conversations SET state = ?1, last_active_at = ?2, updated_seq = ?3 WHERE id = ?4",
                params![enum_str(&p.state)?, ts, seq, p.conversation_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::RunCreated(p) => {
            let repo_id = require_repo_id(env)?;
            let ts = ts_str(&env.ts);
            conn.execute(
                "INSERT INTO runs (id, repo_id, conversation_id, worktree_id, provider_id, pid, state, observation, started_at, ended_at, exit_code, created_at, updated_seq)
                 VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, NULL, NULL, NULL, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   conversation_id = excluded.conversation_id,
                   worktree_id = excluded.worktree_id,
                   updated_seq = excluded.updated_seq",
                params![
                    p.run_id,
                    repo_id,
                    p.conversation_id,
                    p.worktree_id,
                    enum_str(&basaka_core::agent::RunState::Created)?,
                    enum_str(&basaka_core::agent::ObservationLevel::FullHook)?,
                    ts,
                    seq
                ],
            )
            .map_err(sql_err)?;
            conn.execute(
                "UPDATE conversations SET last_active_at = ?1, updated_seq = ?2 WHERE id = ?3",
                params![ts, seq, p.conversation_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::RunStarted(p) => {
            let ts = ts_str(&env.ts);
            conn.execute(
                "UPDATE runs SET pid = ?1, started_at = COALESCE(started_at, ?2), updated_seq = ?3 WHERE id = ?4",
                params![p.pid as i64, ts, seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::RunStateChanged(p) => {
            conn.execute(
                "UPDATE runs SET state = ?1, updated_seq = ?2 WHERE id = ?3",
                params![enum_str(&p.state)?, seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::RunExited(p) => {
            let ts = ts_str(&env.ts);
            conn.execute(
                "UPDATE runs SET ended_at = ?1, exit_code = ?2, updated_seq = ?3 WHERE id = ?4",
                params![ts, p.exit_code.map(i64::from), seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::AgentStarted(p) => {
            conn.execute(
                "UPDATE runs SET provider_id = ?1, pid = ?2, updated_seq = ?3 WHERE id = ?4",
                params![p.provider_id, p.pid as i64, seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::AgentExited(p) => {
            conn.execute(
                "UPDATE runs SET provider_id = ?1, exit_code = COALESCE(exit_code, ?2), updated_seq = ?3 WHERE id = ?4",
                params![p.provider_id, p.exit_code.map(i64::from), seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::SessionBound(p) => {
            apply_session_binding(
                conn,
                seq,
                &ts_str(&env.ts),
                &p.conversation_id,
                &p.provider_session_id,
            )?;
        }
        EventPayload::SessionResumed(p) => {
            apply_session_binding(
                conn,
                seq,
                &ts_str(&env.ts),
                &p.conversation_id,
                &p.provider_session_id,
            )?;
        }
        EventPayload::SessionObservationDegraded(p) => {
            conn.execute(
                "UPDATE runs SET observation = ?1, updated_seq = ?2 WHERE id = ?3",
                params![enum_str(&p.to)?, seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        EventPayload::SessionObservationRecovered(p) => {
            conn.execute(
                "UPDATE runs SET observation = ?1, updated_seq = ?2 WHERE id = ?3",
                params![enum_str(&p.to)?, seq, p.run_id],
            )
            .map_err(sql_err)?;
        }
        // Events owned by later tasks (files) or carrying no projection state
        // (scan completion, graph page, busy, session.output).
        _ => {}
    }
    Ok(())
}

fn set_gate_state(conn: &Connection, seq: i64, gate_id: &str, state: MergeGateState) -> Result<()> {
    conn.execute(
        "UPDATE merge_gates SET state = ?1, updated_seq = ?2 WHERE id = ?3",
        params![enum_str(&state)?, seq, gate_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// State change that invalidates any previous approval/failure note.
fn set_gate_state_cleared(
    conn: &Connection,
    seq: i64,
    gate_id: &str,
    state: MergeGateState,
) -> Result<()> {
    conn.execute(
        "UPDATE merge_gates SET state = ?1, approved_by = NULL, failure_code = NULL, failure_message = NULL, updated_seq = ?2 WHERE id = ?3",
        params![enum_str(&state)?, seq, gate_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn apply_gate_merged(conn: &Connection, seq: i64, p: &MergeGateMergedPayload) -> Result<()> {
    conn.execute(
        "UPDATE merge_gates SET state = ?1, result_oid = ?2, failure_code = NULL, failure_message = NULL, updated_seq = ?3 WHERE id = ?4",
        params![
            enum_str(&MergeGateState::Merged)?,
            p.result_oid,
            seq,
            p.gate_id
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn apply_gate_recovered(conn: &Connection, seq: i64, p: &MergeGateRecoveredPayload) -> Result<()> {
    conn.execute(
        "UPDATE merge_gates SET state = ?1, updated_seq = ?2 WHERE id = ?3",
        params![enum_str(&p.resolved_to)?, seq, p.gate_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

/// Drop derived tables and replay every event in `seq` order.
///
/// `lanes_display` holds user configuration and is preserved.
pub fn rebuild(conn: &mut Connection) -> Result<usize> {
    let tx = conn.transaction().map_err(sql_err)?;
    tx.execute("DELETE FROM repos", []).map_err(sql_err)?;
    tx.execute("DELETE FROM worktrees", []).map_err(sql_err)?;
    tx.execute("DELETE FROM refs", []).map_err(sql_err)?;
    tx.execute("DELETE FROM merge_gates", []).map_err(sql_err)?;
    tx.execute("DELETE FROM commits", []).map_err(sql_err)?;
    tx.execute("DELETE FROM conversations", [])
        .map_err(sql_err)?;
    tx.execute("DELETE FROM sessions", []).map_err(sql_err)?;
    tx.execute("DELETE FROM runs", []).map_err(sql_err)?;
    let raws = crate::store::load_all_raw(&tx)?;
    let mut count = 0usize;
    for raw in raws {
        let env = crate::store::envelope_from_raw(raw)?;
        apply(&tx, &env)?;
        count += 1;
    }
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('projection_version', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![PROJECTION_VERSION],
    )
    .map_err(sql_err)?;
    tx.commit().map_err(sql_err)?;
    Ok(count)
}

// ---------------------------------------------------------------------------
// Row readers shared by store accessors
// ---------------------------------------------------------------------------

pub(crate) fn repo_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RepoRow> {
    Ok(RepoRow {
        id: row.get(0)?,
        root_path: PathBuf::from(row.get::<_, String>(1)?),
        git_dir: PathBuf::from(row.get::<_, String>(2)?),
        common_dir: PathBuf::from(row.get::<_, String>(3)?),
        is_bare: row.get::<_, i64>(4)? != 0,
        is_unborn: row.get::<_, i64>(5)? != 0,
        git_version: row.get(6)?,
        problem: row.get(7)?,
    })
}

pub(crate) fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorktreeRow> {
    let head_json: String = row.get(4)?;
    let head = serde_json::from_str::<HeadState>(&head_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(WorktreeRow {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        path: PathBuf::from(row.get::<_, String>(2)?),
        branch_checked_out: row.get(3)?,
        head,
        staged: row.get::<_, i64>(5)? as u32,
        conflicted: row.get::<_, i64>(6)? as u32,
        unstaged: row.get::<_, i64>(7)? as u32,
        untracked: row.get::<_, i64>(8)? as u32,
        dirty: row.get::<_, i64>(9)? != 0,
    })
}

pub(crate) fn ref_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RefRow> {
    let kind_raw: String = row.get(2)?;
    let kind = enum_from_str::<RefKind>(&kind_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(RefRow {
        repo_id: row.get(0)?,
        name: row.get(1)?,
        kind,
        target_oid: row.get(3)?,
    })
}

pub(crate) fn commit_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CommitRow> {
    let parents_raw: String = row.get(2)?;
    let refs_raw: String = row.get(6)?;
    let parents = serde_json::from_str::<Vec<String>>(&parents_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let refs = serde_json::from_str::<Vec<String>>(&refs_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(CommitRow {
        oid: row.get(0)?,
        repo_id: row.get(1)?,
        parents,
        author_ts: row.get(3)?,
        committer_ts: row.get(4)?,
        subject: row.get(5)?,
        refs,
    })
}

pub(crate) fn merge_gate_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MergeGateRow> {
    let strategy_raw: String = row.get(4)?;
    let state_raw: String = row.get(5)?;
    let strategy = enum_from_str::<MergeStrategy>(&strategy_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let state = enum_from_str::<MergeGateState>(&state_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(MergeGateRow {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        source_ref: row.get(2)?,
        target_ref: row.get(3)?,
        strategy,
        state,
        approved_by: row.get(6)?,
        result_oid: row.get(7)?,
        failure_code: row.get(8)?,
        failure_message: row.get(9)?,
    })
}

pub(crate) fn lane_display_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<LaneDisplayConfig> {
    Ok(LaneDisplayConfig {
        key: row.get(0)?,
        title: row.get(1)?,
        color: row.get(2)?,
        order: row.get(3)?,
        hidden: row.get::<_, i64>(4)? != 0,
    })
}
