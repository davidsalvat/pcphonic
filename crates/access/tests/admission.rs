//! Play admission (D2), one input session per PC (WS1 Task 5).

mod common;

use common::{CountingNonces, PC, TestPhone, add_admin, admin_home, identity, name};
use pcphonic_access::timing::{CHALLENGE_TTL_US, MAX_FAILED_PROOFS, PC_PROMPT_TIMEOUT_US};
use pcphonic_access::{
    Access, AccessError, AppId, Challenge, DeviceKey, InputPolicy, InputRights, PcAnswer, PcNotice,
    PcPrompt, PlayAsk, PlayStep, Refusal, RequestId, Role, SessionId, Sink, ViewPolicy,
};

const T0: u64 = 10_000_000_000;
const TV: DeviceKey = DeviceKey([0x7E; 32]);

struct Home {
    a: Access,
    admin: TestPhone,
    normal: TestPhone,
    app: AppId,
    rng: CountingNonces,
}

fn home() -> Home {
    let (mut a, admin) = admin_home();
    let normal = TestPhone::new(2);
    a.pair_device(normal.key, Role::Phone, name("Móvil normal"))
        .expect("pair");
    a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", Some("Rockstar"), 1));
    Home {
        a,
        admin,
        normal,
        app,
        rng: CountingNonces(1),
    }
}

fn ask(device: DeviceKey, app: AppId, want: InputRights) -> PlayAsk {
    PlayAsk {
        device,
        app,
        want,
        away: false,
        sink: Sink::Requester,
    }
}

impl Home {
    fn request(&mut self, ask: PlayAsk) -> Result<PlayStep, AccessError> {
        self.a.request_play(ask, T0, &mut self.rng)
    }

    /// An administrator request that must need a proof; answers it correctly.
    fn request_and_prove(
        &mut self,
        phone_seed: Option<&TestPhone>,
        ask: PlayAsk,
    ) -> Result<PlayStep, AccessError> {
        let phone = phone_seed.unwrap_or(&self.admin);
        let (request, challenge) = proof_needed(self.a.request_play(ask, T0, &mut self.rng));
        let sig = phone.answer(&challenge);
        self.a
            .submit_play_proof(phone.key, request, challenge.id, &sig, T0)
    }

    fn set_admin_input(&mut self, kinds: InputRights, p: InputPolicy) {
        self.a
            .pc_set_input_policy(self.admin.key, self.app, kinds, p)
            .expect("input policy");
    }
}

fn proof_needed(step: Result<PlayStep, AccessError>) -> (RequestId, Challenge) {
    match step {
        Ok(PlayStep::ProofNeeded { request, challenge }) => (request, challenge),
        other => panic!("expected ProofNeeded, got {other:?}"),
    }
}

fn awaiting(step: Result<PlayStep, AccessError>) -> RequestId {
    match step {
        Ok(PlayStep::AwaitingPc(r)) => r,
        other => panic!("expected AwaitingPc, got {other:?}"),
    }
}

fn admitted(step: Result<PlayStep, AccessError>) -> pcphonic_access::Admitted {
    match step {
        Ok(PlayStep::Admitted(a)) => a,
        other => panic!("expected Admitted, got {other:?}"),
    }
}

