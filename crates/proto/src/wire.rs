//! Phase-1 wire format: discovery, audio frames and clock sync, all little-endian.
//!
//! Every datagram starts with a 4-byte common header (magic, version, kind).
//! Decoding never allocates and never panics on arbitrary input; the audio PCM is borrowed.
//!
//! Phase 2 replaces this format with QUIC (see [`crate::control`] and [`crate::datagram`]). Version 1
//! and its kinds 0–5 are retired once the phase-1 dev path is removed (phase-2 task 8b) and stay
//! reserved forever: they are never reused. The phase-2 discovery probe keeps this common header
//! with version `2` and new kinds `6`/`7`, defined in [`crate::probe`].

use crate::ModuleId;

/// First two bytes of every datagram: `"PC"`.
pub const MAGIC: [u8; 2] = *b"PC";
/// Wire format version spoken by this build.
pub const WIRE_VERSION: u8 = 1;
/// UDP port used for discovery and audio.
pub const DEFAULT_PORT: u16 = 47800;
/// Longest device name carried by a hello, in bytes.
pub const MAX_DEVICE_NAME: usize = 32;
/// Largest number of samples in one audio frame (10 ms at 48 kHz; 20 ms frames come with Opus in phase 3).
pub const MAX_FRAME_SAMPLES: usize = 480;
/// Upper bound for any datagram of this format.
pub const MAX_DATAGRAM: usize = 1500;
/// Sample rate of the phase-1 audio path.
pub const SAMPLE_RATE: u32 = 48_000;

/// Worst-case encoded audio datagram: 31-byte header plus PCM.
const _: () = assert!(31 + MAX_FRAME_SAMPLES * 2 <= MAX_DATAGRAM);

const KIND_HELLO: u8 = 0;
const KIND_REPLY: u8 = 1;
const KIND_AUDIO: u8 = 2;
const KIND_PING: u8 = 3;
const KIND_PONG: u8 = 4;
const KIND_STOP: u8 = 5;

/// Why a datagram could not be decoded or encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("bad magic")]
    BadMagic,
    #[error("unsupported wire version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown packet kind or module {0}")]
    UnknownKind(u8),
    #[error("datagram truncated")]
    Truncated,
    #[error("device name too long")]
    NameTooLong,
    #[error("device name is not valid UTF-8")]
    NotUtf8,
    #[error("output buffer too small")]
    BufferTooSmall,
    #[error("too many samples in one frame")]
    TooManySamples,
    #[error("PCM length does not match the sample count")]
    LengthMismatch,
}

/// Metadata of one audio frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub seq: u32,
    /// Phone monotonic clock, microseconds, first sample at the microphone.
    pub capture_time_us: u64,
    /// Phone monotonic clock, microseconds, when the datagram was sent.
    pub send_time_us: u64,
    pub sample_rate: u32,
    /// Number of `i16` samples that follow.
    pub samples: u16,
}

/// A decoded datagram. Borrows from the receive buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet<'a> {
    Hello {
        session_id: u64,
        device_name: &'a str,
    },
    Reply {
        session_id: u64,
    },
    Audio {
        header: AudioHeader,
        pcm_le: &'a [u8],
    },
    Ping {
        id: u32,
        t0: u64,
    },
    Pong {
        id: u32,
        t0: u64,
        t1: u64,
        t2: u64,
    },
    Stop {
        session_id: u64,
    },
}

/// Sequential little-endian reader over a slice; every read is bounds-checked.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let end = self.pos.checked_add(n).ok_or(WireError::Truncated)?;
        let s = self.buf.get(self.pos..end).ok_or(WireError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.array()?))
    }
}

