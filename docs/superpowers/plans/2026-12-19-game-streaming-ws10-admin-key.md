# WS10 Phone Administrator Key Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The phone half of §6.6: a device-bound, biometric-locked Android Keystore key that exports its public key
in the form WS1 stores and signs WS1's 121-byte proof message after a system biometric / screen-lock prompt.

**Architecture:** The message is built in Rust by calling `pcphonic_access::proof_message` itself (one layout, one
owner), exposed through UniFFI. Kotlin owns only the key: `AdminKey` (pure logic over an `AdminKeyBackend` seam,
JVM-testable with software keys), `AndroidAdminKeyBackend` (Keystore), and `AdminKeyPrompt` (framework
`BiometricPrompt`). No screen is wired here: the UI session hooks it in at integration (G1).

**Tech Stack:** Rust (UniFFI, `pcphonic-access`, `ring` in tests), Kotlin, `android.security.keystore`,
`android.hardware.biometrics.BiometricPrompt` (framework, no new Gradle dependency), JUnit 4.

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` §6.4, §6.6, §10.6, §12.1 (D3, D4);
WS1 `crates/access/src/proof.rs`, `device.rs`; WS6 `crates/proto/src/game_control.rs` (`ProofChallenge`, `ProofResponse`).

## Ruling (self-approved under the user's standing rule, 2026-12-18)

Plan approved as written. Decisions taken here:

1. **One administrator key per phone**, alias `pcphonic_admin_key`, registered with every PC that makes the phone an
   administrator. Forgetting one PC does not delete it; `AdminKey.forget()` is for "forget every PC" and for the
   invalidated case.
2. **API 30+:** per-use key, `setUserAuthenticationParameters(0, AUTH_BIOMETRIC_STRONG or AUTH_DEVICE_CREDENTIAL)`,
   prompt with a `CryptoObject(Signature)`, so each signature is bound to one authentication.
   **API 29 (minSdk):** the framework cannot combine a `CryptoObject` with the device credential, so the key is
   time-bound (`setUserAuthenticationValidityDurationSeconds(AUTH_WINDOW_S = 10)`) and the prompt runs without a
   crypto object, then signs inside the window. The PC's fresh 60 s challenge still bounds replay. Recorded as a
   residual risk for `/review-security`.
3. `setInvalidatedByBiometricEnrollment(true)`; StrongBox when `FEATURE_STRONGBOX_KEYSTORE`, else TEE
   (`StrongBoxUnavailableException` → retry without). Never a synced passkey; no attestation in this workstream
   (optional in the spec, follow-up).
4. **The phone key in the message is SHA-256 of the phone's own certificate** (`pcphonic_transport::identity::fingerprint`)
   and the PC key is the pinned fingerprint Kotlin stores (`TrustedPc.fp`): never bytes from the challenge.
   An unknown purpose (`ProofPurpose::Other`) is refused (WS6 hand-over).
5. **Invalidated key** (new fingerprint/face): `KeyPermanentlyInvalidatedException` → delete the key, report
   `Invalidated`; the UI shows `admin_key_invalidated`. Re-making
   the phone administrator on the PC creates and registers a fresh key. **Lost phone:** handled on the PC ("Olvidar
   este móvil" / `pc_clear_administrator`, already in WS1); nothing on the lost phone can be relied on.
6. Framework `BiometricPrompt`, not androidx.biometric: no new dependency, works with `ComponentActivity`.
   It needs `android.permission.USE_BIOMETRIC` in the manifest (found by lint during execution): an install-time
   permission with no dialog, so principle 2 holds; `/review-permissions` checks it.
8. **Found during execution (Android docs, `KeyGenParameterSpec.Builder.setUserAuthenticationRequired`):** Android
   applies `setInvalidatedByBiometricEnrollment(true)` only to keys that biometrics *alone* unlock. With the screen-lock
   fallback the spec also requires (`AUTH_DEVICE_CREDENTIAL` on API 30+, a time-bound key on API 29) a new fingerprint
   does **not** destroy the key. The flag is set anyway (as asked). This is not a new hole: enrolling a fingerprint needs
   the screen lock, which unlocks the key directly. Against someone who knows the screen lock, the protection is on the
   PC ("Olvidar este móvil", five failed proofs lock it, the away-from-home notice). Removing or resetting the screen lock
   still destroys the key. A biometric-only mode (no PIN fallback, real invalidation) is left as a decision for the user.
7. **Not in WS10:** the wire message that carries the public key to the PC when it is made administrator. WS6 has no
   such message (`DeviceRole` carries the role only); flagged for integration (G1) and `/review-protocol`.

## Global Constraints

- Rust stable, edition 2024; `clippy -D warnings`; no `unwrap()` outside tests; `unsafe` stays denied in the mobile crate.
- Message: `PROOF_DOMAIN ‖ pc_fp[32] ‖ phone_fp[32] ‖ purpose u8 ‖ nonce[32]` = 121 bytes; purposes 1 StartSession,
  2 Reauth, 3 AdminAction. Signature: ECDSA P-256 / SHA-256, ASN.1 DER (`SHA256withECDSA`), 8..=72 bytes.
- Public key: the 91-byte P-256 SubjectPublicKeyInfo of `PublicKey.getEncoded()` (prefix `30 59 30 13 06 07 2a 86 48 ce 3d 02 01 06 08 2a 86 48 ce 3d 03 01 07 03 42 00`).
- minSdk 29, targetSdk 37. No new manifest permission (§10.6). No new Gradle dependency.
- Never log keys, signatures, nonces, fingerprints or messages (`Debug` of new types prints nothing secret).
- User text Spanish first in `values-es`, English default in `values`, keys prefixed `admin_key_`, no jargon, no text
  that repeats what the system prompt already shows.
- Files: only the new files below plus one `mod`/`pub use` line in `lib.rs`, one dependency line in the mobile
  `Cargo.toml`, and an appended block at the end of both `strings.xml` (agreed with the mobile UI session).

## Review Focus

- A challenge for a purpose this build does not know → refused before any prompt (Task 1 test `unknown_purpose_refused`).
- A PC fingerprint or nonce of the wrong length (corrupt store) → error, no panic (Task 1 `wrong_lengths_refused`).
- The user enrolls a new fingerprint → next use reports `Invalidated` and the key is gone, not a crash (Task 3).
- No screen lock at all → `NoScreenLock` before trying to create a key (Task 4, `AndroidAdminKeyBackend.create`).
- The user cancels or fails the prompt → `Cancelled`, nothing sent, no lockout counted by the phone (Task 4).

---

### Task 1: Rust proof message builder

**Files:**
- Create: `apps/mobile/rust/src/admin.rs`
- Modify: `apps/mobile/rust/src/lib.rs` (`mod admin;`, `pub use admin::{AdminPurpose, AdminProofError, admin_proof_message};`), `apps/mobile/rust/Cargo.toml` (`pcphonic-access` path dependency; `ring` dev-dependency)

**Interfaces:**
- Produces: `#[derive(uniffi::Enum)] enum AdminPurpose { StartSession, Reauth, AdminAction }`;
  `#[derive(uniffi::Error, thiserror::Error)] enum AdminProofError { BadPcKey, BadNonce }`;
  `#[uniffi::export] fn admin_proof_message(pc_fp: Vec<u8>, phone_cert_der: Vec<u8>, purpose: AdminPurpose, nonce: Vec<u8>) -> Result<Vec<u8>, AdminProofError>`;
  `pub(crate) fn purpose_from_wire(p: pcphonic_proto::game_control::ProofPurpose) -> Option<AdminPurpose>` (for integration).

