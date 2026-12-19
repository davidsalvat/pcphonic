//! Phase-2 QUIC datagrams (§4.4), little-endian.
//!
//! Every datagram is `module u8, kind u8, body`. There is no magic or version per datagram: the
//! ALPN and `Hello` fix the format for the whole connection. Decoding never allocates and never
//! panics on arbitrary input; the Mic payload is borrowed from the receive buffer.
//!
//! | module | kind | body |
//! |---|---|---|
//! | 0 Control | 0 ClockPing | `id u32, t0 u64` |
//! | 0 Control | 1 ClockPong | `id u32, t0 u64, t1 u64, t2 u64` |
//! | 1 Mic | 0 Frame | `seq u32, capture_time_us u64, send_time_us u64, codec u8, samples u16`, payload |
//! | 1 Mic | 1 MicEvent (minor ≥ 1) | `event_seq u16, capture_time_us u64, kind u8, value i16` |
//! | 5 Pose | 0 PoseSample (minor ≥ 2) | `seq u16, capture_time_us u64, quat_w i16, quat_x i16, quat_y i16, quat_z i16, motion u8, flags u8` |

use crate::ModuleId;
use crate::cursor::{Reader, Writer};
use crate::wire::MAX_FRAME_SAMPLES;

/// Mic codec: raw PCM, `samples × i16` little-endian.
pub const CODEC_PCM_I16LE: u8 = 0;
/// Mic frame header: `module, kind` (2) + 23 bytes of fields.
pub const MIC_HEADER_LEN: usize = 25;

const CONTROL: u8 = ModuleId::Control as u8;
const MIC: u8 = ModuleId::Mic as u8;
const POSE: u8 = ModuleId::Pose as u8;
const KIND_CLOCK_PING: u8 = 0;
const KIND_CLOCK_PONG: u8 = 1;
/// Mic datagram kind of a frame.
pub const KIND_MIC_FRAME: u8 = 0;
/// Mic datagram kind of a [`MicEvent`]. Only sent to a PC whose `Hello.minor` is at least
/// [`crate::version::MIC_EVENT_MIN_MINOR`]; an older PC counts it as unknown and drops it.
pub const KIND_MIC_EVENT: u8 = 1;
/// A MicEvent datagram: `module, kind` (2) + 13 bytes of fields. Longer ones decode too (the
/// extra bytes are ignored, so a later minor may append fields).
pub const MIC_EVENT_LEN: usize = 15;

/// [`MicEvent::kind`] values. A value is never reused. A kind this build does not know still
/// decodes; the consumer ignores it.
pub mod event_kind {
    /// Proximity sensor. Value 0 far, 1 near.
    pub const PROXIMITY: u8 = 0;
    /// How the phone is held. Value: a [`super::posture`] constant.
    pub const POSTURE: u8 = 1;
    /// The phone is being handled. Value 1 start, 0 end.
    pub const HANDLING: u8 = 2;
    /// The app's own vibration. Value 1 start, 0 end.
    pub const OWN_VIBRATION: u8 = 3;
}

/// Values of an [`event_kind::POSTURE`] event. A value is never reused.
pub mod posture {
    pub const HANDHELD: u8 = 0;
    pub const LYING_STILL: u8 = 1;
    pub const MOVING: u8 = 2;
}

/// A sensor event from the phone, for the PC's voice stage (Mic kind 1, minor ≥ 1). The phone
/// sends each event three times (the next two `MicEvent` datagrams repeat it with the same
/// `event_seq`) so it survives loss, and before the next Mic frame. Carries no personal data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MicEvent {
    /// Per-stream event counter (wraps); repeats of one event share it.
    pub event_seq: u16,
    /// Phone monotonic clock, microseconds, when the event happened.
    pub capture_time_us: u64,
    /// An [`event_kind`] value.
    pub kind: u8,
    /// Kind-specific value (see [`event_kind`]).
    pub value: i16,
}

