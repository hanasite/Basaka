//! SQLite event store (EVENT_SPEC section 5).
//!
//! Append is transactional: the event row and its projection update commit
//! together. `seq` is assigned by SQLite `AUTOINCREMENT` and never reused.

use std::path::Path;
use std::sync::{Arc, Mutex};

use basaka_core::event::{DedupKind, EventEnvelope, EventPayload, EventSource};
use basaka_core::ids::{ConversationId, RepoId, RunId, Timestamp, WorktreeId};
use basaka_core::lane::{LaneDisplayConfig, LaneKey};
use basaka_core::{BasakaError, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::projection::{
    self, commit_from_row, enum_from_str, enum_str, lane_display_from_row, merge_gate_from_row,
    ref_from_row, repo_from_row, sql_err, worktree_from_row, CommitRow, MergeGateRow, RefRow,
    RepoRow, WorktreeRow,
};

pub const EVENT_CHANNEL_CAPACITY: usize = 1024;

const EVENT_COLUMNS: &str = "seq, id, type, version, ts, source, source_event_id, repo_id, \
    worktree_id, lane_key, conversation_id, run_id, session_id, correlation_id, causation_id, \
    dedup, payload";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  type TEXT NOT NULL,
  version INTEGER NOT NULL,
  ts TEXT NOT NULL,
  source TEXT NOT NULL,
  source_event_id TEXT,
  repo_id TEXT,
  worktree_id TEXT,
  lane_key TEXT,
  conversation_id TEXT,
  run_id TEXT,
  session_id TEXT,
  correlation_id TEXT,
  causation_id TEXT,
  dedup TEXT NOT NULL,
  payload TEXT NOT NULL,
  ignored_by_priority INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_events_source
  ON events(source, source_event_id) WHERE source_event_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_events_repo_seq ON events(repo_id, seq);

CREATE TABLE IF NOT EXISTS repos (
  id TEXT PRIMARY KEY,
  root_path TEXT NOT NULL,
  git_dir TEXT NOT NULL,
  common_dir TEXT NOT NULL,
  is_bare INTEGER NOT NULL,
  is_unborn INTEGER NOT NULL,
  git_version TEXT NOT NULL,
  problem TEXT,
  updated_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS worktrees (
  id TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  path TEXT NOT NULL,
  branch_checked_out TEXT,
  head TEXT NOT NULL,
  staged INTEGER NOT NULL DEFAULT 0,
  conflicted INTEGER NOT NULL DEFAULT 0,
  unstaged INTEGER NOT NULL DEFAULT 0,
  untracked INTEGER NOT NULL DEFAULT 0,
  dirty INTEGER NOT NULL DEFAULT 0,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_worktrees_repo ON worktrees(repo_id);
CREATE TABLE IF NOT EXISTS refs (
  repo_id TEXT NOT NULL,
  name TEXT NOT NULL,
  kind TEXT NOT NULL,
  target_oid TEXT NOT NULL,
  updated_seq INTEGER NOT NULL,
  PRIMARY KEY (repo_id, name)
);
CREATE TABLE IF NOT EXISTS merge_gates (
  id TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  source_ref TEXT NOT NULL,
  target_ref TEXT NOT NULL,
  strategy TEXT NOT NULL,
  state TEXT NOT NULL,
  approved_by TEXT,
  result_oid TEXT,
  failure_code TEXT,
  failure_message TEXT,
  updated_seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS merge_gate_records (
  id TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  data TEXT NOT NULL,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_merge_gate_records_repo ON merge_gate_records(repo_id);
CREATE TABLE IF NOT EXISTS commits (
  oid TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  parents TEXT NOT NULL,
  author_ts INTEGER NOT NULL,
  committer_ts INTEGER NOT NULL,
  subject TEXT NOT NULL,
  refs TEXT NOT NULL,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_commits_repo ON commits(repo_id);
CREATE TABLE IF NOT EXISTS lanes_display (
  repo_id TEXT NOT NULL,
  key TEXT NOT NULL,
  title TEXT,
  color TEXT,
  order_num INTEGER,
  hidden INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (repo_id, key)
);
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS conversations (
  id TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  provider_id TEXT NOT NULL,
  provider_session_id TEXT,
  worktree_id TEXT,
  profile_id TEXT NOT NULL DEFAULT 'claude-default',
  title TEXT NOT NULL,
  state TEXT NOT NULL,
  created_at TEXT NOT NULL,
  last_active_at TEXT NOT NULL,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_conversations_repo ON conversations(repo_id);
CREATE TABLE IF NOT EXISTS sessions (
  provider_session_id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL,
  provider_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  resumable INTEGER NOT NULL DEFAULT 1,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_sessions_conversation ON sessions(conversation_id);
CREATE TABLE IF NOT EXISTS runs (
  id TEXT PRIMARY KEY,
  repo_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL,
  worktree_id TEXT NOT NULL,
  provider_id TEXT,
  pid INTEGER,
  state TEXT NOT NULL,
  observation TEXT NOT NULL,
  started_at TEXT,
  ended_at TEXT,
  exit_code INTEGER,
  created_at TEXT NOT NULL,
  updated_seq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_runs_conversation ON runs(conversation_id);
"#;

/// Fields supplied by a producer; `seq`, `id`, `ts` and `version` are
/// assigned by the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub source: EventSource,
    pub source_event_id: Option<String>,
    pub repo_id: Option<RepoId>,
    pub worktree_id: Option<WorktreeId>,
    pub lane_key: Option<LaneKey>,
    pub conversation_id: Option<ConversationId>,
    pub run_id: Option<RunId>,
    pub session_id: Option<String>,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub dedup: DedupKind,
    pub payload: EventPayload,
}

impl NewEvent {
    pub fn new(source: EventSource, payload: EventPayload) -> Self {
        NewEvent {
            source,
            source_event_id: None,
            repo_id: None,
            worktree_id: None,
            lane_key: None,
            conversation_id: None,
            run_id: None,
            session_id: None,
            correlation_id: None,
            causation_id: None,
            dedup: DedupKind::None,
            payload,
        }
    }

    pub fn engine(payload: EventPayload) -> Self {
        Self::new(EventSource::Engine, payload)
    }

    pub fn with_repo(mut self, repo_id: impl Into<RepoId>) -> Self {
        self.repo_id = Some(repo_id.into());
        self
    }

    pub fn with_worktree(mut self, worktree_id: impl Into<WorktreeId>) -> Self {
        self.worktree_id = Some(worktree_id.into());
        self
    }

    pub fn with_lane(mut self, lane_key: impl Into<LaneKey>) -> Self {
        self.lane_key = Some(lane_key.into());
        self
    }

    pub fn with_conversation(mut self, conversation_id: impl Into<ConversationId>) -> Self {
        self.conversation_id = Some(conversation_id.into());
        self
    }

    pub fn with_run(mut self, run_id: impl Into<RunId>) -> Self {
        self.run_id = Some(run_id.into());
        self
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_source_event_id(mut self, id: impl Into<String>) -> Self {
        self.source_event_id = Some(id.into());
        self
    }

    pub fn with_dedup(mut self, dedup: DedupKind) -> Self {
        self.dedup = dedup;
        self
    }

    pub fn with_causation(mut self, event_id: impl Into<String>) -> Self {
        self.causation_id = Some(event_id.into());
        self
    }
}

/// Projection snapshot returned by `EventStore::resync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub latest_seq: i64,
    pub repos: Vec<RepoRow>,
    pub worktrees: Vec<WorktreeRow>,
    pub refs: Vec<RefRow>,
    pub merge_gates: Vec<MergeGateRow>,
    pub lanes_display: Vec<LaneDisplayConfig>,
}

#[derive(Clone)]
pub struct EventStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    conn: Mutex<Connection>,
    tx: broadcast::Sender<EventEnvelope>,
}

pub(crate) struct RawEvent {
    pub seq: i64,
    pub id: String,
    pub event_type: String,
    pub version: i64,
    pub ts: String,
    pub source: String,
    pub source_event_id: Option<String>,
    pub repo_id: Option<String>,
    pub worktree_id: Option<String>,
    pub lane_key: Option<String>,
    pub conversation_id: Option<String>,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub dedup: String,
    pub payload: String,
}

pub(crate) fn raw_from_row(row: &Row<'_>) -> rusqlite::Result<RawEvent> {
    Ok(RawEvent {
        seq: row.get(0)?,
        id: row.get(1)?,
        event_type: row.get(2)?,
        version: row.get(3)?,
        ts: row.get(4)?,
        source: row.get(5)?,
        source_event_id: row.get(6)?,
        repo_id: row.get(7)?,
        worktree_id: row.get(8)?,
        lane_key: row.get(9)?,
        conversation_id: row.get(10)?,
        run_id: row.get(11)?,
        session_id: row.get(12)?,
        correlation_id: row.get(13)?,
        causation_id: row.get(14)?,
        dedup: row.get(15)?,
        payload: row.get(16)?,
    })
}

pub(crate) fn envelope_from_raw(raw: RawEvent) -> Result<EventEnvelope> {
    let ts = DateTime::parse_from_rfc3339(&raw.ts)
        .map_err(|e| BasakaError::Internal(format!("invalid event timestamp {}: {e}", raw.ts)))?
        .with_timezone(&Utc);
    let source: EventSource = enum_from_str(&raw.source)?;
    let dedup: DedupKind = enum_from_str(&raw.dedup)?;
    let payload_value: serde_json::Value = serde_json::from_str(&raw.payload)?;
    let combined = serde_json::json!({
        "type": raw.event_type,
        "payload": payload_value,
    });
    let payload: EventPayload = serde_json::from_value(combined)?;
    Ok(EventEnvelope {
        id: raw.id,
        seq: raw.seq,
        version: raw.version as u32,
        ts,
        source,
        source_event_id: raw.source_event_id,
        repo_id: raw.repo_id,
        worktree_id: raw.worktree_id,
        lane_key: raw.lane_key,
        conversation_id: raw.conversation_id,
        run_id: raw.run_id,
        session_id: raw.session_id,
        correlation_id: raw.correlation_id,
        causation_id: raw.causation_id,
        dedup,
        payload,
    })
}

pub(crate) fn load_all_raw(conn: &Connection) -> Result<Vec<RawEvent>> {
    let sql = format!("SELECT {EVENT_COLUMNS} FROM events ORDER BY seq ASC");
    let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
    let rows = stmt
        .query_map([], raw_from_row)
        .map_err(sql_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sql_err)?;
    Ok(rows)
}

impl EventStore {
    /// Open (or create) the store at `path`. Runs `PRAGMA integrity_check`
    /// and rebuilds projections when `projection_version` mismatches.
    pub fn open(path: impl AsRef<Path>) -> Result<EventStore> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path).map_err(sql_err)?;
        let _: String = conn
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .map_err(sql_err)?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")
            .map_err(sql_err)?;
        conn.execute_batch(SCHEMA).map_err(sql_err)?;

        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(sql_err)?;
        if integrity != "ok" {
            return Err(BasakaError::Internal(format!(
                "sqlite integrity_check failed: {integrity}"
            )));
        }

        let stored: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'projection_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)?;
        if stored.as_deref() != Some(projection::PROJECTION_VERSION) {
            projection::rebuild(&mut conn)?;
        }

        let (tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Ok(EventStore {
            inner: Arc::new(StoreInner {
                conn: Mutex::new(conn),
                tx,
            }),
        })
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.inner
            .conn
            .lock()
            .map_err(|_| BasakaError::Internal("event store mutex poisoned".into()))
    }

    /// Run a closure with the store connection. Used by sibling stores that
    /// read projection tables without writing events directly.
    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.lock_conn()?;
        f(&conn)
    }

    /// Append one event, updating projections in the same transaction.
    ///
    /// When `source_event_id` is set and an event with the same
    /// `(source, source_event_id)` already exists, the existing envelope is
    /// returned and nothing is written.
    pub fn append(&self, new: NewEvent) -> Result<EventEnvelope> {
        self.append_inner(new, None)
    }

    /// Append one merge gate event and persist the full engine-side gate
    /// record (`record_json`) in the same SQLite transaction.
    pub fn append_gate_event(
        &self,
        new: NewEvent,
        gate_id: &str,
        repo_id: &str,
        record_json: &str,
    ) -> Result<EventEnvelope> {
        self.append_inner(new, Some((gate_id, repo_id, record_json)))
    }

    fn append_inner(
        &self,
        new: NewEvent,
        gate_record: Option<(&str, &str, &str)>,
    ) -> Result<EventEnvelope> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(sql_err)?;

        if let Some(source_event_id) = new.source_event_id.as_deref() {
            let source_str = enum_str(&new.source)?;
            let existing = {
                let sql = format!(
                    "SELECT {EVENT_COLUMNS} FROM events WHERE source = ?1 AND source_event_id = ?2 LIMIT 1"
                );
                let mut stmt = tx.prepare(&sql).map_err(sql_err)?;
                let mut rows = stmt
                    .query(params![source_str, source_event_id])
                    .map_err(sql_err)?;
                match rows.next().map_err(sql_err)? {
                    Some(row) => Some(raw_from_row(row).map_err(sql_err)?),
                    None => None,
                }
            };
            if let Some(raw) = existing {
                drop(tx);
                return envelope_from_raw(raw);
            }
        }

        let id = Uuid::new_v4().to_string();
        let now: Timestamp = DateTime::from_timestamp_millis(Utc::now().timestamp_millis())
            .ok_or_else(|| BasakaError::Internal("system clock out of range".into()))?;
        let ts = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let payload_value = serde_json::to_value(&new.payload)?;
        let payload_json = payload_value
            .get("payload")
            .cloned()
            .ok_or_else(|| BasakaError::Internal("event payload missing payload object".into()))?;
        let payload_text = serde_json::to_string(&payload_json)?;
        let event_type = new.payload.event_type();
        let version = new.payload.schema_version();
        let source_str = enum_str(&new.source)?;
        let dedup_str = enum_str(&new.dedup)?;

        tx.execute(
            "INSERT INTO events (id, type, version, ts, source, source_event_id, repo_id, worktree_id, lane_key, conversation_id, run_id, session_id, correlation_id, causation_id, dedup, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                id,
                event_type,
                version as i64,
                ts,
                source_str,
                new.source_event_id,
                new.repo_id,
                new.worktree_id,
                new.lane_key,
                new.conversation_id,
                new.run_id,
                new.session_id,
                new.correlation_id,
                new.causation_id,
                dedup_str,
                payload_text
            ],
        )
        .map_err(sql_err)?;
        let seq = tx.last_insert_rowid();

        let envelope = EventEnvelope {
            id,
            seq,
            version,
            ts: now,
            source: new.source,
            source_event_id: new.source_event_id,
            repo_id: new.repo_id,
            worktree_id: new.worktree_id,
            lane_key: new.lane_key,
            conversation_id: new.conversation_id,
            run_id: new.run_id,
            session_id: new.session_id,
            correlation_id: new.correlation_id,
            causation_id: new.causation_id,
            dedup: new.dedup,
            payload: new.payload,
        };
        projection::apply(&tx, &envelope)?;
        if let Some((gate_id, repo_id, record_json)) = gate_record {
            tx.execute(
                "INSERT INTO merge_gate_records (id, repo_id, data, updated_seq)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                   repo_id = excluded.repo_id,
                   data = excluded.data,
                   updated_seq = excluded.updated_seq",
                params![gate_id, repo_id, record_json, seq],
            )
            .map_err(sql_err)?;
        }
        tx.commit().map_err(sql_err)?;
        // Broadcast while still holding the connection lock so subscribers
        // observe events in strictly increasing seq order even when several
        // threads append concurrently.
        let _ = self.inner.tx.send(envelope.clone());
        drop(conn);
        Ok(envelope)
    }

    /// Events with `from_seq <= seq <= to_seq`, oldest first.
    pub fn replay(&self, from_seq: i64, to_seq: i64) -> Result<Vec<EventEnvelope>> {
        let conn = self.lock_conn()?;
        query_envelopes(
            &conn,
            &format!(
                "SELECT {EVENT_COLUMNS} FROM events WHERE seq >= ?1 AND seq <= ?2 ORDER BY seq ASC"
            ),
            params![from_seq, to_seq],
        )
    }

    /// Events with `seq > after_seq`, oldest first, capped at `limit`.
    pub fn events_since(&self, after_seq: i64, limit: usize) -> Result<Vec<EventEnvelope>> {
        let conn = self.lock_conn()?;
        query_envelopes(
            &conn,
            &format!("SELECT {EVENT_COLUMNS} FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2"),
            params![after_seq, limit as i64],
        )
    }

    pub fn latest_seq(&self) -> Result<i64> {
        let conn = self.lock_conn()?;
        conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
            row.get(0)
        })
        .map_err(sql_err)
    }

    /// Live tail of committed events. Events committed before subscribing are
    /// fetched via `replay`/`resync`.
    pub fn subscribe(&self) -> broadcast::Receiver<EventEnvelope> {
        self.inner.tx.subscribe()
    }

    /// Snapshot of the current projection, optionally filtered by repo.
    pub fn resync(&self, repo_id: Option<&str>) -> Result<Snapshot> {
        let conn = self.lock_conn()?;
        let latest_seq: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                row.get(0)
            })
            .map_err(sql_err)?;
        let (repos, worktrees, refs, merge_gates, lanes_display) = match repo_id {
            Some(id) => (
                query_repos(&conn, Some(id))?,
                query_worktrees(&conn, Some(id))?,
                query_refs(&conn, Some(id))?,
                query_merge_gates(&conn, Some(id))?,
                query_lane_display(&conn, Some(id))?,
            ),
            None => (
                query_repos(&conn, None)?,
                query_worktrees(&conn, None)?,
                query_refs(&conn, None)?,
                query_merge_gates(&conn, None)?,
                query_lane_display(&conn, None)?,
            ),
        };
        Ok(Snapshot {
            latest_seq,
            repos,
            worktrees,
            refs,
            merge_gates,
            lanes_display,
        })
    }

    /// Drop derived projection tables and replay the whole log.
    pub fn rebuild(&self) -> Result<usize> {
        let mut conn = self.lock_conn()?;
        projection::rebuild(&mut conn)
    }

    pub fn repo(&self, repo_id: &str) -> Result<Option<RepoRow>> {
        let conn = self.lock_conn()?;
        let mut rows = query_repos(&conn, Some(repo_id))?;
        Ok(rows.pop())
    }

    pub fn repos(&self) -> Result<Vec<RepoRow>> {
        let conn = self.lock_conn()?;
        query_repos(&conn, None)
    }

    pub fn worktrees(&self, repo_id: &str) -> Result<Vec<WorktreeRow>> {
        let conn = self.lock_conn()?;
        query_worktrees(&conn, Some(repo_id))
    }

    pub fn refs(&self, repo_id: &str) -> Result<Vec<RefRow>> {
        let conn = self.lock_conn()?;
        query_refs(&conn, Some(repo_id))
    }

    /// Full engine-side merge gate record JSON, if present.
    pub fn merge_gate_record_json(&self, id: &str) -> Result<Option<String>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT data FROM merge_gate_records WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)
    }

    /// Full engine-side merge gate record JSONs for one repository.
    pub fn merge_gate_record_jsons(&self, repo_id: &str) -> Result<Vec<String>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT data FROM merge_gate_records WHERE repo_id = ?1 \
                 ORDER BY updated_seq ASC, id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![repo_id], |row| row.get::<_, String>(0))
            .map_err(sql_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sql_err)?;
        Ok(rows)
    }

    pub fn merge_gates(&self, repo_id: &str) -> Result<Vec<MergeGateRow>> {
        let conn = self.lock_conn()?;
        query_merge_gates(&conn, Some(repo_id))
    }

    /// Commits recorded through `commit.created` events for one repo.
    pub fn commits(&self, repo_id: &str) -> Result<Vec<CommitRow>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT oid, repo_id, parents, author_ts, committer_ts, subject, refs FROM commits WHERE repo_id = ?1 ORDER BY oid")
            .map_err(sql_err)?;
        let iter = stmt
            .query_map(params![repo_id], commit_from_row)
            .map_err(sql_err)?;
        let mut rows = Vec::new();
        for row in iter {
            rows.push(row.map_err(sql_err)?);
        }
        Ok(rows)
    }

    pub fn set_lane_display(&self, repo_id: &str, config: &LaneDisplayConfig) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO lanes_display (repo_id, key, title, color, order_num, hidden)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(repo_id, key) DO UPDATE SET
               title = excluded.title,
               color = excluded.color,
               order_num = excluded.order_num,
               hidden = excluded.hidden",
            params![
                repo_id,
                config.key,
                config.title,
                config.color,
                config.order,
                config.hidden as i64
            ],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    pub fn remove_lane_display(&self, repo_id: &str, key: &str) -> Result<bool> {
        let conn = self.lock_conn()?;
        let changed = conn
            .execute(
                "DELETE FROM lanes_display WHERE repo_id = ?1 AND key = ?2",
                params![repo_id, key],
            )
            .map_err(sql_err)?;
        Ok(changed > 0)
    }

    pub fn lane_display_configs(&self, repo_id: &str) -> Result<Vec<LaneDisplayConfig>> {
        let conn = self.lock_conn()?;
        query_lane_display(&conn, Some(repo_id))
    }
}

