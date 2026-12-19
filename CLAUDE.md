# CLAUDE.md

**PCphonic** connects an Android phone and a Windows PC so the phone acts as a peripheral of the PC.
It starts with microphone and speaker (aimed at Discord) and will grow through **modules**: screen, gamepad, and whatever comes next.
All code is Rust except the desktop frontend (Svelte + TypeScript) and the Android shell (Kotlin + Jetpack Compose, which only drives the Rust engine).
The full design is in `docs/DESIGN.md`: read it before changing architecture, protocol or UX.

## Product principles (non-negotiable)

1. **Non-technical user.** No visible text uses jargon: no IP, port, latency in ms, QUIC, codec, packets, pairing.
   Numbers only appear in "Advanced" mode. User-facing text is Spanish-first (desktop: `ui/src/i18n/es.json`; Android: `res/values-es/strings.xml`). Review copy with `/review-copy`.
2. **Permissions on demand.** No permission when the app opens. Each one is requested right when it is used,
   preceded by a one-line, jargon-free sentence saying what it is for. If denied, the app keeps
   working as far as it can. Never request location or camera for the QR code (use the Google Play Services scanner).
   Review with `/review-permissions`.
3. **Zero weird steps.** The user never enables USB debugging, developer options or unknown sources,
   nor types IPs. If something fails, a diagnostic assistant explains it and offers a fix.
4. **Latency first.** Voice budget: ~55 ms over wifi, ~40 ms over cable. Any change to a real-time
   path must be measured with `/measure-latency` and must not worsen the budget.
5. **Security.** No accounts and no user data in the cloud. The only online piece allowed is a blind relay/rendezvous
   that helps devices find each other away from home and can never read the traffic. Trust only via QR code (certificate fingerprint + single-use token).
   All traffic encrypted (QUIC/TLS 1.3). No personal data in logs or diagnostic reports.
6. **Battery.** Heavy work (AI noise removal, EQ, dynamics, video encoding when possible) is done on the PC.
7. **Independent modules.** Each feature is a `ModuleId` (`crates/proto/src/module.rs`) with its own channel and priority
   over the same connection. A new feature does not touch transport, pairing or other modules.
   `ModuleId` numeric values go on the wire: they are never reused.

## Structure

Already exists:
- `crates/proto` messages, modules, QR format and the phase-1 wire format, no I/O
- `crates/sync` hybrid logical clock, clock synchronization and drift estimation
- `crates/dsp` fixed-capacity jitter buffer and playout; `voice`: the allocation-free voice chain (high-pass,
  leveler, RNNoise via `nnnoiseless`, EQ, de-esser, compressor, limiter), profiles and golden tests
- `crates/engine` platform-independent sender/receiver pipelines (SPSC ring), stats, acoustic test signal; the voice
  stage (`VoiceStage`: ring A → chain → ring B, shared sequence rule, concealment of 1–5 lost frames)
- `crates/transport` phase-1 UDP link and LAN discovery (QUIC replaces it in phase 2)
- `crates/diagnostics` checks for the assistants
- `apps/desktop` headless Windows receiver: plays the phone's microphone into VB-CABLE and measures delay; runs the
  voice stage on its own `pcphonic-voice` thread (`--voice`, `--less-delay`, the `c` compare key) and has the
  offline `voice-file` command; also a library (`ReceiverHandle`) used by the console tool and by `apps/pc`
- `apps/pc` Tauri 2 window and tray that runs the receiver library in-process (minimal window: mic button with live
  level, connection bars, settings, pairing QR)
- `ui/` the window's frontend: Svelte 5 + TypeScript + Vite + Vitest, built with Bun; strings in `ui/src/i18n/es.json`
- `apps/mobile/rust` the phone engine (`cdylib`): AAudio capture, UDP sender, UniFFI API (`start`, `stop`, `stats`);
  built by `apps/mobile/build-rust.ps1` (cargo-ndk, arm64-v8a)
