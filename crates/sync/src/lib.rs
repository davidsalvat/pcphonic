//! Synchronization between the PC and the phone.
//!
//! - [`Hlc`]: hybrid logical clock to order settings changes ("most recent wins").
//! - [`ClockSync`]: estimates the offset between the phone's and the PC's clocks with NTP-style samples.
//! - [`DriftEstimator`]: measures clock drift in ppm with a sliding-window least-squares fit.

pub mod clock;
pub mod drift;
pub mod hlc;

pub use clock::{ClockSync, Sample};
pub use drift::DriftEstimator;
pub use hlc::{Hlc, Timestamp};
