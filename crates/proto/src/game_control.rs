//! Game streaming messages on the control stream (spec §7, §6.6, §14.5, §14.6, §18.2, §18.3).
//!
//! Each is a [`ControlMsg::Game`](crate::ControlMsg::Game) frame of type 16–42, with the same TLV
//! rules as every control message (unknown tags skipped, repeated tags: last wins, except the
//! repeated lists below, which accumulate in order). They are sent only to a peer whose
//! `Hello.minor` is at least [`GAME_MIN_MINOR`](crate::version::GAME_MIN_MINOR); an older peer
//! decodes every one as [`Decoded::Unknown`](crate::Decoded::Unknown). Enum values a build does
//! not know decode as `Other(u8)`.
//!
//! **Enforcement is never here.** These are formats, sent only after `peer_takes_game` says the
//! peer is minor 4 or later. The PC checks every message from a device
//! against its own grant table (WS1), binds proofs to the authenticated sender, and accepts a
//! [`GameMsg::PathReport`] only from an endpoint of the pair it describes.
//!
//! **Proofs.** [`GameMsg::ProofChallenge`] carries no key: the phone signs the 121-byte message
//! built from its *own* pinned PC key and its own key (WS1 `proof_message`), never from bytes the
//! PC sends, and refuses a purpose it does not know (`ProofPurpose::Other`). Signatures are
//! ECDSA P-256 / SHA-256 in ASN.1 DER, 8 to 72 bytes. A [`Token`] is compared in constant time.
//!
//! | type | message | tags ("rep" = repeated, accumulates) |
//! |---|---|---|
//! | 16 | `DeviceRole` | 1 role |
//! | 17 | `AppList` | 1 rep: app_id u32 ‖ name_len u8 ‖ name (≤ 64; first [`MAX_APPS`] kept) |
//! | 18 | `AppIcon` | 1 app_id u32; 2 rep: PNG chunk (total ≤ [`MAX_ICON_BYTES`]) |
//! | 19 | `PlayRequest` | 1 app_id u32; 2 want_input u8; 3 screen key `[32]` (absent = this phone) |
//! | 20 | `PlayResult` | 1 app_id u32; 2 granted u8; 3 reason u8 |
//! | 21 | `PlayState` | 1 app_id u32; 2 state u8 |
//! | 22 | `PlayStop` | 1 app_id u32 |
//! | 23 | `InputGrant` | 1 granted u8; 2 reason u8 (optional) |
//! | 24 | `ProofChallenge` | 1 challenge_id u64; 2 purpose u8; 3 nonce `[32]` |
//! | 25 | `ProofResponse` | 1 challenge_id u64; 2 signature (DER, 8..=72) |
//! | 26 | `AdminChallengeRequest` | none |
//! | 27 | `TvIntroduce` | 1 challenge_id; 2 signature; 3 key `[32]`; 4 token `[16]`; 5 role; 6 name (opt); 7 port u16; 8 rep: address (as `Addresses`) |
//! | 28 | `AdminSetPolicy` | 1 challenge_id; 2 signature; 3 device `[32]`; 4 app_id u32; 5 view u8 (opt); 6 kinds u8 ‖ policy u8 (opt) |
//! | 29 | `AdminForget` | 1 challenge_id; 2 signature; 3 device `[32]` |
//! | 30 | `AdminResult` | 1 action u8; 2 code u8 |
//! | 31 | `HomeAdd` | 1 key `[32]`; 2 role; 3 name (opt); 4 port u16 (opt); 5 rep: address (as `Addresses`, kept only with a port) |
//! | 32 | `HomeForget` | 1 key `[32]` |
//! | 33 | `HomeForgetAck` | 1 key `[32]` |
//! | 34 | `VideoOffer` | 1 rep (first [`MAX_DECODERS`] kept): codec u8 ‖ max_w u16 ‖ max_h u16 ‖ max_fps u8 ‖ flags u8; 2 screen w u16 ‖ h u16 (opt) |
//! | 35 | `VideoConfig` | 1 stream_id; 2 codec; 3 width u16; 4 height u16; 5 fps; 6 rep: codec config chunk (total ≤ [`MAX_CODEC_CONFIG`]) |
//! | 36 | `KeyframeRequest` | 1 stream_id |
//! | 37 | `FlowOpen` | 1 flow_id u32; 2 kind u8; 3 source `[32]`; 4 sink `[32]` |
//! | 38 | `FlowClose` | 1 flow_id u32; 2 reason u8 |
//! | 39 | `PathSwitch` | 1 flow_id u32; 2 op u8; 3 path (opt); 4 reason u8 (opt) |
//! | 40 | `PathArrived` | 1 flow_id u32; 2 path |
//! | 41 | `PathReport` | 1 peer `[32]`; 2 rep (first [`MAX_REPORT_PATHS`] kept): path_len u8 ‖ path ‖ flags u8 ‖ replies u16 ‖ lost u16 ‖ loss‰ u16 ‖ p95 µs u32 ‖ jitter µs u32 ‖ kbps u32 |
//! | 42 | `PathMeasure` | 1 peer `[32]`; 2 path; 3 kind u8 (0 probes, 1 burst) |
//!
//! A path value is `kind u8` (0 USB cable, 1 same LAN, 2 PC hotspot, 3 Wi‑Fi Direct, 4 internet
//! relay, 5 through a device + its key `[32]`). A report entry whose kind is unknown is skipped.
//!
//! **Growth.** Every list entry and path value may gain bytes at its end in a later version: a
//! reader ignores what follows the parts it knows.

use std::fmt;
use std::net::IpAddr;

use crate::control::{
    ControlError, Field, Fields, MAX_ADDRESSES, MAX_NAME, checked_str, tlv, tlv_addr, wire_enum,
};
use crate::cursor::Reader;

/// Most entries kept from one `AppList`.
pub const MAX_APPS: usize = 32;
/// Largest app icon (PNG bytes): 15 TLV chunks. The PC downscales icons to fit.
pub const MAX_ICON_BYTES: usize = 15 * CHUNK;
/// Shortest DER signature accepted.
pub const MIN_SIGNATURE_LEN: usize = 8;
/// Longest DER signature of ECDSA P-256.
pub const MAX_SIGNATURE_LEN: usize = 72;
/// Most decoder entries kept from one `VideoOffer`.
pub const MAX_DECODERS: usize = 8;
/// Largest codec configuration (SPS/PPS/VPS…): 4 TLV chunks.
pub const MAX_CODEC_CONFIG: usize = 4 * CHUNK;
/// Most path entries kept from one `PathReport`.
pub const MAX_REPORT_PATHS: usize = 8;

/// Largest TLV value.
const CHUNK: usize = 255;
const FIRST_TYPE: u8 = 16;
const LAST_TYPE: u8 = 42;

