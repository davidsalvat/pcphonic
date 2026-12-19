# Desktop App (first visual version) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Tauri 2 window, "PCphonic", that runs the existing QUIC receiver in-process and shows,
live, where the phone is and how it moves, with a 3D line-art person, a mute button, the
connection route and a plain settings page.

**Architecture:** The receiver in `apps/desktop` becomes a library (`ReceiverHandle`) that both
the console tool and the new Tauri app (`apps/pc`) use. A new Pose module streams the phone's
orientation at 30 Hz only while the window is visible; the PC keeps the latest sample in a
lock-free slot and forwards it to the webview. The frontend (`ui/`, Svelte 5 + TS + three.js)
draws the scene; every piece of figure math lives in pure TS modules tested with Vitest.

**Tech Stack:** Rust 2024 (workspace), Tauri 2, Svelte 5, TypeScript, Vite, Vitest, three.js,
quinn (via `pcphonic-transport`), NDK sensor API on the phone (`ndk-sys`).

**Spec:** `docs/superpowers/specs/2026-12-19-desktop-app-design.md` (read it whole before any
task; §7 lists four figure defects that are acceptance checks).

## Global Constraints

- Branch `feat/desktop-app` (worktree `pcphonic-desktop-app`), based on `origin/main`. The local
  `main` ref is stale: always compare and merge against `origin/main`.
- `ModuleId::Pose = 5`, never reused. `PROTO_MINOR = 2`, `POSE_MIN_MINOR = 2`. Bit 5 of
  `Hello.modules`, only when `Hello.minor ≥ 2`.
- PoseSample: `module 5, kind 0`, `POSE_SAMPLE_LEN = 22` (header included): `seq u16,
  capture_time_us u64, quat_w i16, quat_x i16, quat_y i16, quat_z i16, motion u8, flags u8`,
  little-endian, quaternion × 16384. `flags` bit0 proximity near, bit1 no yaw. Longer datagrams
  decode; extra bytes ignored.
- `PoseWanted { on: bool }` PC → phone; `PhoneShape { model ≤ 48 bytes, screen_w u16,
  screen_h u16 }` (tenths of mm) phone → PC. Both reliable control TLVs, only with minor ≥ 2.
- Pose is lowest priority, real-time delivery, shed first; never touches audio or voice threads.
  Pose is sent only while wanted **and** the mic runs. A lost sample is never retried.
- Mute on the PC at the VB-CABLE output, 10 ms linear fade, no allocation in the callback.
- UI strings only in `ui/src/i18n/es.json` and `en.json`, keys in English, no literal text in
  components. No numbers outside "Mostrar números". No sentence that repeats what the visuals show.
- Colours (CSS custom properties): `--bg #1B2532`, `--bg-raised #223042`, `--bg-sunken #16202B`,
  `--line #33455B`, `--text #E6ECF2`, `--text-2 #9FB0C3`, `--accent #F28A3C`, `--on-accent
  #2A1405`, `--ok #34C98B`, `--warn #F2C94C`, `--bad #EB5757`, `--figure #C9D6E3`. Text pairs
  meet WCAG AA 4.5:1 on `--bg` and `--bg-raised`.
- Font: Onest (OFL), bundled as woff2 with its `OFL.txt`; 600 for the position title, 400-500
  elsewhere. No web font requests at run time.
- Logo (100 grid): disc centre (47,50) r 31 `#F28A3C`; hole 17 × 38 rx 5.5 centred on the disc
  (x 38.5, y 31) in `--bg`; green arc `#3CCB8F`, r 42, centre (47,50), from −56° to +56°,
  stroke 7.5, round caps (path `M70.49 15.18A42 42 0 0 1 70.49 84.82`). One-colour version: the
  hole cut out (even-odd).
- Joint limits: wrist flexion/extension ±70°, radial/ulnar deviation ±25°, forearm
  pronation/supination ±85°, elbow 0-150°, shoulder inside a comfort cone (elevation ≤ 110°).
- Phone sizes: Xiaomi 14T Pro 75.1 × 160.4 × 8.39 mm. Unknown model: screen + 4 mm width,
  + 12 mm height, depth 8.5 mm.
- The 3D person: Quaternius Universal Animation Library (CC0). Its licence text ships next to the
  asset. No stock art, nothing traced.
- No personal data in logs: model, names, addresses, tokens never logged; `Debug` redacts them.
- `unsafe` forbidden under `crates/`; the NDK sensor FFI in `apps/mobile/rust` is isolated in one
  file and every `unsafe` block is commented.
