//! Control stream format (§4.3): the one reliable, ordered QUIC stream of a connection.
//!
//! Frame: `len u16` (TLV body length, ≤ [`MAX_BODY`]) + `type u8` + body. Body = TLV fields
//! `tag u8, len u8, value`, little-endian.
//!
//! - Unknown `type` → [`Decoded::Unknown`] (the caller counts it and moves on).
//! - Unknown tag → skipped. A repeated tag → last wins, except `Addresses` tag 2, which
//!   accumulates (the first [`MAX_ADDRESSES`] are kept; an entry of unknown family is skipped).
//! - Missing required tag → [`ControlError::MissingField`]; the session closes with a protocol error.
//! - Strings are UTF-8 within their limits.
//!
//! Decoding never panics and allocates only the decoded message.
//!
//! | type | message | fields (tag: content) |
//! |---|---|---|
//! | 1 | `Hello` | 1: minor `u8`; 2: app version (≤ 32); 3: display name (≤ 64); 4: module bitmask `u32` |
//! | 2 | `PairRequest` | 1: token `[16]` |
//! | 3 | `PairResult` | 1: code `u8`; 2: PC name (≤ 64, optional) |
//! | 4 | `ModuleOpen` | 1: module `u8`; 2: sample rate `u32`; 3: samples per frame `u16`; 4: codec `u8` |
//! | 5 | `ModuleState` | 1: module `u8`; 2: state `u8`. PC → phone; phone → PC only as `{Mic, Closed}` = "I stop streaming the Mic" |
//! | 6 | `Bye` | 1: reason `u8` |
//! | 7 | `Addresses` | 1: port `u16`; 2 (repeated): address, tag `4` + 4 bytes or `6` + 16 bytes |
//! | 8 | `PoseWanted` (minor ≥ 2) | 1: on `u8` (0 off, anything else on). PC → phone |
//! | 9 | `PhoneShape` (minor ≥ 2) | 1: model (≤ 48); 2: screen width `u16`; 3: screen height `u16` (tenths of a mm, 0 = unknown). Phone → PC |

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::cursor::Reader;

/// Largest TLV body of one frame.
pub const MAX_BODY: usize = 4096;
/// Longest app version string, in bytes.
pub const MAX_APP_VERSION: usize = 32;
/// Longest display name (phone model or PC name), in bytes.
pub const MAX_NAME: usize = 64;
/// Most addresses kept from one `Addresses` message.
pub const MAX_ADDRESSES: usize = 8;
/// Longest phone model in a `PhoneShape`, in bytes.
pub const MAX_MODEL: usize = 48;

/// `len u16` + `type u8`.
const FRAME_HEADER: usize = 3;
const T_HELLO: u8 = 1;
const T_PAIR_REQUEST: u8 = 2;
const T_PAIR_RESULT: u8 = 3;
const T_MODULE_OPEN: u8 = 4;
const T_MODULE_STATE: u8 = 5;
const T_BYE: u8 = 6;
const T_ADDRESSES: u8 = 7;
const T_POSE_WANTED: u8 = 8;
const T_PHONE_SHAPE: u8 = 9;
const ADDR_V4: u8 = 4;
const ADDR_V6: u8 = 6;

/// First message of each side.
#[derive(Clone, PartialEq, Eq)]
pub struct Hello {
    /// Protocol minor ([`crate::version::PROTO_MINOR`]).
    pub minor: u8,
    /// App version, UTF-8, at most [`MAX_APP_VERSION`] bytes.
    pub app_version: String,
    /// Display name shown on the other device only, UTF-8, at most [`MAX_NAME`] bytes.
    pub name: String,
    /// Bit `n` set = the sender supports `ModuleId` `n`.
    pub modules: u32,
}

/// Phone → PC: start streaming a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleOpen {
    pub module: u8,
    pub sample_rate: u32,
    pub samples_per_frame: u16,
    /// [`crate::datagram::CODEC_PCM_I16LE`] in phase 2.
    pub codec: u8,
}

/// Outcome of a `PairRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairCode {
    Ok,
    Expired,
    WrongOrUsed,
    WindowClosed,
    /// A code from a newer version.
    Other(u8),
}

/// State of a module, PC → phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModState {
    Open,
    /// Another phone is using it (VB-CABLE is a single sink).
    Busy,
    Closed,
    Unsupported,
    Other(u8),
}

