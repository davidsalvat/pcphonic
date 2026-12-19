//! Administrator challenge, proof and lockout (§6.6; WS1 Task 4).

mod common;

use common::{CountingNonces, PC, TestPhone, add_admin, admin_home, name};
use pcphonic_access::timing::{CHALLENGE_TTL_US, MAX_FAILED_PROOFS};
use pcphonic_access::{
    Access, AccessError, AccessState, DeviceKey, Nonce, NonceSource, OsNonces, PROOF_DOMAIN,
    PROOF_MESSAGE_LEN, ProofPurpose, Role, proof_message,
};

const T0: u64 = 1_000_000_000;

fn bad_proof(a: &mut Access, phone: &TestPhone, rng: &mut CountingNonces) -> AccessError {
    let c = a.begin_admin_action(phone.key, T0, rng).expect("challenge");
    let wrong = phone.sign(b"not the proof message");
    a.finish_admin_action(phone.key, c.id, &wrong, T0)
        .expect_err("must fail")
}

fn good_proof(a: &mut Access, phone: &TestPhone, rng: &mut CountingNonces) {
    let c = a.begin_admin_action(phone.key, T0, rng).expect("challenge");
    let proof = a
        .finish_admin_action(phone.key, c.id, &phone.answer(&c), T0)
        .expect("good proof");
    assert_eq!(proof.device(), phone.key);
}

#[test]
fn os_nonces_are_random() {
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    OsNonces.fill(&mut a).expect("fill");
    OsNonces.fill(&mut b).expect("fill");
    assert_ne!(a, b);
}

#[test]
fn proof_message_layout() {
    let phone = DeviceKey([0x11; 32]);
    let nonce = Nonce([0x22; 32]);
    let m = proof_message(&PC, &phone, ProofPurpose::Reauth, &nonce);
    assert_eq!(m.len(), PROOF_MESSAGE_LEN);
    assert_eq!(PROOF_MESSAGE_LEN, 121);
    assert_eq!(&m[0..24], PROOF_DOMAIN);
    assert_eq!(&m[24..56], &PC.0);
    assert_eq!(&m[56..88], &phone.0);
    assert_eq!(m[88], 2);
    assert_eq!(&m[89..121], &nonce.0);
    assert_eq!(ProofPurpose::StartSession as u8, 1);
    assert_eq!(ProofPurpose::AdminAction as u8, 3);
}

#[test]
fn valid_signature_is_accepted() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_eq!(c.purpose, ProofPurpose::AdminAction);
    assert_eq!(c.issued_us, T0);
    assert_eq!(c.nonce, Nonce([1; 32]));
    let proof = a
        .finish_admin_action(phone.key, c.id, &phone.answer(&c), T0 + 1)
        .expect("proof");
    assert_eq!(proof.device(), phone.key);
}

#[test]
fn signature_for_another_pc_is_refused() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let other_pc = DeviceKey([0xEE; 32]);
    let sig = phone.sign(&proof_message(&other_pc, &phone.key, c.purpose, &c.nonce));
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &sig, T0).err(),
        Some(AccessError::BadSignature)
    );
}

#[test]
fn signature_for_another_purpose_is_refused() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let sig = phone.sign(&proof_message(
        &PC,
        &phone.key,
        ProofPurpose::StartSession,
        &c.nonce,
    ));
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &sig, T0).err(),
        Some(AccessError::BadSignature)
    );
}

#[test]
fn fixed_size_signature_is_refused() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let sig = phone.sign_fixed(&proof_message(&PC, &phone.key, c.purpose, &c.nonce));
    assert_eq!(sig.len(), 64);
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &sig, T0).err(),
        Some(AccessError::BadSignature)
    );
}

#[test]
fn signature_of_another_phone_key_is_refused() {
    let (mut a, phone) = admin_home();
    let thief = TestPhone::new(1);
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &thief.answer(&c), T0)
            .err(),
        Some(AccessError::BadSignature)
    );
}

#[test]
fn nonce_is_single_use() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let sig = phone.answer(&c);
    a.finish_admin_action(phone.key, c.id, &sig, T0)
        .expect("first");
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &sig, T0).err(),
        Some(AccessError::UnknownChallenge)
    );
}

#[test]
fn failed_attempt_also_consumes_the_challenge() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &[0x30, 0x00], T0)
            .err(),
        Some(AccessError::BadSignature)
    );
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &phone.answer(&c), T0)
            .err(),
        Some(AccessError::UnknownChallenge)
    );
}

