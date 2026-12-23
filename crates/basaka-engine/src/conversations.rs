//! Conversation / Session / Run store backed by the engine SQLite
//! projection tables (EVENT_SPEC section 3.4).
//!
//! Rows are maintained by the event projection; this module emits the
//! canonical `conversation.created` event on creation and reads projected
//! state for queries. All other state transitions are appended by
//! `RunManager` and applied by `projection::apply` in the same transaction.

use basaka_core::agent::{
    Conversation, ConversationKind, ObservationLevel, Run, RunState, SessionRecord,
};
use basaka_core::event::{ConversationCreatedPayload, EventPayload};
use basaka_core::ids::Timestamp;
use basaka_core::{BasakaError, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension, Row};
use uuid::Uuid;

use crate::projection::{enum_from_str, sql_err};
use crate::store::{EventStore, NewEvent};

const CONVERSATION_COLS: &str = "id, repo_id, kind, provider_id, provider_session_id, \
    worktree_id, title, state, created_at, last_active_at";
const RUN_COLS: &str = "id, conversation_id, worktree_id, pid, state, observation, \
    started_at, ended_at, exit_code";
const SESSION_COLS: &str =
    "provider_session_id, conversation_id, provider_id, created_at, resumable";

fn conversion_err(
    col: usize,
    err: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(err))
}

fn parse_timestamp(raw: &str) -> rusqlite::Result<Timestamp> {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|err| conversion_err(0, err))
}

fn parse_optional_timestamp(raw: Option<String>) -> rusqlite::Result<Option<Timestamp>> {
    raw.map(|text| parse_timestamp(&text)).transpose()
}

fn conversation_from_row(row: &Row<'_>) -> rusqlite::Result<Conversation> {
    let kind_raw: String = row.get(2)?;
    let kind: ConversationKind = enum_from_str(&kind_raw)
        .map_err(|err| conversion_err(2, BasakaError::Internal(err.to_string())))?;
    let state_raw: String = row.get(7)?;
    let state = enum_from_str(&state_raw)
        .map_err(|err| conversion_err(7, BasakaError::Internal(err.to_string())))?;
    Ok(Conversation {
        id: row.get(0)?,
        repo_id: row.get(1)?,
        kind,
        provider_id: row.get(3)?,
        provider_session_id: row.get(4)?,
        worktree_id: row.get(5)?,
        title: row.get(6)?,
        state,
        created_at: parse_timestamp(&row.get::<_, String>(8)?)?,
        last_active_at: parse_timestamp(&row.get::<_, String>(9)?)?,
    })
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<Run> {
    let state_raw: String = row.get(4)?;
    let state: RunState = enum_from_str(&state_raw)
        .map_err(|err| conversion_err(4, BasakaError::Internal(err.to_string())))?;
    let observation_raw: String = row.get(5)?;
    let observation: ObservationLevel = enum_from_str(&observation_raw)
        .map_err(|err| conversion_err(5, BasakaError::Internal(err.to_string())))?;
    Ok(Run {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        worktree_id: row.get(2)?,
        pid: row.get::<_, Option<i64>>(3)?.map(|value| value as u32),
        state,
        observation,
        started_at: parse_optional_timestamp(row.get(6)?)?,
        ended_at: parse_optional_timestamp(row.get(7)?)?,
        exit_code: row.get::<_, Option<i64>>(8)?.map(|value| value as i32),
    })
}

fn session_from_row(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        provider_session_id: row.get(0)?,
        conversation_id: row.get(1)?,
        provider_id: row.get(2)?,
        created_at: parse_timestamp(&row.get::<_, String>(3)?)?,
        resumable: row.get::<_, i64>(4)? != 0,
    })
}

#[derive(Clone)]
pub struct ConversationStore {
    store: EventStore,
}