const T_DEVICE_ROLE: u8 = 16;
const T_APP_LIST: u8 = 17;
const T_APP_ICON: u8 = 18;
const T_PLAY_REQUEST: u8 = 19;
const T_PLAY_RESULT: u8 = 20;
const T_PLAY_STATE: u8 = 21;
const T_PLAY_STOP: u8 = 22;
const T_INPUT_GRANT: u8 = 23;
const T_PROOF_CHALLENGE: u8 = 24;
const T_PROOF_RESPONSE: u8 = 25;
const T_ADMIN_CHALLENGE_REQUEST: u8 = 26;
const T_TV_INTRODUCE: u8 = 27;
const T_ADMIN_SET_POLICY: u8 = 28;
const T_ADMIN_FORGET: u8 = 29;
const T_ADMIN_RESULT: u8 = 30;
const T_HOME_ADD: u8 = 31;
const T_HOME_FORGET: u8 = 32;
const T_HOME_FORGET_ACK: u8 = 33;
const T_VIDEO_OFFER: u8 = 34;
const T_VIDEO_CONFIG: u8 = 35;
const T_KEYFRAME_REQUEST: u8 = 36;
const T_FLOW_OPEN: u8 = 37;
const T_FLOW_CLOSE: u8 = 38;
const T_PATH_SWITCH: u8 = 39;
const T_PATH_ARRIVED: u8 = 40;
const T_PATH_REPORT: u8 = 41;
const T_PATH_MEASURE: u8 = 42;

const PATH_VIA_DEVICE: u8 = 5;
const STATS_LEN: usize = 19;
const DECODER_LEN: usize = 7;
const STAT_P95: u8 = 0b001;
const STAT_JITTER: u8 = 0b010;
const STAT_KBPS: u8 = 0b100;

/// A device's identity: SHA-256 of its pinned certificate (shared contract). Never printed.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceKey(pub [u8; 32]);

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey(..)")
    }
}

/// A challenge's random bytes. Never printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Nonce(pub [u8; 32]);

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nonce(..)")
    }
}

/// A TV's single-use pairing token (§14.5). Never printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Token(pub [u8; 16]);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// An ASN.1 DER ECDSA signature, [`MIN_SIGNATURE_LEN`]..=[`MAX_SIGNATURE_LEN`] bytes. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Signature(pub Vec<u8>);

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signature(..)")
    }
}

/// A name shown to the user ("Pixel de Ana", a game's name), UTF-8, at most 64 bytes. Personal
/// data: never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct DisplayName(pub String);

impl fmt::Debug for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DisplayName(..)")
    }
}

/// Image bytes (PNG). `Debug` prints the length only.
#[derive(Clone, PartialEq, Eq)]
pub struct Png(pub Vec<u8>);

impl fmt::Debug for Png {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Png({} bytes)", self.0.len())
    }
}

/// Network addresses (at most [`MAX_ADDRESSES`]). `Debug` prints the count only.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Addrs(pub Vec<IpAddr>);

impl fmt::Debug for Addrs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Addrs({} entries)", self.0.len())
    }
}

/// Where a device of the home listens on the local network. `Debug` prints the address count only.
#[derive(Clone, PartialEq, Eq)]
pub struct Reach {
    pub port: u16,
    /// First [`MAX_ADDRESSES`] kept.
    pub addrs: Addrs,
}

impl fmt::Debug for Reach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reach")
            .field("addrs", &self.addrs)
            .finish_non_exhaustive()
    }
}

/// What kind of device speaks (§14.6). Sent in [`GameMsg::DeviceRole`] right after `Hello`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Phone,
    /// A TV or another screen.
    Screen,
    Car,
    Pc,
    Other(u8),
}

/// Outcome of a play request (§7.4, plus every WS1 refusal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayReason {
    /// Admitted: `granted` holds the input kinds.
    Ok,
    AskedAndDenied,
    Timeout,
    NotAdmin,
    Busy,
    NotRunning,
    CannotCapture,
    AwayInputOff,
    NotAPhone,
    UnknownScreen,
    ViewNotAllowed,
    LockedOut,
    ProofFailed,
    Other(u8),
}

/// State of a play session, PC → phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayStatus {
    Running,
    Minimized,
    NotInFront,
    Ended,
    /// A prompt is open on the PC (D2).
    AskingPc,
    Other(u8),
}

/// Why the input grant changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantReason {
    /// The PC owner's local override (§6.3).
    PcOverride,
    /// An away-from-home re-proof is due (§6.6).
    ReauthNeeded,
    /// The grants changed on the PC.
    PolicyChanged,
    Other(u8),
}

/// What a proof is for; the same values as WS1 `ProofPurpose` (signed into the message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofPurpose {
    StartSession,
    Reauth,
    AdminAction,
    Other(u8),
}

/// Viewing policy set from an administrator phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewPolicy {
    Ask,
    Yes,
    No,
    Other(u8),
}

/// Input policy set from an administrator phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputPolicy {
    No,
    Ask,
    Yes,
    Other(u8),
}

/// Which administrator action an [`GameMsg::AdminResult`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminAction {
    Introduce,
    SetPolicy,
    Forget,
    Other(u8),
}

/// Outcome of an administrator action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminCode {
    Ok,
    ProofFailed,
    LockedOut,
    UnknownDevice,
    Revoked,
    NotAdmin,
    BadRequest,
    Other(u8),
}

/// A video codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Other(u8),
}

/// What a flow carries (WS4 `FlowKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowKind {
    Video,
    Audio,
    Mic,
    Controller,
    Other(u8),
}

/// What a [`GameMsg::PathMeasure`] asks for (WS4 `RouterOutput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasureKind {
    /// Round trip, jitter and loss probes.
    Probe,
    /// A short throughput burst.
    Burst,
    Other(u8),
}

/// Why a flow closed (WS4 `CloseReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowCloseReason {
    Requested,
    DeviceGone,
    GamepadGone,
    Other(u8),
}

/// What a device must do with a flow's path (WS4 `SelectorOutput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathOp {
    /// Start sending the flow on the path.
    Carry,
    /// Stop sending the flow on the path.
    Release,
    /// The flow now runs on the path alone.
    Done,
    /// No path can carry the flow now (no path field).
    Stalled,
    Other(u8),
}

/// Why a flow switched path (WS4 `SwitchReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    Initial,
    Better,
    Failover,
    Other(u8),
}

