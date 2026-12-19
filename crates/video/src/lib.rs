//! Video core for game streaming (spec §5, §7.1, §16): cuts one encoded access unit into
//! datagram-sized fragments plus Reed–Solomon parity, rebuilds it on the receiver from any `k`
//! of its `n` fragments, reports what the receiver saw, and adapts bitrate, FEC and resolution
//! on the sender with a delay-first controller.
//!
//! **Wire layout (for WS6 and `/review-protocol`).** The frame length travels in band: the
//! Reed–Solomon block of a frame is `[len u32 LE][access unit][zero padding]` cut into `k` shards
//! of [`MAX_FRAGMENT_PAYLOAD`] bytes. Every data fragment carries exactly that many bytes except
//! the last one, trimmed to its real bytes; parity fragments are always full. `frag_count` is the
//! data count `k`, `fec_count` the parity count `m`, and `frag_index` is `0..k` for data and
//! `k..k + m` for parity. [`fragment::FLAG_KEYFRAME`] marks a recovery point (an IDR, or the last
//! frame of an intra-refresh wave); [`fragment::FLAG_END_OF_FRAME`] is set on index `n − 1` and
//! the receiver never depends on it. The sender numbers access units consecutively (`frame_id + 1`
//! per encoded frame, also for one it could not send): the receiver counts every skipped id as
//! a lost frame.
//!
//! **Real time.** After `new()` (which allocates and warms up), the per-frame and per-fragment
//! calls never allocate, lock, log or do I/O (proven by `tests/alloc.rs`). **No clock reads:**
//! every time is a `u64` microsecond value on the shared clock (`crates/sync`), passed in.

pub mod fragment;
pub mod fragmenter;
pub mod keyframe;
pub mod rate;
pub mod reassembler;
pub mod seq;
pub mod stats;

pub use fragment::{
    AccessUnit, FLAG_END_OF_FRAME, FLAG_KEYFRAME, Fragment, FragmentHeader, FragmentInvalid,
};
pub use fragmenter::{FragmentBatch, FragmentError, Fragmenter, data_fragment_count};
pub use keyframe::{KEYFRAME_MIN_INTERVAL_US, KeyframeGate, KeyframeRequester};
pub use rate::{QualityStep, RateController, RateDecision};
pub use reassembler::{
    CompleteFrame, FRAME_TIMEOUT_US, FrameClose, PushOutcome, REASSEMBLY_SLOTS, RESYNC_FRAMES,
    Reassembler,
};
pub use seq::{frame_distance, frame_newer, seq16_newer};
pub use stats::{REPORT_INTERVAL_US, ReportBuilder, VideoReport};

/// Payload bytes of one full fragment. With the 22-byte `VideoFragment` header that is 1 162 bytes,
/// quinn's datagram limit at the 1 200-byte initial MTU, so every fragment fits every path from the
/// first packet (`pcphonic_transport::BASE_MAX_DATAGRAM`, pinned by its `tests/video_datagram.rs`).
/// Even, as Reed–Solomon shards must be.
pub const MAX_FRAGMENT_PAYLOAD: usize = 1140;
/// Bytes of the in-band access-unit length (`u32` little endian) at the head of a frame's block.
pub const AU_LEN_PREFIX: usize = 4;
/// Most data fragments in one frame.
pub const MAX_DATA_FRAGMENTS: usize = 512;
/// Most parity fragments in one frame: 20 % of [`MAX_DATA_FRAGMENTS`], rounded up.
pub const MAX_PARITY_FRAGMENTS: usize = 103;
/// Largest access unit that fits in [`MAX_DATA_FRAGMENTS`] fragments.
pub const MAX_ACCESS_UNIT: usize = MAX_DATA_FRAGMENTS * MAX_FRAGMENT_PAYLOAD - AU_LEN_PREFIX;
pub mod fec;
