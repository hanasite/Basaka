//! WebSocket gateway protocol types and pure replay decisions.
//!
//! The socket handler lives in `server.rs` because it shares the server's
//! private state and authentication helpers; this module holds the wire
//! messages and the replay/live transition logic, which is testable without a
//! network.

use basaka_core::event::EventEnvelope;
use serde::{Deserialize, Serialize};

use crate::runs::AttachResult;

pub(crate) mod protocol {
    use super::*;

    /// Client -> server frames (JSON text, tagged by `type`).
    #[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
    #[serde(tag = "type")]
    pub enum ClientMessage {
        #[serde(rename = "subscribe")]
        Subscribe {
            #[serde(default)]
            since_seq: i64,
        },
        #[serde(rename = "run.follow")]
        RunFollow { run_id: String },
        #[serde(rename = "run.unfollow")]
        RunUnfollow { run_id: String },
        #[serde(rename = "run.input")]
        RunInput {
            run_id: String,
            text: String,
            #[serde(default)]
            submit: bool,
        },
        #[serde(rename = "run.resize")]
        RunResize { run_id: String, cols: u16, rows: u16 },
        #[serde(rename = "ping")]
        Ping,
    }

    /// Server -> client frames (JSON text, tagged by `type`).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    #[serde(tag = "type")]
    pub enum ServerMessage {
        #[serde(rename = "hello")]
        Hello { latest_seq: i64 },
        #[serde(rename = "event")]
        Event { event: Box<EventEnvelope> },
        #[serde(rename = "error")]
        Error {
            code: String,
            message: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            latest_seq: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            run_id: Option<String>,
        },
        #[serde(rename = "run.snapshot")]
        RunSnapshot { run: AttachResult },
        #[serde(rename = "run.output")]
        RunOutput {
            run_id: String,
            end_offset: u64,
            data: String,
        },
        #[serde(rename = "pong")]
        Pong,
    }

    impl ServerMessage {
        pub(crate) fn error(code: &str, message: impl Into<String>) -> Self {
            ServerMessage::Error {
                code: code.to_string(),
                message: message.into(),
                latest_seq: None,
                run_id: None,
            }
        }
    }
}

/// How a `subscribe` request maps onto replay plus live streaming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayDecision {
    /// `since_seq == 0`: replay the whole available log, then stream live.
    ReplayFromStart,
    /// `since_seq > 0` and the next event is exactly `since_seq + 1`.
    ReplayLive,
    /// `since_seq` equals the log head: nothing to replay, stream live only.
    LiveOnly,
    /// The log cannot continue from `since_seq`; the client must resync.
    ResyncRequired,
}

/// Decide how to serve `subscribe(since_seq)` given the seq of the first event
/// after `since_seq` (if any) and the current log head.
pub fn replay_decision(
    since_seq: i64,
    first_available: Option<i64>,
    latest_seq: i64,
) -> ReplayDecision {
    if since_seq < 0 || since_seq > latest_seq {
        return ReplayDecision::ResyncRequired;
    }
    if since_seq == latest_seq {
        return ReplayDecision::LiveOnly;
    }
    if since_seq == 0 {
        return ReplayDecision::ReplayFromStart;
    }
    match first_available {
        Some(first) if first == since_seq + 1 => ReplayDecision::ReplayLive,
        _ => ReplayDecision::ResyncRequired,
    }
}