fn refused(step: Result<PlayStep, AccessError>) -> Refusal {
    match step {
        Err(AccessError::Refused(r)) => r,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn normal_phone_with_view_yes_is_admitted_without_a_prompt() {
    let mut h = home();
    h.a.pc_set_view_policy(h.normal.key, h.app, ViewPolicy::Yes)
        .expect("view");
    let ok = admitted(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert_eq!(ok.granted, InputRights::NONE);
    assert_eq!(ok.notice, None);
    assert!(h.a.pc_prompts().is_empty());
    let s = h.a.session(ok.session).expect("session");
    assert_eq!(s.device, h.normal.key);
    assert_eq!(s.app, h.app);
    assert_eq!(s.started_us, T0);
    assert_eq!(h.a.input_holder(), None);
}

#[test]
fn normal_phone_with_view_ask_waits_for_the_pc() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert_eq!(
        h.a.pc_prompts(),
        vec![PcPrompt {
            request: r,
            device: h.normal.key,
            app: h.app,
            view: true,
            input: InputRights::NONE,
        }]
    );
}

#[test]
fn once_admits_this_time_only() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    let ok = admitted(h.a.pc_answer(r, PcAnswer::Once, InputRights::NONE, T0));
    assert_eq!(ok.granted, InputRights::NONE);
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(h.a.grants(&h.normal.key, h.app).view, ViewPolicy::Ask);
    awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
}

#[test]
fn always_stores_view_yes() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    admitted(h.a.pc_answer(r, PcAnswer::Always, InputRights::ALL, T0));
    assert_eq!(h.a.grants(&h.normal.key, h.app).view, ViewPolicy::Yes);
    // Input is never stored for a normal phone, whatever boxes the prompt sent.
    assert_eq!(
        h.a.grants(&h.normal.key, h.app).kinds_with(InputPolicy::No),
        InputRights::ALL
    );
    admitted(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
}

#[test]
fn no_refuses_with_asked_and_denied() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert_eq!(
        refused(h.a.pc_answer(r, PcAnswer::No, InputRights::NONE, T0)),
        Refusal::AskedAndDenied
    );
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(
        h.a.pc_answer(r, PcAnswer::Once, InputRights::NONE, T0),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn no_answer_in_30_s_is_no() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert!(h.a.poll(T0 + PC_PROMPT_TIMEOUT_US - 1).is_empty());
    assert_eq!(h.a.pc_prompts().len(), 1);
    assert_eq!(
        h.a.poll(T0 + PC_PROMPT_TIMEOUT_US),
        vec![(r, Err(AccessError::Refused(Refusal::Timeout)))]
    );
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(
        h.a.pc_answer(
            r,
            PcAnswer::Once,
            InputRights::NONE,
            T0 + PC_PROMPT_TIMEOUT_US
        ),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn normal_phone_asking_for_input_is_refused() {
    let mut h = home();
    h.a.pc_set_view_policy(h.normal.key, h.app, ViewPolicy::Yes)
        .expect("view");
    assert_eq!(
        refused(h.request(ask(h.normal.key, h.app, InputRights::GAMEPAD))),
        Refusal::NotAdmin
    );
    assert!(h.a.pc_prompts().is_empty());
}

#[test]
fn view_no_refuses_everyone() {
    let mut h = home();
    h.a.pc_set_view_policy(h.normal.key, h.app, ViewPolicy::No)
        .expect("view");
    h.a.pc_set_view_policy(h.admin.key, h.app, ViewPolicy::No)
        .expect("view");
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    assert_eq!(
        refused(h.request(ask(h.normal.key, h.app, InputRights::NONE))),
        Refusal::ViewNotAllowed
    );
    assert_eq!(
        refused(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD))),
        Refusal::ViewNotAllowed
    );
}

#[test]
fn screens_and_cars_cannot_start_a_session() {
    let mut h = home();
    let car = DeviceKey([0xCA; 32]);
    h.a.pair_device(car, Role::Car, name("Coche")).expect("car");
    assert_eq!(
        refused(h.request(ask(TV, h.app, InputRights::NONE))),
        Refusal::NotAPhone
    );
    assert_eq!(
        refused(h.request(ask(car, h.app, InputRights::GAMEPAD))),
        Refusal::NotAPhone
    );
}

#[test]
fn unknown_device_or_app_is_an_error() {
    let mut h = home();
    assert_eq!(
        h.request(ask(DeviceKey([9; 32]), h.app, InputRights::NONE)),
        Err(AccessError::UnknownDevice)
    );
    assert_eq!(
        h.request(ask(h.normal.key, AppId(999), InputRights::NONE)),
        Err(AccessError::UnknownApp)
    );
}

#[test]
fn administrator_starts_without_the_pc_after_proof() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    assert_eq!(h.a.grants(&h.admin.key, h.app).view, ViewPolicy::Ask);
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    assert!(h.a.pc_prompts().is_empty());
    let ok = admitted(h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
    assert_eq!(ok.notice, None);
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(h.a.input_holder(), Some(ok.session));
}

#[test]
fn administrator_view_only_also_needs_proof() {
    let mut h = home();
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    let ok = admitted(h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0));
    assert_eq!(ok.granted, InputRights::NONE);
    assert_eq!(h.a.input_holder(), None);
}

#[test]
fn input_policy_no_is_simply_not_granted() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    let ok = admitted(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
}

