//! Administrator actions from the phone, adding a TV or car, and forgetting a device across the
//! home (§6.6, §14.5, §18.2).

use crate::admission::{PcNotice, Sink};
use crate::proof::AdminProof;
use crate::session::SessionId;
use crate::state::Revocation;
use crate::{
    Access, AccessError, AppId, DeviceKey, DisplayName, InputPolicy, InputRights, Role, ViewPolicy,
};

/// Who asks for an action: the PC's own UI, or an administrator phone with a fresh proof.
#[derive(Debug)]
pub enum Actor {
    /// The PC's own UI (after Windows Hello).
    Pc,
    /// An administrator phone, with the proof it just gave.
    Admin(AdminProof),
}

/// A TV or car was added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Introduced {
    /// What to tell the PC owner (no blocking prompt, D8).
    pub notice: PcNotice,
    /// Every other device of the home that must learn the new key (§18.2), sorted. The new
    /// device and the administrator phone that introduces it are not listed.
    pub introduce_to: Vec<DeviceKey>,
}

/// A device was forgotten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forgotten {
    /// The forgotten device.
    pub removed: DeviceKey,
    /// Every remaining device, sorted: each must drop the key (now, or on its next contact).
    pub notify: Vec<DeviceKey>,
    /// Sessions that ended: the device's own, and every session shown on it.
    pub ended: Vec<SessionId>,
}

impl Access {
    /// Checks that the phone behind a proof is still an unlocked administrator (it may have been
    /// demoted or locked since it signed).
    fn check_proof(&self, proof: &AdminProof) -> Result<DeviceKey, AccessError> {
        let device = proof.device();
        let record = self.device(&device).ok_or(AccessError::UnknownDevice)?;
        if record.admin_key.is_none() {
            return Err(AccessError::NotAdministrator);
        }
        if record.locked {
            return Err(AccessError::LockedOut);
        }
        Ok(device)
    }

    /// An administrator phone adds a TV or car it paired by QR (§14.5). The PC is only notified.
    ///
    /// # Errors
    /// [`AccessError::WrongRole`] unless `role` is `Screen` or `Car`; [`AccessError::NotAdministrator`]
    /// or [`AccessError::LockedOut`] for the proof's phone; [`AccessError::AlreadyPaired`];
    /// [`AccessError::Revoked`] for a forgotten key (only the PC pairs it again).
    pub fn add_screen(
        &mut self,
        proof: AdminProof,
        screen: DeviceKey,
        role: Role,
        name: DisplayName,
    ) -> Result<Introduced, AccessError> {
        if !matches!(role, Role::Screen | Role::Car) {
            return Err(AccessError::WrongRole);
        }
        let admin = self.check_proof(&proof)?;
        if self.is_revoked(&screen) {
            return Err(AccessError::Revoked);
        }
        self.pair_device(screen, role, name)?;
        let introduce_to = self.sorted_devices(|k| k != screen && k != admin);
        Ok(Introduced {
            notice: PcNotice::ScreenAdded { screen },
            introduce_to,
        })
    }

    /// Changes whether a phone may view an application, from an administrator phone (§6.6). Same
    /// rules as [`Access::pc_set_view_policy`].
    ///
    /// # Errors
    /// The proof errors of [`Access::add_screen`] and those of the PC setter.
    pub fn admin_set_view_policy(
        &mut self,
        proof: AdminProof,
        device: DeviceKey,
        app: AppId,
        policy: ViewPolicy,
    ) -> Result<(), AccessError> {
        self.check_proof(&proof)?;
        self.pc_set_view_policy(device, app, policy)
    }

    /// Changes input policies from an administrator phone (§6.6). Same rules as
    /// [`Access::pc_set_input_policy`]; no phone call can change a role.
    ///
    /// # Errors
    /// The proof errors of [`Access::add_screen`] and those of the PC setter.
    pub fn admin_set_input_policy(
        &mut self,
        proof: AdminProof,
        device: DeviceKey,
        app: AppId,
        kinds: InputRights,
        policy: InputPolicy,
    ) -> Result<(), AccessError> {
        self.check_proof(&proof)?;
        self.pc_set_input_policy(device, app, kinds, policy)
    }

    /// "Olvidar": removes a device and both its keys, its grants, its pending requests and
    /// challenges, ends its sessions and every session shown on it, and records a tombstone that
    /// every remaining device must learn (§18.2).
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`]; for [`Actor::Admin`], the proof errors of
    /// [`Access::add_screen`].
    pub fn forget(&mut self, actor: Actor, device: DeviceKey) -> Result<Forgotten, AccessError> {
        if let Actor::Admin(proof) = &actor {
            self.check_proof(proof)?;
        }
        if self.device(&device).is_none() {
            return Err(AccessError::UnknownDevice);
        }
        self.state.devices.retain(|d| d.key != device);
        self.state.grants.retain(|g| g.device != device);
        self.drop_pending_of(&device);
        self.drop_pending_shown_on(&device);
        self.drop_challenge_of(&device);

        let mut ended = Vec::new();
        self.runtime.sessions.retain(|s| {
            let gone = s.device == device || s.sink == Sink::Screen(device);
            if gone {
                ended.push(s.id);
            }
            !gone
        });

        for r in &mut self.state.revocations {
            r.pending.retain(|k| *k != device);
        }
        let notify = self.sorted_devices(|_| true);
        self.state.revocations.retain(|r| r.removed != device);
        self.state.revocations.push(Revocation {
            removed: device,
            pending: notify.clone(),
        });
        Ok(Forgotten {
            removed: device,
            notify,
            ended,
        })
    }

    /// Whether a device was forgotten (and not paired again since).
    #[must_use]
    pub fn is_revoked(&self, key: &DeviceKey) -> bool {
        self.state.revocations.iter().any(|r| r.removed == *key)
    }

    /// The forgotten devices that `device` has not yet been told about (on its next contact).
    #[must_use]
    pub fn pending_revocations_for(&self, device: &DeviceKey) -> Vec<DeviceKey> {
        self.state
            .revocations
            .iter()
            .filter(|r| r.pending.contains(device))
            .map(|r| r.removed)
            .collect()
    }

    /// `by` confirmed it dropped `removed`'s key.
    pub fn ack_revocation(&mut self, by: DeviceKey, removed: DeviceKey) {
        for r in self
            .state
            .revocations
            .iter_mut()
            .filter(|r| r.removed == removed)
        {
            r.pending.retain(|k| *k != by);
        }
    }

    fn sorted_devices(&self, keep: impl Fn(DeviceKey) -> bool) -> Vec<DeviceKey> {
        let mut keys: Vec<DeviceKey> = self
            .state
            .devices
            .iter()
            .map(|d| d.key)
            .filter(|k| keep(*k))
            .collect();
        keys.sort();
        keys
    }
}