- Reviews: `/review-protocol` (Task 1), `/review-security` (Tasks 1, 4, 13), `/review-realtime`
  (Tasks 3, 4, 13), `/review-copy` (Tasks 5, 7, 8), `/review-permissions` (Task 13), `/tests`
  before every commit. Commits in English, conventional, ending with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Never play sound on the PC's physical speakers in any test: VB-CABLE or in-process only.

## Review Focus

1. **The window opens with no phone ever paired.** Expected: the pairing QR is the scene, the
   receiver runs, no error. Pinned in Task 6 (`opens_with_no_paired_phone`).
2. **An old phone (minor 1) connects.** Expected: no Pose, no PoseWanted sent, the figure shows
   the position without live tilt, the drawn phone uses the screen fallback (0 → generic size).
   Pinned in Task 4 (`old_phone_gets_no_pose_wanted`) and Task 9 (`size_for_unknown_and_zero`).
3. **The window is hidden or minimised for a long time, then shown.** Expected: PoseWanted off
   while hidden, on when shown; the first sample after showing re-zeros yaw and snaps (no
   long glide from a stale pose). Pinned in Task 6 (`visibility_drives_pose_wanted`) and Task 9
   (`stale_pose_snaps`).
4. **Bursty or reordered samples** (wifi stalls 300 ms, then three arrive at once, one out of
   order). Expected: older `seq` ignored (wrapping compare), prediction capped at 100 ms, no
   overshoot. Pinned in Task 4 (`slot_ignores_older_seq_across_wrap`) and Task 9
   (`prediction_is_capped`).
5. **The console `run` is started while the app is open (or the app twice).** Expected: `run`
   fails with the existing "already running" message; a second app instance focuses the first
   window. Pinned in Task 2 (`second_receiver_is_refused`) and Task 6 (single-instance plugin,
   checked in the smoke run).

---

### Task 1: Pose wire (proto + transport)

**Files:**
- Modify: `crates/proto/src/module.rs`, `version.rs`, `datagram.rs`, `control.rs`, `lib.rs`
- Modify: `crates/transport/src/server.rs`, `client.rs` (module bits, new messages)
- Modify: `fuzz/corpus/*` (one seed each for PoseSample, PoseWanted, PhoneShape)

**Interfaces:**
- Produces: `ModuleId::Pose` (= 5, priority last, `Delivery::RealTime`); `PROTO_MINOR = 2`;
  `POSE_MIN_MINOR: u8 = 2`; `fn pose_allowed(pc_minor: u8, phone_minor: u8) -> bool`;
  `datagram::{PoseSample, POSE_SAMPLE_LEN, KIND_POSE_SAMPLE, encode_pose}`, `Datagram::Pose`;
  `pose_flags::{NEAR = 1, NO_YAW = 2}`;
  `ControlMsg::PoseWanted { on: bool }`, `ControlMsg::PhoneShape { model: String, screen_w: u16,
  screen_h: u16 }`; `PoseSample { seq: u16, capture_time_us: u64, quat: [i16; 4] /* w,x,y,z */,
  motion: u8, flags: u8 }`.
- Server: `ServerEvent::PoseSample(PoseSample)`, `ServerEvent::PhoneShape { model, screen_w,
  screen_h }`, `Server::set_pose_wanted(on: bool)` (sends only to a connected phone that
  advertised bit 5 with minor ≥ 2; remembers the value and resends it on each new connection
  when `true`).
- Client: `PhoneSession::pose_wanted() -> bool` (latest value, `false` on a new connection),
  `PhoneSession::send_pose(&PoseSample, BytesMut) -> Result<bool, MicSendError>` (drops when
  the datagram queue is full, `Ok(false)` when not allowed), `PhoneSession::send_shape(...)`.

- [ ] **Step 1: Write the failing tests** in `crates/proto`:
  `pose_module_value_is_5` (`ModuleId::Pose as u8 == 5`, `from_wire(5)`, last in priority order);
  `pose_sample_round_trip` (encode then decode equals, length 22);
  `pose_sample_longer_decodes_and_ignores_tail` (24-byte buffer);
  `pose_sample_short_is_error_not_panic` (every length 0..22);
  `pose_wanted_and_phone_shape_round_trip`;
  `phone_shape_model_over_48_bytes_is_rejected`;
  `phone_shape_debug_redacts_model` (`format!("{:?}")` does not contain the model);
  `pose_allowed_needs_both_minor_2` (`(1,2)`, `(2,1)` false; `(2,2)` true);
  `minor_is_2`.
