//! Re-authentication timings, the away flag, the PC override and live narrowing (WS1 Task 6).

mod common;

use common::{CountingNonces, TestPhone, admin_home, identity};
use pcphonic_access::timing::{AWAY_IDLE_REAUTH_US, AWAY_PERIODIC_REAUTH_US, MAX_FAILED_PROOFS};
use pcphonic_access::{
    Access, AccessError, AppCheck, AppId, InputPolicy, InputRights, PlayAsk, PlayStep,
    ReauthReason, SessionId, Sink,
};

const T0: u64 = 100_000_000_000;

struct Live {
    a: Access,
    phone: TestPhone,
    app: AppId,
    session: SessionId,
    rng: CountingNonces,
}

/// An administrator session admitted at `T0` with gamepad (and touch `Yes` but not wanted).
fn live(away: bool) -> Live {
    let (mut a, phone) = admin_home();
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", Some("Rockstar"), 1));
    a.pc_set_input_policy(
        phone.key,
        app,
        InputRights::GAMEPAD.union(InputRights::TOUCH),
        InputPolicy::Yes,
    )
    .expect("input");
    let mut rng = CountingNonces(1);
    let ask = PlayAsk {
        device: phone.key,
        app,
        want: InputRights::GAMEPAD.union(InputRights::TOUCH),
        away,
        sink: Sink::Requester,
    };
    let Ok(PlayStep::ProofNeeded { request, challenge }) = a.request_play(ask, T0, &mut rng) else {
        panic!("proof needed");
    };
    let Ok(PlayStep::Admitted(ok)) = a.submit_play_proof(
        phone.key,
        request,
        challenge.id,
        &phone.answer(&challenge),
        T0,
    ) else {
        panic!("admitted");
    };
    Live {
        a,
        phone,
        app,
        session: ok.session,
        rng,
    }
}

const BOTH: InputRights = InputRights::from_bits(0b011);

impl Live {
    fn reauth(&mut self, now: u64) -> Result<(), AccessError> {
        let c = self
            .a
            .begin_reauth(self.phone.key, self.session, now, &mut self.rng)?;
        let sig = self.phone.answer(&c);
        self.a
            .submit_reauth(self.phone.key, self.session, c.id, &sig, now)
    }

    fn bad_reauth(&mut self, now: u64) -> AccessError {
        let c = self
            .a
            .begin_reauth(self.phone.key, self.session, now, &mut self.rng)
            .expect("challenge");
        self.a
            .submit_reauth(self.phone.key, self.session, c.id, b"bad", now)
            .expect_err("must fail")
    }
}

#[test]
fn home_session_never_asks_again() {
    let l = live(false);
    let later = T0 + 86_400_000_000;
    assert_eq!(l.a.reauth_due(l.session, later), None);
    assert_eq!(l.a.effective_input(l.session, later), BOTH);
}

#[test]
fn away_asks_again_after_10_min_without_input() {
    let mut l = live(true);
    let t = T0 + 300_000_000;
    l.a.record_input(l.session, t).expect("input");
    assert_eq!(l.a.reauth_due(l.session, t + AWAY_IDLE_REAUTH_US - 1), None);
    assert_eq!(
        l.a.effective_input(l.session, t + AWAY_IDLE_REAUTH_US - 1),
        BOTH
    );
    assert_eq!(
        l.a.reauth_due(l.session, t + AWAY_IDLE_REAUTH_US),
        Some(ReauthReason::Idle)
    );
    assert_eq!(
        l.a.effective_input(l.session, t + AWAY_IDLE_REAUTH_US),
        InputRights::NONE
    );
}

#[test]
fn away_asks_again_every_60_min_even_with_input() {
    let mut l = live(true);
    let mut t = T0;
    while t + 60_000_000 < T0 + AWAY_PERIODIC_REAUTH_US {
        t += 60_000_000;
        l.a.record_input(l.session, t).expect("input");
    }
    assert_eq!(
        l.a.reauth_due(l.session, T0 + AWAY_PERIODIC_REAUTH_US - 1),
        None
    );
    assert_eq!(
        l.a.reauth_due(l.session, T0 + AWAY_PERIODIC_REAUTH_US),
        Some(ReauthReason::Periodic)
    );
}

#[test]
fn periodic_wins_when_both_are_due() {
    let l = live(true);
    assert_eq!(
        l.a.reauth_due(l.session, T0 + AWAY_PERIODIC_REAUTH_US),
        Some(ReauthReason::Periodic)
    );
}

