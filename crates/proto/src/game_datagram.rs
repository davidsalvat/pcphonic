//! Game streaming datagrams (spec §7.1, §7.2, §18.3), minor ≥ 4, little-endian.
//!
//! Same rules as [`crate::datagram`]: `module u8, kind u8, body`; decoding never allocates and
//! never panics; bytes after a fixed-size body are ignored (a later minor may append fields).
//! None of these is sent to a peer whose `Hello.minor` is below
//! [`GAME_MIN_MINOR`](crate::version::GAME_MIN_MINOR).
//!
//! | module | kind | body |
//! |---|---|---|
//! | 0 Control | 2 PathProbe | `nonce u64`, padding |
//! | 0 Control | 3 PathEcho | `nonce u64` |
//! | 0 Control | 4 PathBurst | `burst_id u32, index u16, count u16`, padding to ≥ 16 bytes |
//! | 0 Control | 5 PathBurstAck | `burst_id u32, received u16, bytes u32, span_us u32` |
//! | 3 Video | 0 VideoFragment | `stream_id u8, frame_id u32, frag_index u16, frag_count u16, fec_count u16, capture_time_us u64, flags u8`, payload (≥ 1 byte) |
//! | 3 Video | 1 VideoReport | see [`VideoReport`] (48 bytes) |
//! | 4 Gamepad | 0 GamepadState | `seq u32, time_us u64, controller u8, buttons u16, lx ly rx ry i16, lt u8, rt u8` |
//! | 4 Gamepad | 1 GamepadRumble | `seq u32, controller u8, large u8, small u8` |
//! | 5 Input | 0 KeyState | `seq u32, time_us u64, count u8` (≤ 16), `count × scan code u16` |
//! | 5 Input | 1 MouseState | `seq u32, time_us u64, buttons u8, rel_x_total i32, rel_y_total i32, wheel_total i32, abs_x u16, abs_y u16` |
//!
//! **Probes.** The prober keeps each nonce and its send time; the far end echoes the nonce at
//! once, so the round trip is measured on the prober's own clock. A burst's receiver reports what
//! it got with one `PathBurstAck`. Both travel inside the end-to-end encrypted connection of the
//! pair, so a device relaying a `ViaDevice` path can delay or drop them but never forge them. An
//! echo or ack is never larger than what it answers (no amplification).
//!
//! **Video.** The fragment layout (frame length in band, `frag_count` = data fragments, parity
//! after them, payload lengths) is WS3's and checked by `pcphonic_video::Fragment::validate`;
//! this format only requires a non-empty payload. With the 22-byte header a full 1 140-byte
//! fragment is a 1 162-byte datagram: quinn's limit at the 1 200-byte initial MTU, so it fits every
//! path (`pcphonic_transport::BASE_MAX_DATAGRAM`).
//!
//! **Input.** The phone repeats every state stream (keys, mouse, gamepad) every 100 ms while
//! anything is held or off-neutral; the absolute pointer starts at (32768, 32768); the wheel is in
//! Windows units (120 per notch). Scan codes stay raw `u16`: the PC drops invalid ones.

use std::fmt;

use crate::ModuleId;
use crate::cursor::{Reader, Writer};
use crate::datagram::DatagramError;
use crate::module::RESERVED_INPUT_MODULE;

/// Header bytes of a `VideoFragment` datagram, `module, kind` included.
pub const VIDEO_FRAGMENT_HEADER_LEN: usize = 22;
/// A `VideoReport` datagram.
pub const VIDEO_REPORT_LEN: usize = 50;
/// A `GamepadState` datagram.
pub const GAMEPAD_STATE_LEN: usize = 27;
/// A `GamepadRumble` datagram.
pub const GAMEPAD_RUMBLE_LEN: usize = 9;
/// A `MouseState` datagram.
pub const MOUSE_STATE_LEN: usize = 31;
/// A `KeyState` datagram with no key held.
pub const KEY_STATE_MIN_LEN: usize = 15;
/// Most keys in one `KeyState`.
pub const MAX_KEYS: usize = 16;
/// A `PathProbe` without padding, and every `PathEcho`.
pub const PATH_PROBE_LEN: usize = 10;
/// The shortest `PathBurst`: padded to the size of its ack, so the ack is never larger.
pub const PATH_BURST_LEN: usize = PATH_BURST_ACK_LEN;
/// A `PathBurstAck`.
pub const PATH_BURST_ACK_LEN: usize = 16;

