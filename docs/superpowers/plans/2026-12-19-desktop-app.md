# Desktop App (first visual version) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A small Tauri 2 window, "PCphonic", that runs the existing QUIC receiver in-process and shows
a large centred microphone button with the live voice level, the connection route with its signal
bars, a plain settings page, the pairing QR and a tray icon.

**Architecture:** The receiver in `apps/desktop` becomes a library (`ReceiverHandle`) that both
the console tool and the new Tauri app (`apps/pc`) use. The app publishes a snapshot of the receiver
about 10 times a second; the frontend (`ui/`, Svelte 5 + TS) turns it into what the window shows
with pure, Vitest-tested functions.

**Tech Stack:** Rust 2024 (workspace), Tauri 2, Svelte 5, TypeScript, Vite, Vitest, quinn (via
`pcphonic-transport`).

**Spec:** `docs/superpowers/specs/2026-12-19-desktop-app-design.md` (read it whole before any task).

## Global Constraints

- Branch `feat/desktop-app` (worktree `pcphonic-desktop-app`), based on `origin/main`. The local
  `main` ref is stale: always compare and merge against `origin/main`.
- The wire format is untouched: `crates/proto` and `crates/transport` are identical to main.
- Mute on the PC at the VB-CABLE output, 10 ms linear fade, no allocation in the callback.
- UI strings only in `ui/src/i18n/es.json` and `en.json`, keys in English, no literal text in
  components. No numbers outside "Mostrar números". No sentence that repeats what the visuals show.
- Colours (CSS custom properties): `--bg #1B2532`, `--bg-raised #223042`, `--bg-sunken #16202B`,
  `--line #33455B`, `--text #E6ECF2`, `--text-2 #9FB0C3`, `--accent #F28A3C`, `--on-accent
  #2A1405`, `--ok #34C98B`, `--warn #F2C94C`, `--bad #EB5757`. Text pairs meet WCAG AA 4.5:1 on
  `--bg` and `--bg-raised`.
- Font: Onest (OFL), bundled as woff2 with its `OFL.txt`; 600 for headings, 400-500 elsewhere.
  No web font requests at run time.
- Logo (100 grid): disc centre (47,50) r 31 `#F28A3C`; hole 17 × 38 rx 5.5 centred on the disc
  (x 38.5, y 31) in `--bg`; green arc `#3CCB8F`, r 42, centre (47,50), from −56° to +56°,
  stroke 7.5, round caps (path `M70.49 15.18A42 42 0 0 1 70.49 84.82`). One-colour version: the
  hole cut out (even-odd).
- No personal data in logs: model, names, addresses, tokens never logged; `Debug` redacts them.
- Reviews: `/review-security` (Tasks 1, 5), `/review-realtime` (Tasks 1, 2), `/review-copy`
  (Tasks 4, 5, 6, 7), `/tests` before every commit. Commits in English, conventional, ending with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Never play sound on the PC's physical speakers in any test: VB-CABLE or in-process only.

## Review Focus

1. **The window opens with no phone ever paired.** Expected: the pairing QR fills the window, the
   receiver runs, no error. Pinned in Task 5 (`opens_with_no_paired_phone`).
2. **The window is closed to the tray for a long time, then opened.** Expected: the receiver kept
   running; the window shows the current state at once. Checked in the Task 5 smoke run.
3. **The console `run` is started while the app is open (or the app twice).** Expected: `run`
   fails with the existing "already running" message; a second app instance focuses the first
   window. Pinned in Task 1 (`second_receiver_is_refused`) and Task 5 (single-instance plugin,
   checked in the smoke run).

---

### Task 1: Receiver as a library

**Files:**
- Create: `apps/desktop/src/lib.rs`, `apps/desktop/src/receiver.rs`, `apps/desktop/src/view.rs`
- Modify: `apps/desktop/src/main.rs`, `net.rs`, `run.rs`, `Cargo.toml` (`[lib] name = "pcphonic_desktop"`)
- Test: `apps/desktop/tests/receiver.rs`

