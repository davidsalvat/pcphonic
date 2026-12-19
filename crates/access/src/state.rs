//! What the desktop app persists: the home's devices, shared applications, grants, lockout
//! counters and revocations.

use serde::{Deserialize, Serialize};

use crate::{AdminPublicKey, AppGrants, AppId, AppIdentity, DeviceKey, DisplayName, Role};

/// Version of [`AccessState`]'s saved form. A state of any other version is refused, never loaded
/// with fields silently dropped.
pub const STATE_VERSION: u32 = 1;

/// The whole persisted access model of one PC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessState {
    /// [`STATE_VERSION`] when written.
    pub version: u32,
    /// The PC's own key.
    pub pc: DeviceKey,
    /// Every paired device except the PC.
    pub devices: Vec<DeviceRecord>,
    /// Every shared application.
    pub apps: Vec<SharedApp>,
    /// Non-default grants per (device, application).
    pub grants: Vec<GrantRecord>,
    /// Forgotten devices, and who still has to learn it (§18.2).
    pub revocations: Vec<Revocation>,
    /// The next [`AppId`]; ids are never reused.
    pub next_app_id: u32,
}

/// One paired device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Its identity.
    pub key: DeviceKey,
    /// Phone, screen or car.
    pub role: Role,
    /// The name the user gave it.
    pub name: DisplayName,
    /// Present exactly when the device is an administrator.
    pub admin_key: Option<AdminPublicKey>,
    /// Failed administrator proofs in a row.
    pub failed_proofs: u8,
    /// Input locked until the PC confirms the device again (§6.6).
    pub locked: bool,
}

/// One shared application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedApp {
    /// Its id.
    pub id: AppId,
    /// Its executable's identity.
    pub identity: AppIdentity,
}

/// The grants of one device for one application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRecord {
    /// The device.
    pub device: DeviceKey,
    /// The application.
    pub app: AppId,
    /// Its policies.
    pub grants: AppGrants,
}

/// A forgotten device (a tombstone, kept for good) and the devices that have not yet learnt it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revocation {
    /// The forgotten device.
    pub removed: DeviceKey,
    /// Devices still to be told, on their next contact.
    pub pending: Vec<DeviceKey>,
}
