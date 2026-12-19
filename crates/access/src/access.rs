//! [`Access`]: the persisted state plus the runtime tables, and the registry and grant methods.

use crate::admission::Pending;
use crate::proof::Outstanding;
use crate::session::Session;
use crate::state::{AccessState, DeviceRecord, GrantRecord, STATE_VERSION, SharedApp};
use crate::{
    AccessError, AdminPublicKey, AppCheck, AppGrants, AppId, AppIdentity, DeviceKey, DisplayName,
    InputPolicy, InputRights, Role, ViewPolicy,
};

/// Tables that live only while the PC app runs: never persisted.
#[derive(Debug, Default)]
pub(crate) struct Runtime {
    /// At most one per device.
    pub(crate) challenges: Vec<Outstanding>,
    pub(crate) next_challenge: u64,
    /// Play requests not yet decided, oldest first.
    pub(crate) pending: Vec<Pending>,
    pub(crate) next_request: u64,
    /// Live sessions.
    pub(crate) sessions: Vec<Session>,
    pub(crate) next_session: u64,
}

/// The PC's access model: the one owner of every rule in this crate.
#[derive(Debug)]
pub struct Access {
    pub(crate) state: AccessState,
    pub(crate) runtime: Runtime,
}

impl Access {
    /// An empty home around the PC `pc`.
    #[must_use]
    pub fn new(pc: DeviceKey) -> Self {
        Self {
            state: AccessState {
                version: STATE_VERSION,
                pc,
                devices: Vec::new(),
                apps: Vec::new(),
                grants: Vec::new(),
                revocations: Vec::new(),
                next_app_id: 1,
            },
            runtime: Runtime::default(),
        }
    }

    /// Restores a saved state; nothing pending survives a restart except lockouts.
    ///
    /// # Errors
    /// [`AccessError::UnsupportedStateVersion`] when the state was written by another version.
    pub fn from_state(state: AccessState) -> Result<Self, AccessError> {
        if state.version != STATE_VERSION {
            return Err(AccessError::UnsupportedStateVersion(state.version));
        }
        Ok(Self {
            state,
            runtime: Runtime::default(),
        })
    }

    /// The state to persist.
    #[must_use]
    pub fn state(&self) -> &AccessState {
        &self.state
    }

    /// The PC's own key.
    #[must_use]
    pub fn pc(&self) -> DeviceKey {
        self.state.pc
    }

    /// Adds a device after QR pairing on the PC. It never starts as an administrator (D3).
    ///
    /// # Errors
    /// [`AccessError::AlreadyPaired`] when the key is already in the home (or is the PC's own).
    pub fn pair_device(
        &mut self,
        key: DeviceKey,
        role: Role,
        name: DisplayName,
    ) -> Result<(), AccessError> {
        if key == self.state.pc || self.device(&key).is_some() {
            return Err(AccessError::AlreadyPaired);
        }
        // A fresh QR pairing on the PC of a forgotten device: it starts as a new device.
        self.state.revocations.retain(|r| r.removed != key);
        self.state.devices.push(DeviceRecord {
            key,
            role,
            name,
            admin_key: None,
            failed_proofs: 0,
            locked: false,
        });
        Ok(())
    }

    /// A paired device's record.
    #[must_use]
    pub fn device(&self, key: &DeviceKey) -> Option<&DeviceRecord> {
        self.state.devices.iter().find(|d| d.key == *key)
    }

    pub(crate) fn device_mut(&mut self, key: &DeviceKey) -> Result<&mut DeviceRecord, AccessError> {
        self.state
            .devices
            .iter_mut()
            .find(|d| d.key == *key)
            .ok_or(AccessError::UnknownDevice)
    }

    /// Whether the device is an administrator phone.
    #[must_use]
    pub fn is_administrator(&self, key: &DeviceKey) -> bool {
        self.device(key).is_some_and(|d| d.admin_key.is_some())
    }