/// Sequential little-endian writer over a slice; every write is bounds-checked.
struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl Writer<'_> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let end = self
            .pos
            .checked_add(bytes.len())
            .ok_or(WireError::BufferTooSmall)?;
        self.buf
            .get_mut(self.pos..end)
            .ok_or(WireError::BufferTooSmall)?
            .copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    fn common(&mut self, kind: u8) -> Result<(), WireError> {
        self.put(&MAGIC)?;
        self.put(&[WIRE_VERSION, kind])
    }

    fn audio_header(&mut self, h: &AudioHeader) -> Result<(), WireError> {
        if usize::from(h.samples) > MAX_FRAME_SAMPLES {
            return Err(WireError::TooManySamples);
        }
        self.common(KIND_AUDIO)?;
        self.put(&[ModuleId::Mic as u8])?;
        self.put(&h.seq.to_le_bytes())?;
        self.put(&h.capture_time_us.to_le_bytes())?;
        self.put(&h.send_time_us.to_le_bytes())?;
        self.put(&h.sample_rate.to_le_bytes())?;
        self.put(&h.samples.to_le_bytes())
    }
}

/// Decodes one datagram. Extra trailing bytes after a valid body are ignored.
pub fn decode(buf: &[u8]) -> Result<Packet<'_>, WireError> {
    let mut r = Reader { buf, pos: 0 };
    let magic = r.array::<2>()?;
    if magic != MAGIC {
        return Err(WireError::BadMagic);
    }
    let version = r.u8()?;
    if version != WIRE_VERSION {
        return Err(WireError::UnsupportedVersion(version));
    }
    match r.u8()? {
        KIND_HELLO => {
            let session_id = r.u64()?;
            let len = usize::from(r.u8()?);
            if len > MAX_DEVICE_NAME {
                return Err(WireError::NameTooLong);
            }
            let name = core::str::from_utf8(r.take(len)?).map_err(|_| WireError::NotUtf8)?;
            Ok(Packet::Hello {
                session_id,
                device_name: name,
            })
        }
        KIND_REPLY => Ok(Packet::Reply {
            session_id: r.u64()?,
        }),
        KIND_AUDIO => {
            let module = r.u8()?;
            if module != ModuleId::Mic as u8 {
                return Err(WireError::UnknownKind(module));
            }
            let header = AudioHeader {
                seq: r.u32()?,
                capture_time_us: r.u64()?,
                send_time_us: r.u64()?,
                sample_rate: r.u32()?,
                samples: r.u16()?,
            };
            if usize::from(header.samples) > MAX_FRAME_SAMPLES {
                return Err(WireError::TooManySamples);
            }
            let pcm_le = r.take(usize::from(header.samples) * 2)?;
            Ok(Packet::Audio { header, pcm_le })
        }
        KIND_PING => Ok(Packet::Ping {
            id: r.u32()?,
            t0: r.u64()?,
        }),
        KIND_PONG => Ok(Packet::Pong {
            id: r.u32()?,
            t0: r.u64()?,
            t1: r.u64()?,
            t2: r.u64()?,
        }),
        KIND_STOP => Ok(Packet::Stop {
            session_id: r.u64()?,
        }),
        other => Err(WireError::UnknownKind(other)),
    }
}

/// Encodes a packet into `out` and returns the number of bytes written.
pub fn encode(packet: &Packet<'_>, out: &mut [u8]) -> Result<usize, WireError> {
    let mut w = Writer { buf: out, pos: 0 };
    match packet {
        Packet::Hello {
            session_id,
            device_name,
        } => {
            if device_name.len() > MAX_DEVICE_NAME {
                return Err(WireError::NameTooLong);
            }
            w.common(KIND_HELLO)?;
            w.put(&session_id.to_le_bytes())?;
            // Length is at most MAX_DEVICE_NAME (32), so it fits in a byte.
            w.put(&[device_name.len() as u8])?;
            w.put(device_name.as_bytes())?;
        }
        Packet::Reply { session_id } => {
            w.common(KIND_REPLY)?;
            w.put(&session_id.to_le_bytes())?;
        }
        Packet::Audio { header, pcm_le } => {
            if pcm_le.len() != usize::from(header.samples) * 2 {
                return Err(WireError::LengthMismatch);
            }
            w.audio_header(header)?;
            w.put(pcm_le)?;
        }
        Packet::Ping { id, t0 } => {
            w.common(KIND_PING)?;
            w.put(&id.to_le_bytes())?;
            w.put(&t0.to_le_bytes())?;
        }
        Packet::Pong { id, t0, t1, t2 } => {
            w.common(KIND_PONG)?;
            w.put(&id.to_le_bytes())?;
            w.put(&t0.to_le_bytes())?;
            w.put(&t1.to_le_bytes())?;
            w.put(&t2.to_le_bytes())?;
        }
        Packet::Stop { session_id } => {
            w.common(KIND_STOP)?;
            w.put(&session_id.to_le_bytes())?;
        }
    }
    Ok(w.pos)
}

