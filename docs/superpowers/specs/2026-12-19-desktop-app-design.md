# Desktop app (first visual version) — design

Status: approved by the controller under the user's standing go-ahead (2026-12-18) to self-approve
phase designs. The user chose the colours, the line-art figure and the "live position as state"
idea in conversation on 2026-12-19, and asked to bring this work ahead of phase 4 (speaker mode).

## 1. Intent

Today the PC side is a console program. The user wants a real window that a non-technical person
understands at a glance, with PCphonic's own look, and that **shows, live, where the phone is and
how it moves**. The detected position (ear, hand, table, pocket, far away) is not a mode picker:
it is the **state** of the app, shown with a drawing of a person, next to "Connected".

Success: with the window open, the user moves the phone and the drawing follows it with no visible
lag; the status sentence and the drawing always agree with what the voice chain is doing; nothing
in the window uses jargon (CLAUDE.md principle 1).

## 2. Goals

1. A Tauri 2 desktop app (Svelte + TypeScript frontend in `ui/`) that runs the same receiver the
   console program runs today (QUIC, voice stage, VB-CABLE output), in one process.
2. A window with:
   - **Status card**: one coloured dot and one sentence ("Conectado · Discord te escucha",
     "Buscando tu móvil…", "Tu móvil está en silencio"…).
   - **Live figure**: a continuous-line drawing of a person. Its pose is the detected position;
     the phone in the drawing rotates and tilts like the real phone, in real time (§5).
   - **Position as state**: a short line under the figure: "En la oreja", "En la mano",
     "En la mesa", "En el bolsillo", "Lejos". If the user chose a position by hand it reads
     "En la mano (elegido por ti)" and a small "Volver a automático" link appears.
   - **Big mute button** (orange): silences what goes to Discord, on the PC, instantly.
   - **Two voice meters**: "Tu voz original" (grey) and "Tu voz limpia" (green), and the
     "Comparar" button (hold to hear the original; same as today's `c`).
   - **Connect a phone**: shows the pairing QR in the window (today it is a terminal/PNG).
   - **Advanced** toggle: the numbers the console prints (delay, loss, jitter, drift), and the
     manual position picker.
3. A **tray icon**: green (connected), amber (searching / unstable), red (problem). Closing the
   window hides it to the tray; "Salir" in the tray menu quits.
4. A new **Pose module**: the phone streams its orientation and motion to the PC about 30 times a
   second, only while the PC window is visible.

## 3. Non-goals (later phases)

- Installer, signing, start with Windows (phase 5). Light theme (v2; dark only now).
- Diagnostic assistants UI, settings sync with the phone, speaker mode (phase 4).
- Changing how the voice chain decides the profile (the Pose stream is display-only in this
  version; using it to improve detection is a later, separate change).
- Character customisation of the figure. The figure is gender-neutral (controller's call; the
  user was asked and has not answered — easy to revisit, it is only artwork).

Anti-goals: anything that worsens the voice latency budget; any visible number outside Advanced;
the window being required (the receiver keeps working with the window hidden or closed to tray).

## 4. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| A | Animate only the discrete events the PC already gets (posture, proximity, handling) | No protocol work, but the drawing only *interprets*; it cannot follow the real phone |
| **B** (chosen) | **New Pose module: ~30 Hz orientation + motion stream, on demand** | Protocol + Android work; true live motion; also useful later to improve detection |
| C | Stream raw accelerometer/gyro at 100+ Hz and compute on the PC | Battery and bandwidth for no visible gain over B |

The user chose B ("movimiento real").

For the app shell: Tauri 2 (already decided in DESIGN §9). The console binary stays: the
measurement and test commands (`measure`, `soak`, `listen`, `voice-file`) are developer tools and
remain in `pcphonic-desktop`. The receiver code moves into a library both binaries use.

## 5. The Pose module

### 5.1 Wire

- `ModuleId::Pose = 5` (new, never reused). Delivery: real-time datagram. Priority: lowest
  (after Video). It never competes with the voice: under congestion it is the first thing shed.
- Offered only when both sides speak `Hello.minor ≥ 2` (`PROTO_MINOR` becomes 2;
  `POSE_MIN_MINOR = 2`). An older peer never sees it.
- Advertised like every module: bit 5 of `Hello.modules` on both sides, and only when
  `Hello.minor ≥ 2`. The PC uses Pose only if the phone advertised it.
- On/off is a **new control message** `PoseWanted { on: bool }` (new TLV type, PC → phone,
  reliable). `ModuleOpen` is not reused: it is phone-initiated and carries audio fields. The PC
  sends `on: true` when the window becomes visible and `on: false` when it is hidden, minimised
  or sent to the tray. The phone keeps the last value for the life of the connection (a new
  connection starts at `false`) and streams only while it is `true` **and** the mic is running.
  A phone with no usable motion sensor answers `ModuleState{Pose, Unsupported}` once; the PC
  then shows the figure without live tilt. No other reply: arriving samples are the ack.
  Nothing is sent for Pose unless wanted (battery, principle 6).
- Datagram `module 5, kind 0` (PoseSample), little-endian, 24 bytes:
  `seq u16, capture_time_us u64, quat_w i16, quat_x i16, quat_y i16, quat_z i16, motion u8,
  flags u8` (+ the 2-byte module/kind header). Quaternion components scaled by 16384
  (unit quaternion, game rotation vector frame). `motion`: 0–255 linear-acceleration energy over
  the last ~100 ms (0 = still). `flags` bit0 = proximity near; other bits reserved (0). Longer
  datagrams decode (extra bytes ignored) so a later minor can append fields.
- No personal data; nothing about location, networks or the user. Never logged per sample.

### 5.2 Phone

- Read **in Rust**, in the phone engine, through the NDK sensor API (`ASensorManager` and an
  event queue on the engine's own sensor thread), so 30 samples a second never cross the
  Kotlin ↔ Rust boundary (CLAUDE.md: only commands and low-rate state cross it). The engine
  receives `PoseWanted` itself over the connection. `Sensors.kt` (posture, proximity) is
  unchanged. The NDK FFI is isolated and commented, like the AAudio code.
- `TYPE_GAME_ROTATION_VECTOR` (gyro + accel, **no magnetometer, no location**), plus the
  accelerometer for the motion value. If the phone has no game rotation vector, it derives the
  quaternion from gravity only (no yaw) and sets `flags` bit1 = "no yaw".
- Sends at 30 Hz (decimated from the sensor rate) only while the module is open and the mic is
  running. No new permission (motion sensors need none).
- Sending follows the MicSender rules: off the audio thread, pooled buffers, drops when the
  datagram queue is full (never blocks, never retries; a lost sample is simply replaced by the
  next one).

### 5.3 PC

- The net task decodes PoseSample and writes it into a single-slot "latest pose" (seqlock or
  atomic swap; no allocation, no lock held across await). Never touches the audio or voice
  threads.
- The UI bridge reads the latest pose at the display rate and forwards it to the frontend.

## 6. Desktop architecture

```
apps/desktop          (crate pcphonic-desktop)
  src/lib.rs          receiver as a library: start(config) -> ReceiverHandle
                      ReceiverHandle: snapshot() -> UiSnapshot, latest_pose() -> Option<Pose>,
                      set_mute(bool), set_profile(Choice), compare(bool), pairing_qr() -> QrSvg,
                      shutdown()
  src/main.rs         the console tool, now a thin client of lib.rs (unchanged behaviour)
apps/pc               (crate pcphonic-pc, Tauri 2, the user-facing app; binary "PCphonic")
  src/main.rs         tray, window, commands, the UI bridge
  tauri.conf.json
ui/                   Svelte 5 + TypeScript + Vite, built into apps/pc
```

- **UiSnapshot** (≈10 Hz): connection state, phone present, muted, profile + reason + whether the
  user chose it, input/output meter levels (dBFS), the Advanced numbers. A plain serde struct;
  the strings shown to the user are **keys**, translated in the frontend from `es.json`.
- **Pose** to the frontend through a Tauri `Channel` at up to 30 Hz (only while visible).
- Commands: `set_mute`, `set_position(auto|ear|hand|table|pocket|far)`, `compare(down|up)`,
  `show_pairing`.
- **Mute** is done on the PC, at the output to VB-CABLE, with a 10 ms fade (no click), so it
  works with any phone version. Real-time review applies.
- The app replaces `pcphonic-desktop run` for daily use, and `/dev-desktop` switches to it.
  `run` stays as a developer tool. Both share one single-instance lock (moved into the library)
  and the same port, so they never run at the same time. Opening the app twice focuses the
  existing window; starting `run` while the app is open fails with a clear message.
- The data dir, identity, pairing and firewall behaviour are the existing ones; no change.

## 7. The figure

- One SVG, continuous-line style (single stroke look, round caps, 2.5 px), colour `#C9D6E3` on
  the background; the phone is the orange accent; green sound waves when voice is detected.
- **Poses**: ear, hand, table, pocket, far. A pose change morphs over ~400 ms (ease-out). The
  body pose comes from the **voice profile state** (the same one the chain uses), so drawing and
  sound never disagree. "Pocket" is not a voice profile: the PC's auto logic exposes it as a
  display-only *situation* (proximity near + moving + muffled voice, the same condition the
  pocket fix uses to refuse Ear) alongside the profile it picked; the figure shows the pocket
  pose while the chain keeps its own profile.
- **Reference frame**: roll and pitch are taken against gravity (absolute; they never drift).
  Yaw has no fixed heading in the game rotation vector, so it is **relative**: re-zeroed when the
  window opens and at every pose change, and shown only as a mild width foreshortening clamped
  to ±45°. With the "no yaw" flag, yaw is 0.
- **Live phone**: the drawn phone's in-plane rotation (roll) follows the real one, and pitch
  shrinks the rectangle's height (a phone tilted flat becomes a thin bar). Live tilt applies in
  the **hand** and **ear** poses. In table, pocket and far the phone is drawn in the pose's fixed
  place, and only the motion shake applies. The forearm and hand follow the
  phone through a 2-bone inverse kinematics (upper arm, forearm) within comfortable limits.
  Motion energy adds a subtle shake to the phone (capped). Rendering at the display refresh with
  interpolation between samples so 30 Hz looks smooth.
- When the Pose stream is unavailable (older phone, window just opened): the figure shows the
  pose only, without live tilt. Nothing breaks.
- `prefers-reduced-motion`: no shake, instant pose changes.
- Artwork is in code (SVG paths in a Svelte component), drawn by us. No stock art.

## 8. Visual identity (v1, dark)

| Token | Value | Use |
|---|---|---|
| `--bg` | `#1B2532` | Window background (muted modern blue) |
| `--bg-raised` | `#223042` | Cards |
| `--bg-sunken` | `#16202B` | Title bar, meter tracks |
| `--line` | `#33455B` | Borders |
| `--text` | `#E6ECF2` | Primary text |
| `--text-2` | `#9FB0C3` | Secondary text |
| `--accent` | `#F28A3C` | Orange: the main action and the current choice |
| `--on-accent` | `#2A1405` | Text/icons on orange |
| `--ok` | `#34C98B` | Modern green: connected, clean voice, all good |
| `--warn` | `#F2C94C` | Warnings (clearly yellow, never confused with the orange accent) |
| `--bad` | `#EB5757` | Problems |
| `--figure` | `#C9D6E3` | The line drawing |

Contrast: all text pairs meet WCAG AA (4.5:1) on `--bg` and `--bg-raised`; checked in a test.
Font: Segoe UI Variable (Windows system font), weights 400/600.

## 9. Copy

All strings in `ui/src/i18n/es.json` (Spanish) and `en.json`; keys in English; `/review-copy`
before commit. No numbers outside Advanced. Position names as in §2.

## 10. Testing

- proto: PoseSample round-trip, truncated/oversized/garbage input never panics, minor gating,
  ModuleId value 5 fixed.
- Android: JVM tests for quaternion scaling, 30 Hz decimation, "no yaw" fallback, open/close.
- desktop lib: Pose slot (latest wins, no tearing), mute fade has no step > the signal's own,
  snapshot mapping.
- UI: Vitest for the IK solver, quaternion→2D projection, pose morph timing, i18n key coverage,
  contrast check; a Playwright-free smoke run of the built frontend with a fake bridge.
- End to end: e2e test with a fake phone sending PoseSamples over a real QUIC pair; the PC
  forwards the latest one.
- Device: the user moves the phone; the drawing follows; measure that Pose does not change voice
  delay (`/measure-latency`, chain on, window open vs hidden: p50 difference ≤ 1 ms).

## 11. Order and dependencies

The position-detection fixes (pocket, flat slide, steady hand) are in progress on
`test/phase3-device-run` and touch `Sensors.kt` and the PC profile logic. Tasks here that touch
those files (Pose on Android, the pocket pose state) start after that branch is merged to main;
the app shell, library split, UI and figure do not depend on it.

## 12. Left to the builder

Exact SVG paths of the poses; the Svelte component structure; the meter ballistics (must look
calm: ~300 ms release); the tray icon artwork (three coloured dots on the PCphonic mark).
