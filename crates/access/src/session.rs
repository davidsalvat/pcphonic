//! Live sessions: who is playing what, with which input.

use crate::admission::Sink;
use crate::{Access, AccessError, AppId, DeviceKey, InputRights};

/// Identifies one live session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);

/// One admitted play session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// Its id.
    pub id: SessionId,
    /// The phone that started it (and owns any input).
    pub device: DeviceKey,
    /// The shared application.
    pub app: AppId,
    /// Where the picture goes.
    pub sink: Sink,
    /// The input kinds granted at admission, narrowed live by the PC.
    pub granted: InputRights,
    /// Whether the phone reaches the PC away from home (through the relay).
    pub away: bool,
    /// When it was admitted.
    pub started_us: u64,
    /// The last administrator proof (or the admission).
    pub last_proof_us: u64,
    /// The last accepted input event (or the last proof).
    pub last_input_us: u64,
    /// Input stopped by the PC owner's local override (§6.3).
    pub suspended: bool,
}

impl Access {
    /// A live session.
    #[must_use]
    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.runtime.sessions.iter().find(|s| s.id == id)
    }

    /// The session that holds input, if any: at most one per PC (§6.1 ruling).
    #[must_use]
    pub fn input_holder(&self) -> Option<SessionId> {
        self.runtime
            .sessions
            .iter()
            .find(|s| !s.granted.is_empty())
            .map(|s| s.id)
    }

    /// Ends a session (the phone stopped, or "Detener" on the PC).
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`].
    pub fn end_session(&mut self, id: SessionId) -> Result<(), AccessError> {
        let before = self.runtime.sessions.len();
        self.runtime.sessions.retain(|s| s.id != id);
        if self.runtime.sessions.len() == before {
            return Err(AccessError::UnknownSession);
        }
        Ok(())
    }
}