    /// Makes a phone an administrator with the public key its Keystore created (§6.6). Replaces an
    /// older administrator key (for example after Keystore invalidated it).
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`], [`AccessError::WrongRole`] for a screen or car,
    /// [`AccessError::InvalidPublicKey`].
    pub fn pc_set_administrator(
        &mut self,
        key: DeviceKey,
        admin_spki_der: &[u8],
    ) -> Result<(), AccessError> {
        let device = self.device_mut(&key)?;
        if device.role != Role::Phone {
            return Err(AccessError::WrongRole);
        }
        device.admin_key = Some(AdminPublicKey::from_spki_der(admin_spki_der)?);
        Ok(())
    }

    /// Makes an administrator a normal phone again: its key is dropped and every input policy of
    /// that phone becomes `No`.
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`].
    pub fn pc_clear_administrator(&mut self, key: DeviceKey) -> Result<(), AccessError> {
        self.device_mut(&key)?.admin_key = None;
        for record in self.state.grants.iter_mut().filter(|g| g.device == key) {
            record.grants.set_kinds(InputRights::ALL, InputPolicy::No);
        }
        self.narrow_sessions(|s| s.device == key, InputRights::ALL);
        self.drop_pending_of(&key);
        self.drop_challenge_of(&key);
        Ok(())
    }

    /// Shares an application. The same (normalized) path already shared keeps its id.
    pub fn pc_share_app(&mut self, identity: AppIdentity) -> AppId {
        if let Some(app) = self
            .state
            .apps
            .iter()
            .find(|a| a.identity.path() == identity.path())
        {
            return app.id;
        }
        let id = AppId(self.state.next_app_id);
        self.state.next_app_id = self.state.next_app_id.saturating_add(1);
        self.state.apps.push(SharedApp { id, identity });
        id
    }

    /// Stops sharing an application and drops every grant for it.
    ///
    /// # Errors
    /// [`AccessError::UnknownApp`].
    pub fn pc_unshare_app(&mut self, app: AppId) -> Result<(), AccessError> {
        let before = self.state.apps.len();
        self.state.apps.retain(|a| a.id != app);
        if self.state.apps.len() == before {
            return Err(AccessError::UnknownApp);
        }
        self.state.grants.retain(|g| g.app != app);
        self.drop_pending_for_app(app);
        self.runtime.sessions.retain(|s| s.app != app);
        Ok(())
    }

    /// Checks the executable the desktop just found for a shared application (called each time it
    /// finds the shared process). `Updated` keeps the grants; `AskAgain` turns every `Yes` for this
    /// application into `Ask`, so the PC asks again before anything runs unattended. Both store
    /// `seen` as the new identity.
    ///
    /// # Errors
    /// [`AccessError::UnknownApp`].
    pub fn pc_check_app(
        &mut self,
        app: AppId,
        seen: &AppIdentity,
    ) -> Result<AppCheck, AccessError> {
        let shared = self
            .state
            .apps
            .iter_mut()
            .find(|a| a.id == app)
            .ok_or(AccessError::UnknownApp)?;
        let check = shared.identity.compare(seen);
        if check == AppCheck::Same {
            return Ok(check);
        }
        shared.identity = seen.clone();
        if check == AppCheck::AskAgain {
            // A different executable may be a different program: no input until the PC grants it
            // again, even for kinds granted "this time" by a prompt.
            self.narrow_sessions(|s| s.app == app, InputRights::ALL);
            self.drop_pending_for_app(app);
            for record in self.state.grants.iter_mut().filter(|g| g.app == app) {
                let g = &mut record.grants;
                if g.view == ViewPolicy::Yes {
                    g.view = ViewPolicy::Ask;
                }
                let yes = g.kinds_with(InputPolicy::Yes);
                g.set_kinds(yes, InputPolicy::Ask);
            }
        }
        Ok(check)
    }

    pub(crate) fn app(&self, app: AppId) -> Option<&SharedApp> {
        self.state.apps.iter().find(|a| a.id == app)
    }

    /// The grants of one device for one application (the defaults when none were set).
    #[must_use]
    pub fn grants(&self, device: &DeviceKey, app: AppId) -> AppGrants {
        self.state
            .grants
            .iter()
            .find(|g| g.device == *device && g.app == app)
            .map(|g| g.grants)
            .unwrap_or_default()
    }

    pub(crate) fn grants_mut(&mut self, device: DeviceKey, app: AppId) -> &mut AppGrants {
        let index = match self
            .state
            .grants
            .iter()
            .position(|g| g.device == device && g.app == app)
        {
            Some(i) => i,
            None => {
                self.state.grants.push(GrantRecord {
                    device,
                    app,
                    grants: AppGrants::default(),
                });
                self.state.grants.len() - 1
            }
        };
        &mut self.state.grants[index].grants
    }

    /// Checks that `device` is a paired phone and `app` is shared.
    fn grantable(&self, device: &DeviceKey, app: AppId) -> Result<&DeviceRecord, AccessError> {
        let record = self.device(device).ok_or(AccessError::UnknownDevice)?;
        if record.role != Role::Phone {
            return Err(AccessError::WrongRole);
        }
        if self.app(app).is_none() {
            return Err(AccessError::UnknownApp);
        }
        Ok(record)
    }

    /// Sets whether a phone may view an application. `No` also ends that phone's live sessions
    /// of it.
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`], [`AccessError::WrongRole`] for a screen or car,
    /// [`AccessError::UnknownApp`].
    pub fn pc_set_view_policy(
        &mut self,
        device: DeviceKey,
        app: AppId,
        policy: ViewPolicy,
    ) -> Result<(), AccessError> {
        self.grantable(&device, app)?;
        self.grants_mut(device, app).view = policy;
        if policy == ViewPolicy::No {
            self.drop_pending_for(device, app);
            self.runtime
                .sessions
                .retain(|s| !(s.device == device && s.app == app));
        }
        Ok(())
    }

    /// Sets the policy of some input kinds. `Ask` and `Yes` only for administrators; `No` always.
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`], [`AccessError::WrongRole`], [`AccessError::UnknownApp`],
    /// [`AccessError::NotAdministrator`].
    pub fn pc_set_input_policy(
        &mut self,
        device: DeviceKey,
        app: AppId,
        kinds: InputRights,
        policy: InputPolicy,
    ) -> Result<(), AccessError> {
        let record = self.grantable(&device, app)?;
        if policy != InputPolicy::No && record.admin_key.is_none() {
            return Err(AccessError::NotAdministrator);
        }
        self.grants_mut(device, app).set_kinds(kinds, policy);
        if policy == InputPolicy::No {
            self.narrow_sessions(|s| s.device == device && s.app == app, kinds);
        }
        Ok(())
    }
}
