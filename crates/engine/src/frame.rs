//! The unit that travels through the lock-free rings.

use pcphonic_proto::wire::MAX_FRAME_SAMPLES;

/// One audio frame plus its timestamps. `Copy` so rings move it without allocating.
///
/// A frame with `len == 0` is never audio: the receiver uses it in-band as a "new session" marker.
#[derive(Clone, Copy)]
pub struct Frame {
    pub seq: u32,
    /// Phone clock, microseconds, first sample at the microphone.
    pub capture_time_us: u64,
    /// Phone clock, microseconds, when the datagram was sent.
    pub send_time_us: u64,
    /// PC clock, microseconds, when the datagram arrived.
    pub arrival_time_us: u64,
    pub len: u16,
    /// Made by the voice stage to stand in for a lost frame (never received). The playout plays
    /// it like any frame; it counts as lost.
    pub concealed: bool,
    pub samples: [i16; MAX_FRAME_SAMPLES],
}

impl Frame {
    /// A frame with no samples and all times zero.
    pub const fn empty() -> Self {
        Self {
            seq: 0,
            capture_time_us: 0,
            send_time_us: 0,
            arrival_time_us: 0,
            len: 0,
            concealed: false,
            samples: [0; MAX_FRAME_SAMPLES],
        }
    }

    /// The valid samples.
    pub fn pcm(&self) -> &[i16] {
        &self.samples[..usize::from(self.len).min(MAX_FRAME_SAMPLES)]
    }
}

impl Default for Frame {
    fn default() -> Self {
        Self::empty()
    }
}

impl core::fmt::Debug for Frame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Frame")
            .field("seq", &self.seq)
            .field("capture_time_us", &self.capture_time_us)
            .field("send_time_us", &self.send_time_us)
            .field("arrival_time_us", &self.arrival_time_us)
            .field("len", &self.len)
            .field("concealed", &self.concealed)
            .finish_non_exhaustive()
    }
}