- [ ] **Step 2:** `cargo nextest run -p pcphonic-proto` → the new tests fail to compile.
- [ ] **Step 3:** Implement. New TLV types `T_POSE_WANTED = 8`, `T_PHONE_SHAPE = 9`. Update the
  datagram table in `datagram.rs`'s module docs and the version notes. Bump the `minor_is_1`
  test to 2 (rename).
- [ ] **Step 4:** Transport tests (`crates/transport`, real QUIC pair as existing tests do):
  `pose_samples_reach_the_server`, `pose_not_sent_until_wanted`,
  `pose_wanted_resent_on_reconnect`, `old_phone_gets_no_pose_wanted` (client with minor 1:
  `set_pose_wanted(true)` sends nothing, no error), `phone_shape_reaches_the_server`.
  Run `cargo nextest run -p pcphonic-transport` → fail, implement, pass.
- [ ] **Step 5:** Add fuzz seeds; `/review-protocol`, `/review-security`, `/tests`; commit
  `feat(proto): add the Pose module, PoseWanted and PhoneShape`.

### Task 2: Receiver as a library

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
  muted: bool, position: Option<Position> /* ear|hand|table|pocket|far */, chosen_by_user: bool,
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
  `position_of(ProfileId, situation_pocket: bool) -> Position`: Ear→ear, Hand→hand,
  Table→table, Far→far, pocket flag → pocket).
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

### Task 3: Mute at the output with a fade

**Files:**
- Modify: `apps/desktop/src/run.rs` (`Renderer`), `receiver.rs`
- Test: in `run.rs` `#[cfg(test)]`

**Interfaces:**
- Consumes: `ReceiverHandle::set_mute(bool)` from Task 2.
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

### Task 4: Pose, phone shape and route on the PC

**Files:**
- Create: `apps/desktop/src/pose.rs`, `apps/desktop/src/route.rs`
- Modify: `receiver.rs`, `net.rs`
- Test: `apps/desktop/src/pose.rs`, `route.rs` unit tests; `apps/desktop/tests/pose_e2e.rs`

**Interfaces:**
- Consumes: Task 1 server API; Task 2 handle.
- Produces: `PoseSlot` (seqlock over one `PoseSample` + receive time, `publish(&self, s,
  now_us)`, `latest(&self) -> Option<PoseReading>`); `PoseReading { seq, quat: [f32; 4], motion:
  f32 /* 0..1 */, near: bool, no_yaw: bool, age_us: u64 }`;
  `ReceiverHandle::{latest_pose(&self) -> Option<PoseReading>, set_pose_wanted(&self, bool),
  phone_shape(&self) -> Option<PhoneShapeInfo>}`;
  `PhoneShapeInfo { label: String /* marketing name or Android model */, width_mm: f32,
  height_mm: f32, depth_mm: f32 }` from `fn shape_for(model: &str, screen_w: u16, screen_h: u16) -> PhoneShapeInfo`;
  `fn bars(loss_pct: f32, rtt_ms: f32) -> u8` and `fn route_of(local: IpAddr, interfaces: &[NetIf]) -> Route`.

- [ ] **Step 1: Failing tests:**
  `slot_latest_wins`; `slot_ignores_older_seq_across_wrap` (65535 then 2 then 1 → 2 stays);
  `slot_never_tears` (writer thread publishing quats with all four components equal, reader
  checks equality, 1 s);
  `shape_for_xiaomi_14t_pro` (model codes `"Xiaomi 2407FPN8EG"` and `"Xiaomi 2407FPN8ER"` →
  label "Xiaomi 14T Pro", 75.1 × 160.4 × 8.39);
  `shape_for_unknown_uses_screen` (`screen 700 × 1550` → 74.0 × 167.0 × 8.5);
  `size_for_unknown_and_zero` (screen 0 → 75 × 160 × 8.5 and label = the model string);
  `bars_thresholds` (`(0.2,20)→4, (1.5,50)→3, (4,100)→2, (8,300)→1`);
  `route_of_cable_interface_is_cable`.
- [ ] **Step 2:** End-to-end `apps/desktop/tests/pose_e2e.rs`:
  `fake_phone_pose_reaches_latest_pose` (a `pcphonic-transport` client with minor 2 connects to
  a receiver with `OutputChoice::Null`; after `set_pose_wanted(true)` it sends 10 samples;
  `latest_pose()` returns the last one) and `pose_stops_when_not_wanted`.