/// Encodes an audio frame straight from `i16` samples (no intermediate byte buffer).
/// `header.samples` must equal `samples.len()`.
pub fn encode_audio(
    header: &AudioHeader,
    samples: &[i16],
    out: &mut [u8],
) -> Result<usize, WireError> {
    if samples.len() > MAX_FRAME_SAMPLES {
        return Err(WireError::TooManySamples);
    }
    if samples.len() != usize::from(header.samples) {
        return Err(WireError::LengthMismatch);
    }
    let mut w = Writer { buf: out, pos: 0 };
    w.audio_header(header)?;
    for s in samples {
        w.put(&s.to_le_bytes())?;
    }
    Ok(w.pos)
}

/// Iterates the little-endian `i16` samples of a PCM payload.
pub fn pcm_samples(pcm_le: &[u8]) -> impl Iterator<Item = i16> + '_ {
    pcm_le
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| i16::from_le_bytes(*c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn hdr(samples: u16) -> AudioHeader {
        AudioHeader {
            seq: 7,
            capture_time_us: 1_000_000,
            send_time_us: 1_000_250,
            sample_rate: SAMPLE_RATE,
            samples,
        }
    }

    fn valid_audio(n: usize) -> Vec<u8> {
        let samples: Vec<i16> = (0..n as i16).collect();
        let mut out = [0u8; MAX_DATAGRAM];
        let len = encode_audio(&hdr(n as u16), &samples, &mut out).unwrap();
        out[..len].to_vec()
    }

    #[test]
    fn round_trip_every_kind() {
        let pcm: Vec<u8> = [1i16, -2, 3].iter().flat_map(|s| s.to_le_bytes()).collect();
        let packets = [
            Packet::Hello {
                session_id: 42,
                device_name: "Xiaomi 14T Pro",
            },
            Packet::Reply { session_id: 42 },
            Packet::Audio {
                header: hdr(3),
                pcm_le: &pcm,
            },
            Packet::Ping { id: 9, t0: 123 },
            Packet::Pong {
                id: 9,
                t0: 123,
                t1: 456,
                t2: 789,
            },
            Packet::Stop { session_id: 42 },
        ];
        for p in packets {
            let mut out = [0u8; MAX_DATAGRAM];
            let n = encode(&p, &mut out).unwrap();
            assert_eq!(decode(&out[..n]).unwrap(), p);
        }
    }

    proptest! {
        #[test]
        fn audio_round_trip(
            seq in any::<u32>(),
            capture in any::<u64>(),
            send in any::<u64>(),
            samples in proptest::collection::vec(any::<i16>(), 0..=MAX_FRAME_SAMPLES),
        ) {
            let h = AudioHeader {
                seq,
                capture_time_us: capture,
                send_time_us: send,
                sample_rate: SAMPLE_RATE,
                samples: samples.len() as u16,
            };
            let mut out = [0u8; MAX_DATAGRAM];
            let n = encode_audio(&h, &samples, &mut out).unwrap();
            match decode(&out[..n]).unwrap() {
                Packet::Audio { header, pcm_le } => {
                    prop_assert_eq!(header, h);
                    prop_assert_eq!(pcm_samples(pcm_le).collect::<Vec<_>>(), samples);
                }
                other => prop_assert!(false, "unexpected {other:?}"),
            }
        }

        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1600)) {
            let _ = decode(&bytes);
        }
    }

    #[test]
    fn rejects_bad_magic() {
        let mut d = valid_audio(4);
        d[0] = b'X';
        assert_eq!(decode(&d), Err(WireError::BadMagic));
    }

    #[test]
    fn rejects_future_version() {
        let mut d = valid_audio(4);
        d[2] = 2;
        assert_eq!(decode(&d), Err(WireError::UnsupportedVersion(2)));
    }

    #[test]
    fn unknown_kind_is_error_not_panic() {
        let mut d = valid_audio(4);
        d[3] = 9;
        assert_eq!(decode(&d), Err(WireError::UnknownKind(9)));
    }

    #[test]
    fn audio_for_another_module_is_unknown_kind() {
        let mut d = valid_audio(4);
        d[4] = 2;
        assert_eq!(decode(&d), Err(WireError::UnknownKind(2)));
    }

    #[test]
    fn truncated_at_every_length_never_panics() {
        let d = valid_audio(16);
        for len in 0..d.len() {
            assert_eq!(decode(&d[..len]), Err(WireError::Truncated), "prefix {len}");
        }
        assert!(decode(&d).is_ok());
    }

    #[test]
    fn samples_field_larger_than_payload_is_truncated() {
        let mut d = valid_audio(4);
        // samples field is the last two bytes of the 31-byte audio header.
        d[29..31].copy_from_slice(&5u16.to_le_bytes());
        assert_eq!(decode(&d), Err(WireError::Truncated));
    }

    #[test]
    fn samples_field_over_limit_is_rejected() {
        let mut d = valid_audio(4);
        d[29..31].copy_from_slice(&(MAX_FRAME_SAMPLES as u16 + 1).to_le_bytes());
        assert_eq!(decode(&d), Err(WireError::TooManySamples));
    }

    #[test]
    fn non_utf8_name_is_rejected() {
        let mut out = [0u8; MAX_DATAGRAM];
        let n = encode(
            &Packet::Hello {
                session_id: 1,
                device_name: "abcd",
            },
            &mut out,
        )
        .unwrap();
        out[n - 1] = 0xFF;
        assert_eq!(decode(&out[..n]), Err(WireError::NotUtf8));
    }

    #[test]
    fn name_longer_than_32_bytes_is_rejected() {
        let name = "x".repeat(MAX_DEVICE_NAME + 1);
        let mut out = [0u8; MAX_DATAGRAM];
        assert_eq!(
            encode(
                &Packet::Hello {
                    session_id: 1,
                    device_name: &name
                },
                &mut out
            ),
            Err(WireError::NameTooLong)
        );
    }

    #[test]
    fn small_buffer_is_reported() {
        let mut out = [0u8; 3];
        assert_eq!(
            encode(&Packet::Reply { session_id: 1 }, &mut out),
            Err(WireError::BufferTooSmall)
        );
    }

    #[test]
    fn mismatched_pcm_length_is_rejected_on_encode() {
        let mut out = [0u8; MAX_DATAGRAM];
        assert_eq!(
            encode_audio(&hdr(5), &[0i16; 4], &mut out),
            Err(WireError::LengthMismatch)
        );
        let pcm = [0u8; 6];
        let p = Packet::Audio {
            header: hdr(4),
            pcm_le: &pcm,
        };
        assert_eq!(encode(&p, &mut out), Err(WireError::LengthMismatch));
    }

    #[test]
    fn too_many_samples_on_encode() {
        let samples = vec![0i16; MAX_FRAME_SAMPLES + 1];
        let mut out = [0u8; 2000];
        assert_eq!(
            encode_audio(&hdr(samples.len() as u16), &samples, &mut out),
            Err(WireError::TooManySamples)
        );
    }

    #[test]
    fn trailing_bytes_are_ignored() {
        let mut d = valid_audio(4);
        d.extend_from_slice(&[1, 2, 3]);
        assert!(decode(&d).is_ok());
    }

    #[test]
    fn ten_ms_frame_fits_one_datagram() {
        assert!(valid_audio(480).len() < 1200);
    }
}