/// Why a side closes the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByeReason {
    UserStopped,
    PcStopping,
    /// The PC no longer trusts this phone.
    Forgotten,
    /// A newer connection from the same phone took over.
    Replaced,
    UpdateNeeded,
    Other(u8),
}

macro_rules! wire_enum {
    ($ty:ident { $($variant:ident = $value:literal),+ $(,)? }) => {
        impl $ty {
            pub fn from_wire(b: u8) -> Self {
                match b {
                    $($value => Self::$variant,)+
                    other => Self::Other(other),
                }
            }

            pub fn to_wire(self) -> u8 {
                match self {
                    $(Self::$variant => $value,)+
                    Self::Other(other) => other,
                }
            }
        }
    };
}

wire_enum!(PairCode { Ok = 0, Expired = 1, WrongOrUsed = 2, WindowClosed = 3 });
wire_enum!(ModState { Open = 0, Busy = 1, Closed = 2, Unsupported = 3 });
wire_enum!(ByeReason {
    UserStopped = 0,
    PcStopping = 1,
    Forgotten = 2,
    Replaced = 3,
    UpdateNeeded = 4,
});

/// A control message.
#[derive(Clone, PartialEq, Eq)]
pub enum ControlMsg {
    Hello(Hello),
    PairRequest {
        token: [u8; 16],
    },
    PairResult {
        code: PairCode,
        pc_name: Option<String>,
    },
    ModuleOpen(ModuleOpen),
    ModuleState {
        module: u8,
        state: ModState,
    },
    Bye(ByeReason),
    /// The PC's current addresses (any family; the receiver filters).
    Addresses {
        port: u16,
        addrs: Vec<IpAddr>,
    },
    /// PC → phone (minor ≥ 2): stream [`crate::datagram::PoseSample`]s (`on`) or stop. The phone
    /// keeps the last value for the life of the connection; a new connection starts at `false`.
    PoseWanted {
        on: bool,
    },
    /// Phone → PC (minor ≥ 2), once after `Hello`: what the phone looks like, so the PC can draw
    /// it at its real size.
    PhoneShape {
        /// `Build.MANUFACTURER + " " + Build.MODEL`, UTF-8, at most [`MAX_MODEL`] bytes. Never
        /// logged.
        model: String,
        /// Physical screen width, tenths of a millimetre (0 = unknown).
        screen_w: u16,
        /// Physical screen height, tenths of a millimetre (0 = unknown).
        screen_h: u16,
    },
}

/// Placeholder printed instead of secrets and personal data (token, names, addresses).
const REDACTED: &str = "<redacted>";

/// `Debug` never prints the display name: names must not reach logs (§4.3).
impl fmt::Debug for Hello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hello")
            .field("minor", &self.minor)
            .field("app_version", &self.app_version)
            .field("name", &REDACTED)
            .field("modules", &self.modules)
            .finish()
    }
}

/// `Debug` never prints the token, names or addresses, so a logged message or a panic leaks none.
impl fmt::Debug for ControlMsg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello(h) => f.debug_tuple("Hello").field(h).finish(),
            Self::PairRequest { .. } => f
                .debug_struct("PairRequest")
                .field("token", &REDACTED)
                .finish(),
            Self::PairResult { code, pc_name } => f
                .debug_struct("PairResult")
                .field("code", code)
                .field("pc_name", &pc_name.as_ref().map(|_| REDACTED))
                .finish(),
            Self::ModuleOpen(m) => f.debug_tuple("ModuleOpen").field(m).finish(),
            Self::ModuleState { module, state } => f
                .debug_struct("ModuleState")
                .field("module", module)
                .field("state", state)
                .finish(),
            Self::Bye(reason) => f.debug_tuple("Bye").field(reason).finish(),
            Self::Addresses { addrs, .. } => f
                .debug_struct("Addresses")
                .field("count", &addrs.len())
                .finish_non_exhaustive(),
            Self::PoseWanted { on } => f.debug_struct("PoseWanted").field("on", on).finish(),
            Self::PhoneShape {
                screen_w, screen_h, ..
            } => f
                .debug_struct("PhoneShape")
                .field("model", &REDACTED)
                .field("screen_w", screen_w)
                .field("screen_h", screen_h)
                .finish(),
        }
    }
}

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    Msg(ControlMsg),
    /// A message type from a newer minor: ignore it (and count it).
    Unknown {
        msg_type: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("control frame longer than {MAX_BODY} bytes")]
    TooLong,
    #[error("message {msg_type} lacks required field {tag}")]
    MissingField { msg_type: u8, tag: u8 },
    #[error("message {msg_type} has a malformed field {tag}")]
    BadField { msg_type: u8, tag: u8 },
    #[error("string too long")]
    StringTooLong,
}

