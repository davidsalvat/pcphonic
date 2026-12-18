//! Formats shared between the PC and the phone. No I/O.

pub mod module;
pub mod pairing;

pub use module::{Delivery, ModuleId};
pub use pairing::{PairingError, PairingInfo};