wire_enum!(Role { Phone = 0, Screen = 1, Car = 2, Pc = 3 });
wire_enum!(PlayReason {
    Ok = 0,
    AskedAndDenied = 1,
    Timeout = 2,
    NotAdmin = 3,
    Busy = 4,
    NotRunning = 5,
    CannotCapture = 6,
    AwayInputOff = 7,
    NotAPhone = 8,
    UnknownScreen = 9,
    ViewNotAllowed = 10,
    LockedOut = 11,
    ProofFailed = 12,
});
wire_enum!(PlayStatus { Running = 0, Minimized = 1, NotInFront = 2, Ended = 3, AskingPc = 4 });
wire_enum!(GrantReason { PcOverride = 0, ReauthNeeded = 1, PolicyChanged = 2 });
wire_enum!(ProofPurpose { StartSession = 1, Reauth = 2, AdminAction = 3 });
wire_enum!(ViewPolicy { Ask = 0, Yes = 1, No = 2 });
wire_enum!(InputPolicy { No = 0, Ask = 1, Yes = 2 });
wire_enum!(AdminAction { Introduce = 0, SetPolicy = 1, Forget = 2 });
wire_enum!(AdminCode {
    Ok = 0,
    ProofFailed = 1,
    LockedOut = 2,
    UnknownDevice = 3,
    Revoked = 4,
    NotAdmin = 5,
    BadRequest = 6,
});
wire_enum!(VideoCodec { H264 = 0, Hevc = 1, Av1 = 2 });
wire_enum!(FlowKind { Video = 0, Audio = 1, Mic = 2, Controller = 3 });
wire_enum!(FlowCloseReason { Requested = 0, DeviceGone = 1, GamepadGone = 2 });
wire_enum!(PathOp { Carry = 0, Release = 1, Done = 2, Stalled = 3 });
wire_enum!(SwitchReason { Initial = 0, Better = 1, Failover = 2 });
wire_enum!(MeasureKind { Probe = 0, Burst = 1 });

/// A candidate path between two devices (WS4 `PathKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirePath {
    UsbCable,
    SameLan,
    PcHotspot,
    WifiDirect,
    InternetRelay,
    /// Through a third device of the home, which forwards ciphertext only.
    ViaDevice(DeviceKey),
    /// A kind from a newer version (0–5 are never `Other`).
    Other(u8),
}

impl WirePath {
    /// The value bytes: kind, plus the relay key for [`WirePath::ViaDevice`].
    fn encode(&self) -> Option<([u8; 33], usize)> {
        let mut v = [0u8; 33];
        v[0] = match self {
            Self::UsbCable => 0,
            Self::SameLan => 1,
            Self::PcHotspot => 2,
            Self::WifiDirect => 3,
            Self::InternetRelay => 4,
            Self::ViaDevice(key) => {
                v[0] = PATH_VIA_DEVICE;
                v[1..].copy_from_slice(&key.0);
                return Some((v, 33));
            }
            Self::Other(k) if *k <= PATH_VIA_DEVICE => return None,
            Self::Other(k) => *k,
        };
        Some((v, 1))
    }

    /// Bytes after a known kind's data are ignored, so a later version may add to any kind.
    /// `Err(())` for an empty value or a relay key shorter than 32 bytes.
    fn decode(v: &[u8]) -> Result<Self, ()> {
        match v {
            [0, ..] => Ok(Self::UsbCable),
            [1, ..] => Ok(Self::SameLan),
            [2, ..] => Ok(Self::PcHotspot),
            [3, ..] => Ok(Self::WifiDirect),
            [4, ..] => Ok(Self::InternetRelay),
            [PATH_VIA_DEVICE, rest @ ..] => rest
                .get(..32)
                .and_then(|k| k.try_into().ok())
                .map(|k| Self::ViaDevice(DeviceKey(k)))
                .ok_or(()),
            [k, ..] if *k > PATH_VIA_DEVICE => Ok(Self::Other(*k)),
            _ => Err(()),
        }
    }
}

/// One shared application in an [`GameMsg::AppList`]. No path, no window title (§7.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub app_id: u32,
    pub name: DisplayName,
}

/// The challenge id and signature of a fresh administrator proof, carried by the action it
/// authorizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofRef {
    pub challenge_id: u64,
    pub signature: Signature,
}

/// An administrator phone introduces a TV or car it scanned (§14.5). `Debug` prints the role only.
#[derive(Clone, PartialEq, Eq)]
pub struct TvIntroduce {
    pub proof: ProofRef,
    /// The TV's certificate fingerprint, from its QR.
    pub key: DeviceKey,
    pub token: Token,
    /// [`Role::Screen`] or [`Role::Car`].
    pub role: Role,
    pub name: Option<DisplayName>,
    pub port: u16,
    /// The TV's local addresses, from its QR (first [`MAX_ADDRESSES`] kept).
    pub addrs: Addrs,
}

impl fmt::Debug for TvIntroduce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TvIntroduce")
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

/// An administrator phone changes a (device, app) grant (§6.6). Either part may be absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminPolicy {
    pub proof: ProofRef,
    pub device: DeviceKey,
    pub app_id: u32,
    pub view: Option<ViewPolicy>,
    /// Input kinds (bits gamepad `0b001`, touch `0b010`, keyboard/mouse `0b100`) and their policy.
    pub input: Option<(u8, InputPolicy)>,
}

/// What one decoder of the sink can do (§7.1, §14.6: the sink's own limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderLimits {
    pub codec: VideoCodec,
    pub max_width: u16,
    pub max_height: u16,
    pub max_fps: u8,
    /// The decoder offers a low-latency mode.
    pub low_latency: bool,
}

/// The stream the PC chose (§7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfig {
    /// Matches `VideoFragment.stream_id`.
    pub stream_id: u8,
    pub codec: VideoCodec,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    /// Codec configuration data (parameter sets), at most [`MAX_CODEC_CONFIG`] bytes.
    pub codec_config: Vec<u8>,
}

/// One path's measurements in a [`GameMsg::PathReport`] (WS4 `PathStats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathEntry {
    pub path: WirePath,
    pub replies: u16,
    pub lost: u16,
    pub loss_permille: u16,
    pub p95_rtt_us: Option<u32>,
    pub jitter_us: Option<u32>,
    pub throughput_kbps: Option<u32>,
}