/// Pose datagram kind of a [`PoseSample`]. Only sent when both sides said `Hello.minor` ≥
/// [`crate::version::POSE_MIN_MINOR`] and the PC asked for it (`PoseWanted { on: true }`).
pub const KIND_POSE_SAMPLE: u8 = 0;
/// A PoseSample datagram: `module, kind` (2) + 20 bytes of fields. Longer ones decode too (the
/// extra bytes are ignored, so a later minor may append fields).
pub const POSE_SAMPLE_LEN: usize = 22;

/// [`PoseSample::flags`] bits. A bit is never reused; unknown bits are ignored.
pub mod pose_flags {
    /// The proximity sensor says something is near (an ear, a pocket).
    pub const NEAR: u8 = 1;
    /// The phone has no gyroscope-based rotation: the quaternion comes from gravity alone and
    /// its yaw means nothing.
    pub const NO_YAW: u8 = 2;
}

/// The phone's orientation and motion (Pose module 5, kind 0, minor ≥ 2), about 30 a second
/// while the PC wants it. A lost sample is never retried: the next one replaces it. Carries no
/// personal data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PoseSample {
    /// Per-stream counter (wraps).
    pub seq: u16,
    /// Phone monotonic clock, microseconds, when the sensor reading was taken.
    pub capture_time_us: u64,
    /// Unit quaternion `w, x, y, z` (game rotation vector frame), each component × 16384.
    pub quat: [i16; 4],
    /// Linear-acceleration energy over the last ~100 ms, 0 (still) to 255.
    pub motion: u8,
    /// [`pose_flags`] bits.
    pub flags: u8,
}

/// Metadata of one Mic frame. The sample rate is fixed per session by `ModuleOpen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicHeader {
    pub seq: u32,
    /// Phone monotonic clock, microseconds, first sample at the microphone.
    pub capture_time_us: u64,
    /// Phone monotonic clock, microseconds, when the datagram was sent.
    pub send_time_us: u64,
    pub codec: u8,
    /// Number of samples in the payload.
    pub samples: u16,
}

/// A decoded datagram. Borrows from the receive buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datagram<'a> {
    ClockPing {
        id: u32,
        t0: u64,
    },
    ClockPong {
        id: u32,
        t0: u64,
        t1: u64,
        t2: u64,
    },
    /// For [`CODEC_PCM_I16LE`] the payload is exactly `samples × 2` bytes; for any other codec it
    /// is the rest of the datagram, left to the codec to check.
    MicFrame {
        header: MicHeader,
        payload: &'a [u8],
    },
    MicEvent(MicEvent),
    Pose(PoseSample),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DatagramError {
    #[error("datagram truncated")]
    Truncated,
    /// Unknown or unopened module/kind: the receiver counts it and drops it.
    #[error("unknown datagram module {module} kind {kind}")]
    Unknown { module: u8, kind: u8 },
    #[error("payload length does not match the sample count")]
    LengthMismatch,
    #[error("too many samples in one frame")]
    TooManySamples,
    #[error("output buffer too small")]
    BufferTooSmall,
}