- [ ] Tests in `admin.rs`: `message_matches_access_layout` (equals `pcphonic_access::proof_message(&DeviceKey(pc), &DeviceKey(fingerprint(cert)), …)` for all three purposes), `wrong_lengths_refused` (31/33-byte fp → `BadPcKey`, 31-byte nonce → `BadNonce`), `unknown_purpose_refused` (`Other(9)` → `None`; the three known map 1:1), `android_style_signature_verifies` (ring `ECDSA_P256_SHA256_ASN1_SIGNING` key, SPKI = prefix ‖ point, `Access::pair_device` + `pc_set_administrator`, `begin_admin_action` with a fixed `NonceSource`, sign `admin_proof_message(...)`, `finish_admin_action` → Ok; same signature with a different phone cert → `BadSignature`).
- [ ] Run `cargo nextest run -p pcphonic-mobile admin` → FAIL (no module). Implement. Run → PASS. Commit `feat(mobile): build the administrator proof message in Rust`.

### Task 2: JCA golden vector (a signature made the Android way)

**Files:**
- Create: `apps/mobile/rust/testdata/AdminProofVector.java` (generator, run with the Android Studio JBR: `java AdminProofVector.java`), `apps/mobile/rust/testdata/admin_proof_vector.txt` (hex lines: spki, cert, pc_fp, purpose, nonce, message, signature)
- Modify: `apps/mobile/rust/src/admin.rs` (test `jca_vector_verifies`)

- [ ] The Java program builds the message **independently** (domain bytes, `MessageDigest SHA-256` of the cert), makes a `secp256r1` key with `KeyPairGenerator("EC")`, signs with `Signature.getInstance("SHA256withECDSA")` and prints `getEncoded()` of the public key.
- [ ] Test `jca_vector_verifies`: `admin_proof_message` equals the vector's message; `Access` with the vector's SPKI accepts the vector's signature for that nonce/purpose. Commit `test(mobile): JCA SHA256withECDSA vector verifies with pcphonic-access`.