const CONTROL: u8 = ModuleId::Control as u8;
const VIDEO: u8 = ModuleId::Video as u8;
const GAMEPAD: u8 = ModuleId::Gamepad as u8;
const INPUT: u8 = RESERVED_INPUT_MODULE;

/// Control kind of a [`GameDatagram::PathProbe`].
pub const KIND_PATH_PROBE: u8 = 2;
/// Control kind of a [`GameDatagram::PathEcho`].
pub const KIND_PATH_ECHO: u8 = 3;
/// Control kind of a [`GameDatagram::PathBurst`].
pub const KIND_PATH_BURST: u8 = 4;
/// Control kind of a [`GameDatagram::PathBurstAck`].
pub const KIND_PATH_BURST_ACK: u8 = 5;
/// Video kind of a [`GameDatagram::VideoFragment`].
pub const KIND_VIDEO_FRAGMENT: u8 = 0;
/// Video kind of a [`GameDatagram::VideoReport`].
pub const KIND_VIDEO_REPORT: u8 = 1;
/// Gamepad kind of a [`GameDatagram::GamepadState`].
pub const KIND_GAMEPAD_STATE: u8 = 0;
/// Gamepad kind of a [`GameDatagram::GamepadRumble`].
pub const KIND_GAMEPAD_RUMBLE: u8 = 1;
/// Input kind of a [`GameDatagram::KeyState`].
pub const KIND_KEY_STATE: u8 = 0;
/// Input kind of a [`GameDatagram::MouseState`].
pub const KIND_MOUSE_STATE: u8 = 1;

const REPORT_HAS_HIGHEST: u8 = 0b1;

/// One throughput-burst datagram (WS4 measures throughput with a short burst).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathBurst {
    pub burst_id: u32,
    /// `0..count`.
    pub index: u16,
    pub count: u16,
}

/// What the receiver of a burst got: sent once, after the last datagram or a timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathBurstAck {
    pub burst_id: u32,
    /// Datagrams of the burst received.
    pub received: u16,
    /// Bytes received (whole datagrams).
    pub bytes: u32,
    /// From the first to the last arrival, on the receiver's clock.
    pub span_us: u32,
}

/// Header of a video fragment (WS3 `FragmentHeader`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFragmentHeader {
    pub stream_id: u8,
    pub frame_id: u32,
    /// `0..k` for data, `k..k + m` for parity.
    pub frag_index: u16,
    /// Data fragment count `k`.
    pub frag_count: u16,
    /// Parity fragment count `m`.
    pub fec_count: u16,
    pub capture_time_us: u64,
    /// Bit 0 keyframe (recovery point), bit 1 end of frame.
    pub flags: u8,
}

/// What the sink saw in one window (WS3 `VideoReport`), every 50 ms.
///
/// Body: `stream_id u8, flags u8 (bit 0: highest present), report_seq u16, window_us u32,
/// highest_decoded_frame u32, frames_delivered u16, frames_lost u16, fragments_expected u32,
/// fragments_received u32, fragments_lost u32, fragments_recovered u32, arrival_jitter_us u32,
/// delay_min_us u32, delay_max_us u32, decode_time_max_us u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoReport {
    pub stream_id: u8,
    pub report_seq: u16,
    pub window_us: u32,
    pub highest_decoded_frame: Option<u32>,
    pub frames_delivered: u16,
    pub frames_lost: u16,
    pub fragments_expected: u32,
    pub fragments_received: u32,
    pub fragments_lost: u32,
    pub fragments_recovered: u32,
    pub arrival_jitter_us: u32,
    pub delay_min_us: u32,
    pub delay_max_us: u32,
    pub decode_time_max_us: u32,
}