/// Decodes one datagram. Trailing bytes after a clock datagram, a MicEvent or a PoseSample are
/// ignored; a PCM Mic frame must be exactly as long as its sample count says.
pub fn decode(buf: &[u8]) -> Result<Datagram<'_>, DatagramError> {
    use DatagramError::Truncated;
    let mut r = Reader::new(buf);
    let module = r.u8().ok_or(Truncated)?;
    let kind = r.u8().ok_or(Truncated)?;
    match (module, kind) {
        (CONTROL, KIND_CLOCK_PING) => Ok(Datagram::ClockPing {
            id: r.u32().ok_or(Truncated)?,
            t0: r.u64().ok_or(Truncated)?,
        }),
        (CONTROL, KIND_CLOCK_PONG) => Ok(Datagram::ClockPong {
            id: r.u32().ok_or(Truncated)?,
            t0: r.u64().ok_or(Truncated)?,
            t1: r.u64().ok_or(Truncated)?,
            t2: r.u64().ok_or(Truncated)?,
        }),
        (MIC, KIND_MIC_FRAME) => {
            let header = MicHeader {
                seq: r.u32().ok_or(Truncated)?,
                capture_time_us: r.u64().ok_or(Truncated)?,
                send_time_us: r.u64().ok_or(Truncated)?,
                codec: r.u8().ok_or(Truncated)?,
                samples: r.u16().ok_or(Truncated)?,
            };
            if usize::from(header.samples) > MAX_FRAME_SAMPLES {
                return Err(DatagramError::TooManySamples);
            }
            let payload = r.rest();
            if header.codec == CODEC_PCM_I16LE && payload.len() != usize::from(header.samples) * 2 {
                return Err(DatagramError::LengthMismatch);
            }
            Ok(Datagram::MicFrame { header, payload })
        }
        (MIC, KIND_MIC_EVENT) => Ok(Datagram::MicEvent(MicEvent {
            event_seq: r.u16().ok_or(Truncated)?,
            capture_time_us: r.u64().ok_or(Truncated)?,
            kind: r.u8().ok_or(Truncated)?,
            value: i16::from_le_bytes(r.array().ok_or(Truncated)?),
        })),
        (POSE, KIND_POSE_SAMPLE) => Ok(Datagram::Pose(PoseSample {
            seq: r.u16().ok_or(Truncated)?,
            capture_time_us: r.u64().ok_or(Truncated)?,
            quat: [
                i16::from_le_bytes(r.array().ok_or(Truncated)?),
                i16::from_le_bytes(r.array().ok_or(Truncated)?),
                i16::from_le_bytes(r.array().ok_or(Truncated)?),
                i16::from_le_bytes(r.array().ok_or(Truncated)?),
            ],
            motion: r.u8().ok_or(Truncated)?,
            flags: r.u8().ok_or(Truncated)?,
        })),
        (module, kind) => Err(DatagramError::Unknown { module, kind }),
    }
}