- `apps/mobile/android` Gradle project: Kotlin + Jetpack Compose, one activity (`MainActivity`) and one foreground
  service (`MicService`, type `microphone`) that owns the Rust engine. Its `buildRust` task runs `build-rust.ps1`
  before every build (Windows dev box). Audio never crosses the Kotlin ↔ Rust boundary: only commands and low-rate state.
  Android stack: AGP with built-in Kotlin, Compose (Material 3), JNA for the UniFFI bindings; versions in
  `apps/mobile/android/gradle/libs.versions.toml`, minSdk 29, targetSdk 37. Its UI is in `app/src/main/java/app/pcphonic/ui/`:
  generated tokens and theme, a few components, a pure `viewOf()` mapping, the main screen, settings and problem pages,
  and `MuteReminder` (turns the capture off after a long unanswered mute). The developer page is debug-only
  (`src/debug`). The phone engine also exports `set_muted`, `voice_level` and `set_capture`. Screenshot tests use
  Roborazzi: reference PNGs in `app/src/test/screenshots`, checked by `verifyRoborazziDebug`
- `design/` the shared design source: `tokens.json`, `icons.json`, `logo.json` and `i18n/{es,en}.json`
- `tools/design-tokens` Rust generator for what `design/` feeds: `cargo run -p design-tokens` writes the files and
  `-- --check` verifies them. It writes the Android outputs only (Tokens.kt, colors.xml, drawables, launcher and
  notification icons, `strings_shared.xml`)

Planned (see `docs/DESIGN.md` §9): the generator's CSS/TS/i18n outputs for `ui/`, `tools/netsim`, `tools/latency-rig`.
Planned phone ↔ PC messages (`PcState`, `PhoneWish`, `PhoneState` with `mic_off`, PC-owned mute and noise removal,
protocol minor 3) are not built yet; see `docs/DESIGN.md` §7.

## Commands

- Full test suite: `/tests` (fmt, clippy, nextest, deny)
- Desktop in development: `/dev-desktop`
- Android on the phone: `/dev-android`
- New diagnostic check: `/new-diagnostic`
- New feature (screen, gamepad…): `/new-module`
- Measure delay: `/measure-latency` (phase 1: `pcphonic-desktop run` and `measure`; `tools/latency-rig` later)
- Audio that sounds bad: `/debug-audio`
- Prepare a new PC for development: `/setup-env`

## Mandatory reviews depending on what you touch

| If you touch… | Run |
|---|---|
| UI text or i18n | `/review-copy` |
| Android manifest, permissions, `MainActivity` / `MicService` | `/review-permissions` |
| `crates/proto`, QR, any network format | `/review-protocol` |
| Pairing, keys, transport, installer, firewall | `/review-security` |
| Audio callbacks, jitter, DSP, frame sending, gamepad | `/review-realtime` |
| Anything, before committing | `/tests` |

General methodology (plans, TDD, systematic debugging, verifying before calling something done):
the **Superpowers** plugin, if installed.

## MCP servers (`.mcp.json`)

- **context7**: look up current documentation for Tauri 2, quinn, cpal, oboe, etc. before using their API; they change often.
- **mobile-mcp**: screenshots and taps on the phone or emulator to test the Android app. Requires USB debugging on the
  development phone (never on a user's phone). Don't use it for anything outside the PCphonic app.

Versions are pinned: when updating them, review the package changelog.

## Conventions

- Stable Rust, edition 2024. `clippy -D warnings` in CI. No `unwrap()` outside tests (workspace lint).
- `unsafe` forbidden in the crates under `crates/`. If an app needs it (audio FFI), it is isolated and commented.
- Errors with `thiserror` in libraries and `anyhow` only in binaries.
- Logging with `tracing`. Never log public IPs, network names or tokens.
- UI strings are never literal text in components. Desktop (Tauri): `ui/src/i18n/es.json` (Spanish first).
  Android: `apps/mobile/android/app/src/main/res/values-es/strings.xml` (Spanish, the primary locale) and
  `res/values/strings.xml` (English default, so other locales never crash). Keys in English.
  Strings both apps show live in `design/i18n/{es,en}.json` and are generated into `strings_shared.xml` (never edit that
  file by hand; run `cargo run -p design-tokens`). Colours, type and sizes come from `design/tokens.json` the same way.
- All code, comments, identifiers, test names, docs, commit messages and PR text are in English. The only exception is end-user localized strings in `ui/src/i18n/<lang>.json` and Android `res/values-<lang>/strings.xml` (keys stay in English).
- Commits in English, conventional style (`feat:`, `fix:`, `docs:`...).
- The crates under `crates/` do not depend on Tauri or the platform: everything testable lives there.
