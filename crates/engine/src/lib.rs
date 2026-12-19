//! Platform-free audio pipelines shared by the phone and PC apps.
//!
//! - [`sender`]: microphone callback -> whole frames -> ring -> datagrams.
//! - [`receiver`]: datagrams -> ring -> (voice stage -> ring) -> jitter buffer and playout ->
//!   speaker callback.
//! - [`voice`]: the voice stage, which runs the PC voice chain between the network and the playout.
//! - [`seq`]: the frame-order rule shared by the receiver and the voice stage.
//! - [`stats`]: lock-free latency histograms and counters.
//! - [`chirp`]: offline chirp generation and detection for acoustic measurements.

pub mod cable_split;
pub mod chirp;
pub mod frame;
pub mod receiver;
pub mod sender;
pub mod seq;
pub mod stats;
pub mod voice;

pub use frame::Frame;
pub use receiver::{
    AudioSide, NetEvent, NetSide, ReceiverConfig, ReceiverParts, receiver, receiver_with_voice,
};
pub use sender::{CaptureSide, SendSide, sender};
pub use seq::{SeqClass, classify};
pub use stats::{
    AUTO_LOG, AutoSwitch, Histogram, Percentiles, SharedOffset, SmallHistogram, Stats, VoiceStats,
    load_f32, store_f32,
};
pub use voice::{SensorState, VoiceItem, VoiceStage, VoiceWaker};