- [ ] **Step 3:** Implement. The net task writes into the slot; nothing else touches the audio
  or voice threads. The model table lives in `route.rs`'s sibling `phones_table.rs`: start with
  the Xiaomi 14T Pro codes and the ten best-selling Android models of 2025-2026 (sizes from the
  makers' spec pages, source URL in a comment per row).
- [ ] **Step 4:** `/review-realtime`, `/review-security`, `/tests`; commit
  `feat(desktop): keep the latest pose, the phone's size and the route`.

### Task 5: Frontend foundation

**Files:**
- Create: `ui/package.json`, `ui/vite.config.ts`, `ui/tsconfig.json`, `ui/index.html`,
  `ui/src/main.ts`, `ui/src/App.svelte`, `ui/src/styles/tokens.css`, `ui/src/styles/base.css`,
  `ui/src/assets/fonts/Onest-*.woff2`, `ui/src/assets/fonts/OFL.txt`,
  `ui/src/lib/Logo.svelte`, `ui/src/lib/i18n.ts`, `ui/src/i18n/en.json`,
  `ui/src/bridge/types.ts`, `ui/src/bridge/fake.ts`, `ui/src/bridge/index.ts`
- Modify: `ui/src/i18n/es.json` (keep the existing `diagnostics` keys)
- Test: `ui/src/lib/i18n.test.ts`, `ui/src/styles/contrast.test.ts`

**Interfaces:**
- Produces: `Bridge` interface in `bridge/types.ts` mirroring Task 2/4 types in TypeScript
  (`UiSnapshot`, `PoseReading`, `PhoneShapeInfo`, `PhoneEntry`, `Position`, `Route`) plus
  `onSnapshot(cb)`, `onPose(cb)`, `setMute`, `setPosition`, `setDenoise`, `compare`,
  `openPairing`, `forgetPhone`, `phones`, `pairingUri`; `fakeBridge(script)` that replays a
  scripted session (used by tests and the smoke page); `t(key, vars?)`; `<Logo variant="color"|"mono" size>`.

- [ ] **Step 1:** Scaffold with Vite's `svelte-ts` template (check current Svelte 5 + Vite docs
  with context7 first); add Vitest and three.js; pin versions.
- [ ] **Step 2: Failing tests:** `every_key_used_exists_in_es_and_en` (scan `src/**/*.svelte` and
  `*.ts` for `t("…")` keys) and `es_and_en_have_the_same_keys`; `text_pairs_meet_aa` (ratios of
  `--text` and `--text-2` on `--bg` and `--bg-raised` ≥ 4.5, `--on-accent` on `--accent` ≥ 4.5).
- [ ] **Step 3:** Implement tokens, base styles (paper grain as a tiny inline SVG noise at 3 %
  opacity), the logo exactly per Global Constraints, i18n loader. `npm test` passes;
  `npm run build` succeeds.
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(ui): frontend foundation, tokens, font, logo and i18n`.

### Task 6: The Tauri app shell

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
  `pairing_uri()`, `subscribe_pose(channel)`; event `snapshot` (10 Hz, `UiSnapshot`); pose via a
  Tauri `Channel` at up to 30 Hz, sent only when the seq changed; `fn tray_state(&UiSnapshot) ->
  TrayState { Ok, Warn, Bad }`; `fn pose_wanted(visible: bool, minimized: bool, focused_or_shown:
  bool) -> bool`.

- [ ] **Step 1: Failing tests:** `tray_state_mapping` (connected → Ok; searching/unstable → Warn;
  problem → Bad); `visibility_drives_pose_wanted` (hidden → false, minimised → false, shown →
  true); `opens_with_no_paired_phone` (bridge built over a receiver with an empty scratch data
  dir and `OutputChoice::Null`: `pairing_uri()` returns a `pcphonic://` uri).
- [ ] **Step 2:** Implement with Tauri 2 (check context7 for the current `Channel`, tray and
  single-instance plugin APIs). Closing the window hides it (receiver keeps running, PoseWanted
  off); tray menu has "Abrir" and "Salir" (i18n keys `tray.open`, `tray.quit`); a second launch
  focuses the existing window (single-instance plugin). The receiver starts before the window.