/// A game streaming control message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameMsg {
    /// Both directions, right after `Hello` (§14.6).
    DeviceRole(Role),
    /// PC → phone: the shared applications this phone may view.
    AppList(Vec<AppEntry>),
    /// PC → phone: one application's icon.
    AppIcon {
        app_id: u32,
        png: Png,
    },
    /// Phone → PC. `want_input`: input bits; `screen`: a paired TV or car, `None` = this phone.
    PlayRequest {
        app_id: u32,
        want_input: u8,
        screen: Option<DeviceKey>,
    },
    /// PC → phone.
    PlayResult {
        app_id: u32,
        granted: u8,
        reason: PlayReason,
    },
    /// PC → phone.
    PlayState {
        app_id: u32,
        state: PlayStatus,
    },
    /// Phone → PC: stop playing, or cancel a pending request.
    PlayStop {
        app_id: u32,
    },
    /// PC → phone, any time: the input kinds granted now.
    InputGrant {
        granted: u8,
        reason: Option<GrantReason>,
    },
    /// PC → administrator phone.
    ProofChallenge {
        challenge_id: u64,
        purpose: ProofPurpose,
        nonce: Nonce,
    },
    /// Administrator phone → PC: answer to a start-session or re-auth challenge.
    ProofResponse(ProofRef),
    /// Administrator phone → PC: send me an admin-action challenge.
    AdminChallengeRequest,
    TvIntroduce(TvIntroduce),
    AdminSetPolicy(AdminPolicy),
    /// Administrator phone → PC: "Olvidar" a device.
    AdminForget {
        proof: ProofRef,
        device: DeviceKey,
    },
    /// PC → administrator phone.
    AdminResult {
        action: AdminAction,
        code: AdminCode,
    },
    /// PC → device: a new device of the home to trust (§18.2).
    HomeAdd {
        key: DeviceKey,
        role: Role,
        name: Option<DisplayName>,
        /// Its local addresses, when the PC knows them (absent: found by discovery).
        reach: Option<Reach>,
    },
    /// PC → device: drop this key.
    HomeForget {
        key: DeviceKey,
    },
    /// Device → PC: the key is dropped.
    HomeForgetAck {
        key: DeviceKey,
    },
    /// Sink → PC: its decoders and screen size.
    VideoOffer {
        decoders: Vec<DecoderLimits>,
        screen: Option<(u16, u16)>,
    },
    /// PC → sink.
    VideoConfig(VideoConfig),
    /// Sink → PC (rate-limited by the sender, WS3).
    KeyframeRequest {
        stream_id: u8,
    },
    /// PC → source and sink.
    FlowOpen {
        flow_id: u32,
        kind: FlowKind,
        source: DeviceKey,
        sink: DeviceKey,
    },
    /// PC → source and sink.
    FlowClose {
        flow_id: u32,
        reason: FlowCloseReason,
    },
    /// PC → device.
    PathSwitch {
        flow_id: u32,
        op: PathOp,
        path: Option<WirePath>,
        reason: Option<SwitchReason>,
    },
    /// Sink → PC: the first packet (video: the first whole recovery frame) came on this path.
    PathArrived {
        flow_id: u32,
        path: WirePath,
    },
    /// Device → PC: its own measurements of the paths to `peer`. Integration accepts it only
    /// from an endpoint of the pair, only for a `ViaDevice` relay that is a device of the home
    /// and not one of the pair, and clamps the counts it carries.
    PathReport {
        peer: DeviceKey,
        paths: Vec<PathEntry>,
    },
    /// PC → device: measure `path` to `peer` (WS4 `RouterOutput::Probe` / `Burst`) and answer
    /// with a [`GameMsg::PathReport`]. The device measures only peers of its own home.
    PathMeasure {
        peer: DeviceKey,
        path: WirePath,
        kind: MeasureKind,
    },
}

impl GameMsg {
    /// The control message type.
    pub fn msg_type(&self) -> u8 {
        match self {
            Self::DeviceRole(_) => T_DEVICE_ROLE,
            Self::AppList(_) => T_APP_LIST,
            Self::AppIcon { .. } => T_APP_ICON,
            Self::PlayRequest { .. } => T_PLAY_REQUEST,
            Self::PlayResult { .. } => T_PLAY_RESULT,
            Self::PlayState { .. } => T_PLAY_STATE,
            Self::PlayStop { .. } => T_PLAY_STOP,
            Self::InputGrant { .. } => T_INPUT_GRANT,
            Self::ProofChallenge { .. } => T_PROOF_CHALLENGE,
            Self::ProofResponse(_) => T_PROOF_RESPONSE,
            Self::AdminChallengeRequest => T_ADMIN_CHALLENGE_REQUEST,
            Self::TvIntroduce(_) => T_TV_INTRODUCE,
            Self::AdminSetPolicy(_) => T_ADMIN_SET_POLICY,
            Self::AdminForget { .. } => T_ADMIN_FORGET,
            Self::AdminResult { .. } => T_ADMIN_RESULT,
            Self::HomeAdd { .. } => T_HOME_ADD,
            Self::HomeForget { .. } => T_HOME_FORGET,
            Self::HomeForgetAck { .. } => T_HOME_FORGET_ACK,
            Self::VideoOffer { .. } => T_VIDEO_OFFER,
            Self::VideoConfig(_) => T_VIDEO_CONFIG,
            Self::KeyframeRequest { .. } => T_KEYFRAME_REQUEST,
            Self::FlowOpen { .. } => T_FLOW_OPEN,
            Self::FlowClose { .. } => T_FLOW_CLOSE,
            Self::PathSwitch { .. } => T_PATH_SWITCH,
            Self::PathArrived { .. } => T_PATH_ARRIVED,
            Self::PathReport { .. } => T_PATH_REPORT,
            Self::PathMeasure { .. } => T_PATH_MEASURE,
        }
    }
}

/// Whether `msg_type` is a game streaming message.
pub(crate) fn is_game_type(msg_type: u8) -> bool {
    (FIRST_TYPE..=LAST_TYPE).contains(&msg_type)
}

// ---------------------------------------------------------------- encoding

fn bad(msg_type: u8, tag: u8) -> ControlError {
    ControlError::BadField { msg_type, tag }
}

fn tlv_chunks(out: &mut Vec<u8>, tag: u8, data: &[u8]) {
    for chunk in data.chunks(CHUNK) {
        tlv(out, tag, chunk);
    }
}

fn tlv_proof(out: &mut Vec<u8>, t: u8, p: &ProofRef) -> Result<(), ControlError> {
    if !(MIN_SIGNATURE_LEN..=MAX_SIGNATURE_LEN).contains(&p.signature.0.len()) {
        return Err(bad(t, 2));
    }
    tlv(out, 1, &p.challenge_id.to_le_bytes());
    tlv(out, 2, &p.signature.0);
    Ok(())
}

fn tlv_path(out: &mut Vec<u8>, t: u8, tag: u8, path: &WirePath) -> Result<(), ControlError> {
    let (v, len) = path.encode().ok_or(bad(t, tag))?;
    tlv(out, tag, &v[..len]);
    Ok(())
}

fn tlv_name(out: &mut Vec<u8>, tag: u8, name: &Option<DisplayName>) -> Result<(), ControlError> {
    if let Some(n) = name {
        tlv(out, tag, checked_str(&n.0, MAX_NAME)?);
    }
    Ok(())
}

