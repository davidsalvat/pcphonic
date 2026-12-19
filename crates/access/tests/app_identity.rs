//! "A game update replaces the executable" (§6.4; WS1 Task 3).

mod common;

use common::{PC, TestPhone, identity, name};
use pcphonic_access::{
    Access, AccessError, AppCheck, AppId, InputPolicy, InputRights, Role, ViewPolicy,
};

const GTA: &str = r"C:\Games\gta5.exe";

fn setup(stored: pcphonic_access::AppIdentity) -> (Access, TestPhone, AppId) {
    let p = TestPhone::new(1);
    let mut a = Access::new(PC);
    a.pair_device(p.key, Role::Phone, name("Pixel"))
        .expect("pair");
    a.pc_set_administrator(p.key, &p.spki()).expect("admin");
    let app = a.pc_share_app(stored);
    a.pc_set_view_policy(p.key, app, ViewPolicy::Yes)
        .expect("view");
    a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("gamepad");
    (a, p, app)
}

fn check(stored: pcphonic_access::AppIdentity, seen: pcphonic_access::AppIdentity) -> AppCheck {
    let (mut a, _, app) = setup(stored);
    a.pc_check_app(app, &seen).expect("check")
}

#[test]
fn same_signer_same_hash_is_same() {
    assert_eq!(
        check(
            identity(GTA, Some("Rockstar"), 1),
            identity(GTA, Some("Rockstar"), 1)
        ),
        AppCheck::Same
    );
}

#[test]
fn same_signer_new_hash_keeps_grants() {
    let (mut a, p, app) = setup(identity(GTA, Some("Rockstar"), 1));
    let updated = identity(GTA, Some("Rockstar"), 2);
    assert_eq!(a.pc_check_app(app, &updated), Ok(AppCheck::Updated));
    let g = a.grants(&p.key, app);
    assert_eq!(g.gamepad, InputPolicy::Yes);
    assert_eq!(g.view, ViewPolicy::Yes);
    // The stored hash is now the new one.
    assert_eq!(a.pc_check_app(app, &updated), Ok(AppCheck::Same));
}

#[test]
fn changed_signer_asks_again() {
    assert_eq!(
        check(
            identity(GTA, Some("Rockstar"), 1),
            identity(GTA, Some("Evil"), 1)
        ),
        AppCheck::AskAgain
    );
}

#[test]
fn lost_signature_asks_again() {
    assert_eq!(
        check(identity(GTA, Some("Rockstar"), 1), identity(GTA, None, 1)),
        AppCheck::AskAgain
    );
}

#[test]
fn newly_signed_asks_again() {
    assert_eq!(
        check(identity(GTA, None, 1), identity(GTA, Some("Rockstar"), 1)),
        AppCheck::AskAgain
    );
}

#[test]
fn unsigned_same_hash_is_same() {
    assert_eq!(
        check(identity(GTA, None, 1), identity(GTA, None, 1)),
        AppCheck::Same
    );
}

#[test]
fn unsigned_new_hash_asks_again() {
    assert_eq!(
        check(identity(GTA, None, 1), identity(GTA, None, 2)),
        AppCheck::AskAgain
    );
}

#[test]
fn moved_executable_asks_again() {
    assert_eq!(
        check(
            identity(GTA, Some("Rockstar"), 1),
            identity(r"D:\Games\gta5.exe", Some("Rockstar"), 1)
        ),
        AppCheck::AskAgain
    );
}

#[test]
fn ask_again_turns_yes_into_ask_and_keeps_no() {
    let (mut a, p, app) = setup(identity(GTA, Some("Rockstar"), 1));
    let seen = identity(GTA, Some("Evil"), 1);
    assert_eq!(a.pc_check_app(app, &seen), Ok(AppCheck::AskAgain));
    let g = a.grants(&p.key, app);
    assert_eq!(g.view, ViewPolicy::Ask);
    assert_eq!(g.gamepad, InputPolicy::Ask);
    assert_eq!(g.touch, InputPolicy::No);
    assert_eq!(g.keyboard_mouse, InputPolicy::No);
    // The seen identity is now the stored one.
    assert_eq!(a.pc_check_app(app, &seen), Ok(AppCheck::Same));
}

#[test]
fn ask_again_keeps_view_no() {
    let (mut a, p, app) = setup(identity(GTA, None, 1));
    a.pc_set_view_policy(p.key, app, ViewPolicy::No)
        .expect("view no");
    assert_eq!(
        a.pc_check_app(app, &identity(GTA, None, 2)),
        Ok(AppCheck::AskAgain)
    );
    assert_eq!(a.grants(&p.key, app).view, ViewPolicy::No);
}

#[test]
fn path_case_and_slashes_do_not_matter() {
    assert_eq!(
        check(
            identity("C:/Games/GTA5.exe", Some("Rockstar"), 1),
            identity(r"c:\games\gta5.exe", Some("Rockstar"), 1)
        ),
        AppCheck::Same
    );
}

#[test]
fn unknown_app_is_an_error() {
    let (mut a, _, _) = setup(identity(GTA, None, 1));
    assert_eq!(
        a.pc_check_app(AppId(999), &identity(GTA, None, 1)),
        Err(AccessError::UnknownApp)
    );
}
