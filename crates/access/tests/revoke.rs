//! Administrator actions, adding a TV, forgetting a device (§14.5, §18.2; WS1 Task 7).

mod common;

use common::{CountingNonces, TestPhone, add_admin, admin_home, identity, name};
use pcphonic_access::{
    Access, AccessError, AccessState, Actor, AdminProof, AppGrants, AppId, DeviceKey, InputPolicy,
    InputRights, PcAnswer, PcNotice, PlayAsk, PlayStep, Role, Sink, ViewPolicy,
};

const T0: u64 = 50_000_000_000;
const TV: DeviceKey = DeviceKey([0x7E; 32]);
const CAR: DeviceKey = DeviceKey([0xCA; 32]);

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
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    Home {
        a,
        admin,
        normal,
        app,
        rng: CountingNonces(1),
    }
}

impl Home {
    fn proof_of(&mut self, phone_is_admin: Option<&TestPhone>) -> AdminProof {
        let phone = phone_is_admin.unwrap_or(&self.admin);
        let c = self
            .a
            .begin_admin_action(phone.key, T0, &mut self.rng)
            .expect("challenge");
        self.a
            .finish_admin_action(phone.key, c.id, &phone.answer(&c), T0)
            .expect("proof")
    }

    fn play(&mut self, phone: &TestPhone, want: InputRights, sink: Sink) -> PlayStep {
        let ask = PlayAsk {
            device: phone.key,
            app: self.app,
            want,
            away: false,
            sink,
        };
        let step = self.a.request_play(ask, T0, &mut self.rng).expect("play");
        match step {
            PlayStep::ProofNeeded { request, challenge } => self
                .a
                .submit_play_proof(
                    phone.key,
                    request,
                    challenge.id,
                    &phone.answer(&challenge),
                    T0,
                )
                .expect("proof"),
            other => other,
        }
    }
}

fn sorted(mut v: Vec<DeviceKey>) -> Vec<DeviceKey> {
    v.sort();
    v
}

#[test]
fn administrator_adds_a_tv_with_proof() {
    let mut h = home();
    h.a.pair_device(CAR, Role::Car, name("Coche")).expect("car");
    let proof = h.proof_of(None);
    let introduced =
        h.a.add_screen(proof, TV, Role::Screen, name("Tele"))
            .expect("add tv");
    assert_eq!(introduced.notice, PcNotice::ScreenAdded { screen: TV });
    assert_eq!(introduced.introduce_to, sorted(vec![h.normal.key, CAR]));
    let rec = h.a.device(&TV).expect("tv");
    assert_eq!(rec.role, Role::Screen);
    assert!(!h.a.is_administrator(&TV));

    let proof = h.proof_of(None);
    assert_eq!(
        h.a.add_screen(proof, TV, Role::Screen, name("Tele")).err(),
        Some(AccessError::AlreadyPaired)
    );
}

#[test]
fn adding_a_phone_as_a_screen_is_refused() {
    let mut h = home();
    let proof = h.proof_of(None);
    assert_eq!(
        h.a.add_screen(proof, DeviceKey([5; 32]), Role::Phone, name("x"))
            .err(),
        Some(AccessError::WrongRole)
    );
    assert!(h.a.device(&DeviceKey([5; 32])).is_none());
}

#[test]
fn a_demoted_administrator_cannot_use_an_old_proof() {
    let mut h = home();
    let proof = h.proof_of(None);
    h.a.pc_clear_administrator(h.admin.key).expect("demote");
    assert_eq!(
        h.a.add_screen(proof, TV, Role::Screen, name("Tele")).err(),
        Some(AccessError::NotAdministrator)
    );
    assert!(h.a.device(&TV).is_none());
}

#[test]
fn administrator_changes_a_permission_from_the_phone() {
    let mut h = home();
    let proof = h.proof_of(None);
    h.a.admin_set_view_policy(proof, h.normal.key, h.app, ViewPolicy::Yes)
        .expect("view");
    assert_eq!(h.a.grants(&h.normal.key, h.app).view, ViewPolicy::Yes);

    let proof = h.proof_of(None);
    h.a.admin_set_input_policy(
        proof,
        h.admin.key,
        h.app,
        InputRights::GAMEPAD,
        InputPolicy::Yes,
    )
    .expect("input");
    assert_eq!(h.a.grants(&h.admin.key, h.app).gamepad, InputPolicy::Yes);

    // Same rules as on the PC: no input for a normal phone.
    let proof = h.proof_of(None);
    assert_eq!(
        h.a.admin_set_input_policy(
            proof,
            h.normal.key,
            h.app,
            InputRights::GAMEPAD,
            InputPolicy::Yes
        ),
        Err(AccessError::NotAdministrator)
    );
}