impl ConversationStore {
    pub fn new(store: EventStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &EventStore {
        &self.store
    }

    /// Creates a conversation and appends `conversation.created`.
    pub fn create_conversation(
        &self,
        repo_id: &str,
        kind: ConversationKind,
        worktree_id: Option<String>,
        provider_id: &str,
        profile_id: Option<&str>,
    ) -> Result<Conversation> {
        let id = format!("conv_{}", Uuid::new_v4().simple());
        let mut event = NewEvent::engine(EventPayload::ConversationCreated(
            ConversationCreatedPayload {
                conversation_id: id.clone(),
                kind,
                provider_id: provider_id.to_string(),
                worktree_id: worktree_id.clone(),
            },
        ))
        .with_repo(repo_id)
        .with_conversation(id.clone());
        if let Some(worktree_id) = &worktree_id {
            event = event.with_worktree(worktree_id.clone());
        }
        self.store.append(event)?;
        if let Some(profile_id) = profile_id.filter(|value| !value.is_empty()) {
            if profile_id != crate::projection::DEFAULT_CONVERSATION_PROFILE {
                let id_for_update = id.clone();
                let profile = profile_id.to_string();
                self.store.with_conn(|conn| {
                    conn.execute(
                        "UPDATE conversations SET profile_id = ?1 WHERE id = ?2",
                        params![profile, id_for_update],
                    )
                    .map_err(sql_err)?;
                    Ok(())
                })?;
            }
        }
        self.get_conversation(&id)?.ok_or_else(|| {
            BasakaError::Internal(format!("conversation {id} missing after creation"))
        })
    }

    pub fn get_conversation(&self, id: &str) -> Result<Option<Conversation>> {
        self.store.with_conn(|conn| {
            let sql = format!("SELECT {CONVERSATION_COLS} FROM conversations WHERE id = ?1");
            conn.query_row(&sql, params![id], conversation_from_row)
                .optional()
                .map_err(sql_err)
        })
    }

    pub fn conversation_profile(&self, id: &str) -> Result<Option<String>> {
        self.store.with_conn(|conn| {
            conn.query_row(
                "SELECT profile_id FROM conversations WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_err)
        })
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>> {
        self.store.with_conn(|conn| {
            let sql = format!(
                "SELECT {CONVERSATION_COLS} FROM conversations ORDER BY created_at ASC, id ASC"
            );
            let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
            let rows = stmt
                .query_map([], conversation_from_row)
                .map_err(sql_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sql_err)?;
            Ok(rows)
        })
    }

    pub fn get_run(&self, id: &str) -> Result<Option<Run>> {
        self.store.with_conn(|conn| {
            let sql = format!("SELECT {RUN_COLS} FROM runs WHERE id = ?1");
            conn.query_row(&sql, params![id], run_from_row)
                .optional()
                .map_err(sql_err)
        })
    }

    pub fn list_runs(&self, conversation_id: Option<&str>) -> Result<Vec<Run>> {
        self.store.with_conn(|conn| match conversation_id {
            Some(conversation_id) => {
                let sql = format!(
                    "SELECT {RUN_COLS} FROM runs WHERE conversation_id = ?1 \
                     ORDER BY created_at ASC, id ASC"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![conversation_id], run_from_row)
                    .map_err(sql_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(sql_err)?;
                Ok(rows)
            }
            None => {
                let sql = format!("SELECT {RUN_COLS} FROM runs ORDER BY created_at ASC, id ASC");
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map([], run_from_row)
                    .map_err(sql_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(sql_err)?;
                Ok(rows)
            }
        })
    }

    pub fn list_sessions(&self, conversation_id: Option<&str>) -> Result<Vec<SessionRecord>> {
        self.store.with_conn(|conn| match conversation_id {
            Some(conversation_id) => {
                let sql = format!(
                    "SELECT {SESSION_COLS} FROM sessions WHERE conversation_id = ?1 \
                     ORDER BY created_at ASC, provider_session_id ASC"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![conversation_id], session_from_row)
                    .map_err(sql_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(sql_err)?;
                Ok(rows)
            }
            None => {
                let sql = format!(
                    "SELECT {SESSION_COLS} FROM sessions \
                     ORDER BY created_at ASC, provider_session_id ASC"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map([], session_from_row)
                    .map_err(sql_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(sql_err)?;
                Ok(rows)
            }
        })
    }
}