#[test]
fn reauth_restores_input_and_restarts_both_clocks() {
    let mut l = live(true);
    let t1 = T0 + AWAY_PERIODIC_REAUTH_US + 5;
    assert!(l.a.reauth_due(l.session, t1).is_some());
    l.reauth(t1).expect("reauth");
    assert_eq!(l.a.effective_input(l.session, t1), BOTH);
    assert_eq!(
        l.a.reauth_due(l.session, t1 + AWAY_IDLE_REAUTH_US - 1),
        None
    );
    assert_eq!(
        l.a.reauth_due(l.session, t1 + AWAY_IDLE_REAUTH_US),
        Some(ReauthReason::Idle)
    );
    // Keep playing: the periodic clock counts from t1.
    let mut t = t1;
    while t + 60_000_000 < t1 + AWAY_PERIODIC_REAUTH_US {
        t += 60_000_000;
        l.a.record_input(l.session, t).expect("input");
    }
    assert_eq!(
        l.a.reauth_due(l.session, t1 + AWAY_PERIODIC_REAUTH_US - 1),
        None
    );
    assert_eq!(
        l.a.reauth_due(l.session, t1 + AWAY_PERIODIC_REAUTH_US),
        Some(ReauthReason::Periodic)
    );
}

#[test]
fn input_after_the_deadline_does_not_refresh_it() {
    let mut l = live(true);
    let late = T0 + AWAY_IDLE_REAUTH_US;
    assert_eq!(
        l.a.record_input(l.session, late),
        Err(AccessError::ReauthRequired)
    );
    assert_eq!(
        l.a.reauth_due(l.session, late + 1),
        Some(ReauthReason::Idle)
    );
    assert_eq!(l.a.session(l.session).expect("s").last_input_us, T0);
}

#[test]
fn failed_reauths_lock_the_phone() {
    let mut l = live(true);
    let t = T0 + AWAY_IDLE_REAUTH_US;
    for _ in 1..MAX_FAILED_PROOFS {
        assert_eq!(l.bad_reauth(t), AccessError::BadSignature);
    }
    assert_eq!(l.bad_reauth(t), AccessError::LockedOut);
    assert_eq!(l.a.effective_input(l.session, t), InputRights::NONE);
    assert_eq!(l.reauth(t), Err(AccessError::LockedOut));
    l.a.pc_confirm_device(l.phone.key).expect("confirm");
    l.reauth(t).expect("reauth");
    assert_eq!(l.a.effective_input(l.session, t), BOTH);
}

#[test]
fn reauth_proof_must_be_for_reauth() {
    let mut l = live(true);
    let c =
        l.a.begin_reauth(l.phone.key, l.session, T0, &mut l.rng)
            .expect("challenge");
    let sig = l.phone.sign(&pcphonic_access::proof_message(
        &common::PC,
        &l.phone.key,
        pcphonic_access::ProofPurpose::StartSession,
        &c.nonce,
    ));
    assert_eq!(
        l.a.submit_reauth(l.phone.key, l.session, c.id, &sig, T0),
        Err(AccessError::BadSignature)
    );
    assert_eq!(
        l.a.begin_reauth(l.phone.key, SessionId(999), T0, &mut l.rng)
            .err(),
        Some(AccessError::UnknownSession)
    );
}

#[test]
fn going_away_mid_session_applies_away_timings() {
    let mut l = live(false);
    let t = T0 + 7_200_000_000;
    assert_eq!(l.a.reauth_due(l.session, t), None);
    l.a.set_away(l.session, true).expect("away");
    assert_eq!(l.a.reauth_due(l.session, t), Some(ReauthReason::Periodic));
    l.a.set_away(l.session, false).expect("home");
    assert_eq!(l.a.reauth_due(l.session, t), None);
    assert_eq!(
        l.a.set_away(SessionId(999), true),
        Err(AccessError::UnknownSession)
    );
}

#[test]
fn view_only_sessions_are_never_due() {
    let (mut a, phone) = admin_home();
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    let mut rng = CountingNonces(1);
    let ask = PlayAsk {
        device: phone.key,
        app,
        want: InputRights::NONE,
        away: true,
        sink: Sink::Requester,
    };
    let Ok(PlayStep::ProofNeeded { request, challenge }) = a.request_play(ask, T0, &mut rng) else {
        panic!("proof needed");
    };
    let Ok(PlayStep::Admitted(ok)) = a.submit_play_proof(
        phone.key,
        request,
        challenge.id,
        &phone.answer(&challenge),
        T0,
    ) else {
        panic!("admitted");
    };
    assert_eq!(
        a.reauth_due(ok.session, T0 + AWAY_PERIODIC_REAUTH_US * 2),
        None
    );
}

#[test]
fn viewing_continues_while_input_is_suspended() {
    let mut l = live(true);
    let due = T0 + AWAY_PERIODIC_REAUTH_US;
    assert!(l.a.reauth_due(l.session, due).is_some());
    assert!(l.a.session(l.session).is_some());
    l.a.pc_suspend_input(l.session).expect("suspend");
    assert!(l.a.session(l.session).is_some());
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::NONE);
}

