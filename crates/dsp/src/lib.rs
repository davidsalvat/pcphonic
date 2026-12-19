//! Audio processing: jitter buffer, arrival-spread estimator, drift-correcting playout and the
//! PC voice chain (`voice`: filters, meters, denoiser, leveler and dynamics so far; EQ and the
//! chain follow).
//! Planned: resampling (see docs/DESIGN.md §5).

pub mod jitter;
pub mod playout;
pub mod spread;
pub mod voice;

pub use jitter::{JitterBuffer, Pop, Push};
pub use playout::{FillReport, Playout};
pub use spread::ArrivalSpread;
