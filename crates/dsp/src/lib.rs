//! Audio processing: jitter buffer and drift-correcting playout.
//! Planned: resampling, DeepFilterNet, EQ and dynamics (see docs/DESIGN.md §5).

pub mod jitter;
pub mod playout;

pub use jitter::{JitterBuffer, Pop, Push};
pub use playout::{FillReport, Playout};
