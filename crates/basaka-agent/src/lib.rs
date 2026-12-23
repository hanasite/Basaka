//! Agent adapter contract, provider-independent signals, and the observation
//! priority resolver/degradation tracker.

pub mod adapter;
pub mod claude;
pub mod resolver;
pub mod signal;

pub use adapter::{
    is_sensitive_env_key, redacted_env, AgentAdapter, AgentCapabilities, AgentDetect, HookWiring,
    LaunchContext, LaunchPlan,
};
pub use claude::{
    build_hook_settings, cwd_slug, find_session_file, hook_event_to_signals, parse_hook_envelope,
    read_provider_env, sha256_hex, transcript_records_to_signals, ClaudeAdapter, HookEnvelope,
    TranscriptRecord, TranscriptTail,
};
pub use resolver::{
    map_signal, Clock, DegradeEvent, ManualClock, ObservationTracker, RecoverEvent, ResolverConfig,
    ResolverOutput, SystemClock, DEFAULT_SILENCE_THRESHOLD,
};
pub use signal::{observed_level, AgentSignal, SignalSource};
