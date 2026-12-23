//! Agent adapter contract, provider-independent signals, and the observation
//! priority resolver/degradation tracker.

pub mod adapter;
pub mod resolver;
pub mod signal;

pub use adapter::{
    AgentAdapter, AgentCapabilities, AgentDetect, HookWiring, LaunchContext, LaunchPlan,
};
pub use resolver::{
    map_signal, Clock, DegradeEvent, ManualClock, ObservationTracker, RecoverEvent, ResolverConfig,
    ResolverOutput, SystemClock, DEFAULT_SILENCE_THRESHOLD,
};
pub use signal::{observed_level, AgentSignal, SignalSource};