#[test]
fn administrator_input_ask_prompts_after_proof() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    h.set_admin_input(InputRights::KEYBOARD_MOUSE, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    assert_eq!(
        h.a.pc_prompts(),
        vec![PcPrompt {
            request: r,
            device: h.admin.key,
            app: h.app,
            view: false,
            input: InputRights::KEYBOARD_MOUSE,
        }]
    );
    let ok = admitted(h.a.pc_answer(r, PcAnswer::Once, InputRights::KEYBOARD_MOUSE, T0));
    assert_eq!(
        ok.granted,
        InputRights::GAMEPAD.union(InputRights::KEYBOARD_MOUSE)
    );
    assert_eq!(
        h.a.grants(&h.admin.key, h.app).keyboard_mouse,
        InputPolicy::Ask
    );
}

#[test]
fn unticked_boxes_are_not_granted() {
    let mut h = home();
    h.set_admin_input(
        InputRights::GAMEPAD.union(InputRights::TOUCH),
        InputPolicy::Ask,
    );
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    // The PC ticks keyboard (never asked) and touch: only touch is granted.
    let ok = admitted(h.a.pc_answer(
        r,
        PcAnswer::Always,
        InputRights::TOUCH.union(InputRights::KEYBOARD_MOUSE),
        T0,
    ));
    assert_eq!(ok.granted, InputRights::TOUCH);
    let g = h.a.grants(&h.admin.key, h.app);
    assert_eq!(g.touch, InputPolicy::Yes);
    assert_eq!(g.gamepad, InputPolicy::Ask);
    assert_eq!(g.keyboard_mouse, InputPolicy::No);
}

#[test]
fn administrator_always_stores_input_yes() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    let ok = admitted(h.a.pc_answer(r, PcAnswer::Always, InputRights::GAMEPAD, T0));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
    assert_eq!(h.a.grants(&h.admin.key, h.app).gamepad, InputPolicy::Yes);
    h.a.end_session(ok.session).expect("end");
    let ok = admitted(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
}

#[test]
fn administrator_no_or_timeout_plays_view_only() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    h.set_admin_input(InputRights::KEYBOARD_MOUSE, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    let ok = admitted(h.a.pc_answer(r, PcAnswer::No, InputRights::ALL, T0));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
    h.a.end_session(ok.session).expect("end");

    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    let events = h.a.poll(T0 + PC_PROMPT_TIMEOUT_US);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, r);
    match &events[0].1 {
        Ok(PlayStep::Admitted(ok)) => assert_eq!(ok.granted, InputRights::GAMEPAD),
        other => panic!("expected admission, got {other:?}"),
    }

    // Only Ask kinds wanted, answered No: view only.
    let mut h = home();
    h.set_admin_input(InputRights::KEYBOARD_MOUSE, InputPolicy::Ask);
    let r =
        awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::KEYBOARD_MOUSE)));
    let ok = admitted(h.a.pc_answer(r, PcAnswer::No, InputRights::NONE, T0));
    assert_eq!(ok.granted, InputRights::NONE);
}

#[test]
fn bad_start_proof_drops_the_request() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    let thief = TestPhone::new(1);
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r, c.id, &thief.answer(&c), T0),
        Err(AccessError::BadSignature)
    );
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(h.a.input_holder(), None);
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn start_proof_must_be_for_starting_a_session() {
    let mut h = home();
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    let sig = h.admin.sign(&pcphonic_access::proof_message(
        &PC,
        &h.admin.key,
        pcphonic_access::ProofPurpose::AdminAction,
        &c.nonce,
    ));
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r, c.id, &sig, T0),
        Err(AccessError::BadSignature)
    );
}

