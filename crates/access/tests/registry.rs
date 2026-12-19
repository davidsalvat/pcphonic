//! Home registry, grants and the persisted state (WS1 Task 2).

mod common;

use common::{PC, TestPhone, identity, name};
use pcphonic_access::{
    Access, AccessError, AccessState, AppGrants, DeviceKey, InputPolicy, InputRights, Role,
    ViewPolicy,
};

const TV: DeviceKey = DeviceKey([0x7E; 32]);
const CAR: DeviceKey = DeviceKey([0xCA; 32]);

fn home_with(phone: &TestPhone) -> Access {
    let mut a = Access::new(PC);
    a.pair_device(phone.key, Role::Phone, name("Pixel de Ana"))
        .expect("pair");
    a
}

#[test]
fn new_phone_is_not_administrator() {
    let p = TestPhone::new(1);
    let a = home_with(&p);
    assert!(!a.is_administrator(&p.key));
    let rec = a.device(&p.key).expect("record");
    assert_eq!(rec.role, Role::Phone);
    assert!(rec.admin_key.is_none());
}

#[test]
fn pairing_the_same_key_twice_is_refused() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    assert_eq!(
        a.pair_device(p.key, Role::Phone, name("otro")),
        Err(AccessError::AlreadyPaired)
    );
}

#[test]
fn administrator_key_must_be_a_p256_spki() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    let spki = p.spki();
    assert_eq!(spki.len(), 91);

    let bare_point = spki[26..].to_vec();
    let mut bad_prefix = spki.clone();
    bad_prefix[10] ^= 0x01;
    let mut compressed = spki.clone();
    compressed[26] = 0x02;
    for bad in [bare_point, bad_prefix, compressed, Vec::new()] {
        assert_eq!(
            a.pc_set_administrator(p.key, &bad),
            Err(AccessError::InvalidPublicKey)
        );
        assert!(!a.is_administrator(&p.key));
    }
    a.pc_set_administrator(p.key, &spki).expect("valid spki");
    assert!(a.is_administrator(&p.key));
}

#[test]
fn only_phones_can_be_administrators() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    a.pair_device(CAR, Role::Car, name("Coche")).expect("car");
    assert_eq!(
        a.pc_set_administrator(TV, &p.spki()),
        Err(AccessError::WrongRole)
    );
    assert_eq!(
        a.pc_set_administrator(CAR, &p.spki()),
        Err(AccessError::WrongRole)
    );
    assert_eq!(
        a.pc_set_administrator(DeviceKey([9; 32]), &p.spki()),
        Err(AccessError::UnknownDevice)
    );
}

#[test]
fn default_grants_are_view_ask_input_no() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", Some("Rockstar"), 1));
    assert_eq!(a.grants(&p.key, app), AppGrants::default());
    let g = a.grants(&p.key, app);
    assert_eq!(g.view, ViewPolicy::Ask);
    assert_eq!(g.kinds_with(InputPolicy::No), InputRights::ALL);
}

#[test]
fn input_policy_is_refused_for_a_normal_phone() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    assert_eq!(
        a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::Yes),
        Err(AccessError::NotAdministrator)
    );
    assert_eq!(
        a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::Ask),
        Err(AccessError::NotAdministrator)
    );
    assert_eq!(
        a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::No),
        Ok(())
    );
}

#[test]
fn screens_and_cars_get_no_grants() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    a.pair_device(CAR, Role::Car, name("Coche")).expect("car");
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    assert_eq!(
        a.pc_set_view_policy(TV, app, ViewPolicy::Yes),
        Err(AccessError::WrongRole)
    );
    assert_eq!(
        a.pc_set_view_policy(CAR, app, ViewPolicy::Yes),
        Err(AccessError::WrongRole)
    );
    assert_eq!(
        a.pc_set_input_policy(TV, app, InputRights::GAMEPAD, InputPolicy::No),
        Err(AccessError::WrongRole)
    );
    assert_eq!(
        a.pc_set_view_policy(p.key, pcphonic_access::AppId(999), ViewPolicy::Yes),
        Err(AccessError::UnknownApp)
    );
}

