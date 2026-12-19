//! Flow routing for game streaming (design spec §18).
//!
//! A session is a set of flows (video, sound, microphone, controller), each from one device of the home to another
//! and routed on its own (§18.1). Every candidate path of a device pair is measured with small probes and, for video,
//! a short throughput burst; paths are scored delay first (p95), then loss, then battery; one path per flow is picked
//! and switched live with hysteresis and make-before-break (§18.3).
//!
//! The crate does no I/O, reads no clock and never logs: every time is a `u64` of microseconds on the shared clock,
//! passed in by the caller, and every decision comes back as an output the caller acts on.

pub mod flow;
pub mod measure;
pub mod plan;
pub mod router;
pub mod score;
pub mod selector;

pub use flow::{
    Device, DeviceKey, Flow, FlowId, FlowKind, FlowSpec, PairKey, PathKind, Role, RouteError,
    VIDEO_MIN_KBPS, path_allowed,
};
pub use measure::{BurstSample, PathMeter, PathStats, ProbeOutcome, ProbeSample};
pub use plan::{FlowDiff, PlayRequest, diff_flows, play_flows};
pub use router::{CloseReason, Router, RouterOutput};
pub use score::{Score, battery_cost, best, clearly_better, effective_delay_us, score, viable};
pub use selector::{PathSelector, SelectorOutput, SelectorState, StatsMap, SwitchReason};