### Task 3: `AdminKey` logic (Kotlin, JVM-tested)

**Files:**
- Create: `apps/mobile/android/app/src/main/java/app/pcphonic/AdminKey.kt`, `apps/mobile/android/app/src/test/java/app/pcphonic/AdminKeyTest.kt`

**Interfaces:**
- `interface AdminKeyBackend { fun exists(): Boolean; fun create(): CreateOutcome; fun publicKeySpki(): ByteArray?; fun initSign(): java.security.Signature /* throws AdminKeyInvalidated */; fun delete() }`
- `enum class CreateOutcome { Created, NoScreenLock, Failed }`; `class AdminKeyInvalidated : Exception()`
- `class AdminKey(backend)`: `fun ensure(): Ensured` (`Ensured.Ready(spki)` | `NoScreenLock` | `Failed`; existing key is reused, never rotated silently), `fun prepare(): Prepared` (`Prepared.Ready(signature)` | `Missing` | `Invalidated` — on `Invalidated` the key is deleted), `fun forget()`.
  `companion fun isP256Spki(b: ByteArray): Boolean`, `companion fun sign(sig: Signature, message: ByteArray): ByteArray` (requires `message.size == 121`).

- [ ] Fake backend over JCA software keys. Tests: `ensure_creates_once_and_exports_p256_spki` (91 bytes, prefix, second call same bytes, one create), `ensure_reports_no_screen_lock`, `signature_is_der_and_verifies`, `invalidated_key_is_deleted`, `missing_key_reports_missing`, `forget_deletes`, `refuses_wrong_message_length`.
- [ ] `gradlew :app:testDebugUnitTest --tests app.pcphonic.AdminKeyTest` FAIL → implement → PASS. Commit `feat(android): administrator key logic`.

### Task 4: Keystore backend, prompt and copy

**Files:**
- Create: `apps/mobile/android/app/src/main/java/app/pcphonic/AndroidAdminKeyBackend.kt`, `apps/mobile/android/app/src/main/java/app/pcphonic/AdminKeyPrompt.kt`
- Modify: end of `res/values/strings.xml` and `res/values-es/strings.xml`

**Interfaces:**
- `AndroidAdminKeyBackend(ctx: Context) : AdminKeyBackend` — Ruling 2 and 3; `create()` checks `KeyguardManager.isDeviceSecure` first.
- `object AdminKeyPrompt { fun sign(activity: Activity, key: AdminKey, purpose: AdminPurpose, message: ByteArray, onResult: (AdminSignResult) -> Unit) }`
- `sealed interface AdminSignResult { class Signed(val der: ByteArray); Cancelled; Invalidated; Missing; Failed }` (`Signed.toString()` prints no bytes).
- Strings (es / en): `admin_key_prompt_start` "Confirma que eres tú para usar el mando en el ordenador" / "Confirm it's you to use the controller on the computer";
  `admin_key_prompt_reauth` "Por seguridad, vuelve a confirmar que eres tú" / "For your security, confirm it's you again";
  `admin_key_prompt_action` "Confirma que eres tú" / "Confirm it's you";
  `admin_key_invalidated` "Este móvil ya no puede usar el mando. Vuelve a hacerlo administrador en el ordenador." / "This phone can no longer use the controller. Make it an administrator again on the computer.";
  `admin_key_needs_screen_lock` "Para ser administrador, pon un bloqueo de pantalla en el móvil." / "To be an administrator, set a screen lock on your phone." (after `/review-copy`: the app says "ordenador", never "PC")

- [ ] `gradlew :app:compileDebugKotlin` and the unit tests pass. Commit `feat(android): Keystore administrator key and biometric prompt`.

### Task 5: Reviews, suite, PR

- [ ] `/review-permissions`, `/review-security`, `/review-copy`; fix findings. `/tests`. Hand-over note in the shared folder.
- [ ] PR to `main`, CI green, merge (merge commit). Never force-push.

## After the whole-branch review (2026-12-19)

Fixed:
- An invalidated key reported from `getKey` (keystore2, Android 12+) is detected through the cause chain and deleted.
  `ensure()` replaces a dead key instead of handing the PC its public half.
- A time-bound key made on Android 10 is treated as invalidated after an update to 11+.
- Keystore runtime failures (`ProviderException`) become `Failed` and cannot crash the worker thread.
- A challenge withdrawn during the API 29 window is not signed.

To confirm on a phone (with the user present):
- Remove the screen lock: the next proof reports `Invalidated` (Android 12+ keystore2 path, and Android 10/11).
- Key creation in StrongBox and in the TEE. Prompt with fingerprint, face and PIN. Cancel paths.
- The API 29 path. A real PC verifying a proof.
