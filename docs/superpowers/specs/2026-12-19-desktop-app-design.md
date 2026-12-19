# Desktop app (first visual version) — design

Status: approved by the controller under the user's standing go-ahead (2026-12-18) to self-approve
phase designs. The user chose the colours, the line-art figure and the "live position as state"
idea in conversation on 2026-12-19, and asked to bring this work ahead of phase 4 (speaker mode).

> **Amendment (2026-12-19, after the device run).** The user's decisions D2, D3 and D5 supersede the parts of this
> spec about the line-art figure, the Pose module and the visible position title:
> - D2: the 3D drawing (scene, figure, phone) and the visible position title are removed. Position detection stays
>   internal, only to choose the voice profile. The Pose module (phone orientation at 30 Hz, phone shape) was removed
>   end to end to save battery and code; `crates/proto` is identical to main (`PROTO_MINOR` 1).
> - D3: the mic button rests on the raised blue background and fills green from the bottom with the voice level
>   (orange when muted), large and centred in a smaller 420x480 window.
> - D5: settings say "Opciones avanzadas", have no height setting and no Discord wording (PCphonic is a microphone for
>   all of Windows); the "pocket" manual position choice is gone (a saved one falls back to Auto).
>
> Measurements: `docs/measurements/2026-12-desktop-app.md`.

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
2. A window (settled in mockups v5-v8 with the user; the drawing fills it, text sits over it):
   - **Position title**, large, bottom left: "En la oreja", "En la mano", "En la mesa",
     "En el bolsillo", "Lejos de ti". Under it, a short line **only when something needs the
     user** ("Tu voz puede cortarse", "Buscando tu móvil…") with at most one action button
     ("Ver qué pasa"). When all is well there is no sentence: the drawing and the bars say it.
     If the user chose the position by hand, the title stays and a small "Volver a automático"
     link appears under it.
   - **Live figure** (§7). Its scene is the detected position; the phone moves like the real one.
   - **Top right, one row**: the active connection route as an icon (wifi or cable) with four
     signal bars, a hairline divider, and the settings icon. Clicking the route opens a folded
     list of the routes available now, the active one marked. No words next to the bars.
   - **Microphone button**, round, bottom right (§8): mutes what goes to Discord, on the PC,
     instantly.
   - **Ajustes** (a plain page, back arrow top left): "Dónde está el móvil" (Automático / Elegir
     yo, which reveals the five positions), "Quitar ruidos de fondo" (on/off), "Tu altura",
     "Tus móviles" (each with "Quitar") and "Conectar otro móvil" (shows the pairing QR in the
     window). Collapsed under "Opciones para expertos": "Mostrar números" (delay, loss, jitter,
     drift over the drawing) and "Comparar" (hold to hear the original voice; today's `c`).
3. A **tray icon**: green (connected), amber (searching / unstable), red (problem). Closing the
   window hides it to the tray; "Salir" in the tray menu quits.
4. A new **Pose module**: the phone streams its orientation and motion to the PC about 30 times a
   second, only while the PC window is visible.

## 3. Non-goals (later phases)

- Installer, signing, start with Windows (phase 5). Light theme (v2; dark only now).
- Settings seen in the mockups but not backed by the receiver yet: noise-removal strength levels
  (the chain has on/off only), voice volume, the anti-dropout margin, forcing a route, Bluetooth,
  the support report. They appear when their feature exists, not as dead controls.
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
- Datagram `module 5, kind 0` (PoseSample), little-endian, `POSE_SAMPLE_LEN = 22` bytes with
  the header:
  `seq u16, capture_time_us u64, quat_w i16, quat_x i16, quat_y i16, quat_z i16, motion u8,
  flags u8` (2-byte module/kind header + 20 bytes of fields). Quaternion components scaled by 16384
  (unit quaternion, game rotation vector frame). `motion`: 0–255 linear-acceleration energy over
  the last ~100 ms (0 = still). `flags` bit0 = proximity near; other bits reserved (0). Longer
  datagrams decode (extra bytes ignored) so a later minor can append fields.
- No personal data; nothing about location, networks or the user. Never logged per sample.
- **PhoneShape** (new TLV, phone → PC, reliable, once after `Hello`, minor ≥ 2): `model`
  (Android `MANUFACTURER + " " + MODEL`, UTF-8, at most 48 bytes) and the screen's physical
  size in tenths of a millimetre (`screen_w u16, screen_h u16`, from the display metrics; 0 when
  unknown). The PC looks the model up in a table of real body sizes; unknown models get the
  screen plus typical bezels (width + 4 mm, height + 12 mm, depth 8.5 mm). The model is never
  logged (`Debug` redacts it like names).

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

Settled with the user through mockups v1-v6 (visual companion). The SVG line drawing of the first
draft is replaced.

- **Technique**: a rigged 3D person (CC0 humanoid and animations, Quaternius Universal Animation
  Library) rendered as line art: flat fills plus an edge pass (outlines from depth, folds from
  normals) in the `--figure` colour. The phone is the orange accent. Three.js in the webview.
- **Framing**: three-quarter back view, seated at a desk in front of a computer, face without
  features. The drawing fills the window; text sits over it.
- **The person is shown only while a hand is on the phone** (hand, ear, pocket). On the table or
  far, the person is removed (otherwise it reads as watching the user):
  - **table**: the desk, the computer and the phone on it, no person;
  - **far**: the phone alone on a neutral side table, **no computer**. "Away from you" is
    inferred from posture (lying still) plus a weak voice; the app never claims a room.
- **Transitions are human motion, not fades**: sit, stand, reach, put down, pick up, pocket.
  The only cross-fade is the change to or from the far scene (no person there to move).
- **Phone fidelity (non-negotiable)**: the drawn phone has the real phone's size (model table on
  the PC; fallback from the phone's physical screen size) and the sensor's orientation applied
  as-is, with no smoothing or clamping. Samples arrive at about 30 Hz; the drawing predicts
  between them, and the phone also sends its motion energy so shakes the samples miss still
  show. The body adapts to the phone, never the other way round.
- **Collisions**: the phone never enters the body. Per-bone capsules are fitted to the mesh; the
  phone is pushed out along the contact normal and keeps its orientation (at the ear it rests on
  the head, neither inside it nor floating).
- **Joint limits and natural posture**: wrist flexion and extension about 70 degrees, radial and
  ulnar deviation about 25, forearm pronation and supination about 85 each way, elbow 0-150,
  shoulder within a comfort cone. The elbow swivel and the grip are chosen by a cost (joint
  strain, elbow low and outside the torso, continuity with the previous frame).
- **Body size**: an optional "Tu altura" in Ajustes (stored on this PC only) scales the person
  with standard proportions. Measuring ear or waist height from the phone is not reliable (no
  barometer, integration drift); a later refinement may average repeated desk-to-ear lifts.
- **Defects seen in the mockups that the app must not have** (acceptance checks):
  1. *Unnatural grip*: fingers straight across the phone. The hand wraps the long edges: palm on
     the back, fingers curled on one edge, thumb on the other; a grip library with per-finger
     curl to the phone's edges.
  2. *Pocket*: the phone floated by the hip. It sits inside a front trouser pocket, mostly
     hidden with its top edge showing, and moves with the thigh.
  3. *Limb jitter at pose changes*: animation cross-fades fight the per-frame IK, and the
     discrete grip and elbow search switches between solutions. The grip and elbow swivel are
     chosen once per reach and then followed continuously (damped springs); IK weight blends in
     joint space; no discrete switch mid-motion.
  4. *Elbow and shoulder dislocating between desk and ear or hand*: straight-line interpolation
     of the phone position drives the arm through impossible poses. Reaches follow authored key
     poses (desk, lift, ear or hand, and back) interpolated in joint space with shoulder limits;
     IK only does the final fit to the live phone.
- `prefers-reduced-motion`: instant changes, no shake.
- When the Pose stream is unavailable: the pose only, without live tilt.

## 8. Visual identity (v1, dark)

| Token | Value | Use |
|---|---|---|
| `--bg` | `#1B2532` | Window background (muted modern blue) |
| `--bg-raised` | `#223042` | Raised surfaces: the route list, menus |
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
Font (OFL, bundled): Onest, chosen by the user over three other sans faces; 600 for the position
title, 400-500 for the rest.

**Logo** (concept C, chosen by the user): an orange disc (the microphone button) with a phone-shaped
hole, and a green arc (the connection) **concentric with the disc**. Geometry on a 100 grid: disc
centre (47,50) r 31; hole 17 x 38 rx 5.5 centred on the disc; arc r 42 from -56 to +56 degrees,
stroke 7.5, round caps. A one-colour version (hole cut out) for the tray and light backgrounds.
The word mark is lowercase pcphonic in Onest 700, phonic in orange.

**Microphone button**: no ring around it. Green while Discord hears you, its fill brightening and
scaling slightly with the voice level; grey with a slashed microphone when muted. No cards, pills or icon rail: the drawing fills the window, settings are a plain page
with hairline rules, and a faint paper grain covers the surface.

**UI rules from the user, for the whole program**: never write what the visuals already show
(four bars need no "very good connection"); avoid the generic AI-app look. Connection: every
route (wifi, cable, Bluetooth) can be up at once; the active one shows as its icon and bars and
the rest fold out below; switching is automatic and must not click or drop audio (transport
work, a later phase).

## 9. Copy

All strings in `ui/src/i18n/es.json` (Spanish) and `en.json`; keys in English; `/review-copy`
before commit. No numbers outside Advanced. Position names as in §2.

## 10. Testing

- proto: PoseSample round-trip, truncated/oversized/garbage input never panics, minor gating,
  ModuleId value 5 fixed.
- Phone engine (host Rust tests): quaternion scaling, 30 Hz decimation, "no yaw" fallback,
  PoseWanted on/off, nothing sent while the mic is stopped.
- desktop lib: Pose slot (latest wins, no tearing), mute fade has no step > the signal's own,
  snapshot mapping.
- UI: Vitest for the sensor-to-scene orientation, prediction and shake, phone sizes, body
  capsules and collision, the arm solver (limits never exceeded, no jump between frames, the
  desk-to-ear reach stays within limits), the window state mapping (no redundant text), i18n key
  coverage and contrast; a smoke run of the built frontend with a fake bridge, checked by
  screenshots of every scene.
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