- [ ] **Step 3:** `cargo nextest run -p pcphonic-pc` passes; `cargo tauri build --debug` builds;
  launch it with `--data-dir` scratch and VB-CABLE, screenshot the window (pairing QR visible).
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(pc): the PCphonic app shell with tray and bridge`.

### Task 7: The main window (everything but the figure)

**Files:**
- Create: `ui/src/window/Window.svelte`, `ui/src/window/Title.svelte`,
  `ui/src/window/RouteMenu.svelte`, `ui/src/window/MicButton.svelte`,
  `ui/src/window/Numbers.svelte`, `ui/src/window/Pairing.svelte`, `ui/src/window/view.ts`
- Test: `ui/src/window/view.test.ts`

**Interfaces:**
- Consumes: `Bridge` (Task 5).
- Produces: `fn viewOf(s: UiSnapshot, showNumbers: boolean): WindowView` with
  `WindowView { titleKey: string | null, lineKey: string | null, actionKey: string | null,
  backToAuto: boolean, routeIcon: "wifi" | "cable" | null, bars: 0|1|2|3|4, mic: "live" | "muted" |
  "idle", level: number, scene: Position | "pairing" | "searching", numbers: Numbers | null }`.

- [ ] **Step 1: Failing tests** (`view.test.ts`):
  `connected_and_fine_has_no_sentence` (`lineKey === null`, `actionKey === null`);
  `weak_route_says_voice_may_cut` (`bars ≤ 1` → `lineKey "window.voiceMayCut"`, action
  `"window.seeWhy"`); `searching_has_line_and_no_route_icon`;
  `chosen_by_user_shows_back_to_auto`; `numbers_only_when_enabled`;
  `title_keys_for_each_position` (ear `position.ear` … far `position.far`, Spanish values
  "En la oreja", "En la mano", "En la mesa", "En el bolsillo", "Lejos de ti").
- [ ] **Step 2:** Implement the layout of mockup v8
  (`.superpowers/brainstorm/2020-1797673459/content/ventana-v8.html`): title 600 54px bottom
  left; top-right row of 36 px controls on one centre line (route icon + bars, 1 px divider,
  settings icon) with 18 px icons and 1.8 stroke; the route menu on `--bg-raised` listing routes
  available now with the active one marked; mic button 72 px, green `--ok` while live, its fill
  brightness and scale (≤ 1.05) following `level`, grey with slashed icon when muted, no ring;
  the canvas dims when the connection is lost; `prefers-reduced-motion` disables the pulse.
- [ ] **Step 3:** Smoke page `ui/smoke.html` drives the window with `fakeBridge` through every
  state; take screenshots of each and compare with v8 by eye; tests pass.
- [ ] **Step 4:** `/review-copy`, `/tests`; commit `feat(ui): the main window`.

### Task 8: Settings page

**Files:**
- Create: `ui/src/settings/Settings.svelte`, `ui/src/settings/prefs.ts`
- Test: `ui/src/settings/prefs.test.ts`

**Interfaces:**
- Consumes: `Bridge`.
- Produces: `prefs` store `{ heightCm: number /* 140..205, default 172 */, showNumbers: boolean }`
  persisted in `localStorage` key `pcphonic.prefs.v1`; `fn clampHeight(n) -> number`.

- [ ] **Step 1: Failing tests:** `height_defaults_to_172`, `height_is_clamped_140_205`,
  `corrupt_prefs_fall_back_to_defaults`.
- [ ] **Step 2:** Implement rows exactly as spec §2 "Ajustes": two-column grid rows (min height
  68 px, hairline `--line` rules, controls right-aligned in one column), segmented control for
  Automático / Elegir yo (Elegir yo reveals the five positions as a second segmented row),
  toggle for "Quitar ruidos de fondo", slider + value for "Tu altura" (shows "1,72 m"),
  "Tus móviles" with "Quitar" (confirm inline: "¿Quitar este móvil?" Sí / No), "Conectar otro
  móvil" opens `Pairing.svelte`; section labels 12 px uppercase tracking .08em `--text-2`;
  "Opciones para expertos" collapsed: "Mostrar números" toggle, "Comparar" press-and-hold button
  (`compare(true)` on press, `compare(false)` on release or pointer leave).
- [ ] **Step 3:** Smoke screenshots; `/review-copy`, `/tests`; commit `feat(ui): the settings page`.

### Task 9: Figure math — orientation, prediction, phone size

**Files:**
- Create: `ui/src/figure/orient.ts`, `ui/src/figure/predict.ts`, `ui/src/figure/phone.ts`
- Test: matching `*.test.ts`

**Interfaces:**
- Produces: `deviceToScene(q: Quat, yawZero: number): Quat` (Android game-rotation-vector frame:
  device X right, Y top edge, Z out of the screen; world Z up → three.js Y up, the user faces −Z);
  `yawOf(q: Quat): number`; `class Predictor { push(r: PoseReading, nowMs: number): void;
  at(nowMs: number): { q: Quat; shake: Vec3 } }`; `phoneBox(shape: PhoneShapeInfo | null):
  { w: number; h: number; d: number }` in metres.

- [ ] **Step 1: Failing tests:** `identity_device_lies_flat_screen_up` (identity → phone normal
  +Y in scene); `upright_portrait_faces_user` (rotation of +90° about device X → screen normal
  toward +Z, top edge +Y); `yaw_rezero_removes_heading` (any yaw → scene yaw 0 after re-zero);
  `no_yaw_flag_ignores_yaw`; `orientation_is_applied_as_is` (for 200 random unit quats,
  `deviceToScene` then inverse returns the input within 1e-6: no clamping or smoothing);
  `prediction_is_capped` (constant angular velocity, query 300 ms after the last sample →
  same as 100 ms); `stale_pose_snaps` (gap > 1 s → `at` returns the new sample exactly, no
  blend); `shake_follows_motion` (motion 0 → zero shake; motion 1 → amplitude ≤ 6 mm; zero under
  reduced motion); `size_for_unknown_and_zero` (null → 0.075 × 0.160 × 0.0085).
- [ ] **Step 2:** Fail → implement (prediction: slerp extrapolation from the last two samples'
  angular velocity; shake: band-limited noise 8-14 Hz scaled by motion) → pass.
- [ ] **Step 3:** `/tests`; commit `feat(ui): phone orientation, prediction and size for the figure`.

### Task 10: Figure body — capsules and collision

**Files:**
- Create: `ui/src/figure/capsules.ts`
- Test: `ui/src/figure/capsules.test.ts`

**Interfaces:**
- Produces: `fitCapsules(bones: BoneSample[]): Capsule[]` (one per bone from the bind-pose
  vertices whose dominant weight is that bone; radius = 72nd percentile distance to the bone
  segment; leaf bones get a sphere at the centroid); `updateCapsules(caps, boneWorld)`;
  `pushOut(points: Vec3[], pose: { p: Vec3; q: Quat }, caps: Capsule[], exclude: Set<string>):
  Vec3` (the translation that moves the phone's sample points out of every capsule, keeping
  `q`); `phonePoints(box): Vec3[]` (30 points: 8 corners, 12 edge mids, faces, camera island).

- [ ] **Step 1: Failing tests:** `fit_cylinder_of_points_gives_its_radius` (synthetic points on a
  radius-0.05 cylinder → radius within 5 %); `push_out_of_sphere_is_minimal` (phone half inside a
  sphere → moved along the normal just to the surface ± 1 mm); `push_never_rotates` (output
  orientation identical); `excluded_bones_do_not_push` (the holding hand);
  `ear_target_rests_on_head` (head sphere r 0.09, ear target 1 cm inside → result within 2 mm of
  the surface, never inside).
- [ ] **Step 2:** Fail → implement → pass; `/tests`; commit `feat(ui): body capsules and phone collision`.

### Task 11: Figure arm — limits, grip, reaches without jumps

**Files:**
- Create: `ui/src/figure/arm.ts`, `ui/src/figure/grip.ts`, `ui/src/figure/reach.ts`,
  `ui/src/figure/spring.ts`
- Test: `arm.test.ts`, `grip.test.ts`, `reach.test.ts`

**Interfaces:**
- Consumes: Task 9 quats, Task 10 `pushOut`.
- Produces: `solveArm(rig: ArmRig, goal: { p; q }, plan: ReachPlan): ArmPose` where
  `ArmPose { shoulder: Quat; upper: Quat; fore: Quat; hand: Quat; twist: number; flex: number;
  dev: number; residual: number }`; `chooseReach(rig, goal, prev?: ArmPose): ReachPlan
  { swivel: number; grip: GripId }` (called **once per reach**, cost as spec §7: joint strain,
  elbow low and outside the torso, continuity); `followReach(plan, target, dt): ReachPlan`
  (critically damped springs, ω = 12 rad/s, no discrete switch); `keyPath(from: Scene, to:
  Scene): KeyPose[]` (desk → lift → ear/hand and back, joint-space angles); `grips: Record<GripId,
  FingerCurl>`, `GripId = "portrait" | "landscape" | "ear"`; `FingerCurl` gives per-finger
  (index..pinky, thumb) curl angles that close the fingers on the phone's long edge, palm on the
  back.

- [ ] **Step 1: Failing tests:**
  `limits_never_exceeded` (sweep 2 000 random reachable goals in front of the body: every
  returned pose has |flex| ≤ 70°, |dev| ≤ 25°, |twist| ≤ 85°, elbow 0-150°, shoulder elevation
  ≤ 110°); `elbow_stays_below_shoulder_for_hand_and_ear` (the two canonical goals);
  `no_jump_between_frames` (a goal path rotating the phone 180° in roll over 2 s at 60 fps:
  max per-frame change of any joint angle ≤ 6°, and the grip never changes mid-path);
  `desk_to_ear_stays_within_limits` (`keyPath("table","ear")` sampled at 120 points: every
  pose within limits, hand never inside a torso capsule, elbow never above the shoulder);
  `grip_fingers_wrap_long_edges` (for each grip, fingertip positions lie within 4 mm of the
  phone's long edge on the opposite side to the thumb, and the palm centre within 6 mm of the
  back face); `ear_grip_keeps_phone_on_head` (with Task 10 collision).
- [ ] **Step 2:** Fail → implement → pass. The mockup v6 solver (`ventana-v6.html`, functions
  `decompose`, `swingFrom`, `solveArm`) is a starting point for the analytic two-bone IK and the
  twist/swing split; its per-frame search is exactly what defect 3 forbids — search only in
  `chooseReach`.
- [ ] **Step 3:** `/tests`; commit `feat(ui): natural arm reaches, joint limits and a real grip`.

### Task 12: Figure renderer and director

**Files:**
- Create: `ui/public/figure/person.glb` (stripped to the animations used), `ui/public/figure/LICENSE.txt`
  (CC0, Quaternius, source URL), `ui/scripts/strip-glb.mjs`, `ui/src/figure/render.ts`,
  `ui/src/figure/scenes.ts`, `ui/src/figure/director.ts`, `ui/src/figure/Figure.svelte`
- Test: `ui/src/figure/director.test.ts`; screenshots from `ui/smoke.html`

**Interfaces:**
- Consumes: Tasks 9-11; `Bridge.onPose`, `UiSnapshot.position`, prefs `heightCm`.
- Produces: `class Director { go(scene: Position | "pairing" | "searching", nowMs): void;
  tick(nowMs, pose: PoseReading | null): FrameState }`; `FrameState { personVisible: boolean;
  personAlpha: number; clip: string; phoneAttach: "hand" | "desk" | "sideTable" | "pocket";
  cut: boolean; computerVisible: boolean }`.

- [ ] **Step 1: Failing tests** (`director.test.ts`, pure, no WebGL):
  `table_and_far_hide_the_person` (after the transition ends, `personVisible` false);
  `far_hides_the_computer` (`computerVisible` false); `hand_to_ear_never_fades`
  (`personAlpha` stays 1 through the transition); `table_to_hand_shows_person_by_motion`
  (person appears seated reaching to the desk, not by cross-fade: `personAlpha` reaches 1 within
  250 ms and the clip is the reach, not idle); `pocket_attaches_to_pocket_bone`
  (`phoneAttach === "pocket"` once standing); `only_far_scene_change_cuts` (`cut` true only into
  or out of far); `no_pose_shows_position_only` (pose `null` for the whole session: the scene
  and the arm follow the position, the phone uses the scene's rest orientation, no error).
- [ ] **Step 2:** `strip-glb.mjs` keeps the mesh, the skeleton and the clips Idle_Loop,
  Sitting_Idle_Loop, Sitting_Talking_Loop, Sitting_Enter, Sitting_Exit, Idle_Talking_Loop; the
  output must be under 3 MB.
- [ ] **Step 3:** Implement the line-art renderer as in mockup v8 (normals/depth pass to a target,
  fullscreen edge shader: depth silhouettes from 8 taps, normal folds at 0.55 alpha, colour
  `--figure`, flat fills underneath); the pocket places the phone inside the front-right
  trouser pocket, ≥ 70 % of its height hidden, top edge showing, parented to the thigh bone;
  scale the body by `heightCm / 172` (x and z × 0.9 relation as in the mockup).
- [ ] **Step 4:** Smoke screenshots of every scene and transition at 0 %, 50 %, 100 %; check by
  eye the four spec §7 defects are absent; save the shots under `target/screens/` (git-ignored).
- [ ] **Step 5:** `/tests`; commit `feat(ui): the live 3D line-art figure`.

### Gate before Task 13

`test/phase3-device-run` (position fixes in `Sensors.kt` and the PC profile logic) must be merged
to `origin/main` first. Then `git merge origin/main` into `feat/desktop-app`, run `/tests`, and
only then start Task 13. If it is not merged yet when Task 12 finishes, stop and report: this is
the one point where the plan waits.

### Task 13: Phone side — Pose from the NDK, PhoneShape, pocket situation

**Files:**
- Create: `apps/mobile/rust/src/pose.rs` (pure: scaling, decimation, gravity fallback, motion),
  `apps/mobile/rust/src/sensors_ndk.rs` (the FFI, isolated, every `unsafe` commented)
- Modify: `apps/mobile/rust/src/api.rs` (`EngineConfig.screen_w`, `screen_h`), `sendloop.rs`,
  `net.rs`, `Cargo.toml` (`ndk-sys`), `apps/mobile/android/.../MicService.kt` (fill the screen
  size from `DisplayMetrics` once), `apps/desktop/src/receiver.rs` (pocket situation)
- Test: `apps/mobile/rust/src/pose.rs` unit tests, `apps/mobile/rust/src/tests.rs`,
  `apps/desktop` unit test for the pocket situation

**Interfaces:**
- Consumes: Task 1 client API (`pose_wanted`, `send_pose`, `send_shape`).
- Produces: `fn to_wire_quat(q: [f32; 4]) -> [i16; 4]`, `struct Decimator { fn new(out_hz: u32);
  fn take(&mut self, t_us: u64) -> bool }`, `fn quat_from_gravity(g: [f32; 3]) -> [f32; 4]`,
  `struct MotionMeter { fn push(&mut self, lin_acc: [f32; 3], t_us: u64); fn value(&self) -> u8 }`
  (RMS of linear acceleration over the last 100 ms, 0 → 0, ≥ 4 m/s² → 255);
  PC: `fn pocket_situation(near: bool, posture: Posture, muffled: bool) -> bool` (the same
  condition the pocket fix uses to refuse Ear).

- [ ] **Step 1: Failing tests:** `quat_scaling_round_trips_within_1e-4`;
  `quat_scaling_saturates_not_wraps` (component 1.0001 → 16384); `decimator_gives_30_hz_from_200`
  (1 s of 200 Hz timestamps → 30 ± 1 true); `gravity_fallback_flat_is_identity_and_sets_no_yaw`;
  `motion_zero_when_still_and_255_when_shaking`; `nothing_sent_while_mic_stopped`;
  `pose_on_off_follows_pose_wanted` (engine test harness in `tests.rs` with a fake PC as the
  existing tests use); `shape_sent_once_after_hello_to_minor_2_pc_only`;
  `no_sensor_answers_unsupported_once` (no rotation vector and no accelerometer → one
  `ModuleState{Pose, Unsupported}` on the first `PoseWanted{on:true}`, nothing after);
  `pocket_situation_needs_all_three` (PC).
- [ ] **Step 2:** Fail → implement. The sensor thread is the engine's own (`pcphonic-pose`), uses
  `TYPE_GAME_ROTATION_VECTOR` + `TYPE_LINEAR_ACCELERATION` (gravity-only fallback when the game
  rotation vector is missing), registers only while wanted and the mic runs, unregisters
  otherwise. No new permission. Samples go through `send_pose` from that thread; never the audio
  thread.
- [ ] **Step 3:** `/review-realtime`, `/review-permissions`, `/review-security`, `/tests`, Gradle
  unit tests; commit `feat(mobile): stream the phone's pose while the PC window is visible`.

### Task 14: On the device, latency, docs, PR

**Files:**
- Create: `docs/measurements/2026-12-desktop-app.md`
- Modify: `CLAUDE.md` (Structure: `apps/pc`, `ui/` exist now), `docs/DESIGN.md` §9 if it lists
  the app as planned

- [ ] **Step 1:** With the user present, install on the phone (`/dev-android`), start the app
  (`/dev-desktop`), and check by eye: each position scene, live tilt in hand and at the ear,
  shakes, the pocket, table and far without the person, mute, the route bars, settings. Record
  each as ✅/❌ in the measurements doc with a screenshot.
- [ ] **Step 2:** `/measure-latency`, chain on, window open vs hidden: p50 difference ≤ 1 ms.
  Record both runs.
- [ ] **Step 3:** Update `CLAUDE.md` and DESIGN §9; `/tests`; commit
  `docs: record the desktop app device run and latency`.
- [ ] **Step 4:** Push `feat/desktop-app`, open the PR to `main`, wait for CI and review, merge
  it (merge commit) when green.
