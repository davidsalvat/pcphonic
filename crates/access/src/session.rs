//! Live sessions: who is playing what, with which input.

use crate::admission::Sink;
use crate::proof::{Challenge, ChallengeId, NonceSource, ProofPurpose};
use crate::timing::{AWAY_IDLE_REAUTH_US, AWAY_PERIODIC_REAUTH_US};
use crate::{Access, AccessError, AppId, DeviceKey, InputRights};

/// Why an away session needs a new proof (§6.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReauthReason {
    /// 10 min without input.
    Idle,
    /// 60 min since the last proof.
    Periodic,
}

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

impl Access {
    pub(crate) fn session_mut(&mut self, id: SessionId) -> Result<&mut Session, AccessError> {
        self.runtime
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(AccessError::UnknownSession)
    }

    /// Every live session.
    pub fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.runtime.sessions.iter()
    }

    /// Removes `kinds` from every live session matching `which`.
    pub(crate) fn narrow_sessions(&mut self, which: impl Fn(&Session) -> bool, kinds: InputRights) {
        for s in self.runtime.sessions.iter_mut().filter(|s| which(s)) {
            s.granted = s.granted.difference(kinds);
        }
    }

    /// Whether a new administrator proof is due before more input (§6.6). At home: never (one
    /// proof per session). Away: every 60 min, and after 10 min without input. Only sessions with
    /// input can be due. A clock that stepped backwards makes nothing due.
    #[must_use]
    pub fn reauth_due(&self, session: SessionId, now_us: u64) -> Option<ReauthReason> {
        let s = self.session(session)?;
        if !s.away || s.granted.is_empty() {
            return None;
        }
        if now_us.saturating_sub(s.last_proof_us) >= AWAY_PERIODIC_REAUTH_US {
            return Some(ReauthReason::Periodic);
        }
        let last_activity = s.last_input_us.max(s.last_proof_us);
        if now_us.saturating_sub(last_activity) >= AWAY_IDLE_REAUTH_US {
            return Some(ReauthReason::Idle);
        }
        None
    }

    /// Records an accepted input event. Input arriving after a re-proof became due does not
    /// refresh the idle clock.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`], [`AccessError::ReauthRequired`].
    pub fn record_input(&mut self, session: SessionId, now_us: u64) -> Result<(), AccessError> {
        if self.session(session).is_none() {
            return Err(AccessError::UnknownSession);
        }
        if self.reauth_due(session, now_us).is_some() {
            return Err(AccessError::ReauthRequired);
        }
        let s = self.session_mut(session)?;
        s.last_input_us = s.last_input_us.max(now_us);
        Ok(())
    }

    /// Sends the session's phone a re-proof challenge. `device` is the authenticated sender: only
    /// the session's own phone may ask.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`], and the challenge errors (`NotAdministrator`,
    /// `LockedOut`, `Randomness`).
    pub fn begin_reauth(
        &mut self,
        device: DeviceKey,
        session: SessionId,
        now_us: u64,
        rng: &mut dyn NonceSource,
    ) -> Result<Challenge, AccessError> {
        self.own_session(device, session)?;
        self.issue_challenge(device, ProofPurpose::Reauth, now_us, rng)
    }

    /// The phone's re-proof. Success restarts both clocks; failures count toward the lockout.
    /// `device` is the authenticated sender: another device gets `UnknownSession`, uncounted.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`] and the proof errors.
    pub fn submit_reauth(
        &mut self,
        device: DeviceKey,
        session: SessionId,
        challenge: ChallengeId,
        signature: &[u8],
        now_us: u64,
    ) -> Result<(), AccessError> {
        self.own_session(device, session)?;
        self.verify_proof(device, challenge, ProofPurpose::Reauth, signature, now_us)?;
        let s = self.session_mut(session)?;
        s.last_proof_us = s.last_proof_us.max(now_us);
        s.last_input_us = s.last_input_us.max(now_us);
        Ok(())
    }

    /// The input kinds the PC accepts from this session right now; the input gate asks before
    /// every event. `NONE` when the session is unknown or suspended, its phone is locked or no
    /// longer an administrator, or a re-proof is due. Viewing continues regardless.
    #[must_use]
    pub fn effective_input(&self, session: SessionId, now_us: u64) -> InputRights {
        let Some(s) = self.session(session) else {
            return InputRights::NONE;
        };
        let trusted = self
            .device(&s.device)
            .is_some_and(|d| d.admin_key.is_some() && !d.locked);
        if s.suspended || !trusted || self.reauth_due(session, now_us).is_some() {
            return InputRights::NONE;
        }
        s.granted
    }

    /// The session's path changed to or from the relay. Timings apply from the stored clocks, so a
    /// long home session that goes away can be due at once.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`].
    pub fn set_away(&mut self, session: SessionId, away: bool) -> Result<(), AccessError> {
        self.session_mut(session)?.away = away;
        Ok(())
    }

    /// The PC owner's local override (§6.3): input stops at once, viewing continues.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`].
    pub fn pc_suspend_input(&mut self, session: SessionId) -> Result<(), AccessError> {
        self.session_mut(session)?.suspended = true;
        Ok(())
    }

    /// Ends the local override. A due re-proof is still due.
    ///
    /// # Errors
    /// [`AccessError::UnknownSession`].
    pub fn pc_resume_input(&mut self, session: SessionId) -> Result<(), AccessError> {
        self.session_mut(session)?.suspended = false;
        Ok(())
    }
}

impl Access {
    /// The session exists and belongs to `device`.
    fn own_session(&self, device: DeviceKey, session: SessionId) -> Result<(), AccessError> {
        match self.session(session) {
            Some(s) if s.device == device => Ok(()),
            _ => Err(AccessError::UnknownSession),
        }
    }
}
