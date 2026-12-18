//! Audio processing. For now: jitter buffer.
//! Planned: clock-drift resampling, DeepFilterNet, EQ and dynamics (see docs/DESIGN.md §5).

pub mod jitter;

pub use jitter::{JitterBuffer, Pop};