/// A whole gamepad state (WS2 `GamepadState`), sent on every change and repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GamepadState {
    pub seq: u32,
    pub time_us: u64,
    /// Which controller (later co-op).
    pub controller: u8,
    /// XInput button bits.
    pub buttons: u16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
}

/// The game's current vibration (PC → device): a state, repeated every 100 ms while non-zero; the
/// device stops after 300 ms without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GamepadRumble {
    pub seq: u32,
    pub controller: u8,
    /// Low-frequency (large) motor, 0–255.
    pub large: u8,
    /// High-frequency (small) motor, 0–255.
    pub small: u8,
}

/// Every key held on the phone (WS2 `KeyState`): Windows set-1 scan codes, at most [`MAX_KEYS`].
/// `Debug` prints the key count only: the codes may spell what the user types.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyState {
    pub seq: u32,
    pub time_us: u64,
    len: u8,
    keys: [u16; MAX_KEYS],
}

impl KeyState {
    /// `TooManyKeys` for more than [`MAX_KEYS`] keys.
    pub fn new(seq: u32, time_us: u64, keys: &[u16]) -> Result<Self, DatagramError> {
        if keys.len() > MAX_KEYS {
            return Err(DatagramError::TooManyKeys);
        }
        let mut out = [0u16; MAX_KEYS];
        out[..keys.len()].copy_from_slice(keys);
        Ok(Self {
            seq,
            time_us,
            // At most 16.
            len: keys.len() as u8,
            keys: out,
        })
    }

    /// The held keys, in the phone's order (empty = all up).
    pub fn keys(&self) -> &[u16] {
        &self.keys[..usize::from(self.len)]
    }
}

impl fmt::Debug for KeyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyState")
            .field("seq", &self.seq)
            .field("time_us", &self.time_us)
            .field("held", &self.len)
            .finish()
    }
}

/// The phone's mouse (WS2 `MouseState`): running totals, so a lost datagram loses no motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseState {
    pub seq: u32,
    pub time_us: u64,
    pub buttons: u8,
    pub rel_x_total: i32,
    pub rel_y_total: i32,
    /// 120 per notch.
    pub wheel_total: i32,
    /// Window-normalized, 0–65535.
    pub abs_x: u16,
    pub abs_y: u16,
}

/// A decoded game streaming datagram. Borrows from the receive buffer. `Debug` prints a video
/// payload's length, never its bytes (they are the screen's content).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GameDatagram<'a> {
    PathProbe {
        nonce: u64,
    },
    PathEcho {
        nonce: u64,
    },
    PathBurst(PathBurst),
    PathBurstAck(PathBurstAck),
    /// The payload is the rest of the datagram, never empty.
    VideoFragment {
        header: VideoFragmentHeader,
        payload: &'a [u8],
    },
    VideoReport(VideoReport),
    GamepadState(GamepadState),
    GamepadRumble(GamepadRumble),
    KeyState(KeyState),
    MouseState(MouseState),
}

impl fmt::Debug for GameDatagram<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathProbe { nonce } => f.debug_struct("PathProbe").field("nonce", nonce).finish(),
            Self::PathEcho { nonce } => f.debug_struct("PathEcho").field("nonce", nonce).finish(),
            Self::PathBurst(b) => b.fmt(f),
            Self::PathBurstAck(a) => a.fmt(f),
            Self::VideoFragment { header, payload } => f
                .debug_struct("VideoFragment")
                .field("header", header)
                .field("payload_len", &payload.len())
                .finish(),
            Self::VideoReport(r) => r.fmt(f),
            Self::GamepadState(g) => g.fmt(f),
            Self::GamepadRumble(g) => g.fmt(f),
            Self::KeyState(k) => k.fmt(f),
            Self::MouseState(m) => m.fmt(f),
        }
    }
}