/// Appends the TLV body of `msg`.
pub(crate) fn encode(msg: &GameMsg, out: &mut Vec<u8>) -> Result<(), ControlError> {
    let t = msg.msg_type();
    match msg {
        GameMsg::DeviceRole(role) => tlv(out, 1, &[role.to_wire()]),
        GameMsg::AppList(apps) => {
            if apps.len() > MAX_APPS {
                return Err(bad(t, 1));
            }
            for app in apps {
                let name = checked_str(&app.name.0, MAX_NAME)?;
                let mut v = [0u8; 5 + MAX_NAME];
                v[..4].copy_from_slice(&app.app_id.to_le_bytes());
                v[4] = name.len() as u8; // ≤ MAX_NAME
                v[5..5 + name.len()].copy_from_slice(name);
                tlv(out, 1, &v[..5 + name.len()]);
            }
        }
        GameMsg::AppIcon { app_id, png } => {
            if png.0.len() > MAX_ICON_BYTES {
                return Err(bad(t, 2));
            }
            tlv(out, 1, &app_id.to_le_bytes());
            tlv_chunks(out, 2, &png.0);
        }
        GameMsg::PlayRequest {
            app_id,
            want_input,
            screen,
        } => {
            tlv(out, 1, &app_id.to_le_bytes());
            tlv(out, 2, &[*want_input]);
            if let Some(key) = screen {
                tlv(out, 3, &key.0);
            }
        }
        GameMsg::PlayResult {
            app_id,
            granted,
            reason,
        } => {
            tlv(out, 1, &app_id.to_le_bytes());
            tlv(out, 2, &[*granted]);
            tlv(out, 3, &[reason.to_wire()]);
        }
        GameMsg::PlayState { app_id, state } => {
            tlv(out, 1, &app_id.to_le_bytes());
            tlv(out, 2, &[state.to_wire()]);
        }
        GameMsg::PlayStop { app_id } => tlv(out, 1, &app_id.to_le_bytes()),
        GameMsg::InputGrant { granted, reason } => {
            tlv(out, 1, &[*granted]);
            if let Some(r) = reason {
                tlv(out, 2, &[r.to_wire()]);
            }
        }
        GameMsg::ProofChallenge {
            challenge_id,
            purpose,
            nonce,
        } => {
            tlv(out, 1, &challenge_id.to_le_bytes());
            tlv(out, 2, &[purpose.to_wire()]);
            tlv(out, 3, &nonce.0);
        }
        GameMsg::ProofResponse(p) => tlv_proof(out, t, p)?,
        GameMsg::AdminChallengeRequest => {}
        GameMsg::TvIntroduce(i) => {
            if i.addrs.0.len() > MAX_ADDRESSES {
                return Err(bad(t, 8));
            }
            tlv_proof(out, t, &i.proof)?;
            tlv(out, 3, &i.key.0);
            tlv(out, 4, &i.token.0);
            tlv(out, 5, &[i.role.to_wire()]);
            tlv_name(out, 6, &i.name)?;
            tlv(out, 7, &i.port.to_le_bytes());
            for addr in &i.addrs.0 {
                tlv_addr(out, 8, addr);
            }
        }
        GameMsg::AdminSetPolicy(p) => {
            tlv_proof(out, t, &p.proof)?;
            tlv(out, 3, &p.device.0);
            tlv(out, 4, &p.app_id.to_le_bytes());
            if let Some(view) = p.view {
                tlv(out, 5, &[view.to_wire()]);
            }
            if let Some((kinds, policy)) = p.input {
                tlv(out, 6, &[kinds, policy.to_wire()]);
            }
        }
        GameMsg::AdminForget { proof, device } => {
            tlv_proof(out, t, proof)?;
            tlv(out, 3, &device.0);
        }
        GameMsg::AdminResult { action, code } => {
            tlv(out, 1, &[action.to_wire()]);
            tlv(out, 2, &[code.to_wire()]);
        }
        GameMsg::HomeAdd {
            key,
            role,
            name,
            reach,
        } => {
            tlv(out, 1, &key.0);
            tlv(out, 2, &[role.to_wire()]);
            tlv_name(out, 3, name)?;
            if let Some(r) = reach {
                if r.addrs.0.len() > MAX_ADDRESSES {
                    return Err(bad(t, 5));
                }
                tlv(out, 4, &r.port.to_le_bytes());
                for addr in &r.addrs.0 {
                    tlv_addr(out, 5, addr);
                }
            }
        }
        GameMsg::HomeForget { key } | GameMsg::HomeForgetAck { key } => tlv(out, 1, &key.0),
        GameMsg::VideoOffer { decoders, screen } => {
            if decoders.len() > MAX_DECODERS {
                return Err(bad(t, 1));
            }
            for d in decoders {
                let mut v = [0u8; DECODER_LEN];
                v[0] = d.codec.to_wire();
                v[1..3].copy_from_slice(&d.max_width.to_le_bytes());
                v[3..5].copy_from_slice(&d.max_height.to_le_bytes());
                v[5] = d.max_fps;
                v[6] = u8::from(d.low_latency);
                tlv(out, 1, &v);
            }
            if let Some((w, h)) = screen {
                let mut v = [0u8; 4];
                v[..2].copy_from_slice(&w.to_le_bytes());
                v[2..].copy_from_slice(&h.to_le_bytes());
                tlv(out, 2, &v);
            }
        }
        GameMsg::VideoConfig(c) => {
            if c.codec_config.len() > MAX_CODEC_CONFIG {
                return Err(bad(t, 6));
            }
            tlv(out, 1, &[c.stream_id]);
            tlv(out, 2, &[c.codec.to_wire()]);
            tlv(out, 3, &c.width.to_le_bytes());
            tlv(out, 4, &c.height.to_le_bytes());
            tlv(out, 5, &[c.fps]);
            tlv_chunks(out, 6, &c.codec_config);
        }
        GameMsg::KeyframeRequest { stream_id } => tlv(out, 1, &[*stream_id]),
        GameMsg::FlowOpen {
            flow_id,
            kind,
            source,
            sink,
        } => {
            tlv(out, 1, &flow_id.to_le_bytes());
            tlv(out, 2, &[kind.to_wire()]);
            tlv(out, 3, &source.0);
            tlv(out, 4, &sink.0);
        }
        GameMsg::FlowClose { flow_id, reason } => {
            tlv(out, 1, &flow_id.to_le_bytes());
            tlv(out, 2, &[reason.to_wire()]);
        }
        GameMsg::PathSwitch {
            flow_id,
            op,
            path,
            reason,
        } => {
            tlv(out, 1, &flow_id.to_le_bytes());
            tlv(out, 2, &[op.to_wire()]);
            if let Some(p) = path {
                tlv_path(out, t, 3, p)?;
            }
            if let Some(r) = reason {
                tlv(out, 4, &[r.to_wire()]);
            }
        }
        GameMsg::PathArrived { flow_id, path } => {
            tlv(out, 1, &flow_id.to_le_bytes());
            tlv_path(out, t, 2, path)?;
        }
        GameMsg::PathReport { peer, paths } => {
            if paths.len() > MAX_REPORT_PATHS {
                return Err(bad(t, 2));
            }
            tlv(out, 1, &peer.0);
            for e in paths {
                let (pv, plen) = e.path.encode().ok_or(bad(t, 2))?;
                let mut v = [0u8; 1 + 33 + STATS_LEN];
                v[0] = plen as u8; // ≤ 33
                v[1..1 + plen].copy_from_slice(&pv[..plen]);
                let s = &mut v[1 + plen..1 + plen + STATS_LEN];
                let mut flags = 0;
                if e.p95_rtt_us.is_some() {
                    flags |= STAT_P95;
                }
                if e.jitter_us.is_some() {
                    flags |= STAT_JITTER;
                }
                if e.throughput_kbps.is_some() {
                    flags |= STAT_KBPS;
                }
                s[0] = flags;
                s[1..3].copy_from_slice(&e.replies.to_le_bytes());
                s[3..5].copy_from_slice(&e.lost.to_le_bytes());
                s[5..7].copy_from_slice(&e.loss_permille.to_le_bytes());
                s[7..11].copy_from_slice(&e.p95_rtt_us.unwrap_or(0).to_le_bytes());
                s[11..15].copy_from_slice(&e.jitter_us.unwrap_or(0).to_le_bytes());
                s[15..19].copy_from_slice(&e.throughput_kbps.unwrap_or(0).to_le_bytes());
                tlv(out, 2, &v[..1 + plen + STATS_LEN]);
            }
        }
        GameMsg::PathMeasure { peer, path, kind } => {
            tlv(out, 1, &peer.0);
            tlv_path(out, t, 2, path)?;
            tlv(out, 3, &[kind.to_wire()]);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- decoding

/// Fixed-width little-endian field readers for one message type.
#[derive(Clone, Copy)]
struct F(Field);

impl F {
    fn u8(self, tag: u8, v: &[u8]) -> Result<u8, ControlError> {
        self.0.u8(tag, v)
    }
    fn u16(self, tag: u8, v: &[u8]) -> Result<u16, ControlError> {
        Ok(u16::from_le_bytes(self.0.fixed(tag, v)?))
    }
    fn u32(self, tag: u8, v: &[u8]) -> Result<u32, ControlError> {
        Ok(u32::from_le_bytes(self.0.fixed(tag, v)?))
    }
    fn u64(self, tag: u8, v: &[u8]) -> Result<u64, ControlError> {
        Ok(u64::from_le_bytes(self.0.fixed(tag, v)?))
    }
    fn key(self, tag: u8, v: &[u8]) -> Result<DeviceKey, ControlError> {
        Ok(DeviceKey(self.0.fixed(tag, v)?))
    }
    fn name(self, tag: u8, v: &[u8]) -> Result<DisplayName, ControlError> {
        Ok(DisplayName(self.0.str(tag, v, MAX_NAME)?.to_owned()))
    }
    fn signature(self, tag: u8, v: &[u8]) -> Result<Signature, ControlError> {
        if !(MIN_SIGNATURE_LEN..=MAX_SIGNATURE_LEN).contains(&v.len()) {
            return Err(self.0.bad(tag));
        }
        Ok(Signature(v.to_vec()))
    }
    fn path(self, tag: u8, v: &[u8]) -> Result<WirePath, ControlError> {
        WirePath::decode(v).map_err(|()| self.0.bad(tag))
    }
    /// Appends a chunk to `buf`, refusing to grow it past `max`.
    fn append(self, tag: u8, buf: &mut Vec<u8>, v: &[u8], max: usize) -> Result<(), ControlError> {
        if buf.len() + v.len() > max {
            return Err(self.0.bad(tag));
        }
        buf.extend_from_slice(v);
        Ok(())
    }
    fn req<T>(self, tag: u8, v: Option<T>) -> Result<T, ControlError> {
        self.0.required(tag, v)
    }
}

/// The proof part (tags 1 and 2) of an administrator message, collected while scanning tags.
#[derive(Default)]
struct ProofTags {
    id: Option<u64>,
    sig: Option<Signature>,
}

impl ProofTags {
    /// Takes tag 1 or 2; `Ok(false)` for any other tag.
    fn take(&mut self, f: F, tag: u8, v: &[u8]) -> Result<bool, ControlError> {
        match tag {
            1 => self.id = Some(f.u64(1, v)?),
            2 => self.sig = Some(f.signature(2, v)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn finish(self, f: F) -> Result<ProofRef, ControlError> {
        Ok(ProofRef {
            challenge_id: f.req(1, self.id)?,
            signature: f.req(2, self.sig)?,
        })
    }
}

/// `path_len u8 ‖ path ‖ stats`; bytes after the stats are ignored. `None` for an unknown path.
fn decode_entry(f: F, v: &[u8]) -> Result<Option<PathEntry>, ControlError> {
    let mut r = Reader::new(v);
    let plen = r.take(1).ok_or(f.0.bad(2))?[0];
    let path = r.take(usize::from(plen)).ok_or(f.0.bad(2))?;
    let stats = r.take(STATS_LEN).ok_or(f.0.bad(2))?;
    let flags = stats[0];
    let at = |i: usize| u16::from_le_bytes([stats[i], stats[i + 1]]);
    let at32 = |i: usize| u32::from_le_bytes([stats[i], stats[i + 1], stats[i + 2], stats[i + 3]]);
    let path = match WirePath::decode(path) {
        Ok(WirePath::Other(_)) => return Ok(None),
        Ok(p) => p,
        Err(()) => return Err(f.0.bad(2)),
    };
    Ok(Some(PathEntry {
        path,
        replies: at(1),
        lost: at(3),
        loss_permille: at(5),
        p95_rtt_us: (flags & STAT_P95 != 0).then(|| at32(7)),
        jitter_us: (flags & STAT_JITTER != 0).then(|| at32(11)),
        throughput_kbps: (flags & STAT_KBPS != 0).then(|| at32(15)),
    }))
}

/// Decodes the body of a game message of type `msg_type` (16–41).
pub(crate) fn decode(msg_type: u8, body: &[u8]) -> Result<GameMsg, ControlError> {
    let f = F(Field { msg_type });
    let fields = Fields {
        r: Reader::new(body),
        msg_type,
    };
    let msg = match msg_type {
        T_DEVICE_ROLE => {
            let mut role = None;
            for field in fields {
                if let (1, v) = field? {
                    role = Some(Role::from_wire(f.u8(1, v)?));
                }
            }
            GameMsg::DeviceRole(f.req(1, role)?)
        }
        T_APP_LIST => {
            let mut apps = Vec::new();
            for field in fields {
                if let (1, v) = field? {
                    // app_id u32 ‖ name_len u8 ‖ name; later bytes are ignored.
                    let mut r = Reader::new(v);
                    let id = r.take(4).ok_or(f.0.bad(1))?;
                    let len = r.take(1).ok_or(f.0.bad(1))?[0];
                    let name = f.name(1, r.take(usize::from(len)).ok_or(f.0.bad(1))?)?;
                    if apps.len() < MAX_APPS {
                        apps.push(AppEntry {
                            app_id: f.u32(1, id)?,
                            name,
                        });
                    }
                }
            }
            GameMsg::AppList(apps)
        }
        T_APP_ICON => {
            let (mut app_id, mut png) = (None, Vec::new());
            for field in fields {
                match field? {
                    (1, v) => app_id = Some(f.u32(1, v)?),
                    (2, v) => f.append(2, &mut png, v, MAX_ICON_BYTES)?,
                    _ => {}
                }
            }
            GameMsg::AppIcon {
                app_id: f.req(1, app_id)?,
                png: Png(png),
            }
        }
        T_PLAY_REQUEST => {
            let (mut app_id, mut want, mut screen) = (None, None, None);
            for field in fields {
                match field? {
                    (1, v) => app_id = Some(f.u32(1, v)?),
                    (2, v) => want = Some(f.u8(2, v)?),
                    (3, v) => screen = Some(f.key(3, v)?),
                    _ => {}
                }
            }
            GameMsg::PlayRequest {
                app_id: f.req(1, app_id)?,
                want_input: f.req(2, want)?,
                screen,
            }
        }
        T_PLAY_RESULT => {
            let (mut app_id, mut granted, mut reason) = (None, None, None);
            for field in fields {
                match field? {
                    (1, v) => app_id = Some(f.u32(1, v)?),
                    (2, v) => granted = Some(f.u8(2, v)?),
                    (3, v) => reason = Some(PlayReason::from_wire(f.u8(3, v)?)),
                    _ => {}
                }
            }
            GameMsg::PlayResult {
                app_id: f.req(1, app_id)?,
                granted: f.req(2, granted)?,
                reason: f.req(3, reason)?,
            }
        }
        T_PLAY_STATE => {
            let (mut app_id, mut state) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => app_id = Some(f.u32(1, v)?),
                    (2, v) => state = Some(PlayStatus::from_wire(f.u8(2, v)?)),
                    _ => {}
                }
            }
            GameMsg::PlayState {
                app_id: f.req(1, app_id)?,
                state: f.req(2, state)?,
            }
        }
        T_PLAY_STOP => {
            let mut app_id = None;
            for field in fields {
                if let (1, v) = field? {
                    app_id = Some(f.u32(1, v)?);
                }
            }
            GameMsg::PlayStop {
                app_id: f.req(1, app_id)?,
            }
        }
        T_INPUT_GRANT => {
            let (mut granted, mut reason) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => granted = Some(f.u8(1, v)?),
                    (2, v) => reason = Some(GrantReason::from_wire(f.u8(2, v)?)),
                    _ => {}
                }
            }
            GameMsg::InputGrant {
                granted: f.req(1, granted)?,
                reason,
            }
        }
        T_PROOF_CHALLENGE => {
            let (mut id, mut purpose, mut nonce) = (None, None, None);
            for field in fields {
                match field? {
                    (1, v) => id = Some(f.u64(1, v)?),
                    (2, v) => purpose = Some(ProofPurpose::from_wire(f.u8(2, v)?)),
                    (3, v) => nonce = Some(Nonce(f.0.fixed(3, v)?)),
                    _ => {}
                }
            }
            GameMsg::ProofChallenge {
                challenge_id: f.req(1, id)?,
                purpose: f.req(2, purpose)?,
                nonce: f.req(3, nonce)?,
            }
        }
        T_PROOF_RESPONSE => {
            let mut proof = ProofTags::default();
            for field in fields {
                let (tag, v) = field?;
                proof.take(f, tag, v)?;
            }
            GameMsg::ProofResponse(proof.finish(f)?)
        }
        T_ADMIN_CHALLENGE_REQUEST => {
            for field in fields {
                field?;
            }
            GameMsg::AdminChallengeRequest
        }
        T_TV_INTRODUCE => {
            let mut proof = ProofTags::default();
            let (mut key, mut token, mut role, mut name, mut port) = (None, None, None, None, None);
            let mut addrs = Vec::new();
            for field in fields {
                let (tag, v) = field?;
                if proof.take(f, tag, v)? {
                    continue;
                }
                match tag {
                    3 => key = Some(f.key(3, v)?),
                    4 => token = Some(Token(f.0.fixed(4, v)?)),
                    5 => role = Some(Role::from_wire(f.u8(5, v)?)),
                    6 => name = Some(f.name(6, v)?),
                    7 => port = Some(f.u16(7, v)?),
                    8 => {
                        if let Some(addr) = f.0.addr(8, v)?
                            && addrs.len() < MAX_ADDRESSES
                        {
                            addrs.push(addr);
                        }
                    }
                    _ => {}
                }
            }
            GameMsg::TvIntroduce(TvIntroduce {
                proof: proof.finish(f)?,
                key: f.req(3, key)?,
                token: f.req(4, token)?,
                role: f.req(5, role)?,
                name,
                port: f.req(7, port)?,
                addrs: Addrs(addrs),
            })
        }
        T_ADMIN_SET_POLICY => {
            let mut proof = ProofTags::default();
            let (mut device, mut app_id, mut view, mut input) = (None, None, None, None);
            for field in fields {
                let (tag, v) = field?;
                if proof.take(f, tag, v)? {
                    continue;
                }
                match tag {
                    3 => device = Some(f.key(3, v)?),
                    4 => app_id = Some(f.u32(4, v)?),
                    5 => view = Some(ViewPolicy::from_wire(f.u8(5, v)?)),
                    6 => {
                        let [kinds, policy] = f.0.fixed(6, v)?;
                        input = Some((kinds, InputPolicy::from_wire(policy)));
                    }
                    _ => {}
                }
            }
            GameMsg::AdminSetPolicy(AdminPolicy {
                proof: proof.finish(f)?,
                device: f.req(3, device)?,
                app_id: f.req(4, app_id)?,
                view,
                input,
            })
        }
        T_ADMIN_FORGET => {
            let mut proof = ProofTags::default();
            let mut device = None;
            for field in fields {
                let (tag, v) = field?;
                if !proof.take(f, tag, v)? && tag == 3 {
                    device = Some(f.key(3, v)?);
                }
            }
            GameMsg::AdminForget {
                proof: proof.finish(f)?,
                device: f.req(3, device)?,
            }
        }
        T_ADMIN_RESULT => {
            let (mut action, mut code) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => action = Some(AdminAction::from_wire(f.u8(1, v)?)),
                    (2, v) => code = Some(AdminCode::from_wire(f.u8(2, v)?)),
                    _ => {}
                }
            }
            GameMsg::AdminResult {
                action: f.req(1, action)?,
                code: f.req(2, code)?,
            }
        }
        T_HOME_ADD => {
            let (mut key, mut role, mut name, mut port) = (None, None, None, None);
            let mut addrs = Vec::new();
            for field in fields {
                match field? {
                    (1, v) => key = Some(f.key(1, v)?),
                    (2, v) => role = Some(Role::from_wire(f.u8(2, v)?)),
                    (3, v) => name = Some(f.name(3, v)?),
                    (4, v) => port = Some(f.u16(4, v)?),
                    (5, v) => {
                        if let Some(addr) = f.0.addr(5, v)?
                            && addrs.len() < MAX_ADDRESSES
                        {
                            addrs.push(addr);
                        }
                    }
                    _ => {}
                }
            }
            GameMsg::HomeAdd {
                key: f.req(1, key)?,
                role: f.req(2, role)?,
                name,
                // Addresses without a port are of no use: dropped.
                reach: port.map(|port| Reach {
                    port,
                    addrs: Addrs(addrs),
                }),
            }
        }
        T_HOME_FORGET | T_HOME_FORGET_ACK => {
            let mut key = None;
            for field in fields {
                if let (1, v) = field? {
                    key = Some(f.key(1, v)?);
                }
            }
            let key = f.req(1, key)?;
            if msg_type == T_HOME_FORGET {
                GameMsg::HomeForget { key }
            } else {
                GameMsg::HomeForgetAck { key }
            }
        }
        T_VIDEO_OFFER => {
            let (mut decoders, mut screen) = (Vec::new(), None);
            for field in fields {
                match field? {
                    (1, v) => {
                        // Longer entries come from a newer version: the extra bytes are ignored.
                        let d = v.get(..DECODER_LEN).ok_or(f.0.bad(1))?;
                        if decoders.len() < MAX_DECODERS {
                            decoders.push(DecoderLimits {
                                codec: VideoCodec::from_wire(d[0]),
                                max_width: u16::from_le_bytes([d[1], d[2]]),
                                max_height: u16::from_le_bytes([d[3], d[4]]),
                                max_fps: d[5],
                                low_latency: d[6] & 1 != 0,
                            });
                        }
                    }
                    (2, v) => {
                        let [w0, w1, h0, h1] = f.0.fixed(2, v)?;
                        screen = Some((u16::from_le_bytes([w0, w1]), u16::from_le_bytes([h0, h1])));
                    }
                    _ => {}
                }
            }
            GameMsg::VideoOffer { decoders, screen }
        }
        T_VIDEO_CONFIG => {
            let (mut stream_id, mut codec, mut width, mut height, mut fps) =
                (None, None, None, None, None);
            let mut config = Vec::new();
            for field in fields {
                match field? {
                    (1, v) => stream_id = Some(f.u8(1, v)?),
                    (2, v) => codec = Some(VideoCodec::from_wire(f.u8(2, v)?)),
                    (3, v) => width = Some(f.u16(3, v)?),
                    (4, v) => height = Some(f.u16(4, v)?),
                    (5, v) => fps = Some(f.u8(5, v)?),
                    (6, v) => f.append(6, &mut config, v, MAX_CODEC_CONFIG)?,
                    _ => {}
                }
            }
            GameMsg::VideoConfig(VideoConfig {
                stream_id: f.req(1, stream_id)?,
                codec: f.req(2, codec)?,
                width: f.req(3, width)?,
                height: f.req(4, height)?,
                fps: f.req(5, fps)?,
                codec_config: config,
            })
        }
        T_KEYFRAME_REQUEST => {
            let mut stream_id = None;
            for field in fields {
                if let (1, v) = field? {
                    stream_id = Some(f.u8(1, v)?);
                }
            }
            GameMsg::KeyframeRequest {
                stream_id: f.req(1, stream_id)?,
            }
        }
        T_FLOW_OPEN => {
            let (mut id, mut kind, mut source, mut sink) = (None, None, None, None);
            for field in fields {
                match field? {
                    (1, v) => id = Some(f.u32(1, v)?),
                    (2, v) => kind = Some(FlowKind::from_wire(f.u8(2, v)?)),
                    (3, v) => source = Some(f.key(3, v)?),
                    (4, v) => sink = Some(f.key(4, v)?),
                    _ => {}
                }
            }
            GameMsg::FlowOpen {
                flow_id: f.req(1, id)?,
                kind: f.req(2, kind)?,
                source: f.req(3, source)?,
                sink: f.req(4, sink)?,
            }
        }
        T_FLOW_CLOSE => {
            let (mut id, mut reason) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => id = Some(f.u32(1, v)?),
                    (2, v) => reason = Some(FlowCloseReason::from_wire(f.u8(2, v)?)),
                    _ => {}
                }
            }
            GameMsg::FlowClose {
                flow_id: f.req(1, id)?,
                reason: f.req(2, reason)?,
            }
        }
        T_PATH_SWITCH => {
            let (mut id, mut op, mut path, mut reason) = (None, None, None, None);
            for field in fields {
                match field? {
                    (1, v) => id = Some(f.u32(1, v)?),
                    (2, v) => op = Some(PathOp::from_wire(f.u8(2, v)?)),
                    (3, v) => path = Some(f.path(3, v)?),
                    (4, v) => reason = Some(SwitchReason::from_wire(f.u8(4, v)?)),
                    _ => {}
                }
            }
            GameMsg::PathSwitch {
                flow_id: f.req(1, id)?,
                op: f.req(2, op)?,
                path,
                reason,
            }
        }
        T_PATH_ARRIVED => {
            let (mut id, mut path) = (None, None);
            for field in fields {
                match field? {
                    (1, v) => id = Some(f.u32(1, v)?),
                    (2, v) => path = Some(f.path(2, v)?),
                    _ => {}
                }
            }
            GameMsg::PathArrived {
                flow_id: f.req(1, id)?,
                path: f.req(2, path)?,
            }
        }
        T_PATH_REPORT => {
            let (mut peer, mut paths) = (None, Vec::new());
            for field in fields {
                match field? {
                    (1, v) => peer = Some(f.key(1, v)?),
                    (2, v) => {
                        if let Some(e) = decode_entry(f, v)?
                            && paths.len() < MAX_REPORT_PATHS
                        {
                            paths.push(e);
                        }
                    }
                    _ => {}
                }
            }
            GameMsg::PathReport {
                peer: f.req(1, peer)?,
                paths,
            }
        }
        T_PATH_MEASURE => {
            let (mut peer, mut path, mut kind) = (None, None, None);
            for field in fields {
                match field? {
                    (1, v) => peer = Some(f.key(1, v)?),
                    (2, v) => path = Some(f.path(2, v)?),
                    (3, v) => kind = Some(MeasureKind::from_wire(f.u8(3, v)?)),
                    _ => {}
                }
            }
            GameMsg::PathMeasure {
                peer: f.req(1, peer)?,
                path: f.req(2, path)?,
                kind: f.req(3, kind)?,
            }
        }
        // `is_game_type` keeps other types away; this arm only satisfies the match.
        other => return Err(bad(other, 0)),
    };
    Ok(msg)
}

#[cfg(test)]
mod tests;
