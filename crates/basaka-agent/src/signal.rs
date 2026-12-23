//! Provider-independent normalized agent signals.
//!
//! Provider parsers (hooks, transcript polling, PTY title parsing) translate
//! their raw inputs into `AgentSignal` values tagged with a `SignalSource`.

use basaka_core::agent::ObservationLevel;
use serde::{Deserialize, Serialize};

/// Normalized signal emitted by an agent run, independent of provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSignal {
    /// A provider session started (`source` e.g. `"startup"` or `"resume"`).
    SessionStarted { source: String },
    /// The agent began working on a turn.
    TurnStarted,
    /// The agent requested a tool call; `input_digest` is a stable digest of
    /// the tool input, never the raw input.
    ToolRequested { name: String, input_digest: String },
    /// A tool call finished.
    ToolFinished { name: String },
    /// The agent needs user permission for a tool call.
    PermissionRequested { tool: String },
    /// A subagent started; `parent` is the parent agent id when known.
    SubagentStarted {
        agent_id: String,
        parent: Option<String>,
    },
    /// A subagent stopped.
    SubagentStopped,
    /// The agent completed its turn and yielded control back to the user.
    TurnCompleted,
    /// The provider session ended; `reason` is the provider-reported reason.
    SessionEnded { reason: String },
    /// The agent is waiting for user input.
    WaitingForInput,
    /// Unclassified signal kept for diagnostics.
    Raw { kind: String, summary: String },
}

/// Channel that produced a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalSource {
    Hook,
    Transcript,
    Pty,
    Process,
}

impl SignalSource {
    /// Observation level provided by this channel.
    pub fn observed_level(self) -> ObservationLevel {
        observed_level(self)
    }
}

/// Observation level provided by a signal source.
pub fn observed_level(source: SignalSource) -> ObservationLevel {
    match source {
        SignalSource::Hook => ObservationLevel::FullHook,
        SignalSource::Transcript => ObservationLevel::Transcript,
        SignalSource::Pty => ObservationLevel::PtyTitle,
        SignalSource::Process => ObservationLevel::LaunchOnly,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_level_follows_channel_priority() {
        assert_eq!(
            observed_level(SignalSource::Hook),
            ObservationLevel::FullHook
        );
        assert_eq!(
            observed_level(SignalSource::Transcript),
            ObservationLevel::Transcript
        );
        assert_eq!(
            observed_level(SignalSource::Pty),
            ObservationLevel::PtyTitle
        );
        assert_eq!(
            observed_level(SignalSource::Process),
            ObservationLevel::LaunchOnly
        );

        assert_eq!(
            SignalSource::Hook.observed_level(),
            ObservationLevel::FullHook
        );
        assert!(observed_level(SignalSource::Hook) > observed_level(SignalSource::Transcript));
        assert!(observed_level(SignalSource::Transcript) > observed_level(SignalSource::Pty));
        assert!(observed_level(SignalSource::Pty) > observed_level(SignalSource::Process));
    }

    #[test]
    fn signal_source_serde_snake_case() {
        for (source, expected) in [
            (SignalSource::Hook, "hook"),
            (SignalSource::Transcript, "transcript"),
            (SignalSource::Pty, "pty"),
            (SignalSource::Process, "process"),
        ] {
            assert_eq!(
                serde_json::to_value(source).unwrap(),
                serde_json::json!(expected)
            );
            let back: SignalSource = serde_json::from_str(&format!("\"{expected}\"")).unwrap();
            assert_eq!(back, source);
        }
    }

    #[test]
    fn every_signal_variant_round_trips_json() {
        let signals = vec![
            AgentSignal::SessionStarted {
                source: "startup".into(),
            },
            AgentSignal::TurnStarted,
            AgentSignal::ToolRequested {
                name: "Write".into(),
                input_digest: "sha256:abc".into(),
            },
            AgentSignal::ToolFinished {
                name: "Write".into(),
            },
            AgentSignal::PermissionRequested {
                tool: "Write".into(),
            },
            AgentSignal::SubagentStarted {
                agent_id: "agent-1".into(),
                parent: Some("parent-1".into()),
            },
            AgentSignal::SubagentStarted {
                agent_id: "agent-2".into(),
                parent: None,
            },
            AgentSignal::SubagentStopped,
            AgentSignal::TurnCompleted,
            AgentSignal::SessionEnded {
                reason: "other".into(),
            },
            AgentSignal::WaitingForInput,
            AgentSignal::Raw {
                kind: "unknown".into(),
                summary: "something happened".into(),
            },
        ];
        for signal in signals {
            let value = serde_json::to_value(&signal).unwrap();
            let back: AgentSignal = serde_json::from_value(value).unwrap();
            assert_eq!(back, signal);
        }
    }

    #[test]
    fn signal_types_are_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AgentSignal>();
        assert_send_sync::<SignalSource>();
    }
}