#[test]
fn clearing_administrator_resets_input_to_no() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    a.pc_set_administrator(p.key, &p.spki()).expect("admin");
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    a.pc_set_view_policy(p.key, app, ViewPolicy::Yes)
        .expect("view");
    a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("gamepad");
    a.pc_set_input_policy(p.key, app, InputRights::KEYBOARD_MOUSE, InputPolicy::Ask)
        .expect("km");
    a.pc_clear_administrator(p.key).expect("clear");
    assert!(!a.is_administrator(&p.key));
    let g = a.grants(&p.key, app);
    assert_eq!(g.kinds_with(InputPolicy::No), InputRights::ALL);
    assert_eq!(g.view, ViewPolicy::Yes);
}

#[test]
fn sharing_the_same_path_twice_returns_the_same_id() {
    let mut a = Access::new(PC);
    let first = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    let again = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 2));
    let other = a.pc_share_app(identity(r"C:\Games\other.exe", None, 1));
    assert_eq!(first, again);
    assert_ne!(first, other);
    assert_eq!(a.state().apps.len(), 2);
}

#[test]
fn unsharing_an_app_removes_its_grants() {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    a.pc_set_view_policy(p.key, app, ViewPolicy::Yes)
        .expect("view");
    a.pc_unshare_app(app).expect("unshare");
    assert!(a.state().apps.is_empty());
    assert!(a.state().grants.is_empty());
    assert_eq!(a.pc_unshare_app(app), Err(AccessError::UnknownApp));
    // A re-shared app gets a new id: old grants never come back.
    let again = a.pc_share_app(identity(r"C:\Games\gta5.exe", None, 1));
    assert_ne!(again, app);
    assert_eq!(a.grants(&p.key, again), AppGrants::default());
}

fn full_home() -> Access {
    let p = TestPhone::new(1);
    let mut a = home_with(&p);
    a.pc_set_administrator(p.key, &p.spki()).expect("admin");
    a.pair_device(TV, Role::Screen, name("Tele")).expect("tv");
    let app = a.pc_share_app(identity(r"C:\Games\gta5.exe", Some("Rockstar Games"), 1));
    a.pc_set_view_policy(p.key, app, ViewPolicy::Yes)
        .expect("view");
    a.pc_set_input_policy(p.key, app, InputRights::GAMEPAD, InputPolicy::Yes)
        .expect("gamepad");
    a
}

#[test]
fn state_round_trips_through_json() {
    let a = full_home();
    let json = serde_json::to_string(a.state()).expect("to json");
    let back: AccessState = serde_json::from_str(&json).expect("from json");
    let restored = Access::from_state(back).expect("from state");
    assert_eq!(restored.state(), a.state());
}

#[test]
fn newer_state_version_is_refused() {
    let a = full_home();
    let mut state = a.state().clone();
    state.version = 2;
    assert_eq!(
        Access::from_state(state).err(),
        Some(AccessError::UnsupportedStateVersion(2))
    );
}

#[test]
fn admin_key_of_wrong_length_fails_to_deserialize() {
    let a = full_home();
    let mut value = serde_json::to_value(a.state()).expect("to value");
    let key = value["devices"][0]["admin_key"]
        .as_array_mut()
        .expect("admin key array");
    assert_eq!(key.len(), 65);
    key.pop();
    assert!(serde_json::from_value::<AccessState>(value.clone()).is_err());
    // A 65-byte array that does not start with 0x04 is refused too.
    let key = value["devices"][0]["admin_key"]
        .as_array_mut()
        .expect("admin key array");
    key.insert(0, serde_json::json!(2));
    assert!(serde_json::from_value::<AccessState>(value).is_err());
}

#[test]
fn debug_output_hides_names_paths_and_keys() {
    let a = full_home();
    let dbg = format!("{:?}", a.state()).to_lowercase();
    for secret in ["pixel", "games", "gta5", "rockstar", "tele"] {
        assert!(!dbg.contains(secret), "{secret} leaked in {dbg}");
    }
}
