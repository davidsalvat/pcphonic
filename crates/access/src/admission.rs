//! Play admission (§12.1 D2): a phone taps "Jugar"; the PC admits it, asks its owner, or asks an
//! administrator phone for a proof first.

use crate::proof::{ChallengeId, NonceSource, ProofPurpose};
use crate::session::{Session, SessionId};
use crate::timing::{CHALLENGE_TTL_US, PC_PROMPT_TIMEOUT_US};
use crate::{
    Access, AccessError, AppId, Challenge, DeviceKey, InputPolicy, InputRights, Refusal, Role,
    ViewPolicy,
};

/// Identifies one pending play request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

/// Where the picture of a session goes (§14.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sink {
    /// The phone that asked.
    Requester,
    /// A paired TV or car screen; input still belongs to the phone.
    Screen(DeviceKey),
}

/// A phone's play request.
#[derive(Clone, Copy, Debug)]
pub struct PlayAsk {
    /// The phone asking.
    pub device: DeviceKey,
    /// The shared application.
    pub app: AppId,
    /// The input kinds it wants.
    pub want: InputRights,
    /// Whether it reaches the PC away from home.
    pub away: bool,
    /// Where the picture goes.
    pub sink: Sink,
}

/// Something the PC owner is told without being asked (no blocking prompt).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcNotice {
    /// A phone uses input from away from home (§6.6).
    AwayInput {
        /// The phone.
        device: DeviceKey,
        /// The application.
        app: AppId,
    },
    /// An administrator phone added a TV or car (D8).
    ScreenAdded {
        /// The new screen.
        screen: DeviceKey,
    },
}

/// A session was admitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admitted {
    /// The new session.
    pub session: SessionId,
    /// The input kinds granted.
    pub granted: InputRights,
    /// What to tell the PC owner, if anything.
    pub notice: Option<PcNotice>,
}

/// Where a play request stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayStep {
    /// Playing.
    Admitted(Admitted),
    /// A prompt is open on the PC.
    AwaitingPc(RequestId),
    /// The administrator phone must sign this challenge.
    ProofNeeded {
        /// The request.
        request: RequestId,
        /// What to sign.
        challenge: Challenge,
    },
}

/// The PC owner's answer to a prompt (§12.1 D2: "Sí, esta vez" / "Sí, siempre" / "No").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcAnswer {
    /// This time only.
    Once,
    /// This time and from now on.
    Always,
    /// No.
    No,
}

/// A prompt to show on the PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcPrompt {
    /// The request it answers.
    pub request: RequestId,
    /// The phone asking.
    pub device: DeviceKey,
    /// The application.
    pub app: AppId,
    /// Whether viewing itself is asked.
    pub view: bool,
    /// The input kinds asked (the prompt's boxes, §10.4).
    pub input: InputRights,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Waiting for the administrator's signature.
    Proof(ChallengeId),
    /// A prompt is open on the PC.
    Pc,
}

/// A request not yet decided.
#[derive(Debug)]
pub(crate) struct Pending {
    id: RequestId,
    ask: PlayAsk,
    stage: Stage,
    /// When the current stage started (the challenge or the prompt).
    since_us: u64,
    /// The prompt asks about viewing (a normal or locked phone).
    view_asked: bool,
    /// Input kinds that may be granted: `Yes` and `Ask` kinds that were wanted.
    candidate: InputRights,
    /// Input kinds that need the PC: the wanted `Ask` kinds.
    asked: InputRights,
}