/// Decodes one game streaming datagram. Any other `module, kind` (the phase-2 kinds included,
/// which [`crate::datagram::decode`] handles) is [`DatagramError::Unknown`]: a receiver tries
/// `datagram::decode` first and this one on `Unknown`, so the older decoder and its callers stay
/// as they are.
pub fn decode(buf: &[u8]) -> Result<GameDatagram<'_>, DatagramError> {
    let mut r = Reader::new(buf);
    let module = r.u8().ok_or(DatagramError::Truncated)?;
    let kind = r.u8().ok_or(DatagramError::Truncated)?;
    decode_body(module, kind, &mut r).unwrap_or(Err(DatagramError::Unknown { module, kind }))
}

/// Decodes a game streaming datagram after its `module, kind`; `None` when the pair is not one.
fn decode_body<'a>(
    module: u8,
    kind: u8,
    r: &mut Reader<'a>,
) -> Option<Result<GameDatagram<'a>, DatagramError>> {
    let d = match (module, kind) {
        (CONTROL, KIND_PATH_PROBE) => r.u64().map(|nonce| GameDatagram::PathProbe { nonce }),
        (CONTROL, KIND_PATH_ECHO) => r.u64().map(|nonce| GameDatagram::PathEcho { nonce }),
        (CONTROL, KIND_PATH_BURST) => (|| {
            let b = PathBurst {
                burst_id: r.u32()?,
                index: r.u16()?,
                count: r.u16()?,
            };
            // A burst datagram shorter than its ack would let a peer get back more than it sends.
            r.take(PATH_BURST_LEN - 10)?;
            Some(GameDatagram::PathBurst(b))
        })(),
        (CONTROL, KIND_PATH_BURST_ACK) => (|| {
            Some(GameDatagram::PathBurstAck(PathBurstAck {
                burst_id: r.u32()?,
                received: r.u16()?,
                bytes: r.u32()?,
                span_us: r.u32()?,
            }))
        })(),
        (VIDEO, KIND_VIDEO_FRAGMENT) => {
            let header = (|| {
                Some(VideoFragmentHeader {
                    stream_id: r.u8()?,
                    frame_id: r.u32()?,
                    frag_index: r.u16()?,
                    frag_count: r.u16()?,
                    fec_count: r.u16()?,
                    capture_time_us: r.u64()?,
                    flags: r.u8()?,
                })
            })();
            let Some(header) = header else {
                return Some(Err(DatagramError::Truncated));
            };
            let payload = r.rest();
            if payload.is_empty() {
                return Some(Err(DatagramError::EmptyPayload));
            }
            Some(GameDatagram::VideoFragment { header, payload })
        }
        (VIDEO, KIND_VIDEO_REPORT) => (|| {
            let stream_id = r.u8()?;
            let flags = r.u8()?;
            let report_seq = r.u16()?;
            let window_us = r.u32()?;
            let highest = r.u32()?;
            Some(GameDatagram::VideoReport(VideoReport {
                stream_id,
                report_seq,
                window_us,
                highest_decoded_frame: (flags & REPORT_HAS_HIGHEST != 0).then_some(highest),
                frames_delivered: r.u16()?,
                frames_lost: r.u16()?,
                fragments_expected: r.u32()?,
                fragments_received: r.u32()?,
                fragments_lost: r.u32()?,
                fragments_recovered: r.u32()?,
                arrival_jitter_us: r.u32()?,
                delay_min_us: r.u32()?,
                delay_max_us: r.u32()?,
                decode_time_max_us: r.u32()?,
            }))
        })(),
        (GAMEPAD, KIND_GAMEPAD_STATE) => (|| {
            Some(GameDatagram::GamepadState(GamepadState {
                seq: r.u32()?,
                time_us: r.u64()?,
                controller: r.u8()?,
                buttons: r.u16()?,
                lx: i16::from_le_bytes(r.array()?),
                ly: i16::from_le_bytes(r.array()?),
                rx: i16::from_le_bytes(r.array()?),
                ry: i16::from_le_bytes(r.array()?),
                lt: r.u8()?,
                rt: r.u8()?,
            }))
        })(),
        (GAMEPAD, KIND_GAMEPAD_RUMBLE) => (|| {
            Some(GameDatagram::GamepadRumble(GamepadRumble {
                seq: r.u32()?,
                controller: r.u8()?,
                large: r.u8()?,
                small: r.u8()?,
            }))
        })(),
        (INPUT, KIND_KEY_STATE) => {
            let head = (|| Some((r.u32()?, r.u64()?, r.u8()?)))();
            let Some((seq, time_us, count)) = head else {
                return Some(Err(DatagramError::Truncated));
            };
            let count = usize::from(count);
            if count > MAX_KEYS {
                return Some(Err(DatagramError::TooManyKeys));
            }
            let mut keys = [0u16; MAX_KEYS];
            for k in keys.iter_mut().take(count) {
                let Some(code) = r.u16() else {
                    return Some(Err(DatagramError::Truncated));
                };
                *k = code;
            }
            Some(GameDatagram::KeyState(KeyState {
                seq,
                time_us,
                // At most 16.
                len: count as u8,
                keys,
            }))
        }
        (INPUT, KIND_MOUSE_STATE) => (|| {
            Some(GameDatagram::MouseState(MouseState {
                seq: r.u32()?,
                time_us: r.u64()?,
                buttons: r.u8()?,
                rel_x_total: i32::from_le_bytes(r.array()?),
                rel_y_total: i32::from_le_bytes(r.array()?),
                wheel_total: i32::from_le_bytes(r.array()?),
                abs_x: r.u16()?,
                abs_y: r.u16()?,
            }))
        })(),
        _ => return None,
    };
    Some(d.ok_or(DatagramError::Truncated))
}