#[test]
fn unanswered_proof_expires() {
    let mut h = home();
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    assert!(h.a.poll(T0 + CHALLENGE_TTL_US - 1).is_empty());
    assert_eq!(
        h.a.poll(T0 + CHALLENGE_TTL_US),
        vec![(r, Err(AccessError::ChallengeExpired))]
    );
    assert_eq!(
        h.a.submit_play_proof(
            h.admin.key,
            r,
            c.id,
            &h.admin.answer(&c),
            T0 + CHALLENGE_TTL_US
        ),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn only_one_input_session_per_pc() {
    let mut h = home();
    let b = add_admin(&mut h.a, 3);
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    h.a.pc_set_input_policy(b.key, h.app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("b gamepad");
    let a_session =
        admitted(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    assert_eq!(
        refused(h.request(ask(b.key, h.app, InputRights::GAMEPAD))),
        Refusal::Busy
    );
    let watcher = admitted(h.request_and_prove(Some(&b), ask(b.key, h.app, InputRights::NONE)));
    assert_eq!(watcher.granted, InputRights::NONE);
    assert_eq!(h.a.input_holder(), Some(a_session.session));
    h.a.end_session(a_session.session).expect("end");
    assert_eq!(
        h.a.end_session(a_session.session),
        Err(AccessError::UnknownSession)
    );
    let ok = admitted(h.request_and_prove(Some(&b), ask(b.key, h.app, InputRights::GAMEPAD)));
    assert_eq!(ok.granted, InputRights::GAMEPAD);
    assert_eq!(h.a.input_holder(), Some(ok.session));
}

#[test]
fn busy_is_rechecked_when_the_pc_answers() {
    let mut h = home();
    let b = add_admin(&mut h.a, 3);
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    h.a.pc_set_input_policy(b.key, h.app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("b gamepad");
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    admitted(h.request_and_prove(Some(&b), ask(b.key, h.app, InputRights::GAMEPAD)));
    assert_eq!(
        refused(h.a.pc_answer(r, PcAnswer::Once, InputRights::GAMEPAD, T0)),
        Refusal::Busy
    );
}

#[test]
fn locked_administrator_cannot_ask_for_input() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    for _ in 0..MAX_FAILED_PROOFS {
        let c =
            h.a.begin_admin_action(h.admin.key, T0, &mut h.rng)
                .expect("challenge");
        let _ = h.a.finish_admin_action(h.admin.key, c.id, b"bad", T0);
    }
    assert!(h.a.is_locked(&h.admin.key));
    assert_eq!(
        refused(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD))),
        Refusal::LockedOut
    );
    let r = awaiting(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    assert!(h.a.pc_prompts()[0].view);
    assert_eq!(h.a.pc_prompts()[0].request, r);
}

#[test]
fn playing_on_a_screen_needs_a_known_screen() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    let on = |sink| PlayAsk {
        sink,
        ..ask(h.admin.key, h.app, InputRights::GAMEPAD)
    };
    let unknown = on(Sink::Screen(DeviceKey([9; 32])));
    let phone = on(Sink::Screen(h.normal.key));
    let tv = on(Sink::Screen(TV));
    assert_eq!(refused(h.request(unknown)), Refusal::UnknownScreen);
    assert_eq!(refused(h.request(phone)), Refusal::UnknownScreen);
    let ok = admitted(h.request_and_prove(None, tv));
    let s = h.a.session(ok.session).expect("session");
    assert_eq!(s.sink, Sink::Screen(TV));
    assert_eq!(s.device, h.admin.key);
    assert_eq!(s.granted, InputRights::GAMEPAD);
}

#[test]
fn away_input_session_notifies_the_pc() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    let away = PlayAsk {
        away: true,
        ..ask(h.admin.key, h.app, InputRights::GAMEPAD)
    };
    let ok = admitted(h.request_and_prove(None, away));
    assert_eq!(
        ok.notice,
        Some(PcNotice::AwayInput {
            device: h.admin.key,
            app: h.app,
        })
    );
    assert!(h.a.session(ok.session).expect("session").away);
    h.a.end_session(ok.session).expect("end");

    let ok = admitted(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    assert_eq!(ok.notice, None);
    h.a.end_session(ok.session).expect("end");

    let away_view = PlayAsk {
        away: true,
        ..ask(h.admin.key, h.app, InputRights::NONE)
    };
    let ok = admitted(h.request_and_prove(None, away_view));
    assert_eq!(ok.notice, None);
}

#[test]
fn second_tap_replaces_the_pending_request() {
    let mut h = home();
    let first = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    let second = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert_ne!(first, second);
    assert_eq!(h.a.pc_prompts().len(), 1);
    assert_eq!(h.a.pc_prompts()[0].request, second);
    assert_eq!(
        h.a.pc_answer(first, PcAnswer::Once, InputRights::NONE, T0),
        Err(AccessError::UnknownRequest)
    );

    let (_, first_challenge) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    let (r2, _) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    assert_eq!(
        h.a.submit_play_proof(
            h.admin.key,
            r2,
            first_challenge.id,
            &h.admin.answer(&first_challenge),
            T0
        ),
        Err(AccessError::UnknownChallenge)
    );
}

#[test]
fn clock_going_backwards_expires_nothing() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert!(h.a.poll(T0 - 1).is_empty());
    assert!(h.a.poll(0).is_empty());
    assert_eq!(h.a.pc_prompts().len(), 1);
    assert_eq!(h.a.pc_prompts()[0].request, r);
}

#[test]
fn session_ids_are_distinct() {
    let mut h = home();
    h.a.pc_set_view_policy(h.normal.key, h.app, ViewPolicy::Yes)
        .expect("view");
    let one = admitted(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    let two = admitted(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    assert_ne!(one.session, two.session);
    assert_ne!(one.session, SessionId(0));
}

#[test]
fn answer_uses_the_grants_as_they_are_now() {
    // Demoted while the prompt was open: the prompt goes, a late "Sí" finds nothing.
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    h.a.pc_clear_administrator(h.admin.key).expect("clear");
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(
        h.a.pc_answer(r, PcAnswer::Always, InputRights::GAMEPAD, T0),
        Err(AccessError::UnknownRequest)
    );
    assert_eq!(h.a.grants(&h.admin.key, h.app).gamepad, InputPolicy::No);

    // A kind switched to No while the prompt was open is not granted either.
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    h.set_admin_input(InputRights::TOUCH, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::No);
    let ok = admitted(h.a.pc_answer(r, PcAnswer::Once, InputRights::TOUCH, T0));
    assert_eq!(ok.granted, InputRights::TOUCH);
}

#[test]
fn unsharing_the_app_drops_its_open_prompts() {
    let mut h = home();
    let r = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    let (r2, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    h.a.pc_unshare_app(h.app).expect("unshare");
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(
        h.a.pc_answer(r, PcAnswer::Once, InputRights::NONE, T0),
        Err(AccessError::UnknownRequest)
    );
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r2, c.id, &h.admin.answer(&c), T0),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn another_device_cannot_spend_my_proof_attempts() {
    let mut h = home();
    let b = add_admin(&mut h.a, 3);
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    for _ in 0..MAX_FAILED_PROOFS {
        assert_eq!(
            h.a.submit_play_proof(b.key, r, c.id, b"garbage", T0),
            Err(AccessError::UnknownRequest)
        );
    }
    assert!(!h.a.is_locked(&h.admin.key));
    assert_eq!(h.a.device(&h.admin.key).expect("rec").failed_proofs, 0);
    // The owner's request is untouched.
    admitted(h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0));
}

#[test]
fn executable_changed_while_waiting_for_proof_grants_no_unprompted_input() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    // Yes → Ask meanwhile (the owner, or a changed executable): no input without the PC.
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let ok = admitted(h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0));
    assert_eq!(ok.granted, InputRights::NONE);

    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    h.a.pc_check_app(h.app, &identity(r"C:\Games\gta5.exe", Some("Evil"), 1))
        .expect("check");
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn unprompted_kinds_turned_ask_are_not_granted_on_no() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Yes);
    h.set_admin_input(InputRights::TOUCH, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::ALL)));
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let ok = admitted(h.a.pc_answer(r, PcAnswer::No, InputRights::NONE, T0));
    assert_eq!(ok.granted, InputRights::NONE);
}

