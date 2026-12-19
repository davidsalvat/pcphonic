//! Audio processing: jitter buffer, arrival-spread estimator, drift-correcting playout and the
//! PC voice chain (`voice`: filters and meters so far; denoiser, leveler, EQ and dynamics follow).
//! Planned: resampling (see docs/DESIGN.md §5).

pub mod jitter;
pub mod playout;
pub mod spread;
pub mod voice;

pub use jitter::{JitterBuffer, Pop, Push};
pub use playout::{FillReport, Playout};
pub use spread::ArrivalSpread;