/// Runs `write` on a [`Writer`] over `out`; `BufferTooSmall` if it ran out of room.
fn write(
    out: &mut [u8],
    write: impl FnOnce(&mut Writer<'_>) -> Option<()>,
) -> Result<usize, DatagramError> {
    let mut w = Writer::new(out);
    write(&mut w).ok_or(DatagramError::BufferTooSmall)?;
    Ok(w.len())
}

/// Zero bytes until `w` holds `total` bytes (nothing if it already does).
fn pad(w: &mut Writer<'_>, total: usize) -> Option<()> {
    while w.len() < total {
        w.put(&[0])?;
    }
    Some(())
}

/// Encodes a `PathProbe`, zero-padded to `pad_to` bytes (at least [`PATH_PROBE_LEN`]).
pub fn encode_path_probe(
    nonce: u64,
    pad_to: usize,
    out: &mut [u8],
) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[CONTROL, KIND_PATH_PROBE])?;
        w.put(&nonce.to_le_bytes())?;
        pad(w, pad_to)
    })
}

/// Encodes a `PathEcho` ([`PATH_PROBE_LEN`] bytes).
pub fn encode_path_echo(nonce: u64, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[CONTROL, KIND_PATH_ECHO])?;
        w.put(&nonce.to_le_bytes())
    })
}

/// Encodes one `PathBurst` datagram, zero-padded to `pad_to` bytes (at least [`PATH_BURST_LEN`]).
pub fn encode_path_burst(
    b: &PathBurst,
    pad_to: usize,
    out: &mut [u8],
) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[CONTROL, KIND_PATH_BURST])?;
        w.put(&b.burst_id.to_le_bytes())?;
        w.put(&b.index.to_le_bytes())?;
        w.put(&b.count.to_le_bytes())?;
        pad(w, pad_to.max(PATH_BURST_LEN))
    })
}

/// Encodes a `PathBurstAck` ([`PATH_BURST_ACK_LEN`] bytes).
pub fn encode_path_burst_ack(a: &PathBurstAck, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[CONTROL, KIND_PATH_BURST_ACK])?;
        w.put(&a.burst_id.to_le_bytes())?;
        w.put(&a.received.to_le_bytes())?;
        w.put(&a.bytes.to_le_bytes())?;
        w.put(&a.span_us.to_le_bytes())
    })
}

