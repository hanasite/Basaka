//! Conversation / Session / Run domain types and state machines.
//!
//! They are three separate lifecycle objects (invariant I5):
//! - Conversation: user-visible dialog context, resumable.
//! - Session: provider-side session identity attached to a conversation.
//! - Run: one concrete agent process attempt (spawn to exit).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{ConversationId, RepoId, RunId, Timestamp, WorktreeId};

/// How much structured signal the engine currently gets from a run.
/// Ordered so that `FullHook > Transcript > PtyTitle > LaunchOnly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationLevel {
    FullHook,
    Transcript,
    PtyTitle,
    LaunchOnly,
}

impl ObservationLevel {
    /// Higher rank means better observation.
    pub fn rank(self) -> u8 {
        match self {
            ObservationLevel::FullHook => 4,
            ObservationLevel::Transcript => 3,
            ObservationLevel::PtyTitle => 2,
            ObservationLevel::LaunchOnly => 1,
        }
    }
}

impl PartialOrd for ObservationLevel {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ObservationLevel {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationKind {
    Top,
    Lane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationState {
    Active,
    Idle,
    Archived,
}

impl ConversationState {
    /// `Active -> Idle -> Archived`; `Idle -> Active` on resume;
    /// `Archived -> Active` when an archived conversation is restored.
    pub fn can_transition(from: Self, to: Self) -> bool {
        use ConversationState::*;
        matches!(
            (from, to),
            (Active, Idle) | (Idle, Active) | (Idle, Archived) | (Archived, Active)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Created,
    Starting,
    Running,
    WaitingForInput,
    NeedsReview,
    Completed,
    Failed,
    Archived,
}

impl RunState {
    /// Transition table per DOMAIN_MODEL 3.1.
    ///
    /// `WaitingForInput` / `NeedsReview` return to `Running` when the user
    /// responds or work resumes (see EVENT_SPEC 4), and may end directly when
    /// the process exits while waiting.
    pub fn can_transition(from: Self, to: Self) -> bool {
        use RunState::*;
        matches!(
            (from, to),
            (Created, Starting)
                | (Starting, Running | Failed)
                | (Running, WaitingForInput | NeedsReview | Completed | Failed)
                | (WaitingForInput, Running | Completed | Failed)
                | (NeedsReview, Running | WaitingForInput | Completed | Failed)
                | (Completed | Failed, Archived)
        )
    }

    /// True for states where the run process may still be alive or about to be.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            RunState::Created
                | RunState::Starting
                | RunState::Running
                | RunState::WaitingForInput
                | RunState::NeedsReview
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Conversation {
    pub id: ConversationId,
    pub repo_id: RepoId,
    pub kind: ConversationKind,
    pub provider_id: String,
    pub provider_session_id: Option<String>,
    pub worktree_id: Option<WorktreeId>,
    pub title: String,
    pub state: ConversationState,
    pub created_at: Timestamp,
    pub last_active_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionRecord {
    pub provider_session_id: String,
    pub conversation_id: ConversationId,
    pub provider_id: String,
    pub created_at: Timestamp,
    pub resumable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Run {
    pub id: RunId,
    pub conversation_id: ConversationId,
    pub worktree_id: WorktreeId,
    pub pid: Option<u32>,
    pub state: RunState,
    pub observation: ObservationLevel,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub exit_code: Option<i32>,
}

/// Session isolation mode for Claude Code config directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    /// A (default): per-conversation config dir under the Basaka home.
    #[default]
    Isolated,
    /// B (fallback): share the user's real `~/.claude` config dir.
    Shared,
}

/// Agent launch profile. v0.1 supports Claude Code only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentProfile {
    pub id: String,
    pub provider_id: String,
    pub model: Option<String>,
    pub extra_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Optional isolation override; `None` inherits the engine config
    /// (default [`IsolationMode::Isolated`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<IsolationMode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_level_orders_full_hook_highest() {
        use ObservationLevel::*;
        assert!(FullHook > Transcript);
        assert!(Transcript > PtyTitle);
        assert!(PtyTitle > LaunchOnly);
        assert!(FullHook > LaunchOnly);
        assert_eq!(FullHook.cmp(&Transcript), Ordering::Greater);
        assert_eq!(
            [LaunchOnly, Transcript, FullHook, PtyTitle]
                .into_iter()
                .max(),
            Some(FullHook)
        );
        assert_eq!(
            [LaunchOnly, Transcript, FullHook, PtyTitle]
                .into_iter()
                .min(),
            Some(LaunchOnly)
        );
    }

    #[test]
    fn observation_level_serde_snake_case() {
        assert_eq!(
            serde_json::to_value(ObservationLevel::FullHook).unwrap(),
            serde_json::json!("full_hook")
        );
        assert_eq!(
            serde_json::to_value(ObservationLevel::PtyTitle).unwrap(),
            serde_json::json!("pty_title")
        );
        assert_eq!(
            serde_json::to_value(ObservationLevel::LaunchOnly).unwrap(),
            serde_json::json!("launch_only")
        );
        let parsed: ObservationLevel = serde_json::from_str("\"transcript\"").unwrap();
        assert_eq!(parsed, ObservationLevel::Transcript);
    }

    #[test]
    fn conversation_state_transitions() {
        use ConversationState::*;
        assert!(ConversationState::can_transition(Active, Idle));
        assert!(ConversationState::can_transition(Idle, Active));
        assert!(ConversationState::can_transition(Idle, Archived));
        assert!(ConversationState::can_transition(Archived, Active));
        assert!(!ConversationState::can_transition(Active, Archived));
        assert!(!ConversationState::can_transition(Archived, Idle));
        assert!(!ConversationState::can_transition(Active, Active));
        assert!(!ConversationState::can_transition(Archived, Archived));
    }

    #[test]
    fn run_state_allowed_transitions() {
        use RunState::*;
        let allowed = [
            (Created, Starting),
            (Starting, Running),
            (Starting, Failed),
            (Running, WaitingForInput),
            (Running, NeedsReview),
            (Running, Completed),
            (Running, Failed),
            (WaitingForInput, Running),
            (WaitingForInput, Completed),
            (WaitingForInput, Failed),
            (NeedsReview, Running),
            (NeedsReview, WaitingForInput),
            (NeedsReview, Completed),
            (NeedsReview, Failed),
            (Completed, Archived),
            (Failed, Archived),
        ];
        for (from, to) in allowed {
            assert!(
                RunState::can_transition(from, to),
                "expected {from:?} -> {to:?} to be allowed"
            );
        }
    }

    #[test]
    fn run_state_disallowed_transitions() {
        use RunState::*;
        let disallowed = [
            (Created, Running),
            (Created, Completed),
            (Created, Failed),
            (Starting, WaitingForInput),
            (Running, Starting),
            (Running, Created),
            (Running, Archived),
            (WaitingForInput, Starting),
            (Completed, Running),
            (Completed, Failed),
            (Failed, Completed),
            (Failed, Running),
            (Archived, Running),
            (Archived, Archived),
            (Running, Running),
        ];
        for (from, to) in disallowed {
            assert!(
                !RunState::can_transition(from, to),
                "expected {from:?} -> {to:?} to be disallowed"
            );
        }
    }

    #[test]
    fn run_state_serde_snake_case() {
        assert_eq!(
            serde_json::to_value(RunState::WaitingForInput).unwrap(),
            serde_json::json!("waiting_for_input")
        );
        assert_eq!(
            serde_json::to_value(RunState::NeedsReview).unwrap(),
            serde_json::json!("needs_review")
        );
        let parsed: RunState = serde_json::from_str("\"needs_review\"").unwrap();
        assert_eq!(parsed, RunState::NeedsReview);
    }

    #[test]
    fn run_live_flag() {
        assert!(RunState::Created.is_live());
        assert!(RunState::Running.is_live());
        assert!(RunState::WaitingForInput.is_live());
        assert!(!RunState::Completed.is_live());
        assert!(!RunState::Failed.is_live());
        assert!(!RunState::Archived.is_live());
    }
}
