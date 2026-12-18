//! Synchronization between the PC and the phone.
//!
//! - [`Hlc`]: hybrid logical clock to order settings changes ("most recent wins").
//! - [`ClockSync`]: estimates the offset between the phone's and the PC's clocks with NTP-style samples.

pub mod clock;
pub mod hlc;

pub use clock::{ClockSync, Sample};
pub use hlc::{Hlc, Timestamp};