/// Appends one frame for `msg` to `out`. On error `out` is left as it was.
pub fn encode_frame(msg: &ControlMsg, out: &mut Vec<u8>) -> Result<(), ControlError> {
    let start = out.len();
    let result = encode_into(msg, out, start);
    if result.is_err() {
        out.truncate(start);
    }
    result
}

fn encode_into(msg: &ControlMsg, out: &mut Vec<u8>, start: usize) -> Result<(), ControlError> {
    out.extend_from_slice(&[0, 0, msg_type(msg)]);
    match msg {
        ControlMsg::Hello(h) => {
            tlv(out, 1, &[h.minor]);
            tlv(out, 2, checked_str(&h.app_version, MAX_APP_VERSION)?);
            tlv(out, 3, checked_str(&h.name, MAX_NAME)?);
            tlv(out, 4, &h.modules.to_le_bytes());
        }
        ControlMsg::PairRequest { token } => tlv(out, 1, token),
        ControlMsg::PairResult { code, pc_name } => {
            tlv(out, 1, &[code.to_wire()]);
            if let Some(name) = pc_name {
                tlv(out, 2, checked_str(name, MAX_NAME)?);
            }
        }
        ControlMsg::ModuleOpen(m) => {
            tlv(out, 1, &[m.module]);
            tlv(out, 2, &m.sample_rate.to_le_bytes());
            tlv(out, 3, &m.samples_per_frame.to_le_bytes());
            tlv(out, 4, &[m.codec]);
        }
        ControlMsg::ModuleState { module, state } => {
            tlv(out, 1, &[*module]);
            tlv(out, 2, &[state.to_wire()]);
        }
        ControlMsg::Bye(reason) => tlv(out, 1, &[reason.to_wire()]),
        ControlMsg::Addresses { port, addrs } => {
            if addrs.len() > MAX_ADDRESSES {
                return Err(ControlError::BadField {
                    msg_type: T_ADDRESSES,
                    tag: 2,
                });
            }
            tlv(out, 1, &port.to_le_bytes());
            for addr in addrs {
                let mut value = [0u8; 17];
                let len = match addr {
                    IpAddr::V4(v4) => {
                        value[0] = ADDR_V4;
                        value[1..5].copy_from_slice(&v4.octets());
                        5
                    }
                    IpAddr::V6(v6) => {
                        value[0] = ADDR_V6;
                        value[1..].copy_from_slice(&v6.octets());
                        17
                    }
                };
                tlv(out, 2, &value[..len]);
            }
        }
        ControlMsg::PoseWanted { on } => tlv(out, 1, &[u8::from(*on)]),
        ControlMsg::PhoneShape {
            model,
            screen_w,
            screen_h,
        } => {
            tlv(out, 1, checked_str(model, MAX_MODEL)?);
            tlv(out, 2, &screen_w.to_le_bytes());
            tlv(out, 3, &screen_h.to_le_bytes());
        }
    }
    let body = out.len() - start - FRAME_HEADER;
    let len = u16::try_from(body)
        .ok()
        .filter(|_| body <= MAX_BODY)
        .ok_or(ControlError::TooLong)?;
    out[start..start + 2].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

fn msg_type(msg: &ControlMsg) -> u8 {
    match msg {
        ControlMsg::Hello(_) => T_HELLO,
        ControlMsg::PairRequest { .. } => T_PAIR_REQUEST,
        ControlMsg::PairResult { .. } => T_PAIR_RESULT,
        ControlMsg::ModuleOpen(_) => T_MODULE_OPEN,
        ControlMsg::ModuleState { .. } => T_MODULE_STATE,
        ControlMsg::Bye(_) => T_BYE,
        ControlMsg::Addresses { .. } => T_ADDRESSES,
        ControlMsg::PoseWanted { .. } => T_POSE_WANTED,
        ControlMsg::PhoneShape { .. } => T_PHONE_SHAPE,
    }
}

/// Appends one TLV field. Every value written by this module is at most 64 bytes.
fn tlv(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    out.push(value.len() as u8);
    out.extend_from_slice(value);
}

fn checked_str(s: &str, max: usize) -> Result<&[u8], ControlError> {
    if s.len() > max {
        return Err(ControlError::StringTooLong);
    }
    Ok(s.as_bytes())
}

/// Decodes the frame at the start of `buf`. `Ok(None)` = more bytes are needed; otherwise the
/// decoded frame and the number of bytes it used. A length over [`MAX_BODY`] is rejected from the
/// 2-byte header alone.
pub fn decode_frame(buf: &[u8]) -> Result<Option<(Decoded, usize)>, ControlError> {
    let Some(len) = buf.get(..2) else {
        return Ok(None);
    };
    let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
    if len > MAX_BODY {
        return Err(ControlError::TooLong);
    }
    let total = FRAME_HEADER + len;
    let Some(frame) = buf.get(..total) else {
        return Ok(None);
    };
    let (msg_type, body) = (frame[2], &frame[FRAME_HEADER..]);
    Ok(Some((decode_body(msg_type, body)?, total)))
}

/// TLV fields of one body, in order.
struct Fields<'a> {
    r: Reader<'a>,
    msg_type: u8,
}

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u8, &'a [u8]), ControlError>;

    fn next(&mut self) -> Option<Self::Item> {
        let tag = self.r.u8()?;
        let value = self
            .r
            .u8()
            .and_then(|len| self.r.take(usize::from(len)))
            .ok_or(ControlError::BadField {
                msg_type: self.msg_type,
                tag,
            });
        Some(value.map(|v| (tag, v)))
    }
}