fn query_envelopes<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<EventEnvelope>> {
    let mut stmt = conn.prepare(sql).map_err(sql_err)?;
    let raws = stmt
        .query_map(params, raw_from_row)
        .map_err(sql_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(sql_err)?;
    raws.into_iter().map(envelope_from_raw).collect()
}

fn query_repos(conn: &Connection, repo_id: Option<&str>) -> Result<Vec<RepoRow>> {
    let mut rows = Vec::new();
    match repo_id {
        Some(id) => {
            let mut stmt = conn
                .prepare("SELECT id, root_path, git_dir, common_dir, is_bare, is_unborn, git_version, problem FROM repos WHERE id = ?1")
                .map_err(sql_err)?;
            let mut iter = stmt
                .query_map(params![id], repo_from_row)
                .map_err(sql_err)?;
            if let Some(row) = iter.next() {
                rows.push(row.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare("SELECT id, root_path, git_dir, common_dir, is_bare, is_unborn, git_version, problem FROM repos ORDER BY id")
                .map_err(sql_err)?;
            let iter = stmt.query_map([], repo_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
    }
    Ok(rows)
}

fn query_worktrees(conn: &Connection, repo_id: Option<&str>) -> Result<Vec<WorktreeRow>> {
    let mut rows = Vec::new();
    const COLS: &str = "id, repo_id, path, branch_checked_out, head, staged, conflicted, unstaged, untracked, dirty";
    match repo_id {
        Some(id) => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {COLS} FROM worktrees WHERE repo_id = ?1 ORDER BY id"
                ))
                .map_err(sql_err)?;
            let iter = stmt
                .query_map(params![id], worktree_from_row)
                .map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {COLS} FROM worktrees ORDER BY repo_id, id"
                ))
                .map_err(sql_err)?;
            let iter = stmt.query_map([], worktree_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
    }
    Ok(rows)
}

fn query_refs(conn: &Connection, repo_id: Option<&str>) -> Result<Vec<RefRow>> {
    let mut rows = Vec::new();
    match repo_id {
        Some(id) => {
            let mut stmt = conn
                .prepare("SELECT repo_id, name, kind, target_oid FROM refs WHERE repo_id = ?1 ORDER BY name")
                .map_err(sql_err)?;
            let iter = stmt.query_map(params![id], ref_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare("SELECT repo_id, name, kind, target_oid FROM refs ORDER BY repo_id, name")
                .map_err(sql_err)?;
            let iter = stmt.query_map([], ref_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
    }
    Ok(rows)
}

fn query_merge_gates(conn: &Connection, repo_id: Option<&str>) -> Result<Vec<MergeGateRow>> {
    let mut rows = Vec::new();
    const COLS: &str = "id, repo_id, source_ref, target_ref, strategy, state, approved_by, result_oid, failure_code, failure_message";
    match repo_id {
        Some(id) => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {COLS} FROM merge_gates WHERE repo_id = ?1 ORDER BY id"
                ))
                .map_err(sql_err)?;
            let iter = stmt
                .query_map(params![id], merge_gate_from_row)
                .map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {COLS} FROM merge_gates ORDER BY repo_id, id"
                ))
                .map_err(sql_err)?;
            let iter = stmt.query_map([], merge_gate_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
    }
    Ok(rows)
}

fn query_lane_display(conn: &Connection, repo_id: Option<&str>) -> Result<Vec<LaneDisplayConfig>> {
    let mut rows = Vec::new();
    match repo_id {
        Some(id) => {
            let mut stmt = conn
                .prepare("SELECT key, title, color, order_num, hidden FROM lanes_display WHERE repo_id = ?1 ORDER BY key")
                .map_err(sql_err)?;
            let iter = stmt
                .query_map(params![id], lane_display_from_row)
                .map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare("SELECT key, title, color, order_num, hidden FROM lanes_display ORDER BY repo_id, key")
                .map_err(sql_err)?;
            let iter = stmt.query_map([], lane_display_from_row).map_err(sql_err)?;
            for row in iter {
                rows.push(row.map_err(sql_err)?);
            }
        }
    }
    Ok(rows)
}