#[test]
fn view_no_while_waiting_drops_the_request() {
    let mut h = home();
    let (r, c) = proof_needed(h.request(ask(h.admin.key, h.app, InputRights::NONE)));
    let normal = awaiting(h.request(ask(h.normal.key, h.app, InputRights::NONE)));
    h.a.pc_set_view_policy(h.admin.key, h.app, ViewPolicy::No)
        .expect("view no");
    h.a.pc_set_view_policy(h.normal.key, h.app, ViewPolicy::No)
        .expect("view no");
    assert_eq!(
        h.a.submit_play_proof(h.admin.key, r, c.id, &h.admin.answer(&c), T0),
        Err(AccessError::UnknownRequest)
    );
    assert_eq!(
        h.a.pc_answer(normal, PcAnswer::Always, InputRights::NONE, T0),
        Err(AccessError::UnknownRequest)
    );
    assert_eq!(h.a.grants(&h.normal.key, h.app).view, ViewPolicy::No);
    assert_eq!(h.a.sessions().count(), 0);
}

#[test]
fn always_does_not_overwrite_a_no_set_meanwhile() {
    let mut h = home();
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::Ask);
    let r = awaiting(h.request_and_prove(None, ask(h.admin.key, h.app, InputRights::GAMEPAD)));
    h.set_admin_input(InputRights::GAMEPAD, InputPolicy::No);
    let ok = admitted(h.a.pc_answer(r, PcAnswer::Always, InputRights::GAMEPAD, T0));
    assert_eq!(ok.granted, InputRights::NONE);
    assert_eq!(h.a.grants(&h.admin.key, h.app).gamepad, InputPolicy::No);
}