/// Field-level decoding helpers for one message type.
#[derive(Clone, Copy)]
struct Field {
    msg_type: u8,
}

impl Field {
    fn bad(self, tag: u8) -> ControlError {
        ControlError::BadField {
            msg_type: self.msg_type,
            tag,
        }
    }

    fn fixed<const N: usize>(self, tag: u8, v: &[u8]) -> Result<[u8; N], ControlError> {
        v.try_into().map_err(|_| self.bad(tag))
    }

    fn u8(self, tag: u8, v: &[u8]) -> Result<u8, ControlError> {
        Ok(self.fixed::<1>(tag, v)?[0])
    }

    fn str(self, tag: u8, v: &[u8], max: usize) -> Result<&str, ControlError> {
        if v.len() > max {
            return Err(ControlError::StringTooLong);
        }
        core::str::from_utf8(v).map_err(|_| self.bad(tag))
    }

    /// `Ok(None)` for an unknown address family (or an empty entry): the TLV length already bounds
    /// it, so it is skipped and a newer family never breaks an older reader. A known family with the
    /// wrong length is malformed.
    fn addr(self, tag: u8, v: &[u8]) -> Result<Option<IpAddr>, ControlError> {
        match v {
            [ADDR_V4, rest @ ..] => Ok(Some(IpAddr::V4(Ipv4Addr::from(
                self.fixed::<4>(tag, rest)?,
            )))),
            [ADDR_V6, rest @ ..] => Ok(Some(IpAddr::V6(Ipv6Addr::from(
                self.fixed::<16>(tag, rest)?,
            )))),
            _ => Ok(None),
        }
    }

    fn required<T>(self, tag: u8, v: Option<T>) -> Result<T, ControlError> {
        v.ok_or(ControlError::MissingField {
            msg_type: self.msg_type,
            tag,
        })
    }
}