impl Access {
    /// Decides a phone's play request (D2, in this order): identity checks; any earlier pending
    /// request of this phone is dropped; view `No` refuses; a normal (or locked) phone gets view
    /// only, admitted or asked on the PC; an unlocked administrator must sign a challenge first.
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`], [`AccessError::UnknownApp`], [`AccessError::Randomness`],
    /// and [`AccessError::Refused`] with `NotAPhone`, `UnknownScreen`, `ViewNotAllowed`,
    /// `NotAdmin`, `LockedOut` or `Busy`.
    pub fn request_play(
        &mut self,
        ask: PlayAsk,
        now_us: u64,
        rng: &mut dyn NonceSource,
    ) -> Result<PlayStep, AccessError> {
        let record = self.device(&ask.device).ok_or(AccessError::UnknownDevice)?;
        if record.role != Role::Phone {
            return Err(AccessError::Refused(Refusal::NotAPhone));
        }
        let is_admin = record.admin_key.is_some();
        let locked = record.locked;
        if self.app(ask.app).is_none() {
            return Err(AccessError::UnknownApp);
        }
        if let Sink::Screen(screen) = ask.sink {
            let ok = self
                .device(&screen)
                .is_some_and(|d| matches!(d.role, Role::Screen | Role::Car));
            if !ok {
                return Err(AccessError::Refused(Refusal::UnknownScreen));
            }
        }

        self.drop_pending_of(&ask.device);

        let grants = self.grants(&ask.device, ask.app);
        if grants.view == ViewPolicy::No {
            return Err(AccessError::Refused(Refusal::ViewNotAllowed));
        }

        if !is_admin || locked {
            if !ask.want.is_empty() {
                let why = if is_admin {
                    Refusal::LockedOut
                } else {
                    Refusal::NotAdmin
                };
                return Err(AccessError::Refused(why));
            }
            if grants.view == ViewPolicy::Yes {
                return Ok(PlayStep::Admitted(self.admit(
                    ask,
                    InputRights::NONE,
                    now_us,
                )));
            }
            let id = self.push_pending(
                ask,
                Stage::Pc,
                now_us,
                true,
                InputRights::NONE,
                InputRights::NONE,
            );
            return Ok(PlayStep::AwaitingPc(id));
        }

        let yes = grants.kinds_with(InputPolicy::Yes);
        let maybe = grants.kinds_with(InputPolicy::Ask);
        let candidate = ask.want.intersection(yes.union(maybe));
        let asked = ask.want.intersection(maybe);
        if !candidate.is_empty() && self.input_holder().is_some() {
            return Err(AccessError::Refused(Refusal::Busy));
        }
        let challenge =
            self.issue_challenge(ask.device, ProofPurpose::StartSession, now_us, rng)?;
        let id = self.push_pending(
            ask,
            Stage::Proof(challenge.id),
            now_us,
            false,
            candidate,
            asked,
        );
        Ok(PlayStep::ProofNeeded {
            request: id,
            challenge,
        })
    }

    /// The administrator phone's signature for a `ProofNeeded` request. Any proof error drops the
    /// request.
    ///
    /// `device` is the authenticated sender (the connection's pinned key): a request of another
    /// device is `UnknownRequest` and left untouched, so no device can burn another's proof
    /// attempts or lock it out.
    ///
    /// # Errors
    /// [`AccessError::UnknownRequest`], the proof errors of the administrator challenge, and
    /// `Refused(Busy)`.
    pub fn submit_play_proof(
        &mut self,
        device: DeviceKey,
        request: RequestId,
        challenge: ChallengeId,
        signature: &[u8],
        now_us: u64,
    ) -> Result<PlayStep, AccessError> {
        let index = self
            .runtime
            .pending
            .iter()
            .position(|p| {
                p.id == request && p.ask.device == device && matches!(p.stage, Stage::Proof(_))
            })
            .ok_or(AccessError::UnknownRequest)?;
        let mut pending = self.runtime.pending.remove(index);
        let Stage::Proof(expected) = pending.stage else {
            return Err(AccessError::UnknownRequest);
        };
        if expected != challenge {
            self.drop_challenge(&pending.ask.device, expected);
            return Err(AccessError::UnknownChallenge);
        }
        self.verify_proof(
            pending.ask.device,
            challenge,
            ProofPurpose::StartSession,
            signature,
            now_us,
        )?;
        if pending.asked.is_empty() {
            return self.admit_input(pending.ask, pending.candidate, InputRights::NONE, now_us);
        }
        pending.stage = Stage::Pc;
        pending.since_us = now_us;
        let id = pending.id;
        self.runtime.pending.push(pending);
        Ok(PlayStep::AwaitingPc(id))
    }

    /// Every prompt to show on the PC, oldest first.
    #[must_use]
    pub fn pc_prompts(&self) -> Vec<PcPrompt> {
        self.runtime
            .pending
            .iter()
            .filter(|p| p.stage == Stage::Pc)
            .map(|p| PcPrompt {
                request: p.id,
                device: p.ask.device,
                app: p.ask.app,
                view: p.view_asked,
                input: p.asked,
            })
            .collect()
    }

    /// The PC owner's answer. `allow_input` are the prompt's ticked boxes; only asked kinds count.
    ///
    /// # Errors
    /// [`AccessError::UnknownRequest`], `Refused(AskedAndDenied)`, `Refused(Busy)`.
    pub fn pc_answer(
        &mut self,
        request: RequestId,
        answer: PcAnswer,
        allow_input: InputRights,
        now_us: u64,
    ) -> Result<PlayStep, AccessError> {
        let index = self
            .runtime
            .pending
            .iter()
            .position(|p| p.id == request && p.stage == Stage::Pc)
            .ok_or(AccessError::UnknownRequest)?;
        let pending = self.runtime.pending.remove(index);
        self.decide(
            pending,
            answer,
            allow_input,
            Refusal::AskedAndDenied,
            now_us,
        )
    }

    /// Expires prompts nobody answered in [`PC_PROMPT_TIMEOUT_US`] (counted as "No", with
    /// `Refused(Timeout)` for a normal phone) and proofs nobody sent in time.
    pub fn poll(&mut self, now_us: u64) -> Vec<(RequestId, Result<PlayStep, AccessError>)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.runtime.pending.len() {
            let p = &self.runtime.pending[i];
            let elapsed = now_us.saturating_sub(p.since_us);
            let expired = match p.stage {
                Stage::Pc => elapsed >= PC_PROMPT_TIMEOUT_US,
                Stage::Proof(_) => elapsed >= CHALLENGE_TTL_US,
            };
            if !expired {
                i += 1;
                continue;
            }
            let pending = self.runtime.pending.remove(i);
            let id = pending.id;
            let result = match pending.stage {
                Stage::Pc => self.decide(
                    pending,
                    PcAnswer::No,
                    InputRights::NONE,
                    Refusal::Timeout,
                    now_us,
                ),
                Stage::Proof(challenge) => {
                    self.drop_challenge(&pending.ask.device, challenge);
                    Err(AccessError::ChallengeExpired)
                }
            };
            out.push((id, result));
        }
        out
    }

    fn decide(
        &mut self,
        pending: Pending,
        answer: PcAnswer,
        allow_input: InputRights,
        denied: Refusal,
        now_us: u64,
    ) -> Result<PlayStep, AccessError> {
        let ask = pending.ask;
        if pending.view_asked {
            if answer == PcAnswer::No {
                return Err(AccessError::Refused(denied));
            }
            self.check_view(&ask)?;
            if answer == PcAnswer::Always {
                // Only an open question becomes "Yes": a "No" set meanwhile stays.
                let g = self.grants_mut(ask.device, ask.app);
                if g.view == ViewPolicy::Ask {
                    g.view = ViewPolicy::Yes;
                }
            }
            return Ok(PlayStep::Admitted(self.admit(
                ask,
                InputRights::NONE,
                now_us,
            )));
        }
        let unprompted = pending.candidate.difference(pending.asked);
        let approved = match answer {
            PcAnswer::No => InputRights::NONE,
            PcAnswer::Once | PcAnswer::Always => pending.asked.intersection(allow_input),
        };
        if answer == PcAnswer::Always && self.is_trusted_admin(&ask.device) {
            // Only kinds still on "Ask" become "Yes": a "No" or a demotion meanwhile stays.
            let still_asked = self
                .grants(&ask.device, ask.app)
                .kinds_with(InputPolicy::Ask)
                .intersection(approved);
            if self.app(ask.app).is_some() {
                self.grants_mut(ask.device, ask.app)
                    .set_kinds(still_asked, InputPolicy::Yes);
            }
        }
        self.admit_input(ask, unprompted, approved, now_us)
    }

    fn is_trusted_admin(&self, device: &DeviceKey) -> bool {
        self.device(device)
            .is_some_and(|d| d.admin_key.is_some() && !d.locked)
    }

    /// The application is still shared and the phone may still view it.
    fn check_view(&self, ask: &PlayAsk) -> Result<(), AccessError> {
        if self.app(ask.app).is_none() {
            return Err(AccessError::UnknownApp);
        }
        if self.grants(&ask.device, ask.app).view == ViewPolicy::No {
            return Err(AccessError::Refused(Refusal::ViewNotAllowed));
        }
        Ok(())
    }

    /// Admits with input, re-checking what may have changed while the request waited: viewing
    /// must still be allowed, the phone must still be an unlocked administrator, kinds nobody
    /// approved on the PC (`unprompted`) must still be `Yes`, kinds the PC just approved must still
    /// be `Yes` or `Ask`, and nobody else may hold input.
    fn admit_input(
        &mut self,
        ask: PlayAsk,
        unprompted: InputRights,
        approved: InputRights,
        now_us: u64,
    ) -> Result<PlayStep, AccessError> {
        self.check_view(&ask)?;
        let granted = if self.is_trusted_admin(&ask.device) {
            let g = self.grants(&ask.device, ask.app);
            let yes = g.kinds_with(InputPolicy::Yes);
            let open = yes.union(g.kinds_with(InputPolicy::Ask));
            unprompted
                .intersection(yes)
                .union(approved.intersection(open))
        } else {
            InputRights::NONE
        };
        if !granted.is_empty() && self.input_holder().is_some() {
            return Err(AccessError::Refused(Refusal::Busy));
        }
        Ok(PlayStep::Admitted(self.admit(ask, granted, now_us)))
    }

    fn admit(&mut self, ask: PlayAsk, granted: InputRights, now_us: u64) -> Admitted {
        let rt = &mut self.runtime;
        rt.next_session = rt.next_session.wrapping_add(1);
        let id = SessionId(rt.next_session);
        rt.sessions.push(Session {
            id,
            device: ask.device,
            app: ask.app,
            sink: ask.sink,
            granted,
            away: ask.away,
            started_us: now_us,
            last_proof_us: now_us,
            last_input_us: now_us,
            suspended: false,
        });
        let notice = (ask.away && !granted.is_empty()).then_some(PcNotice::AwayInput {
            device: ask.device,
            app: ask.app,
        });
        Admitted {
            session: id,
            granted,
            notice,
        }
    }

    fn push_pending(
        &mut self,
        ask: PlayAsk,
        stage: Stage,
        now_us: u64,
        view_asked: bool,
        candidate: InputRights,
        asked: InputRights,
    ) -> RequestId {
        let rt = &mut self.runtime;
        rt.next_request = rt.next_request.wrapping_add(1);
        let id = RequestId(rt.next_request);
        rt.pending.push(Pending {
            id,
            ask,
            stage,
            since_us: now_us,
            view_asked,
            candidate,
            asked,
        });
        id
    }

    /// Drops every pending request of a device, with its outstanding start challenge.
    pub(crate) fn drop_pending_of(&mut self, device: &DeviceKey) {
        let device = *device;
        self.drop_pending_where(|p| p.ask.device == device);
    }

    /// Drops every pending request of one (device, application) pair.
    pub(crate) fn drop_pending_for(&mut self, device: DeviceKey, app: AppId) {
        self.drop_pending_where(|p| p.ask.device == device && p.ask.app == app);
    }

    /// Drops every pending request for an application.
    pub(crate) fn drop_pending_for_app(&mut self, app: AppId) {
        self.drop_pending_where(|p| p.ask.app == app);
    }

    /// Drops every pending request whose picture would go to `screen`.
    pub(crate) fn drop_pending_shown_on(&mut self, screen: &DeviceKey) {
        let sink = Sink::Screen(*screen);
        self.drop_pending_where(|p| p.ask.sink == sink);
    }

    fn drop_pending_where(&mut self, drop: impl Fn(&Pending) -> bool) {
        let mut challenges = Vec::new();
        self.runtime.pending.retain(|p| {
            if !drop(p) {
                return true;
            }
            if let Stage::Proof(c) = p.stage {
                challenges.push((p.ask.device, c));
            }
            false
        });
        for (device, c) in challenges {
            self.drop_challenge(&device, c);
        }
    }
}
