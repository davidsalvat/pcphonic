# CLAUDE.md

**PCphonic** connects an Android phone and a Windows PC so the phone acts as a peripheral of the PC.
It starts with microphone and speaker (aimed at Discord) and will grow through **modules**: screen, gamepad, and whatever comes next.
All code is Rust except the frontend (Svelte + TypeScript, pending) and a minimal Kotlin plugin for Android.
The full design is in `docs/DESIGN.md`: read it before changing architecture, protocol or UX.

## Product principles (non-negotiable)

1. **Non-technical user.** No visible text uses jargon: no IP, port, latency in ms, QUIC, codec, packets, pairing.
   Numbers only appear in "Advanced" mode. User-facing text is Spanish-first (`ui/src/i18n/es.json`). Review copy with `/review-copy`.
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
- `crates/proto` messages, modules and QR format, no I/O
- `crates/sync` hybrid logical clock and clock synchronization
- `crates/dsp` jitter buffer (later: resampling, voice chain)
- `crates/diagnostics` checks for the assistants

Planned (see `docs/DESIGN.md` §9): `crates/transport`, `apps/desktop`, `apps/mobile`, `ui/`, `tools/netsim`, `tools/latency-rig`.

## Commands

- Full test suite: `/tests` (fmt, clippy, nextest, deny)
- Desktop in development: `/dev-desktop` (once `apps/desktop` exists)
- Android on the phone: `/dev-android` (once `apps/mobile` exists)
- New diagnostic check: `/new-diagnostic`
- New feature (screen, gamepad…): `/new-module`
- Measure delay: `/measure-latency` (once `tools/latency-rig` exists)
- Audio that sounds bad: `/debug-audio`
- Prepare a new PC for development: `/setup-env`

## Mandatory reviews depending on what you touch

| If you touch… | Run |
|---|---|
| UI text or i18n | `/review-copy` |
| Manifest, permissions, Kotlin plugin | `/review-permissions` |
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
- UI strings in `ui/src/i18n/es.json` (Spanish first). Never literal text in components.
- All code, comments, identifiers, test names, docs, commit messages and PR text are in English. The only exception is end-user localized strings in `ui/src/i18n/<lang>.json` (keys stay in English).
- Commits in English, conventional style (`feat:`, `fix:`, `docs:`...).
- The crates under `crates/` do not depend on Tauri or the platform: everything testable lives there.
