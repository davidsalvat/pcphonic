//! Formats shared between the PC and the phone. No I/O.
//!
//! Phase 2: [`pairing`] (QR v2), [`control`] (control stream), [`datagram`] (QUIC datagrams),
//! [`probe`] (discovery), [`pc_id`] and [`version`]. Phase 1: [`wire`] (retired after task 8b).

pub mod control;
mod cursor;
pub mod datagram;
pub mod module;
pub mod pairing;
pub mod pc_id;
pub mod probe;
pub mod version;
pub mod wire;

pub use control::{
    ByeReason, ControlError, ControlMsg, Decoded, Hello, MAX_BODY, ModState, ModuleOpen, PairCode,
    decode_frame, encode_frame,
};
pub use datagram::{
    CODEC_PCM_I16LE, Datagram, DatagramError, KIND_POSE_SAMPLE, MIC_EVENT_LEN, MIC_HEADER_LEN,
    MicEvent, MicHeader, POSE_SAMPLE_LEN, PoseSample, encode_pose, pose_flags,
};
pub use module::{Delivery, ModuleId};
pub use pairing::{
    MAX_PAIRING_ADDRS, PAIRING_BASE, PAIRING_FORMAT, PairingError, PairingInfo, is_lan_addr,
};
pub use pc_id::PcId;
pub use probe::{Discovery, ProbeError, decode_discovery, encode_discovery};
pub use version::{
    DISCOVERY_PORT, MIC_EVENT_MIN_MINOR, Majors, POSE_MIN_MINOR, PROTO_MINOR, QUIC_PORT,
    SUPPORTED_MAJORS, alpn, pc_takes_mic_events, pose_allowed,
};
pub use wire::{AudioHeader, Packet, WireError};