#[test]
fn pc_override_suspends_and_resumes() {
    let mut l = live(true);
    l.a.pc_suspend_input(l.session).expect("suspend");
    assert!(l.a.session(l.session).expect("s").suspended);
    assert_eq!(l.a.effective_input(l.session, T0 + 1), InputRights::NONE);
    l.a.pc_resume_input(l.session).expect("resume");
    assert_eq!(l.a.effective_input(l.session, T0 + 1), BOTH);
    // Resuming never skips a due re-proof.
    l.a.pc_suspend_input(l.session).expect("suspend");
    l.a.pc_resume_input(l.session).expect("resume");
    assert_eq!(
        l.a.effective_input(l.session, T0 + AWAY_IDLE_REAUTH_US),
        InputRights::NONE
    );
    assert_eq!(
        l.a.pc_suspend_input(SessionId(999)),
        Err(AccessError::UnknownSession)
    );
}

#[test]
fn removing_a_grant_narrows_the_live_session() {
    let mut l = live(false);
    l.a.pc_set_input_policy(l.phone.key, l.app, InputRights::TOUCH, InputPolicy::No)
        .expect("remove touch");
    assert_eq!(
        l.a.session(l.session).expect("s").granted,
        InputRights::GAMEPAD
    );
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::GAMEPAD);
    // Switching a kind to Ask does not take it away from the running session.
    l.a.pc_set_input_policy(l.phone.key, l.app, InputRights::GAMEPAD, InputPolicy::Ask)
        .expect("ask");
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::GAMEPAD);
}

#[test]
fn demoting_the_administrator_drops_live_input() {
    let mut l = live(false);
    l.a.pc_clear_administrator(l.phone.key).expect("demote");
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::NONE);
    let s = l.a.session(l.session).expect("still viewing");
    assert_eq!(s.granted, InputRights::NONE);
    assert_eq!(l.a.input_holder(), None);
}

#[test]
fn unsharing_the_app_ends_its_sessions() {
    let mut l = live(false);
    l.a.pc_unshare_app(l.app).expect("unshare");
    assert!(l.a.session(l.session).is_none());
    assert_eq!(l.a.input_holder(), None);
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::NONE);
    assert_eq!(
        l.a.record_input(l.session, T0),
        Err(AccessError::UnknownSession)
    );
}

#[test]
fn changed_executable_drops_live_input() {
    let mut l = live(false);
    assert_eq!(
        l.a.pc_check_app(l.app, &identity(r"C:\Games\gta5.exe", Some("Evil"), 1)),
        Ok(AppCheck::AskAgain)
    );
    assert_eq!(l.a.effective_input(l.session, T0), InputRights::NONE);
    assert!(l.a.session(l.session).is_some());

    let mut l = live(false);
    assert_eq!(
        l.a.pc_check_app(l.app, &identity(r"C:\Games\gta5.exe", Some("Rockstar"), 2)),
        Ok(AppCheck::Updated)
    );
    assert_eq!(l.a.effective_input(l.session, T0), BOTH);
}

#[test]
fn clock_going_backwards_is_not_due() {
    let mut l = live(true);
    assert_eq!(l.a.reauth_due(l.session, T0 - 1), None);
    assert_eq!(l.a.reauth_due(l.session, 0), None);
    assert_eq!(l.a.effective_input(l.session, T0 - 1), BOTH);
    // An input stamped in the past never moves the idle clock back.
    l.a.record_input(l.session, T0 + 300_000_000)
        .expect("input");
    l.a.record_input(l.session, T0).expect("old input");
    assert_eq!(
        l.a.reauth_due(l.session, T0 + 300_000_000 + AWAY_IDLE_REAUTH_US - 1),
        None
    );
}

#[test]
fn removing_view_ends_the_live_session() {
    let mut l = live(false);
    l.a.pc_set_view_policy(l.phone.key, l.app, pcphonic_access::ViewPolicy::No)
        .expect("view no");
    assert!(l.a.session(l.session).is_none());
    assert_eq!(l.a.input_holder(), None);
    assert_eq!(l.a.sessions().count(), 0);
}

#[test]
fn another_device_cannot_reauth_or_burn_my_session() {
    let mut l = live(true);
    let other = common::add_admin(&mut l.a, 3);
    assert_eq!(
        l.a.begin_reauth(other.key, l.session, T0, &mut l.rng).err(),
        Some(AccessError::UnknownSession)
    );
    let c =
        l.a.begin_reauth(l.phone.key, l.session, T0, &mut l.rng)
            .expect("challenge");
    for _ in 0..MAX_FAILED_PROOFS {
        assert_eq!(
            l.a.submit_reauth(other.key, l.session, c.id, b"garbage", T0),
            Err(AccessError::UnknownSession)
        );
    }
    assert!(!l.a.is_locked(&l.phone.key));
    let sig = l.phone.answer(&c);
    l.a.submit_reauth(l.phone.key, l.session, c.id, &sig, T0)
        .expect("owner reauth");
}