fn decode_body(msg_type: u8, body: &[u8]) -> Result<Decoded, ControlError> {
    let f = Field { msg_type };
    let fields = Fields {
        r: Reader::new(body),
        msg_type,
    };
    let msg = match msg_type {
        T_HELLO => {
            let (mut minor, mut app_version, mut name, mut modules) = (None, None, None, None);
            for field in fields {
                match field? {
                    (1, v) => minor = Some(f.u8(1, v)?),
                    (2, v) => app_version = Some(f.str(2, v, MAX_APP_VERSION)?),
                    (3, v) => name = Some(f.str(3, v, MAX_NAME)?),
                    (4, v) => modules = Some(u32::from_le_bytes(f.fixed(4, v)?)),
                    _ => {}
                }
            }
            ControlMsg::Hello(Hello {
                minor: f.required(1, minor)?,
                app_version: f.required(2, app_version)?.to_owned(),
                name: f.required(3, name)?.to_owned(),
                modules: f.required(4, modules)?,
            })
        }
        T_PAIR_REQUEST => {
            let mut token = None;
            for field in fields {
                if let (1, v) = field? {
                    token = Some(f.fixed(1, v)?);
                }
            }
            ControlMsg::PairRequest {
                token: f.required(1, token)?,
            }
        }
        T_PAIR_RESULT => {
            let (mut code, mut pc_name) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => code = Some(PairCode::from_wire(f.u8(1, v)?)),
                    (2, v) => pc_name = Some(f.str(2, v, MAX_NAME)?),
                    _ => {}
                }
            }
            ControlMsg::PairResult {
                code: f.required(1, code)?,
                pc_name: pc_name.map(str::to_owned),
            }
        }
        T_MODULE_OPEN => {
            let (mut module, mut rate, mut spf, mut codec) = (None, None, None, None);
            for field in fields {
                match field? {
                    (1, v) => module = Some(f.u8(1, v)?),
                    (2, v) => rate = Some(u32::from_le_bytes(f.fixed(2, v)?)),
                    (3, v) => spf = Some(u16::from_le_bytes(f.fixed(3, v)?)),
                    (4, v) => codec = Some(f.u8(4, v)?),
                    _ => {}
                }
            }
            ControlMsg::ModuleOpen(ModuleOpen {
                module: f.required(1, module)?,
                sample_rate: f.required(2, rate)?,
                samples_per_frame: f.required(3, spf)?,
                codec: f.required(4, codec)?,
            })
        }
        T_MODULE_STATE => {
            let (mut module, mut state) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => module = Some(f.u8(1, v)?),
                    (2, v) => state = Some(ModState::from_wire(f.u8(2, v)?)),
                    _ => {}
                }
            }
            ControlMsg::ModuleState {
                module: f.required(1, module)?,
                state: f.required(2, state)?,
            }
        }
        T_BYE => {
            let mut reason = None;
            for field in fields {
                if let (1, v) = field? {
                    reason = Some(ByeReason::from_wire(f.u8(1, v)?));
                }
            }
            ControlMsg::Bye(f.required(1, reason)?)
        }
        T_ADDRESSES => {
            let (mut port, mut addrs) = (None, Vec::new());
            for field in fields {
                match field? {
                    (1, v) => port = Some(u16::from_le_bytes(f.fixed(1, v)?)),
                    (2, v) => {
                        if let Some(addr) = f.addr(2, v)?
                            && addrs.len() < MAX_ADDRESSES
                        {
                            addrs.push(addr);
                        }
                    }
                    _ => {}
                }
            }
            ControlMsg::Addresses {
                port: f.required(1, port)?,
                addrs,
            }
        }
        T_POSE_WANTED => {
            let mut on = None;
            for field in fields {
                if let (1, v) = field? {
                    on = Some(f.u8(1, v)? != 0);
                }
            }
            ControlMsg::PoseWanted {
                on: f.required(1, on)?,
            }
        }
        T_PHONE_SHAPE => {
            let (mut model, mut w, mut h) = (None, None, None);
            for field in fields {
                match field? {
                    (1, v) => model = Some(f.str(1, v, MAX_MODEL)?),
                    (2, v) => w = Some(u16::from_le_bytes(f.fixed(2, v)?)),
                    (3, v) => h = Some(u16::from_le_bytes(f.fixed(3, v)?)),
                    _ => {}
                }
            }
            ControlMsg::PhoneShape {
                model: f.required(1, model)?.to_owned(),
                screen_w: f.required(2, w)?,
                screen_h: f.required(3, h)?,
            }
        }
        other => return Ok(Decoded::Unknown { msg_type: other }),
    };
    Ok(Decoded::Msg(msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn frame(msg: &ControlMsg) -> Vec<u8> {
        let mut out = Vec::new();
        encode_frame(msg, &mut out).unwrap();
        out
    }

    /// A raw frame from a type and a TLV body.
    fn raw(msg_type: u8, body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u16).to_le_bytes().to_vec();
        out.push(msg_type);
        out.extend_from_slice(body);
        out
    }

    fn decoded(buf: &[u8]) -> Result<Decoded, ControlError> {
        let (d, used) = decode_frame(buf)?.expect("complete frame");
        assert_eq!(used, buf.len());
        Ok(d)
    }

    fn hello() -> ControlMsg {
        ControlMsg::Hello(Hello {
            minor: 0,
            app_version: "0.2.0".into(),
            name: "Xiaomi 2407FPN8EG".into(),
            modules: 0b11,
        })
    }

    /// ASCII strings up to the byte limit, or any Unicode short enough to always fit (4 bytes per char).
    fn short_string(max: usize) -> impl Strategy<Value = String> {
        proptest::string::string_regex(&format!("[ -~]{{0,{max}}}|.{{0,{}}}", max / 4)).unwrap()
    }

    fn ip() -> impl Strategy<Value = IpAddr> {
        prop_oneof![
            any::<[u8; 4]>().prop_map(|b| IpAddr::V4(Ipv4Addr::from(b))),
            any::<[u8; 16]>().prop_map(|b| IpAddr::V6(Ipv6Addr::from(b))),
        ]
    }

    fn any_msg() -> impl Strategy<Value = ControlMsg> {
        prop_oneof![
            (
                any::<u8>(),
                short_string(MAX_APP_VERSION),
                short_string(MAX_NAME),
                any::<u32>()
            )
                .prop_map(|(minor, app_version, name, modules)| ControlMsg::Hello(
                    Hello {
                        minor,
                        app_version,
                        name,
                        modules
                    }
                )),
            any::<[u8; 16]>().prop_map(|token| ControlMsg::PairRequest { token }),
            (any::<u8>(), proptest::option::of(short_string(MAX_NAME))).prop_map(
                |(code, pc_name)| ControlMsg::PairResult {
                    code: PairCode::from_wire(code),
                    pc_name
                }
            ),
            (any::<u8>(), any::<u32>(), any::<u16>(), any::<u8>()).prop_map(
                |(module, sample_rate, samples_per_frame, codec)| ControlMsg::ModuleOpen(
                    ModuleOpen {
                        module,
                        sample_rate,
                        samples_per_frame,
                        codec
                    }
                )
            ),
            (any::<u8>(), any::<u8>()).prop_map(|(module, s)| ControlMsg::ModuleState {
                module,
                state: ModState::from_wire(s)
            }),
            any::<u8>().prop_map(|r| ControlMsg::Bye(ByeReason::from_wire(r))),
            (
                any::<u16>(),
                proptest::collection::vec(ip(), 0..=MAX_ADDRESSES)
            )
                .prop_map(|(port, addrs)| ControlMsg::Addresses { port, addrs }),
            any::<bool>().prop_map(|on| ControlMsg::PoseWanted { on }),
            (short_string(MAX_MODEL), any::<u16>(), any::<u16>()).prop_map(
                |(model, screen_w, screen_h)| ControlMsg::PhoneShape {
                    model,
                    screen_w,
                    screen_h
                }
            ),
        ]
    }

    proptest! {
        #[test]
        fn every_message_round_trips(msg in any_msg()) {
            let f = frame(&msg);
            prop_assert_eq!(decoded(&f), Ok(Decoded::Msg(msg)));
        }

        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..5000)) {
            let mut rest = &bytes[..];
            while let Ok(Some((_, used))) = decode_frame(rest) {
                rest = &rest[used..];
            }
        }
    }

    #[test]
    fn decode_frame_waits_for_more_bytes() {
        let f = frame(&hello());
        for len in 0..f.len() {
            assert_eq!(decode_frame(&f[..len]), Ok(None), "prefix {len}");
        }
    }

    #[test]
    fn two_frames_back_to_back() {
        let mut buf = frame(&hello());
        let first = buf.len();
        buf.extend(frame(&ControlMsg::Bye(ByeReason::Replaced)));
        let (a, used) = decode_frame(&buf).unwrap().unwrap();
        assert_eq!((a, used), (Decoded::Msg(hello()), first));
        let (b, used) = decode_frame(&buf[first..]).unwrap().unwrap();
        assert_eq!(b, Decoded::Msg(ControlMsg::Bye(ByeReason::Replaced)));
        assert_eq!(first + used, buf.len());
    }

    #[test]
    fn unknown_type_is_reported_not_error() {
        assert_eq!(
            decoded(&raw(99, &[1, 2, 3, 4])),
            Ok(Decoded::Unknown { msg_type: 99 })
        );
    }

    #[test]
    fn unknown_tag_skipped() {
        let body = [9, 2, 0xaa, 0xbb, 1, 1, 3];
        assert_eq!(
            decoded(&raw(6, &body)),
            Ok(Decoded::Msg(ControlMsg::Bye(ByeReason::Replaced)))
        );
    }

    #[test]
    fn repeated_tag_last_wins() {
        let body = [1, 1, 0, 1, 1, 2];
        assert_eq!(
            decoded(&raw(6, &body)),
            Ok(Decoded::Msg(ControlMsg::Bye(ByeReason::Forgotten)))
        );
    }

    #[test]
    fn addresses_accumulate() {
        let mut body = vec![1, 2, 0xb9, 0xba];
        for i in 0..10u8 {
            body.extend_from_slice(&[2, 5, 4, 192, 168, 1, i]);
        }
        let Ok(Decoded::Msg(ControlMsg::Addresses { port, addrs })) = decoded(&raw(7, &body))
        else {
            panic!("not addresses");
        };
        assert_eq!(port, 47801);
        assert_eq!(addrs.len(), MAX_ADDRESSES);
        assert_eq!(addrs[0], IpAddr::V4(Ipv4Addr::new(192, 168, 1, 0)));
        assert_eq!(addrs[7], IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7)));
    }

    #[test]
    fn address_of_unknown_family_is_skipped() {
        // Family 5 (unknown), then 192.168.1.20: the TLV length lets the reader step over it.
        let body = [
            1, 2, 0xb9, 0xba, 2, 5, 5, 1, 2, 3, 4, 2, 5, 4, 192, 168, 1, 20, 2, 0,
        ];
        assert_eq!(
            decoded(&raw(7, &body)),
            Ok(Decoded::Msg(ControlMsg::Addresses {
                port: 47801,
                addrs: vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))],
            }))
        );
    }

    #[test]
    fn missing_required_tag_is_error() {
        assert_eq!(
            decoded(&raw(2, &[])),
            Err(ControlError::MissingField {
                msg_type: 2,
                tag: 1
            })
        );
    }

    #[test]
    fn bad_fields_are_errors() {
        // Token of the wrong length.
        assert_eq!(
            decoded(&raw(2, &[1, 3, 1, 2, 3])),
            Err(ControlError::BadField {
                msg_type: 2,
                tag: 1
            })
        );
        // Name that is not UTF-8.
        assert_eq!(
            decoded(&raw(3, &[1, 1, 0, 2, 2, 0xff, 0xfe])),
            Err(ControlError::BadField {
                msg_type: 3,
                tag: 2
            })
        );
        // Name longer than 64 bytes.
        let mut body = vec![1, 1, 0, 2, 65];
        body.extend_from_slice(&[b'x'; 65]);
        assert_eq!(decoded(&raw(3, &body)), Err(ControlError::StringTooLong));
        // Truncated TLV value.
        assert_eq!(
            decoded(&raw(6, &[1, 2, 0])),
            Err(ControlError::BadField {
                msg_type: 6,
                tag: 1
            })
        );
        // Known family with the wrong length.
        assert_eq!(
            decoded(&raw(7, &[1, 2, 0, 1, 2, 4, 4, 1, 2, 3])),
            Err(ControlError::BadField {
                msg_type: 7,
                tag: 2
            })
        );
    }

    #[test]
    fn debug_hides_token_names_and_addresses() {
        let msgs = [
            hello(),
            ControlMsg::PairRequest { token: [0x5a; 16] },
            ControlMsg::PairResult {
                code: PairCode::Ok,
                pc_name: Some("DESKTOP".into()),
            },
            ControlMsg::Addresses {
                port: 47801,
                addrs: vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))],
            },
        ];
        for msg in msgs {
            let text = format!("{msg:?}");
            for secret in ["Xiaomi", "90", "DESKTOP", "192", "47801"] {
                assert!(!text.contains(secret), "{secret} in {text}");
            }
        }
    }

    fn shape() -> ControlMsg {
        ControlMsg::PhoneShape {
            model: "Xiaomi 2407FPN8EG".into(),
            screen_w: 700,
            screen_h: 1550,
        }
    }

    #[test]
    fn pose_wanted_and_phone_shape_round_trip() {
        for msg in [
            ControlMsg::PoseWanted { on: true },
            ControlMsg::PoseWanted { on: false },
            shape(),
            ControlMsg::PhoneShape {
                model: String::new(),
                screen_w: 0,
                screen_h: 0,
            },
        ] {
            assert_eq!(decoded(&frame(&msg)), Ok(Decoded::Msg(msg)));
        }
        // Hand-written bytes: PoseWanted is type 8, tag 1 = on (0 or 1).
        assert_eq!(
            decoded(&raw(8, &[1, 1, 1])),
            Ok(Decoded::Msg(ControlMsg::PoseWanted { on: true }))
        );
        assert_eq!(
            decoded(&raw(8, &[1, 1, 0])),
            Ok(Decoded::Msg(ControlMsg::PoseWanted { on: false }))
        );
        // PhoneShape is type 9: 1 model, 2 screen_w, 3 screen_h; an unknown tag is skipped.
        let body = [
            1, 2, b'A', b'B', 9, 1, 0, 2, 2, 0xbc, 0x02, 3, 2, 0x0e, 0x06,
        ];
        assert_eq!(
            decoded(&raw(9, &body)),
            Ok(Decoded::Msg(ControlMsg::PhoneShape {
                model: "AB".into(),
                screen_w: 700,
                screen_h: 1550,
            }))
        );
        // Missing fields are errors.
        assert_eq!(
            decoded(&raw(8, &[])),
            Err(ControlError::MissingField {
                msg_type: 8,
                tag: 1
            })
        );
        assert_eq!(
            decoded(&raw(9, &[1, 0, 2, 2, 0, 0])),
            Err(ControlError::MissingField {
                msg_type: 9,
                tag: 3
            })
        );
    }

    #[test]
    fn phone_shape_model_over_48_bytes_is_rejected() {
        assert_eq!(MAX_MODEL, 48);
        let msg = ControlMsg::PhoneShape {
            model: "x".repeat(MAX_MODEL + 1),
            screen_w: 1,
            screen_h: 1,
        };
        let mut out = Vec::new();
        assert_eq!(
            encode_frame(&msg, &mut out),
            Err(ControlError::StringTooLong)
        );
        assert!(out.is_empty());
        let mut body = vec![1, 49];
        body.extend_from_slice(&[b'x'; 49]);
        body.extend_from_slice(&[2, 2, 0, 0, 3, 2, 0, 0]);
        assert_eq!(decoded(&raw(9, &body)), Err(ControlError::StringTooLong));
        // Exactly 48 bytes is fine.
        let msg = ControlMsg::PhoneShape {
            model: "x".repeat(MAX_MODEL),
            screen_w: 1,
            screen_h: 1,
        };
        assert_eq!(decoded(&frame(&msg)), Ok(Decoded::Msg(msg)));
    }

    #[test]
    fn phone_shape_debug_redacts_model() {
        let text = format!("{:?}", shape());
        assert!(!text.contains("Xiaomi") && !text.contains("2407"), "{text}");
        assert!(text.contains("700") && text.contains("1550"), "{text}");
    }

    #[test]
    fn len_over_4096_is_too_long() {
        assert_eq!(
            decode_frame(&(MAX_BODY as u16 + 1).to_le_bytes()),
            Err(ControlError::TooLong)
        );
    }

    #[test]
    fn name_over_64_bytes_rejected_on_encode() {
        let msg = ControlMsg::Hello(Hello {
            minor: 0,
            app_version: "0.2.0".into(),
            name: "x".repeat(MAX_NAME + 1),
            modules: 1,
        });
        let mut out = Vec::new();
        assert_eq!(
            encode_frame(&msg, &mut out),
            Err(ControlError::StringTooLong)
        );
        assert!(out.is_empty());
        let msg = ControlMsg::Addresses {
            port: 1,
            addrs: vec![IpAddr::V4(Ipv4Addr::LOCALHOST); MAX_ADDRESSES + 1],
        };
        assert_eq!(
            encode_frame(&msg, &mut out),
            Err(ControlError::BadField {
                msg_type: 7,
                tag: 2
            })
        );
    }
}