#[test]
fn forgetting_from_the_pc_removes_keys_and_grants() {
    let mut h = home();
    let other = add_admin(&mut h.a, 3);
    h.a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    h.a.pc_set_input_policy(h.admin.key, h.app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("gamepad");
    let gone = h.a.forget(Actor::Pc, h.admin.key).expect("forget");
    assert_eq!(gone.removed, h.admin.key);
    assert_eq!(gone.notify, sorted(vec![h.normal.key, other.key, TV]));
    assert!(gone.ended.is_empty());
    assert!(h.a.device(&h.admin.key).is_none());
    assert!(!h.a.is_administrator(&h.admin.key));
    assert_eq!(h.a.grants(&h.admin.key, h.app), AppGrants::default());
    assert!(h.a.state().grants.iter().all(|g| g.device != h.admin.key));
    assert_eq!(
        h.a.forget(Actor::Pc, h.admin.key).err(),
        Some(AccessError::UnknownDevice)
    );
}

#[test]
fn another_administrator_can_forget_a_lost_phone() {
    let mut h = home();
    let other = add_admin(&mut h.a, 3);
    let proof = h.proof_of(Some(&other));
    let gone =
        h.a.forget(Actor::Admin(proof), h.admin.key)
            .expect("forget");
    assert_eq!(gone.notify, sorted(vec![h.normal.key, other.key]));
    assert!(h.a.is_revoked(&h.admin.key));
}

#[test]
fn a_locked_administrator_cannot_forget() {
    let mut h = home();
    let other = add_admin(&mut h.a, 3);
    let proof = h.proof_of(Some(&other));
    for _ in 0..pcphonic_access::timing::MAX_FAILED_PROOFS {
        let c =
            h.a.begin_admin_action(other.key, T0, &mut h.rng)
                .expect("challenge");
        let _ = h.a.finish_admin_action(other.key, c.id, b"bad", T0);
    }
    assert_eq!(
        h.a.forget(Actor::Admin(proof), h.admin.key).err(),
        Some(AccessError::LockedOut)
    );
    assert!(h.a.device(&h.admin.key).is_some());
}

#[test]
fn forget_ends_sessions_and_open_prompts() {
    let mut h = home();
    h.a.pc_set_input_policy(h.admin.key, h.app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("gamepad");
    let PlayStep::Admitted(live) = h.play(
        &h.admin.clone_phone(),
        InputRights::GAMEPAD,
        Sink::Requester,
    ) else {
        panic!("admitted");
    };
    let normal = h.normal.clone_phone();
    let PlayStep::AwaitingPc(prompt) = h.play(&normal, InputRights::NONE, Sink::Requester) else {
        panic!("prompt");
    };
    let gone = h.a.forget(Actor::Pc, h.admin.key).expect("forget");
    assert_eq!(gone.ended, vec![live.session]);
    assert!(h.a.session(live.session).is_none());
    assert_eq!(h.a.input_holder(), None);

    let gone = h.a.forget(Actor::Pc, h.normal.key).expect("forget");
    assert!(gone.ended.is_empty());
    assert!(h.a.pc_prompts().is_empty());
    assert_eq!(
        h.a.pc_answer(prompt, PcAnswer::Once, InputRights::NONE, T0),
        Err(AccessError::UnknownRequest)
    );
}

#[test]
fn forget_drops_an_outstanding_start_proof() {
    let mut h = home();
    let ask = PlayAsk {
        device: h.admin.key,
        app: h.app,
        want: InputRights::NONE,
        away: false,
        sink: Sink::Requester,
    };
    let Ok(PlayStep::ProofNeeded { request, challenge }) = h.a.request_play(ask, T0, &mut h.rng)
    else {
        panic!("proof needed");
    };
    h.a.forget(Actor::Pc, h.admin.key).expect("forget");
    assert_eq!(
        h.a.submit_play_proof(
            h.admin.key,
            request,
            challenge.id,
            &h.admin.answer(&challenge),
            T0
        ),
        Err(AccessError::UnknownRequest)
    );
    assert!(h.a.sessions().next().is_none());
}

#[test]
fn forgetting_a_tv_ends_sessions_shown_on_it() {
    let mut h = home();
    h.a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    let admin = h.admin.clone_phone();
    let PlayStep::Admitted(on_tv) = h.play(&admin, InputRights::NONE, Sink::Screen(TV)) else {
        panic!("admitted");
    };
    let PlayStep::Admitted(on_phone) = h.play(&admin, InputRights::NONE, Sink::Requester) else {
        panic!("admitted");
    };
    let gone = h.a.forget(Actor::Pc, TV).expect("forget tv");
    assert_eq!(gone.ended, vec![on_tv.session]);
    assert!(h.a.session(on_phone.session).is_some());
}

#[test]
fn forgotten_device_is_refused() {
    let mut h = home();
    h.a.forget(Actor::Pc, h.normal.key).expect("forget");
    assert!(h.a.is_revoked(&h.normal.key));
    assert!(!h.a.is_revoked(&h.admin.key));
    let ask = PlayAsk {
        device: h.normal.key,
        app: h.app,
        want: InputRights::NONE,
        away: false,
        sink: Sink::Requester,
    };
    assert_eq!(
        h.a.request_play(ask, T0, &mut h.rng),
        Err(AccessError::UnknownDevice)
    );
}

#[test]
fn a_device_that_was_off_learns_on_next_contact() {
    let mut h = home();
    h.a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    h.a.forget(Actor::Pc, h.normal.key).expect("forget");
    assert_eq!(h.a.pending_revocations_for(&TV), vec![h.normal.key]);
    assert_eq!(
        h.a.pending_revocations_for(&h.admin.key),
        vec![h.normal.key]
    );
    h.a.ack_revocation(TV, h.normal.key);
    assert!(h.a.pending_revocations_for(&TV).is_empty());
    assert_eq!(
        h.a.pending_revocations_for(&h.admin.key),
        vec![h.normal.key]
    );
    assert!(h.a.is_revoked(&h.normal.key));
}

#[test]
fn forgetting_a_device_drops_it_from_pending_notices() {
    let mut h = home();
    h.a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    h.a.forget(Actor::Pc, h.normal.key).expect("forget phone");
    h.a.forget(Actor::Pc, TV).expect("forget tv");
    let first =
        h.a.state()
            .revocations
            .iter()
            .find(|r| r.removed == h.normal.key)
            .expect("tombstone");
    assert_eq!(first.pending, vec![h.admin.key]);
    assert!(h.a.pending_revocations_for(&TV).is_empty());
}

#[test]
fn repairing_a_forgotten_phone_starts_it_fresh() {
    let mut h = home();
    h.a.pc_set_view_policy(h.admin.key, h.app, ViewPolicy::Yes)
        .expect("view");
    h.a.forget(Actor::Pc, h.admin.key).expect("forget");
    h.a.pair_device(h.admin.key, Role::Phone, name("De nuevo"))
        .expect("re-pair");
    assert!(!h.a.is_revoked(&h.admin.key));
    assert!(!h.a.is_administrator(&h.admin.key));
    assert_eq!(h.a.grants(&h.admin.key, h.app), AppGrants::default());
    assert!(h.a.pending_revocations_for(&h.normal.key).is_empty());
}

#[test]
fn revocations_survive_a_restart() {
    let mut h = home();
    h.a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    h.a.forget(Actor::Pc, h.normal.key).expect("forget");
    let json = serde_json::to_string(h.a.state()).expect("to json");
    let state: AccessState = serde_json::from_str(&json).expect("from json");
    let a = Access::from_state(state).expect("restore");
    assert!(a.is_revoked(&h.normal.key));
    assert_eq!(a.pending_revocations_for(&TV), vec![h.normal.key]);
}

#[test]
fn an_administrator_cannot_bring_back_a_forgotten_device() {
    let mut h = home();
    h.a.forget(Actor::Pc, h.normal.key).expect("forget");
    let proof = h.proof_of(None);
    assert_eq!(
        h.a.add_screen(proof, h.normal.key, Role::Screen, name("Tele"))
            .err(),
        Some(AccessError::Revoked)
    );
    assert!(h.a.is_revoked(&h.normal.key));
    assert!(h.a.device(&h.normal.key).is_none());
}