**Interfaces:**
- Produces (in `pcphonic_desktop`):
  `pub fn start(cfg: ReceiverConfig, view: Arc<dyn PairingView>) -> anyhow::Result<ReceiverHandle>`;
  `ReceiverConfig { data_dir: DataDir, run: RunArgs, pairing: bool }` (`RunArgs` as today);
  `trait PairingView: Send + Sync { fn show(&self, uri: &str); fn hide(&self); fn say(&self, hint: Hint); }`
  with `enum Hint { NoNetwork, FirewallMaybe, NoPhoneYet }` (the console prints today's English
  lines for them; the app maps them to i18n keys);
  `ReceiverHandle::{snapshot(&self) -> UiSnapshot, set_mute(&self, bool), set_position(&self,
  PositionChoice), set_denoise(&self, bool), compare(&self, bool), open_pairing(&self),
  forget_phone(&self, id: PhoneKey), phones(&self) -> Vec<PhoneEntry>, shutdown(self)}`.
  `UiSnapshot` (serde, camelCase): `{ connection: Connection /* searching|connected|unstable|problem */,
  muted: bool, position: Option<Position> /* ear|hand|table|far */, chosen_by_user: bool,
  voice_level: f32 /* 0..1 */, speaking: bool, route: Option<Route> /* wifi|cable */,
  bars: u8 /* 0..4 */, numbers: Numbers { delay_ms, loss_pct, jitter_ms, drift_ppm } }`.
  `PositionChoice = Auto | Fixed(Position)`. `PhoneEntry { key: PhoneKey, label: String }`, where
  `PhoneKey` is an opaque string (hex of the stored phone's fingerprint) used only to forget it,
  never shown or logged.
- The console binary is `main.rs` calling `start` with a `ConsoleView` (terminal QR + PNG,
  today's prints) and then the existing stats loop on `ReceiverHandle`; behaviour unchanged.

- [ ] **Step 1: Write the failing tests** in `apps/desktop/tests/receiver.rs` (no audio device
  needed: `ReceiverConfig` gains `#[cfg(test)]`-free `output: OutputChoice::{Cable, Null}`; `Null`
  renders into a discard sink on a timer at 48 kHz so CI has no VB-CABLE):
  `start_and_shutdown_with_null_output` (snapshot connection is `searching`, shutdown returns);
  `second_receiver_is_refused` (same data dir → error text equals today's `ALREADY_RUNNING`);
  `pairing_view_shows_qr_with_no_phones` (a recording `PairingView` gets `show` with a
  `pcphonic://` uri, then `hide` on shutdown);
  `snapshot_maps_profile_to_position` (unit test on the mapping fn
  `position_of(ProfileId) -> Position`: Ear→ear, Hand→hand, Table→table, Far→far).
- [ ] **Step 2:** `cargo nextest run -p pcphonic-desktop` → fail.
- [ ] **Step 3:** Move `run_quic`'s body into `receiver::start`, which spawns the threads it
  already spawns and returns a handle; replace every `println!` in the pairing and hint paths
  with `PairingView` calls. Snapshot values come from `NetShared` and the voice stats the stats
  loop already reads (`voice_level` = smoothed post-chain level mapped −60..0 dBFS → 0..1;
  `speaking` = VAD > 0.5 for the last 200 ms). Keep `run_legacy` as is.
- [ ] **Step 4:** Tests pass; run the console by hand with `--data-dir` scratch and VB-CABLE:
  `cargo run -p pcphonic-desktop -- run --data-dir target/scratch-lib` shows the QR exactly as
  before.
- [ ] **Step 5:** `/tests`; commit `refactor(desktop): run the receiver as a library`.

### Task 2: Mute at the output with a fade

**Files:**
- Modify: `apps/desktop/src/run.rs` (`Renderer`), `receiver.rs`
- Test: in `run.rs` `#[cfg(test)]`

**Interfaces:**
- Consumes: `ReceiverHandle::set_mute(bool)` from Task 1.
- Produces: `MuteGain` (an `AtomicBool` target plus a per-sample linear ramp of
  `rate / 100` samples, i.e. 10 ms), applied in `Renderer` after the ring read.

- [ ] **Step 1: Failing tests:** `mute_reaches_zero_in_10_ms` (48 kHz full-scale sine: the
  sample 480 after the mute call and after it are 0; none before sample 480 is 0 unless the sine
  is); `mute_fade_has_no_step_larger_than_signal` (max |Δ| between consecutive output samples
  during the ramp ≤ max |Δ| of the input + 1 LSB); `unmute_ramps_up_the_same_way`;
  `mute_in_callback_does_not_allocate` (run the render under the existing no-alloc test guard
  used by the voice stage tests).
- [ ] **Step 2:** Fail → implement → pass (`cargo nextest run -p pcphonic-desktop mute`).
- [ ] **Step 3:** `/review-realtime`, `/tests`; commit `feat(desktop): mute what goes to Discord with a 10 ms fade`.

### Task 3: Connection route and signal bars

**Files:**
- Modify: `apps/desktop/src/route.rs`, `receiver.rs`
- Test: unit tests in `route.rs`

**Interfaces:**
- Consumes: Task 1 handle.
- Produces: `fn bars(loss_pct: f32, rtt_ms: f32) -> u8` and
  `fn route_of(local: IpAddr, interfaces: &[NetIf]) -> Route`, both feeding `UiSnapshot`.

- [ ] **Step 1: Failing tests:** `bars_thresholds` (`(0.2,20)→4, (1.5,50)→3, (4,100)→2,
  (8,300)→1`); `route_of_cable_interface_is_cable`; `route_of_wifi_interface_is_wifi`.
- [ ] **Step 2:** Fail → implement → pass; `/review-realtime`, `/tests`; commit
  `feat(desktop): the connection route and its signal bars`.

### Task 4: Frontend foundation

**Files:**
- Create: `ui/package.json`, `ui/vite.config.ts`, `ui/tsconfig.json`, `ui/index.html`,
  `ui/src/main.ts`, `ui/src/App.svelte`, `ui/src/styles/tokens.css`, `ui/src/styles/base.css`,
  `ui/src/assets/fonts/Onest-*.woff2`, `ui/src/assets/fonts/OFL.txt`,
  `ui/src/lib/Logo.svelte`, `ui/src/lib/i18n.ts`, `ui/src/i18n/en.json`,
  `ui/src/bridge/types.ts`, `ui/src/bridge/fake.ts`, `ui/src/bridge/index.ts`
- Modify: `ui/src/i18n/es.json` (keep the existing `diagnostics` keys)
- Test: `ui/src/lib/i18n.test.ts`, `ui/src/styles/contrast.test.ts`

**Interfaces:**
- Produces: `Bridge` interface in `bridge/types.ts` mirroring Task 1/3 types in TypeScript
  (`UiSnapshot`, `PhoneEntry`, `Position`, `Route`) plus
  `onSnapshot(cb)`, `setMute`, `setPosition`, `setDenoise`, `compare`,
  `openPairing`, `forgetPhone`, `phones`, `pairingUri`; `fakeBridge(script)` that replays a
  scripted session (used by tests and the smoke page); `t(key, vars?)`; `<Logo variant="color"|"mono" size>`.

- [ ] **Step 1:** Scaffold with Vite's `svelte-ts` template (check current Svelte 5 + Vite docs
  with context7 first); add Vitest; pin versions.
- [ ] **Step 2: Failing tests:** `every_key_used_exists_in_es_and_en` (scan `src/**/*.svelte` and
  `*.ts` for `t("…")` keys) and `es_and_en_have_the_same_keys`; `text_pairs_meet_aa` (ratios of
  `--text` and `--text-2` on `--bg` and `--bg-raised` ≥ 4.5, `--on-accent` on `--accent` ≥ 4.5).
- [ ] **Step 3:** Implement tokens, base styles (paper grain as a tiny inline SVG noise at 3 %
  opacity), the logo exactly per Global Constraints, i18n loader. `npm test` passes;
  `npm run build` succeeds.
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(ui): frontend foundation, tokens, font, logo and i18n`.

### Task 5: The Tauri app shell

**Files:**
- Create: `apps/pc/Cargo.toml` (crate `pcphonic-pc`, binary `PCphonic`), `apps/pc/build.rs`,
  `apps/pc/tauri.conf.json`, `apps/pc/capabilities/default.json`, `apps/pc/src/main.rs`,
  `apps/pc/src/bridge.rs`, `apps/pc/src/tray.rs`, `apps/pc/icons/*` (generated from the logo with
  `cargo tauri icon`), `apps/pc/icons/tray-{ok,warn,bad}.png`
- Modify: workspace `Cargo.toml`, `.claude/skills/dev-desktop/SKILL.md` (start the app; `run`
  stays for measurements), `deny.toml` if new licences need allowing (none outside the existing
  allow list without a ledger ruling)
- Test: `apps/pc/src/bridge.rs` unit tests

**Interfaces:**
- Consumes: `pcphonic_desktop::{start, ReceiverHandle, PairingView}`; `ui/dist`.
- Produces Tauri commands (names exactly): `set_mute(on)`, `set_position(choice)`,
  `set_denoise(on)`, `compare(down)`, `open_pairing()`, `forget_phone(key)`, `phones()`,
  `pairing_uri()`, event `snapshot` (10 Hz, `UiSnapshot`); `fn tray_state(&UiSnapshot) ->
  TrayState { Ok, Warn, Bad }`.

- [ ] **Step 1: Failing tests:** `tray_state_mapping` (connected → Ok; searching/unstable → Warn;
  problem → Bad); `opens_with_no_paired_phone` (bridge built over a receiver with an empty scratch data
  dir and `OutputChoice::Null`: `pairing_uri()` returns a `pcphonic://` uri).
- [ ] **Step 2:** Implement with Tauri 2 (check context7 for the current tray and
  single-instance plugin APIs). Closing the window hides it (receiver keeps running); tray menu has "Abrir" and "Salir" (i18n keys `tray.open`, `tray.quit`); a second launch
  focuses the existing window (single-instance plugin). The receiver starts before the window.
- [ ] **Step 3:** `cargo nextest run -p pcphonic-pc` passes; `cargo tauri build --debug` builds;
  launch it with `--data-dir` scratch and VB-CABLE, screenshot the window (pairing QR visible).
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(pc): the PCphonic app shell with tray and bridge`.

### Task 6: The main window

**Files:**
- Create: `ui/src/window/Window.svelte`, `ui/src/window/Line.svelte`,
  `ui/src/window/RouteMenu.svelte`, `ui/src/window/MicButton.svelte`,
  `ui/src/window/Numbers.svelte`, `ui/src/window/Pairing.svelte`, `ui/src/window/view.ts`
- Test: `ui/src/window/view.test.ts`, `ui/src/window/Window.test.ts`

**Interfaces:**
- Consumes: `Bridge` (Task 4).
- Produces: `fn viewOf(s: UiSnapshot, showNumbers: boolean, extra): WindowView` with
  `WindowView { lineKey: string | null, routeIcon: "wifi" | "cable" | null, bars: 0|1|2|3|4,
  mic: "live" | "muted" | "idle" | "off", level: number, pairing: boolean, numbers: Numbers | null }`.

- [ ] **Step 1: Failing tests** (`view.test.ts`):
  `connected_and_fine_has_no_sentence` (`lineKey === null`);
  `weak_route_says_voice_may_cut` (`bars ≤ 1` → `lineKey "window.voiceMayCut"`, or the cable
  variant on a cable route); `searching_has_line_and_no_route_icon`;
  `no_phone_with_a_code_open_shows_the_pairing_qr`; `numbers_only_when_enabled`;
  `start_error_wins_over_everything`.
- [ ] **Step 2:** Implement the layout: a 420 × 480 window; the microphone button large and
  centred, resting on the raised blue background and filling green from the bottom with the voice
  `level` (orange and slashed when muted, grey when there is no phone), no ring; top-right row of
  36 px controls on one centre line (route icon + bars, 1 px divider, settings icon) with 18 px
  icons and 1.8 stroke; the route menu on `--bg-raised` listing the routes available now with the
  active one marked; the one line under the button only when something needs the user;
  `prefers-reduced-motion` disables the pulse.
- [ ] **Step 3:** Smoke page `ui/smoke.html` drives the window with `fakeBridge` through every
  state; take a screenshot of each and check by eye; tests pass.
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(ui): the main window`.

### Task 7: Settings page

**Files:**
- Create: `ui/src/settings/Settings.svelte`, `ui/src/settings/prefs.ts`,
  `ui/src/settings/Segmented.svelte`, `ui/src/settings/hold.ts`
- Test: `ui/src/settings/prefs.test.ts`, `Settings.test.ts`, `hold.test.ts`

**Interfaces:**
- Consumes: `Bridge`.
- Produces: `prefs` store `{ showNumbers: boolean, denoise: boolean, position: PositionChoice }`
  persisted in `localStorage` key `pcphonic.prefs.v1`; `fn parsePrefs(raw: string | null) -> Prefs`.

- [ ] **Step 1: Failing tests:** `corrupt_prefs_fall_back_to_defaults` (field by field: what is
  good is kept, the rest falls back); `denoise_toggle_calls_the_bridge`;
  `remove_asks_inline_then_forgets_and_rereads`; `compare_holds_while_pressed`.
- [ ] **Step 2:** Implement rows exactly as spec §2 "Ajustes": two-column grid rows (min height
  68 px, hairline `--line` rules, controls right-aligned in one column), segmented control for
  Automático / Elegir yo (Elegir yo reveals the four positions as a second segmented row),
  toggle for "Quitar ruidos de fondo", "Tus móviles" with "Quitar" (confirm inline: "¿Quitar este
  móvil?" Sí / No), "Conectar otro móvil" opens `Pairing.svelte`; section labels 12 px uppercase
  tracking .08em `--text-2`; "Opciones avanzadas" collapsed: "Mostrar números" toggle, "Comparar"
  press-and-hold button (`compare(true)` on press, `compare(false)` on release or pointer leave).
- [ ] **Step 3:** Smoke screenshots; `/review-copy`, `/tests`; commit `feat(ui): the settings page`.

### Task 8: On the device, latency, docs, PR

**Files:**
- Create: `docs/measurements/2026-12-desktop-app.md`
- Modify: `CLAUDE.md` (Structure: `apps/pc`, `ui/` exist now), `docs/DESIGN.md` §9 if it lists
  the app as planned

- [ ] **Step 1:** With the user present, install on the phone (`/dev-android`), start the app
  (`/dev-desktop`), and check by eye: the pairing QR scanned by the phone, connected, the mic
  button and its level, mute, the route bars and menu, settings. Record each as pass or fail in
  the measurements doc.
- [ ] **Step 2:** `/measure-latency`, chain on. Record the run and compare it with the phase 3
  device run.
- [ ] **Step 3:** Update `CLAUDE.md` and DESIGN §9; `/tests`; commit
  `docs: record the desktop app device run and latency`.
- [ ] **Step 4:** Push `feat/desktop-app`, open the PR to `main`, wait for CI and review, merge
  it (merge commit) when green.