/// Encodes a `VideoFragment`; `EmptyPayload` for an empty `payload`.
pub fn encode_video_fragment(
    h: &VideoFragmentHeader,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, DatagramError> {
    if payload.is_empty() {
        return Err(DatagramError::EmptyPayload);
    }
    write(out, |w| {
        w.put(&[VIDEO, KIND_VIDEO_FRAGMENT, h.stream_id])?;
        w.put(&h.frame_id.to_le_bytes())?;
        w.put(&h.frag_index.to_le_bytes())?;
        w.put(&h.frag_count.to_le_bytes())?;
        w.put(&h.fec_count.to_le_bytes())?;
        w.put(&h.capture_time_us.to_le_bytes())?;
        w.put(&[h.flags])?;
        w.put(payload)
    })
}

/// Encodes a `VideoReport` ([`VIDEO_REPORT_LEN`] bytes).
pub fn encode_video_report(v: &VideoReport, out: &mut [u8]) -> Result<usize, DatagramError> {
    let flags = if v.highest_decoded_frame.is_some() {
        REPORT_HAS_HIGHEST
    } else {
        0
    };
    write(out, |w| {
        w.put(&[VIDEO, KIND_VIDEO_REPORT, v.stream_id, flags])?;
        w.put(&v.report_seq.to_le_bytes())?;
        w.put(&v.window_us.to_le_bytes())?;
        w.put(&v.highest_decoded_frame.unwrap_or(0).to_le_bytes())?;
        w.put(&v.frames_delivered.to_le_bytes())?;
        w.put(&v.frames_lost.to_le_bytes())?;
        for x in [
            v.fragments_expected,
            v.fragments_received,
            v.fragments_lost,
            v.fragments_recovered,
            v.arrival_jitter_us,
            v.delay_min_us,
            v.delay_max_us,
            v.decode_time_max_us,
        ] {
            w.put(&x.to_le_bytes())?;
        }
        Some(())
    })
}

/// Encodes a `GamepadState` ([`GAMEPAD_STATE_LEN`] bytes).
pub fn encode_gamepad_state(g: &GamepadState, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[GAMEPAD, KIND_GAMEPAD_STATE])?;
        w.put(&g.seq.to_le_bytes())?;
        w.put(&g.time_us.to_le_bytes())?;
        w.put(&[g.controller])?;
        w.put(&g.buttons.to_le_bytes())?;
        for axis in [g.lx, g.ly, g.rx, g.ry] {
            w.put(&axis.to_le_bytes())?;
        }
        w.put(&[g.lt, g.rt])
    })
}

/// Encodes a `GamepadRumble` ([`GAMEPAD_RUMBLE_LEN`] bytes).
pub fn encode_gamepad_rumble(g: &GamepadRumble, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[GAMEPAD, KIND_GAMEPAD_RUMBLE])?;
        w.put(&g.seq.to_le_bytes())?;
        w.put(&[g.controller, g.large, g.small])
    })
}

/// Encodes a `KeyState` ([`KEY_STATE_MIN_LEN`] + 2 bytes per key).
pub fn encode_key_state(k: &KeyState, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[INPUT, KIND_KEY_STATE])?;
        w.put(&k.seq.to_le_bytes())?;
        w.put(&k.time_us.to_le_bytes())?;
        w.put(&[k.len])?;
        for code in k.keys() {
            w.put(&code.to_le_bytes())?;
        }
        Some(())
    })
}

/// Encodes a `MouseState` ([`MOUSE_STATE_LEN`] bytes).
pub fn encode_mouse_state(m: &MouseState, out: &mut [u8]) -> Result<usize, DatagramError> {
    write(out, |w| {
        w.put(&[INPUT, KIND_MOUSE_STATE])?;
        w.put(&m.seq.to_le_bytes())?;
        w.put(&m.time_us.to_le_bytes())?;
        w.put(&[m.buttons])?;
        for x in [m.rel_x_total, m.rel_y_total, m.wheel_total] {
            w.put(&x.to_le_bytes())?;
        }
        w.put(&m.abs_x.to_le_bytes())?;
        w.put(&m.abs_y.to_le_bytes())
    })
}

#[cfg(test)]
mod tests;