#[test]
fn challenge_lives_60_s() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    a.finish_admin_action(
        phone.key,
        c.id,
        &phone.answer(&c),
        T0 + CHALLENGE_TTL_US - 1,
    )
    .expect("just in time");

    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &phone.answer(&c), T0 + CHALLENGE_TTL_US)
            .err(),
        Some(AccessError::ChallengeExpired)
    );
    assert_eq!(a.device(&phone.key).expect("record").failed_proofs, 0);
}

#[test]
fn new_challenge_replaces_the_outstanding_one() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let old = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let new = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_ne!(old.id, new.id);
    assert_eq!(
        a.finish_admin_action(phone.key, old.id, &phone.answer(&old), T0)
            .err(),
        Some(AccessError::UnknownChallenge)
    );
    a.finish_admin_action(phone.key, new.id, &phone.answer(&new), T0)
        .expect("new one works");
}

#[test]
fn another_device_cannot_use_my_challenge() {
    let (mut a, phone) = admin_home();
    let other = add_admin(&mut a, 2);
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    assert_eq!(
        a.finish_admin_action(other.key, c.id, &other.answer(&c), T0)
            .err(),
        Some(AccessError::UnknownChallenge)
    );
    a.finish_admin_action(phone.key, c.id, &phone.answer(&c), T0)
        .expect("still mine");
}

#[test]
fn normal_phone_gets_no_challenge() {
    let mut a = Access::new(PC);
    let phone = TestPhone::new(1);
    a.pair_device(phone.key, Role::Phone, name("Pixel"))
        .expect("pair");
    let mut rng = CountingNonces(1);
    assert_eq!(
        a.begin_admin_action(phone.key, T0, &mut rng).err(),
        Some(AccessError::NotAdministrator)
    );
    assert_eq!(
        a.begin_admin_action(DeviceKey([9; 32]), T0, &mut rng).err(),
        Some(AccessError::UnknownDevice)
    );
}

#[test]
fn five_failed_proofs_in_a_row_lock() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    for _ in 1..MAX_FAILED_PROOFS {
        assert_eq!(
            bad_proof(&mut a, &phone, &mut rng),
            AccessError::BadSignature
        );
        assert!(!a.is_locked(&phone.key));
    }
    assert_eq!(bad_proof(&mut a, &phone, &mut rng), AccessError::LockedOut);
    assert!(a.is_locked(&phone.key));
    assert_eq!(
        a.begin_admin_action(phone.key, T0, &mut rng).err(),
        Some(AccessError::LockedOut)
    );
}

#[test]
fn a_success_resets_the_count() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    for _ in 0..4 {
        bad_proof(&mut a, &phone, &mut rng);
    }
    good_proof(&mut a, &phone, &mut rng);
    for _ in 0..4 {
        bad_proof(&mut a, &phone, &mut rng);
    }
    assert!(!a.is_locked(&phone.key));
}

#[test]
fn pc_confirmation_unlocks() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    for _ in 0..MAX_FAILED_PROOFS {
        bad_proof(&mut a, &phone, &mut rng);
    }
    assert!(a.is_locked(&phone.key));
    a.pc_confirm_device(phone.key).expect("confirm");
    assert!(!a.is_locked(&phone.key));
    assert_eq!(a.device(&phone.key).expect("record").failed_proofs, 0);
    good_proof(&mut a, &phone, &mut rng);
    assert_eq!(
        a.pc_confirm_device(DeviceKey([9; 32])),
        Err(AccessError::UnknownDevice)
    );
}

fn restart(a: &Access) -> Access {
    let json = serde_json::to_string(a.state()).expect("to json");
    let state: AccessState = serde_json::from_str(&json).expect("from json");
    Access::from_state(state).expect("from state")
}

#[test]
fn lockout_survives_a_restart() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    for _ in 0..MAX_FAILED_PROOFS {
        bad_proof(&mut a, &phone, &mut rng);
    }
    let a = restart(&a);
    assert!(a.is_locked(&phone.key));

    let (mut a, phone) = admin_home();
    for _ in 0..4 {
        bad_proof(&mut a, &phone, &mut rng);
    }
    let mut a = restart(&a);
    assert!(!a.is_locked(&phone.key));
    assert_eq!(bad_proof(&mut a, &phone, &mut rng), AccessError::LockedOut);
    assert!(a.is_locked(&phone.key));
}

#[test]
fn challenges_do_not_survive_a_restart() {
    let (mut a, phone) = admin_home();
    let mut rng = CountingNonces(1);
    let c = a
        .begin_admin_action(phone.key, T0, &mut rng)
        .expect("challenge");
    let mut a = restart(&a);
    assert_eq!(
        a.finish_admin_action(phone.key, c.id, &phone.answer(&c), T0)
            .err(),
        Some(AccessError::UnknownChallenge)
    );
}
