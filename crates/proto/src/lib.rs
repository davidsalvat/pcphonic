//! Formats shared between the PC and the phone. No I/O.
//!
//! Phase 2: [`pairing`] (QR v2), [`control`] (control stream), [`datagram`] (QUIC datagrams),
//! [`probe`] (discovery), [`pc_id`] and [`version`]. Phase 1: [`wire`] (retired after task 8b).
//! Game streaming (minor ≥ 4): [`game_control`] (control types 16–41) and [`game_datagram`].

pub mod control;
mod cursor;
pub mod datagram;
pub mod game_control;
pub mod game_datagram;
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
    CODEC_PCM_I16LE, Datagram, DatagramError, MIC_EVENT_LEN, MIC_HEADER_LEN, MicEvent, MicHeader,
};
pub use game_control::GameMsg;
pub use game_datagram::GameDatagram;
pub use module::{Delivery, ModuleId, RESERVED_INPUT_MODULE};
pub use pairing::{
    MAX_PAIRING_ADDRS, PAIRING_BASE, PAIRING_FORMAT, PairingError, PairingInfo, is_lan_addr,
};
pub use pc_id::PcId;
pub use probe::{Discovery, ProbeError, decode_discovery, encode_discovery};
pub use version::{
    DISCOVERY_PORT, GAME_MIN_MINOR, MIC_EVENT_MIN_MINOR, Majors, PROTO_MINOR, QUIC_PORT,
    SUPPORTED_MAJORS, alpn, pc_takes_mic_events, peer_takes_game,
};
pub use wire::{AudioHeader, Packet, WireError};