/// Encodes a PCM Mic frame straight from `i16` samples (no intermediate buffer) and returns the
/// number of bytes written. `h.samples` must equal `pcm.len()` and `h.codec` must be
/// [`CODEC_PCM_I16LE`] (another codec's payload cannot be PCM): otherwise `LengthMismatch`.
pub fn encode_mic(h: &MicHeader, pcm: &[i16], out: &mut [u8]) -> Result<usize, DatagramError> {
    if pcm.len() > MAX_FRAME_SAMPLES || usize::from(h.samples) > MAX_FRAME_SAMPLES {
        return Err(DatagramError::TooManySamples);
    }
    if pcm.len() != usize::from(h.samples) || h.codec != CODEC_PCM_I16LE {
        return Err(DatagramError::LengthMismatch);
    }
    let mut w = Writer::new(out);
    let written = (|| {
        w.put(&[MIC, KIND_MIC_FRAME])?;
        w.put(&h.seq.to_le_bytes())?;
        w.put(&h.capture_time_us.to_le_bytes())?;
        w.put(&h.send_time_us.to_le_bytes())?;
        w.put(&[h.codec])?;
        w.put(&h.samples.to_le_bytes())?;
        for s in pcm {
            w.put(&s.to_le_bytes())?;
        }
        Some(())
    })();
    written.ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

/// Encodes a [`MicEvent`] (phone → PC) and returns the number of bytes written
/// ([`MIC_EVENT_LEN`]).
pub fn encode_mic_event(e: &MicEvent, out: &mut [u8]) -> Result<usize, DatagramError> {
    let mut w = Writer::new(out);
    let written = (|| {
        w.put(&[MIC, KIND_MIC_EVENT])?;
        w.put(&e.event_seq.to_le_bytes())?;
        w.put(&e.capture_time_us.to_le_bytes())?;
        w.put(&[e.kind])?;
        w.put(&e.value.to_le_bytes())
    })();
    written.ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

/// Encodes a [`PoseSample`] (phone → PC) and returns the number of bytes written
/// ([`POSE_SAMPLE_LEN`]).
pub fn encode_pose(p: &PoseSample, out: &mut [u8]) -> Result<usize, DatagramError> {
    let mut w = Writer::new(out);
    let written = (|| {
        w.put(&[POSE, KIND_POSE_SAMPLE])?;
        w.put(&p.seq.to_le_bytes())?;
        w.put(&p.capture_time_us.to_le_bytes())?;
        for c in p.quat {
            w.put(&c.to_le_bytes())?;
        }
        w.put(&[p.motion, p.flags])
    })();
    written.ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

/// Encodes a ClockPing (PC → phone) and returns the number of bytes written.
pub fn encode_clock_ping(id: u32, t0: u64, out: &mut [u8]) -> Result<usize, DatagramError> {
    let mut w = Writer::new(out);
    let written = (|| {
        w.put(&[CONTROL, KIND_CLOCK_PING])?;
        w.put(&id.to_le_bytes())?;
        w.put(&t0.to_le_bytes())
    })();
    written.ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

/// Encodes a ClockPong (phone → PC) and returns the number of bytes written.
pub fn encode_clock_pong(
    id: u32,
    t0: u64,
    t1: u64,
    t2: u64,
    out: &mut [u8],
) -> Result<usize, DatagramError> {
    let mut w = Writer::new(out);
    let written = (|| {
        w.put(&[CONTROL, KIND_CLOCK_PONG])?;
        w.put(&id.to_le_bytes())?;
        w.put(&t0.to_le_bytes())?;
        w.put(&t1.to_le_bytes())?;
        w.put(&t2.to_le_bytes())
    })();
    written.ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{MAX_FRAME_SAMPLES, pcm_samples};
    use proptest::prelude::*;

    fn hdr(samples: u16) -> MicHeader {
        MicHeader {
            seq: 7,
            capture_time_us: 1_000_000,
            send_time_us: 1_000_250,
            codec: CODEC_PCM_I16LE,
            samples,
        }
    }

    fn mic(n: usize) -> Vec<u8> {
        let pcm: Vec<i16> = (0..n as i16).collect();
        let mut out = [0u8; 1200];
        let len = encode_mic(&hdr(n as u16), &pcm, &mut out).unwrap();
        out[..len].to_vec()
    }

    #[test]
    fn ten_ms_mic_frame_is_985_bytes() {
        assert_eq!(mic(480).len(), 985);
        assert_eq!(MIC_HEADER_LEN, 25);
    }

    #[test]
    fn ping_pong_round_trip() {
        let mut out = [0u8; 64];
        let n = encode_clock_ping(9, 123, &mut out).unwrap();
        assert_eq!(n, 14);
        assert_eq!(
            decode(&out[..n]),
            Ok(Datagram::ClockPing { id: 9, t0: 123 })
        );
        let n = encode_clock_pong(9, 123, 456, 789, &mut out).unwrap();
        assert_eq!(n, 30);
        assert_eq!(
            decode(&out[..n]),
            Ok(Datagram::ClockPong {
                id: 9,
                t0: 123,
                t1: 456,
                t2: 789
            })
        );
    }

    #[test]
    fn unknown_module_or_kind_is_error_not_panic() {
        assert_eq!(
            decode(&[3, 0, 1, 2, 3]),
            Err(DatagramError::Unknown { module: 3, kind: 0 })
        );
        assert_eq!(
            decode(&[1, 9]),
            Err(DatagramError::Unknown { module: 1, kind: 9 })
        );
        assert_eq!(
            decode(&[0, 2]),
            Err(DatagramError::Unknown { module: 0, kind: 2 })
        );
    }

    #[test]
    fn payload_shorter_or_longer_than_samples_is_length_mismatch() {
        let mut d = mic(4);
        d.push(0);
        assert_eq!(decode(&d), Err(DatagramError::LengthMismatch));
        let d = mic(4);
        assert_eq!(
            decode(&d[..d.len() - 1]),
            Err(DatagramError::LengthMismatch)
        );
        let mut out = [0u8; 1200];
        assert_eq!(
            encode_mic(&hdr(5), &[0i16; 4], &mut out),
            Err(DatagramError::LengthMismatch)
        );
    }

    #[test]
    fn too_many_samples() {
        let mut d = mic(4);
        // samples is the last field of the 25-byte header.
        d[23..25].copy_from_slice(&(MAX_FRAME_SAMPLES as u16 + 1).to_le_bytes());
        assert_eq!(decode(&d), Err(DatagramError::TooManySamples));
        let pcm = vec![0i16; MAX_FRAME_SAMPLES + 1];
        let mut out = [0u8; 2000];
        assert_eq!(
            encode_mic(&hdr(pcm.len() as u16), &pcm, &mut out),
            Err(DatagramError::TooManySamples)
        );
    }

    #[test]
    fn truncated_at_every_length() {
        let d = mic(16);
        for len in 0..MIC_HEADER_LEN {
            assert_eq!(
                decode(&d[..len]),
                Err(DatagramError::Truncated),
                "prefix {len}"
            );
        }
        for len in MIC_HEADER_LEN..d.len() {
            assert_eq!(
                decode(&d[..len]),
                Err(DatagramError::LengthMismatch),
                "prefix {len}"
            );
        }
        let mut out = [0u8; 64];
        for n in [
            encode_clock_ping(1, 2, &mut out).unwrap(),
            encode_clock_pong(1, 2, 3, 4, &mut out).unwrap(),
        ] {
            let d = out[..n].to_vec();
            for len in 0..n {
                // A zero-length prefix has no module byte either: still truncated.
                assert_eq!(
                    decode(&d[..len]),
                    Err(DatagramError::Truncated),
                    "prefix {len}"
                );
            }
        }
    }

    #[test]
    fn small_buffer_is_reported() {
        let mut out = [0u8; 13];
        assert_eq!(
            encode_clock_ping(1, 2, &mut out),
            Err(DatagramError::BufferTooSmall)
        );
        let mut out = [0u8; 30];
        assert_eq!(
            encode_mic(&hdr(4), &[0i16; 4], &mut out),
            Err(DatagramError::BufferTooSmall)
        );
    }

    fn ev(kind: u8, value: i16) -> MicEvent {
        MicEvent {
            event_seq: 5,
            capture_time_us: 1_000_000,
            kind,
            value,
        }
    }

    #[test]
    fn mic_event_is_15_bytes() {
        let mut out = [0u8; 64];
        let n = encode_mic_event(&ev(event_kind::PROXIMITY, 1), &mut out).unwrap();
        assert_eq!(n, MIC_EVENT_LEN);
        assert_eq!(MIC_EVENT_LEN, 15);
        assert_eq!(&out[..2], &[1, KIND_MIC_EVENT]);
        assert_eq!(KIND_MIC_EVENT, 1);
    }

    #[test]
    fn unknown_event_kind_decodes() {
        // A kind from a newer phone decodes; the consumer ignores it.
        let mut out = [0u8; 64];
        let e = ev(200, -3);
        let n = encode_mic_event(&e, &mut out).unwrap();
        assert_eq!(decode(&out[..n]), Ok(Datagram::MicEvent(e)));
    }

    #[test]
    fn truncated_mic_event_is_error() {
        let mut out = [0u8; 64];
        let n = encode_mic_event(&ev(event_kind::POSTURE, 2), &mut out).unwrap();
        for len in 0..n {
            assert_eq!(
                decode(&out[..len]),
                Err(DatagramError::Truncated),
                "prefix {len}"
            );
        }
    }

    #[test]
    fn mic_event_trailing_bytes_are_ignored() {
        // Like the clock datagrams: a later minor may append fields.
        let mut out = [0u8; 64];
        let e = ev(event_kind::HANDLING, 1);
        let n = encode_mic_event(&e, &mut out).unwrap();
        let mut long = out[..n].to_vec();
        long.extend_from_slice(&[0xAA; 40]);
        assert_eq!(decode(&long), Ok(Datagram::MicEvent(e)));
    }

    #[test]
    fn mic_event_small_buffer_is_reported() {
        let mut out = [0u8; MIC_EVENT_LEN - 1];
        assert_eq!(
            encode_mic_event(&ev(0, 0), &mut out),
            Err(DatagramError::BufferTooSmall)
        );
    }

    #[test]
    fn mic_kind_2_is_still_unknown() {
        assert_eq!(
            decode(&[1, 2, 0, 0]),
            Err(DatagramError::Unknown { module: 1, kind: 2 })
        );
    }

    fn pose() -> PoseSample {
        PoseSample {
            seq: 65_535,
            capture_time_us: 1_000_000,
            quat: [16_384, -1, 2, -16_384],
            motion: 200,
            flags: pose_flags::NEAR | pose_flags::NO_YAW,
        }
    }

    #[test]
    fn pose_sample_round_trip() {
        let mut out = [0u8; 64];
        let n = encode_pose(&pose(), &mut out).unwrap();
        assert_eq!(n, POSE_SAMPLE_LEN);
        assert_eq!(POSE_SAMPLE_LEN, 22);
        assert_eq!(&out[..2], &[5, KIND_POSE_SAMPLE]);
        assert_eq!(KIND_POSE_SAMPLE, 0);
        assert_eq!((pose_flags::NEAR, pose_flags::NO_YAW), (1, 2));
        assert_eq!(decode(&out[..n]), Ok(Datagram::Pose(pose())));
    }

    #[test]
    fn pose_sample_longer_decodes_and_ignores_tail() {
        let mut out = [0u8; 24];
        let n = encode_pose(&pose(), &mut out).unwrap();
        out[n..].copy_from_slice(&[0xAA, 0xBB]);
        assert_eq!(decode(&out), Ok(Datagram::Pose(pose())));
    }

    #[test]
    fn pose_sample_short_is_error_not_panic() {
        let mut out = [0u8; 64];
        let n = encode_pose(&pose(), &mut out).unwrap();
        assert_eq!(n, POSE_SAMPLE_LEN);
        for len in 0..POSE_SAMPLE_LEN {
            assert_eq!(
                decode(&out[..len]),
                Err(DatagramError::Truncated),
                "prefix {len}"
            );
        }
        let mut small = [0u8; POSE_SAMPLE_LEN - 1];
        assert_eq!(
            encode_pose(&pose(), &mut small),
            Err(DatagramError::BufferTooSmall)
        );
    }

    #[test]
    fn pose_kind_1_is_unknown() {
        assert_eq!(
            decode(&[5, 1, 0, 0]),
            Err(DatagramError::Unknown { module: 5, kind: 1 })
        );
    }

    proptest! {
        #[test]
        fn pose_round_trip(
            seq in any::<u16>(),
            capture in any::<u64>(),
            quat in any::<[i16; 4]>(),
            motion in any::<u8>(),
            flags in any::<u8>(),
        ) {
            let p = PoseSample { seq, capture_time_us: capture, quat, motion, flags };
            let mut out = [0u8; 64];
            let n = encode_pose(&p, &mut out).unwrap();
            prop_assert_eq!(n, POSE_SAMPLE_LEN);
            prop_assert_eq!(decode(&out[..n]), Ok(Datagram::Pose(p)));
        }

        #[test]
        fn mic_event_round_trip(
            event_seq in any::<u16>(),
            capture in any::<u64>(),
            kind in any::<u8>(),
            value in any::<i16>(),
        ) {
            let e = MicEvent { event_seq, capture_time_us: capture, kind, value };
            let mut out = [0u8; 64];
            let n = encode_mic_event(&e, &mut out).unwrap();
            prop_assert_eq!(n, MIC_EVENT_LEN);
            prop_assert_eq!(decode(&out[..n]), Ok(Datagram::MicEvent(e)));
        }

        #[test]
        fn mic_round_trip(
            seq in any::<u32>(),
            capture in any::<u64>(),
            send in any::<u64>(),
            pcm in proptest::collection::vec(any::<i16>(), 0..=MAX_FRAME_SAMPLES),
        ) {
            let h = MicHeader {
                seq,
                capture_time_us: capture,
                send_time_us: send,
                codec: CODEC_PCM_I16LE,
                samples: pcm.len() as u16,
            };
            let mut out = [0u8; 1200];
            let n = encode_mic(&h, &pcm, &mut out).unwrap();
            prop_assert_eq!(n, MIC_HEADER_LEN + pcm.len() * 2);
            match decode(&out[..n]).unwrap() {
                Datagram::MicFrame { header, payload } => {
                    prop_assert_eq!(header, h);
                    prop_assert_eq!(pcm_samples(payload).collect::<Vec<_>>(), pcm);
                }
                other => prop_assert!(false, "unexpected {other:?}"),
            }
        }

        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1600)) {
            let _ = decode(&bytes);
        }
    }
}
