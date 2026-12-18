//! Platform-free audio pipelines shared by the phone and PC apps.
//!
//! - [`sender`]: microphone callback -> whole frames -> ring -> datagrams.
//! - [`receiver`]: datagrams -> ring -> jitter buffer and playout -> speaker callback.
//! - [`stats`]: lock-free latency histograms and counters.
//! - [`chirp`]: offline chirp generation and detection for acoustic measurements.

pub mod chirp;
pub mod frame;
pub mod receiver;
pub mod sender;
pub mod stats;

pub use frame::Frame;
pub use receiver::{AudioSide, NetEvent, NetSide, ReceiverConfig, receiver};
pub use sender::{CaptureSide, SendSide, sender};
pub use stats::{Histogram, Percentiles, SharedOffset, Stats};
