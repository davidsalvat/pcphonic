//! Formats shared between the PC and the phone. No I/O.

pub mod module;
pub mod pairing;
pub mod wire;

pub use module::{Delivery, ModuleId};
pub use pairing::{PairingError, PairingInfo};
pub use wire::{AudioHeader, Packet, WireError};
