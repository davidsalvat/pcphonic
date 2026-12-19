# Game Streaming WS1 Access Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pure-Rust crate `pcphonic-access` that holds, on the PC, who belongs to the home, who may see and control which shared application, and decides every play request (D2), administrator proof (§6.6), re-authentication, lockout and revocation (§18.2), with every timing rule tested at the spec's exact numbers.

**Architecture:** One owner object, `Access`, wraps a serde-serializable `AccessState` (devices, shared apps, grants, lockout counters, revocations: what the desktop app persists) plus runtime-only tables (pending PC prompts, outstanding challenges, live sessions). Every method takes `now_us: u64` from the caller and randomness through a `NonceSource` trait, so no method reads a clock or does I/O. Administrator proofs are ECDSA P-256 / SHA-256 DER signatures (what Android Keystore `SHA256withECDSA` produces) over a fixed 121-byte message, verified with `ring`.

**Tech Stack:** Rust 2024 (`rust-version` 1.89); `ring 0.17.14` (already in `Cargo.lock` through rustls; licence `Apache-2.0 AND ISC`, both allowed by `deny.toml`); `getrandom 0.4` (`getrandom::fill(&mut [u8])`); `serde 1`; `thiserror 2`; dev-only `serde_json 1`. Facts checked in the registry sources (ring 0.17.14) on 2026-12-19: `ring::signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, bytes).verify(msg, sig) -> Result<(), Unspecified>` (bytes = 65-byte uncompressed point `0x04‖X‖Y`); test-only `EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)`, `EcdsaKeyPair::from_pkcs8(alg, pkcs8, &rng)` (0.17 takes the rng), `key_pair.sign(&rng, msg)`, `KeyPair::public_key()` (65-byte point), `ring::rand::SystemRandom`. Re-check with context7/docs.rs before use (CLAUDE.md).

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` (cited §n): §6.1–§6.4, §6.6, §7.4 (reason names), §12.1 (D2–D5, D8), §14.5–§14.6, §18.2. Index and shared contracts: `docs/superpowers/plans/2026-12-19-game-streaming-master.md`.

## Global Constraints

- Branch `feat/gs-ws1-access` cut from `main`, its own worktree, one PR, merged by Claude after review and green CI (master ruling).
- Owns only new files under `crates/access/**`, plus one line in the root `Cargo.toml` `[workspace.dependencies]`: `ring = "0.17.14"` (master ruling on new workspace dependencies). No other file outside `crates/access/` is touched. The crate joins the workspace through the existing `crates/*` glob.
- Shared contracts (master, verbatim): `DeviceKey([u8; 32])` = SHA-256 of the device's pinned certificate; `InputRights` with `fn bits(self) -> u8` and `fn from_bits(u8) -> Self`, gamepad = `0b001`, touch = `0b010`, keyboard_mouse = `0b100`; times are `u64` microseconds on the shared clock passed in by the caller: the crate never reads a clock.
- Rust stable, edition 2024, `rust-version` 1.89, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden, `thiserror` for errors, no `anyhow`, no platform dependency, no I/O (no files, no sockets). The desktop app persists `AccessState`.
- Never log, and never print in `Debug`: display names, application paths, signer names, file hashes, device keys, nonces, signatures (§6.4 "Logs", CLAUDE.md). The crate emits no `tracing` events at all.
- No user-facing strings in this crate (copy lives in the apps, Spanish first).
- Fixed numbers (spec): PC prompt timeout **30 s** (`30_000_000` µs, D2); away re-proof after **10 min** without input (`600_000_000` µs) and every **60 min** (`3_600_000_000` µs) (§6.6); lockout after **5** failed proofs in a row until confirmed on the PC (§6.6); nonce **32** random bytes.
- Defaults (§6.1): view = Ask; gamepad, touch, keyboard_mouse = No; no device is administrator by default, not even the first (D3); input only for administrator phones; role `screen` and `car` never get input and never start a session (§14.5).
- Each task ends with `/tests` (fmt, clippy, nextest, deny) and `/review-security`.
- Commits: conventional, English, by path (`git add -- <paths> && git commit -m "…" -- <paths>`), ending with the attribution line the session gives.

## Review Focus

1. The shared clock steps backwards (resync) so `now_us` is earlier than a stored time → every elapsed time is computed with `saturating_sub`, nothing expires early, nothing panics. Tests in Task 5 (`clock_going_backwards_expires_nothing`) and Task 6 (`clock_going_backwards_is_not_due`).
2. The PC owner removes a grant, demotes an administrator or unshares the app while that phone is playing → the live session's input narrows at once (or the session ends for an unshared app); the phone's next input is dropped. Tests in Task 6.
3. A device is forgotten (or its app unshared) while its PC prompt is open or its proof is outstanding → the prompt disappears, a late answer or signature returns an error, no session is created. Test in Task 7.
4. The same phone taps "Jugar" twice (second `request_play` while the first is pending or awaiting proof) → the first request and its challenge are dropped, only one prompt shows. Test in Task 5.
5. The saved state comes from a newer app version (unknown `version`) or is restored after a restart mid-lockout → a newer version is refused with an error (never silently loaded with grants dropped), and a lockout and its failure count survive the restart. Tests in Task 2 and Task 4.

---

## File Structure

```
crates/access/
  Cargo.toml
  src/lib.rs        module list, re-exports, crate docs (the "pc_" convention)
  src/error.rs      AccessError, Refusal
  src/device.rs     DeviceKey, Role, DisplayName, AdminPublicKey
  src/rights.rs     InputRights, ViewPolicy, InputPolicy, AppGrants
  src/app.rs        AppId, AppIdentity, AppCheck, identity comparison
  src/timing.rs     every timing constant
  src/state.rs      AccessState and its records (the persisted form), STATE_VERSION
  src/access.rs     Access (state + runtime tables), registry and grant methods
  src/proof.rs      Nonce, NonceSource, OsNonces, Challenge, proof_message, verification, lockout, AdminProof
  src/admission.rs  PlayAsk, PlayStep, PcPrompt, PcAnswer, request/answer/poll
  src/session.rs    Session, re-authentication, effective input, PC override
  src/revoke.rs     Actor, add_screen, forget, revocation notices
  tests/common/mod.rs  TestPhone (ring key pair, SPKI, signing), CountingNonces, home builders
  tests/{registry,app_identity,proof,admission,session,revoke}.rs
```

`Access` methods live in `impl Access` blocks spread over `access.rs`, `proof.rs`, `admission.rs`, `session.rs`, `revoke.rs`; runtime tables are `pub(crate)` fields of `Access`. Homes are tiny (tens of devices), so the state uses `Vec`s with linear lookups: no maps keyed by arrays (serde_json cannot use `[u8; 32]` as a map key).

---

### Task 1: Crate scaffold and identity types

**Files:**
- Create: `crates/access/Cargo.toml`, `crates/access/src/{lib.rs,error.rs,device.rs,rights.rs,timing.rs}`
- Modify: root `Cargo.toml` (`[workspace.dependencies]`: `ring = "0.17.14"` with a one-line comment "administrator proofs (crates/access): ECDSA P-256 verification")

**Interfaces:**
- Produces:
  - `Cargo.toml`: name `pcphonic-access`, description "Home devices, roles, grants, admission and administrator proofs", workspace `version/edition/rust-version/license`, `publish = false`; deps `thiserror`, `serde`, `getrandom`, `ring` (all `.workspace = true`); dev-dep `serde_json`; `[lints] workspace = true`.
  - `device.rs`: `#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct DeviceKey(pub [u8; 32]);` with a manual `Debug` printing `DeviceKey(..)`. `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] pub enum Role { Phone, Screen, Car }`. `#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(transparent)] pub struct DisplayName(String);` with `new(impl Into<String>) -> Self`, `as_str(&self) -> &str`, manual `Debug` printing `DisplayName(..)`.
  - `rights.rs`: `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct InputRights(u8);` with consts `NONE`, `GAMEPAD = 0b001`, `TOUCH = 0b010`, `KEYBOARD_MOUSE = 0b100`, `ALL = 0b111`; `bits(self) -> u8`; `from_bits(u8) -> Self` (unknown bits dropped: `b & 0b111`); `union`, `intersection`, `difference` (`self & !other`), `contains(self, other) -> bool`, `is_empty(self) -> bool`. `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub enum ViewPolicy { #[default] Ask, Yes, No }`; same derives `pub enum InputPolicy { #[default] No, Ask, Yes }`; `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct AppGrants { pub view: ViewPolicy, pub gamepad: InputPolicy, pub touch: InputPolicy, pub keyboard_mouse: InputPolicy }` with `fn kinds_with(&self, p: InputPolicy) -> InputRights` and `fn set_kinds(&mut self, kinds: InputRights, p: InputPolicy)`.
  - `timing.rs`: `pub const PC_PROMPT_TIMEOUT_US: u64 = 30_000_000; pub const CHALLENGE_TTL_US: u64 = 60_000_000; pub const AWAY_IDLE_REAUTH_US: u64 = 600_000_000; pub const AWAY_PERIODIC_REAUTH_US: u64 = 3_600_000_000; pub const MAX_FAILED_PROOFS: u8 = 5;`
  - `error.rs`: `#[derive(Debug, thiserror::Error, PartialEq, Eq)] pub enum AccessError { UnknownDevice, AlreadyPaired, WrongRole, NotAdministrator, InvalidPublicKey, UnknownApp, UnknownChallenge, ChallengeExpired, BadSignature, LockedOut, ReauthRequired, UnknownRequest, UnknownSession, UnsupportedStateVersion(u32), Randomness, Refused(Refusal) }` and `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Refusal { NotAPhone, UnknownScreen, ViewNotAllowed, NotAdmin, Busy, LockedOut, AskedAndDenied, Timeout }` (the last six map to §7.4 reasons `not_admin`, `busy`, `asked_and_denied`, `timeout`; WS6 does the mapping). `#[error]` messages carry no data.
  - `lib.rs`: modules above, `pub use` of every public type; crate doc stating: methods prefixed `pc_` are called only from the PC's own UI (after Windows Hello where §6.6 asks for it), never from a network message handler; this is how "roles only change on the PC" is kept (§6.4).

- [ ] **Step 1: Write failing unit tests**
  - `rights.rs`: `input_bits_match_the_shared_contract` → `GAMEPAD.bits() == 0b001`, `TOUCH.bits() == 0b010`, `KEYBOARD_MOUSE.bits() == 0b100`; `from_bits_drops_unknown_bits` → `from_bits(0xFF) == ALL`, `from_bits(0b1000) == NONE`; `set_operations` → `ALL.difference(TOUCH) == from_bits(0b101)`, `ALL.contains(GAMEPAD)`; `defaults_are_view_ask_input_no` → `AppGrants::default()` has `view == Ask` and every input `No`; `kinds_with_collects_matching_policies`.
  - `device.rs`: `debug_hides_keys_and_names` → `format!("{:?}", DeviceKey([0xAB; 32]))` does not contain `"ab"`/`"AB"`/`"171"`; `format!("{:?}", DisplayName::new("Pixel de Ana"))` does not contain `"Pixel"`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access` — expected: FAIL (types missing).
- [ ] **Step 3: Implement** the five files and the manifest line.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-access` — expected: PASS; `cargo deny check` — expected: no new licence or source finding.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): crate with device, role and input-rights types`.

### Task 2: Registry, grants and persisted state

**Files:**
- Create: `crates/access/src/{state.rs,access.rs,app.rs}`, `crates/access/tests/common/mod.rs`, `crates/access/tests/registry.rs`

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - `device.rs` (extend): `#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(try_from = "Vec<u8>", into = "Vec<u8>")] pub struct AdminPublicKey([u8; 65]);` (serde has no arrays over 32, hence the `Vec` form; `try_from` rejects any length ≠ 65 or first byte ≠ `0x04`); `pub fn from_spki_der(der: &[u8]) -> Result<Self, AccessError>`: accepts exactly the 91-byte P-256 SubjectPublicKeyInfo that Android `PublicKey.getEncoded()` returns, i.e. the fixed 26-byte prefix `30 59 30 13 06 07 2a 86 48 ce 3d 02 01 06 08 2a 86 48 ce 3d 03 01 07 03 42 00` followed by a 65-byte point starting `0x04`; anything else → `InvalidPublicKey`. `pub(crate) fn point(&self) -> &[u8; 65]`. `Debug` prints `AdminPublicKey(..)`.
  - `app.rs` (types only here; rules in Task 3): `#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct AppId(pub u32);` `#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct AppIdentity { path: String, signer: Option<String>, hash: [u8; 32] }` with `pub fn new(path: &str, signer: Option<&str>, hash: [u8; 32]) -> Self` (stores the path ASCII-lowercased with `/` replaced by `\`: Windows paths are case-insensitive) and manual `Debug` printing `AppIdentity(..)`.
  - `state.rs`: `pub const STATE_VERSION: u32 = 1;` `#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)] pub struct AccessState { pub version: u32, pub pc: DeviceKey, pub devices: Vec<DeviceRecord>, pub apps: Vec<SharedApp>, pub grants: Vec<GrantRecord>, pub revocations: Vec<Revocation>, pub next_app_id: u32 }`; `pub struct DeviceRecord { pub key: DeviceKey, pub role: Role, pub name: DisplayName, pub admin_key: Option<AdminPublicKey>, pub failed_proofs: u8, pub locked: bool }` (administrator ⇔ `admin_key.is_some()`); `pub struct SharedApp { pub id: AppId, pub identity: AppIdentity }`; `pub struct GrantRecord { pub device: DeviceKey, pub app: AppId, pub grants: AppGrants }`; `pub struct Revocation { pub removed: DeviceKey, pub pending: Vec<DeviceKey> }` (filled by Task 7). Same derives on every record.
  - `access.rs`: `pub struct Access { state: AccessState, pub(crate) runtime: Runtime }` (`Runtime` is `pub(crate)`, `Default`, extended by later tasks). Methods:
    - `pub fn new(pc: DeviceKey) -> Self`
    - `pub fn from_state(state: AccessState) -> Result<Self, AccessError>` (`version != STATE_VERSION` → `UnsupportedStateVersion(v)`; runtime starts empty)
    - `pub fn state(&self) -> &AccessState`
    - `pub fn pair_device(&mut self, key: DeviceKey, role: Role, name: DisplayName) -> Result<(), AccessError>` (called by the desktop after QR pairing; duplicate → `AlreadyPaired`; never administrator)
    - `pub fn device(&self, key: &DeviceKey) -> Option<&DeviceRecord>`; `pub fn is_administrator(&self, key: &DeviceKey) -> bool`
    - `pub fn pc_set_administrator(&mut self, key: DeviceKey, admin_spki_der: &[u8]) -> Result<(), AccessError>` (role must be `Phone` → else `WrongRole`; replaces an older admin key, e.g. after Keystore invalidation)
    - `pub fn pc_clear_administrator(&mut self, key: DeviceKey) -> Result<(), AccessError>` (removes the admin key, resets every input policy of that phone to `No`)
    - `pub fn pc_share_app(&mut self, identity: AppIdentity) -> AppId` (same normalized path already shared → its existing id)
    - `pub fn pc_unshare_app(&mut self, app: AppId) -> Result<(), AccessError>` (removes the app and its grants)
    - `pub fn grants(&self, device: &DeviceKey, app: AppId) -> AppGrants` (default when no record)
    - `pub fn pc_set_view_policy(&mut self, device: DeviceKey, app: AppId, policy: ViewPolicy) -> Result<(), AccessError>` (device must be a `Phone` → else `WrongRole`; app must exist)
    - `pub fn pc_set_input_policy(&mut self, device: DeviceKey, app: AppId, kinds: InputRights, policy: InputPolicy) -> Result<(), AccessError>` (setting `Ask`/`Yes` on a non-administrator → `NotAdministrator`; `No` always allowed)
  - `tests/common/mod.rs`: `pub struct TestPhone { pub key: DeviceKey, pair: ring::signature::EcdsaKeyPair }` with `pub fn new(seed: u8) -> Self` (key = `DeviceKey([seed; 32])`, fresh P-256 pair), `pub fn spki(&self) -> Vec<u8>` (26-byte prefix ‖ `public_key()`), `pub fn sign(&self, msg: &[u8]) -> Vec<u8>` (ASN.1 DER); `pub const PC: DeviceKey = DeviceKey([0xC0; 32]);` `pub fn identity(path: &str, signer: Option<&str>, hash: u8) -> AppIdentity` (hash `[hash; 32]`); `pub fn name(s: &str) -> DisplayName`.

- [ ] **Step 1: Write failing tests** in `tests/registry.rs`:
  - `new_phone_is_not_administrator` (first paired phone too: `!is_administrator`)
  - `pairing_the_same_key_twice_is_refused` → `Err(AlreadyPaired)`
  - `administrator_key_must_be_a_p256_spki` → `TestPhone::spki()` OK; the bare 65-byte point, a 91-byte SPKI with one prefix byte changed, a 91-byte SPKI whose point starts `0x02`, and `[]` → `Err(InvalidPublicKey)`
  - `only_phones_can_be_administrators` → `Screen` and `Car` → `Err(WrongRole)`
  - `default_grants_are_view_ask_input_no`
  - `input_policy_is_refused_for_a_normal_phone` → `pc_set_input_policy(.., GAMEPAD, Yes)` → `Err(NotAdministrator)`; `No` → `Ok`
  - `screens_and_cars_get_no_grants` → `pc_set_view_policy` on a `Screen` → `Err(WrongRole)`
  - `clearing_administrator_resets_input_to_no` (gamepad `Yes`, keyboard_mouse `Ask` → after clear both `No`, view unchanged)
  - `sharing_the_same_path_twice_returns_the_same_id`
  - `unsharing_an_app_removes_its_grants`
  - `state_round_trips_through_json` (`serde_json::to_string` → `from_str` → `Access::from_state` → `state()` equal)
  - `newer_state_version_is_refused` → version 2 → `Err(UnsupportedStateVersion(2))`
  - `admin_key_of_wrong_length_fails_to_deserialize` (edit the JSON array to 64 bytes → serde error)
  - `debug_output_hides_names_paths_and_keys` → `format!("{:?}", access.state())` contains none of `"pixel"`, `"games"` (from path `C:\Games\gta5.exe`), `"rockstar"` (signer)
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test registry` — expected: FAIL (compile).
- [ ] **Step 3: Implement** `state.rs`, `access.rs`, `app.rs` types, `AdminPublicKey`, and `tests/common/mod.rs`.
- [ ] **Step 4: Run** the same command — expected: PASS.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): home registry, grants and persisted state`.

### Task 3: "A game update replaces the executable" (§6.4)

**Files:**
- Modify: `crates/access/src/app.rs`, `crates/access/src/access.rs`
- Create: `crates/access/tests/app_identity.rs`

**Interfaces:**
- Consumes: `AppIdentity`, `AppId`, `Access::pc_share_app`, `Access::grants`.
- Produces: `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum AppCheck { Same, Updated, AskAgain }`; `pub fn AppIdentity::compare(&self, seen: &AppIdentity) -> AppCheck`; `pub fn Access::pc_check_app(&mut self, app: AppId, seen: &AppIdentity) -> Result<AppCheck, AccessError>`. Effect: `Same` → nothing; `Updated` → stored hash replaced, grants kept; `AskAgain` → stored identity replaced by `seen`, and in every grant record of that app each `Yes` becomes `Ask` (view and input; `No` stays `No`), so the PC asks again before anything runs unattended. The desktop calls it each time it finds the shared process.

Rule table (stored → seen):

| path | signer | hash | result |
|---|---|---|---|
| differs | any | any | `AskAgain` |
| same | `Some(a)` → `Some(a)` | same | `Same` |
| same | `Some(a)` → `Some(a)` | differs | `Updated` |
| same | `Some(a)` → `Some(b)`, `Some` → `None`, `None` → `Some` | any | `AskAgain` |
| same | `None` → `None` | same | `Same` |
| same | `None` → `None` | differs | `AskAgain` |

- [ ] **Step 1: Write failing tests** in `tests/app_identity.rs`: one test per table row (`same_signer_same_hash_is_same`, `same_signer_new_hash_keeps_grants` (gamepad `Yes` still `Yes` after `Updated`, stored hash now the new one so a second check is `Same`), `changed_signer_asks_again`, `lost_signature_asks_again`, `newly_signed_asks_again`, `unsigned_same_hash_is_same`, `unsigned_new_hash_asks_again`, `moved_executable_asks_again`); `ask_again_turns_yes_into_ask_and_keeps_no` (view `Yes`→`Ask`, gamepad `Yes`→`Ask`, touch `No`→`No`); `path_case_and_slashes_do_not_matter` (`C:/Games/GTA5.exe` vs `c:\games\gta5.exe`, same signer and hash → `Same`); `unknown_app_is_an_error` → `Err(UnknownApp)`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test app_identity` — expected: FAIL.
- [ ] **Step 3: Implement** `compare` (exact match on the table) and `pc_check_app`.
- [ ] **Step 4: Run** — expected: PASS.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): keep or re-ask grants when a shared game's executable changes`.

### Task 4: Administrator challenge, proof and lockout (§6.6)

**Files:**
- Create: `crates/access/src/proof.rs`, `crates/access/tests/proof.rs`
- Modify: `crates/access/src/access.rs` (runtime: outstanding challenges), `crates/access/tests/common/mod.rs` (`CountingNonces`)

**Interfaces:**
- Consumes: `Access`, `DeviceRecord.{admin_key, failed_proofs, locked}`, timing constants.
- Produces:
  - `#[derive(Clone, Copy, PartialEq, Eq)] pub struct Nonce(pub [u8; 32]);` (`Debug` → `Nonce(..)`).
  - `pub trait NonceSource { fn fill(&mut self, out: &mut [u8; 32]) -> Result<(), AccessError>; }`; `pub struct OsNonces;` implementing it with `getrandom::fill` (error → `Randomness`).
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] #[repr(u8)] pub enum ProofPurpose { StartSession = 1, Reauth = 2, AdminAction = 3 }`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub struct ChallengeId(pub u64);` `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Challenge { pub id: ChallengeId, pub nonce: Nonce, pub purpose: ProofPurpose, pub issued_us: u64 }`.
  - `pub const PROOF_DOMAIN: &[u8; 24] = b"PCphonic admin proof v1\0";` `pub const PROOF_MESSAGE_LEN: usize = 121;` `pub fn proof_message(pc: &DeviceKey, phone: &DeviceKey, purpose: ProofPurpose, nonce: &Nonce) -> [u8; PROOF_MESSAGE_LEN]` = domain (0..24) ‖ pc (24..56) ‖ phone (56..88) ‖ purpose byte (88) ‖ nonce (89..121). The phone (WS10) signs exactly these bytes; binding the PC key stops a hostile PC from relaying a challenge, binding the purpose stops a session proof being reused as an admin-action proof.
  - `pub(crate) fn Access::issue_challenge(&mut self, device: DeviceKey, purpose: ProofPurpose, now_us: u64, rng: &mut dyn NonceSource) -> Result<Challenge, AccessError>`: device must exist (`UnknownDevice`), be administrator (`NotAdministrator`), not locked (`LockedOut`); at most one outstanding challenge per device (a new one replaces the old).
  - `pub(crate) fn Access::verify_proof(&mut self, device: DeviceKey, id: ChallengeId, purpose: ProofPurpose, signature: &[u8], now_us: u64) -> Result<(), AccessError>`: no outstanding challenge with this `(device, id, purpose)` → `UnknownChallenge` (not counted); `now_us.saturating_sub(issued_us) >= CHALLENGE_TTL_US` → `ChallengeExpired` (removed, not counted); otherwise the challenge is removed (single use, also on failure) and the signature checked with `UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, admin_key.point())`. Failure → `failed_proofs += 1`, at `MAX_FAILED_PROOFS` set `locked = true` and return `LockedOut`, else `BadSignature`. Success → `failed_proofs = 0`.
  - `pub fn Access::begin_admin_action(&mut self, device: DeviceKey, now_us: u64, rng: &mut dyn NonceSource) -> Result<Challenge, AccessError>` (purpose `AdminAction`).
  - `pub struct AdminProof { device: DeviceKey }` (no `Clone`/`Copy`, private field, `pub fn device(&self) -> DeviceKey`); `pub fn Access::finish_admin_action(&mut self, device: DeviceKey, id: ChallengeId, signature: &[u8], now_us: u64) -> Result<AdminProof, AccessError>`. Doc comment carries a `compile_fail` doctest proving `AdminProof` cannot be cloned.
  - `pub fn Access::is_locked(&self, device: &DeviceKey) -> bool`; `pub fn Access::pc_confirm_device(&mut self, device: DeviceKey) -> Result<(), AccessError>` (clears `locked` and `failed_proofs`; the app calls it after Windows Hello).
  - `tests/common`: `pub struct CountingNonces(pub u8)` filling `[n; 32]` and incrementing; `pub fn admin_home() -> (Access, TestPhone)` (PC + one administrator phone).

- [ ] **Step 1: Write failing tests** in `tests/proof.rs`:
  - `os_nonces_are_random` → two `OsNonces` fills differ
  - `proof_message_layout` → length 121, `[0..24] == PROOF_DOMAIN`, `[24..56] == pc.0`, `[56..88] == phone.0`, `[88] == 2` for `Reauth`, `[89..121] == nonce.0`
  - `valid_signature_is_accepted` (sign `proof_message(PC, phone, AdminAction, nonce)` → `finish_admin_action` OK, `proof.device() == phone.key`)
  - `signature_for_another_pc_is_refused` → `BadSignature`
  - `signature_for_another_purpose_is_refused` → `BadSignature`
  - `fixed_size_signature_is_refused` (64-byte r‖s from `ECDSA_P256_SHA256_FIXED_SIGNING`) → `BadSignature`
  - `nonce_is_single_use` → second call with the same id → `UnknownChallenge`
  - `failed_attempt_also_consumes_the_challenge`
  - `challenge_lives_60_s` → at `issued + 59_999_999` OK; a fresh one at `issued + 60_000_000` → `ChallengeExpired`, and `failed_proofs` unchanged
  - `new_challenge_replaces_the_outstanding_one` → old id → `UnknownChallenge`
  - `another_device_cannot_use_my_challenge` → B with A's id → `UnknownChallenge`; A's challenge still verifies
  - `normal_phone_gets_no_challenge` → `NotAdministrator`
  - `five_failed_proofs_in_a_row_lock` → bad #1..#4 → `BadSignature`, `!is_locked`; #5 → `LockedOut`, `is_locked`; `begin_admin_action` → `LockedOut`
  - `a_success_resets_the_count` → 4 bad, 1 good, 4 bad → not locked
  - `pc_confirmation_unlocks` → after lock, `pc_confirm_device` → a good proof works
  - `lockout_survives_a_restart` (lock, JSON round trip through `AccessState`, `from_state` → `is_locked`; 4 bad then restart then 1 bad → locked)
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test proof` and `cargo test -p pcphonic-access --doc` — expected: FAIL.
- [ ] **Step 3: Implement** `proof.rs` and the runtime table.
- [ ] **Step 4: Run** both commands — expected: PASS.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): administrator challenge, proof verification and lockout`.

### Task 5: Play admission (D2), one input session per PC

**Files:**
- Create: `crates/access/src/admission.rs`, `crates/access/src/session.rs` (struct and `end_session` only), `crates/access/tests/admission.rs`
- Modify: `crates/access/src/access.rs` (runtime: pending requests, sessions, id counters)

**Interfaces:**
- Consumes: Task 2 grants, Task 4 `issue_challenge`/`verify_proof`, `PC_PROMPT_TIMEOUT_US`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub struct RequestId(pub u64);` same for `pub struct SessionId(pub u64);`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Sink { Requester, Screen(DeviceKey) }` (§14.6 `PlayRequest` target)
  - `#[derive(Clone, Copy, Debug)] pub struct PlayAsk { pub device: DeviceKey, pub app: AppId, pub want: InputRights, pub away: bool, pub sink: Sink }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum PcNotice { AwayInput { device: DeviceKey, app: AppId }, ScreenAdded { screen: DeviceKey } }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Admitted { pub session: SessionId, pub granted: InputRights, pub notice: Option<PcNotice> }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum PlayStep { Admitted(Admitted), AwaitingPc(RequestId), ProofNeeded { request: RequestId, challenge: Challenge } }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum PcAnswer { Once, Always, No }` (§12.1 D2: "Sí, esta vez" / "Sí, siempre" / "No")
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct PcPrompt { pub request: RequestId, pub device: DeviceKey, pub app: AppId, pub view: bool, pub input: InputRights }` (`view` true when the view itself is asked; `input` = kinds asked)
  - `pub struct Session { pub id: SessionId, pub device: DeviceKey, pub app: AppId, pub sink: Sink, pub granted: InputRights, pub away: bool, pub started_us: u64, pub last_proof_us: u64, pub last_input_us: u64, pub suspended: bool }` (`Debug` derive is fine: keys print redacted)
  - `pub fn Access::request_play(&mut self, ask: PlayAsk, now_us: u64, rng: &mut dyn NonceSource) -> Result<PlayStep, AccessError>`
  - `pub fn Access::submit_play_proof(&mut self, request: RequestId, challenge: ChallengeId, signature: &[u8], now_us: u64) -> Result<PlayStep, AccessError>`
  - `pub fn Access::pc_prompts(&self) -> Vec<PcPrompt>`
  - `pub fn Access::pc_answer(&mut self, request: RequestId, answer: PcAnswer, allow_input: InputRights, now_us: u64) -> Result<PlayStep, AccessError>` (`allow_input` = the prompt's ticked boxes, §10.4; intersected with the asked kinds)
  - `pub fn Access::poll(&mut self, now_us: u64) -> Vec<(RequestId, Result<PlayStep, AccessError>)>` (expires prompts at `now_us.saturating_sub(created_us) >= PC_PROMPT_TIMEOUT_US`)
  - `pub fn Access::session(&self, id: SessionId) -> Option<&Session>`; `pub fn Access::input_holder(&self) -> Option<SessionId>`; `pub fn Access::end_session(&mut self, id: SessionId) -> Result<(), AccessError>`

Decision order in `request_play` (this is the D2 rule; implement in this order):
1. Device unknown → `UnknownDevice`; role not `Phone` → `Refused(NotAPhone)`; app unknown → `UnknownApp`; `Sink::Screen(k)` with `k` unknown or not `Screen`/`Car` → `Refused(UnknownScreen)`.
2. Any earlier pending request of this device is dropped (with its challenge).
3. View policy `No` → `Refused(ViewNotAllowed)`.
4. **Normal phone, or administrator that is locked:** `want` non-empty → `Refused(NotAdmin)` for a normal phone, `Refused(LockedOut)` for a locked administrator. View `Yes` → `Admitted` (granted `NONE`). View `Ask` → `AwaitingPc` (prompt `view: true, input: NONE`).
5. **Administrator (not locked):** D2 lets it start without anyone at the PC, so view `Ask` counts as allowed. `candidate = want ∩ (Yes ∪ Ask kinds)`, `asked = want ∩ Ask kinds`. `candidate` non-empty and another session holds input → `Refused(Busy)`. Otherwise issue a `StartSession` challenge → `ProofNeeded`.
6. `submit_play_proof` OK → `asked` empty → `Admitted(candidate)`; else `AwaitingPc` (prompt `view: false, input: asked`). Proof error → the request is dropped and the `AccessError` returned.
7. `pc_answer`: `Once` → grant `asked ∩ allow_input`; `Always` → also store those kinds `Yes` (or view `Yes` for a normal phone); `No` → normal phone `Refused(AskedAndDenied)`, administrator admitted with `candidate − asked`. Timeout in `poll` = `No`, with `Refused(Timeout)` for a normal phone. Busy is re-checked on admission (grant input only if nobody holds it, else `Refused(Busy)`).
8. Admission creates a `Session` with `started_us = last_proof_us = last_input_us = now_us`; `notice = Some(AwayInput)` when `away` and `granted` non-empty.

- [ ] **Step 1: Write failing tests** in `tests/admission.rs`:
  - `normal_phone_with_view_yes_is_admitted_without_a_prompt` (granted `NONE`, `pc_prompts()` empty)
  - `normal_phone_with_view_ask_waits_for_the_pc` (prompt `view: true`)
  - `once_admits_this_time_only` (second request prompts again)
  - `always_stores_view_yes` (`grants().view == Yes`; next request admitted directly)
  - `no_refuses_with_asked_and_denied`
  - `no_answer_in_30_s_is_no` → `poll(t0 + 29_999_999)` empty; `poll(t0 + 30_000_000)` == `[(id, Err(Refused(Timeout)))]`; prompts empty; late `pc_answer` → `Err(UnknownRequest)`
  - `normal_phone_asking_for_input_is_refused` → `Refused(NotAdmin)`
  - `view_no_refuses_everyone` (normal and administrator)
  - `screens_and_cars_cannot_start_a_session` → `Refused(NotAPhone)`
  - `administrator_starts_without_the_pc_after_proof` (view `Ask`, gamepad `Yes`, want gamepad → `ProofNeeded`; good signature → `Admitted { granted: GAMEPAD, notice: None }`; prompts never shown)
  - `administrator_view_only_also_needs_proof` (want `NONE` → `ProofNeeded`)
  - `input_policy_no_is_simply_not_granted` (want `ALL`, only gamepad `Yes` → granted `GAMEPAD`)
  - `administrator_input_ask_prompts_after_proof` → prompt `input: KEYBOARD_MOUSE`; `Once` with `allow_input = KEYBOARD_MOUSE` → granted includes it; policy still `Ask`
  - `administrator_always_stores_input_yes`
  - `administrator_no_or_timeout_plays_view_only` (granted `candidate − asked`)
  - `bad_start_proof_drops_the_request` → `Err(BadSignature)`, no session
  - `only_one_input_session_per_pc` → admin A holds gamepad; admin B wants gamepad → `Refused(Busy)`; B with want `NONE` → admitted after proof; `end_session(A)` → B's input request succeeds
  - `busy_is_rechecked_when_the_pc_answers`
  - `locked_administrator_cannot_ask_for_input` → `Refused(LockedOut)`; with want `NONE` and view `Ask` → `AwaitingPc`
  - `playing_on_a_screen_needs_a_known_screen` (`Sink::Screen` of an unknown key or of a phone → `Refused(UnknownScreen)`; of a paired `Screen` → session `sink` set, granted input still belongs to the phone)
  - `away_input_session_notifies_the_pc` (away + input → `Some(AwayInput)`; home + input → `None`; away view-only → `None`)
  - `second_tap_replaces_the_pending_request` (Review Focus 4: one prompt; the first request id → `UnknownRequest`; the first challenge → `UnknownChallenge`)
  - `clock_going_backwards_expires_nothing` (Review Focus 1: `poll(t0 - 1)` and `poll(0)` → empty, prompt still there)
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test admission` — expected: FAIL.
- [ ] **Step 3: Implement** `admission.rs` following the decision order, and `Session` with `end_session`.
- [ ] **Step 4: Run** — expected: PASS.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): play admission with PC prompts, administrator start and one input session`.

### Task 6: Re-authentication timings, away flag and live narrowing

**Files:**
- Modify: `crates/access/src/session.rs`, `crates/access/src/access.rs` (`pc_set_input_policy`, `pc_clear_administrator`, `pc_unshare_app`, `pc_check_app` narrow live sessions)
- Create: `crates/access/tests/session.rs`

**Interfaces:**
- Consumes: `Session`, Task 4 `issue_challenge`/`verify_proof` (purpose `Reauth`), `AWAY_IDLE_REAUTH_US`, `AWAY_PERIODIC_REAUTH_US`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ReauthReason { Idle, Periodic }`
  - `pub fn Access::reauth_due(&self, session: SessionId, now_us: u64) -> Option<ReauthReason>`: home → always `None` (one proof per session). Away → `Periodic` when `now − last_proof_us >= AWAY_PERIODIC_REAUTH_US`, else `Idle` when `now − max(last_input_us, last_proof_us) >= AWAY_IDLE_REAUTH_US`, else `None` (all with `saturating_sub`). Only sessions with `granted` non-empty can be due.
  - `pub fn Access::record_input(&mut self, session: SessionId, now_us: u64) -> Result<(), AccessError>`: when due → `Err(ReauthRequired)` and nothing changes (input arriving after the deadline must not refresh it); else `last_input_us = now_us`.
  - `pub fn Access::begin_reauth(&mut self, session: SessionId, now_us: u64, rng: &mut dyn NonceSource) -> Result<Challenge, AccessError>`
  - `pub fn Access::submit_reauth(&mut self, session: SessionId, challenge: ChallengeId, signature: &[u8], now_us: u64) -> Result<(), AccessError>`: success sets `last_proof_us = last_input_us = now_us` (any proof restarts both clocks); failures count toward the lockout of Task 4.
  - `pub fn Access::effective_input(&self, session: SessionId, now_us: u64) -> InputRights`: `NONE` when the session is unknown, `suspended`, the device is locked or not administrator any more, or `reauth_due` is `Some`; else `granted`. The input gate (WS2 via glue) asks this before every event; viewing continues regardless.
  - `pub fn Access::set_away(&mut self, session: SessionId, away: bool) -> Result<(), AccessError>` (path changed to or from the relay; timings apply from the stored clocks, so a long home session that goes away can be due at once)
  - `pub fn Access::pc_suspend_input(&mut self, session: SessionId) -> Result<(), AccessError>` / `pc_resume_input` (§6.3 local override; resume does not bypass a due re-proof)
  - Live narrowing: `pc_set_input_policy(.., No)` removes those kinds from the live session of that (device, app); `pc_clear_administrator` sets the device's live sessions' `granted = NONE`; `pc_unshare_app` ends the app's sessions; `pc_check_app` → `AskAgain` removes kinds whose policy became `Ask` from live sessions.

- [ ] **Step 1: Write failing tests** in `tests/session.rs` (session admitted at `t0` with gamepad):
  - `home_session_never_asks_again` → `reauth_due(t0 + 86_400_000_000) == None`, `effective_input == GAMEPAD`
  - `away_asks_again_after_10_min_without_input` → `record_input(t0 + 300_000_000)`; `reauth_due(t0 + 300_000_000 + 599_999_999) == None`; at `t0 + 300_000_000 + 600_000_000` → `Some(Idle)` and `effective_input == NONE`
  - `away_asks_again_every_60_min_even_with_input` → `record_input` every `60_000_000` µs; `reauth_due(t0 + 3_599_999_999) == None`; `reauth_due(t0 + 3_600_000_000) == Some(Periodic)`
  - `periodic_wins_when_both_are_due`
  - `reauth_restores_input_and_restarts_both_clocks` (after proof at `t1`: `None` at `t1 + 599_999_999`, `Idle` at `t1 + 600_000_000`, and `Periodic` counted from `t1`)
  - `input_after_the_deadline_does_not_refresh_it` → `record_input` → `Err(ReauthRequired)`; still due
  - `failed_reauths_lock_the_phone` → 5 bad → `LockedOut`, `effective_input == NONE`; `pc_confirm_device` + good reauth → `GAMEPAD`
  - `going_away_mid_session_applies_away_timings` (home session, `set_away(true)` at `t0 + 7_200_000_000` → `Periodic` due at once)
  - `viewing_continues_while_input_is_suspended` (session still exists when due or suspended)
  - `pc_override_suspends_and_resumes`
  - `removing_a_grant_narrows_the_live_session` (Review Focus 2)
  - `demoting_the_administrator_drops_live_input` (Review Focus 2)
  - `unsharing_the_app_ends_its_sessions` (Review Focus 2; `session()` → `None`, `input_holder()` → `None`)
  - `clock_going_backwards_is_not_due` (Review Focus 1: away session, `reauth_due(t0 - 1) == None`)
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test session` — expected: FAIL.
- [ ] **Step 3: Implement** the session methods and the live narrowing in the `pc_` setters.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-access` (whole crate: Tasks 2–5 still pass) — expected: PASS.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): away re-proof timings, input suspension and live grant narrowing`.

### Task 7: Administrator actions, adding a TV, forgetting a device (§14.5, §18.2)

**Files:**
- Create: `crates/access/src/revoke.rs`, `crates/access/tests/revoke.rs`
- Modify: `crates/access/src/access.rs` (`pair_device` clears a tombstone)

**Interfaces:**
- Consumes: `AdminProof` (Task 4), `PcNotice` (Task 5), sessions and pending requests (Tasks 5–6), `AccessState.revocations`.
- Produces:
  - `pub enum Actor { Pc, Admin(AdminProof) }`
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Introduced { pub notice: PcNotice, pub introduce_to: Vec<DeviceKey> }` (every other device of the home, sorted, which must learn the new key, §18.2)
  - `pub fn Access::add_screen(&mut self, proof: AdminProof, screen: DeviceKey, role: Role, name: DisplayName) -> Result<Introduced, AccessError>`: role `Screen` or `Car` (else `WrongRole`); the proof's device must still be an unlocked administrator (else `NotAdministrator`/`LockedOut`); `AlreadyPaired` on duplicate; notice `ScreenAdded` (D8: no blocking prompt, only a notification).
  - `pub fn Access::admin_set_view_policy(&mut self, proof: AdminProof, device: DeviceKey, app: AppId, policy: ViewPolicy) -> Result<(), AccessError>` and `pub fn Access::admin_set_input_policy(&mut self, proof: AdminProof, device: DeviceKey, app: AppId, kinds: InputRights, policy: InputPolicy) -> Result<(), AccessError>` (§6.6 "changing permissions from the phone"; same rules as the `pc_` setters; no phone call can change a role).
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Forgotten { pub removed: DeviceKey, pub notify: Vec<DeviceKey>, pub ended: Vec<SessionId> }`
  - `pub fn Access::forget(&mut self, actor: Actor, device: DeviceKey) -> Result<Forgotten, AccessError>`: removes the record (pairing key reference and admin key), its grants, its pending requests and outstanding challenges, ends its sessions and every session whose `sink` is it; drops it from every other `Revocation.pending`; appends `Revocation { removed, pending: notify }` where `notify` = every remaining device, sorted. `Actor::Admin` proof required for a phone ("Olvidar este móvil" on another administrator phone).
  - `pub fn Access::is_revoked(&self, key: &DeviceKey) -> bool` (tombstones are kept for good: 32 bytes each)
  - `pub fn Access::pending_revocations_for(&self, device: &DeviceKey) -> Vec<DeviceKey>` (on next contact, §18.2) and `pub fn Access::ack_revocation(&mut self, by: DeviceKey, removed: DeviceKey)`
  - `pair_device` of a revoked key (a fresh QR pairing on the PC) removes its tombstone; it starts as a new normal phone with default grants.

- [ ] **Step 1: Write failing tests** in `tests/revoke.rs`:
  - `administrator_adds_a_tv_with_proof` (role `Screen`, not administrator, notice `ScreenAdded`, `introduce_to` = the other devices sorted, never the PC or the TV itself)
  - `adding_a_phone_as_a_screen_is_refused` → `WrongRole`
  - `a_demoted_administrator_cannot_use_an_old_proof` (proof obtained, `pc_clear_administrator`, `add_screen` → `NotAdministrator`)
  - `administrator_changes_a_permission_from_the_phone`
  - `forgetting_from_the_pc_removes_keys_and_grants` (`device()` → `None`, `grants()` default, admin key gone, `notify` = remaining devices sorted)
  - `another_administrator_can_forget_a_lost_phone`
  - `forget_ends_sessions_and_open_prompts` (Review Focus 3: live session ended and listed in `ended`; open prompt gone from `pc_prompts`; late `pc_answer` → `UnknownRequest`; late `submit_play_proof` → `UnknownRequest`)
  - `forgetting_a_tv_ends_sessions_shown_on_it`
  - `forgotten_device_is_refused` → `request_play` → `UnknownDevice`; `is_revoked`
  - `a_device_that_was_off_learns_on_next_contact` (`pending_revocations_for(tv) == [phone]` until `ack_revocation(tv, phone)`, then empty; `is_revoked(phone)` stays true)
  - `forgetting_a_device_drops_it_from_pending_notices`
  - `repairing_a_forgotten_phone_starts_it_fresh` (not revoked, not administrator, default grants)
  - `revocations_survive_a_restart` (JSON round trip)
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-access --test revoke` — expected: FAIL.
- [ ] **Step 3: Implement** `revoke.rs` and the tombstone clearing in `pair_device`.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-access` — expected: PASS (all suites).
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(access): administrator actions, adding a TV and forgetting a device across the home`.

---

## Out of scope for WS1 (owned elsewhere)

- Wire formats (`PlayRequest`, `PlayResult`, `InputGrant`, `TvIntroduce`, the proof message on the wire) and the reason mapping: WS6, `/review-protocol`. `proof_message` here is the byte layout WS6 and WS10 must use.
- Signing on the phone, Keystore/StrongBox, key attestation: WS10. Windows Hello before `pc_` calls: the desktop app.
- The TV's own QR token (single use, 5 min) and "session ends 30 s after the controlling phone disconnects" (§14.5): TV app and integration.
- Per-event input filtering, dead-man and stale timers: WS2 (it asks `effective_input`).
