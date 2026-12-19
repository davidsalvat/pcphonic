# Play a PC game on the phone: design

Date: 2026-12-19. **Status: approved by the user on 2026-12-19** (after their answers to D1–D9, §12.1). No
implementation plan yet.
Scope: design only. Implementation is wave 3, after the own-driver research
(`docs/superpowers/specs/2026-12-19-own-driver-research.md`, sibling session, not written yet when this was drafted)
and speaker mode (sibling session). No product code, no proto change, nothing captured or injected on any PC.

Rulings in this document are marked **Ruling:** (my calls, open to correction). Decisions only the user can make are
marked **Decision D1–D9** and collected in §12 (there is no decision "D7": that name belongs to the phase-3 wifi
clumping finding, cited as [D7]). Facts about platform APIs are cited in §19; where a source was thin or anecdotal it
says so, and the item becomes a spike (§11, stage G0) rather than an assumption.

**Revision 2 (2026-12-19, user request):** adds two more receivers of the same stream — **TVs** (§14) and **cars:
Android Auto and Android Automotive** (§15) — a catalogue of **latency tricks** (§16) and the **"do nothing" setup**
(§17). The user's words: lowest possible latency on both, every trick including unusual ones, and for the user it must
feel natural: ideally nothing to do, otherwise ultra-basic instructions.

**Revision 3 (2026-12-19, the user's answers to D6, D8, D9, §12.1):** start with the user's own TV; any screen to any
screen with the best path picked automatically and the phone as remote, not as video relay (§18); the passenger must
be able to play while driving (§18.5: on their own phone or tablet, never on the car's central screen).

---

## 1. Intent

The user wants to keep playing a game that runs on the PC (example: GTA V) from the phone, somewhere else in the house:
the PC sends the **image and sound of that one application**, and the phone sends back **controller, touch and (if
allowed) keyboard/mouse**, which the PC delivers as if a real controller or keyboard were plugged in. In the user's
words it is bidirectional, a proxy.

Two requirements turn this from "a streaming feature" into "remote control of the PC", and drive most of the design:

1. **Only one application is shown, never the whole desktop**, so nothing else on the PC (chats, email, notifications)
   leaks to the phone.
2. **Input permissions live on the PC**, per application and per phone. The phone may start a session, but only a phone
   marked **administrator** may ask to send keystrokes, clicks or controller input.

### Goals
- Pick one running application on the PC (by window or by process) and see it on the phone with its own sound only.
- Play with a gamepad paired to the phone, with an on-screen controller, or with touch; keyboard/mouse only if allowed.
- Every input permission is decided on the PC, per app and per phone, and can be revoked at once.
- Latency good enough for third-person action games over home wifi (§8): ~50 ms image, input that feels local.
- Same QR trust, same encrypted connection, same non-technical language as the rest of PCphonic.

### Non-goals
- Streaming the whole desktop or a monitor ("remote desktop"). **Ruling:** not offered even in Advanced: it is the exact
  leak the user wants to avoid, and Parsec/RDP already do it.
- Phone → PC video (camera as webcam) — separate module stage (DESIGN §13).
- Multiple phones playing the same game at once (local co-op over the network). Noted as a later idea (§11, G6).
- Evading anti-cheat in any form (§9.3).
- Running games in the cloud, accounts, a store.

### Anti-goals (failure even if it works)
- A frame, a sound or a window title from any application other than the chosen one reaches the phone.
- A keystroke or click lands in a window other than the chosen one (focus change, popup, UAC, a chat window).
- A phone that was not explicitly made administrator on the PC sends any input.
- A stolen phone, a second paired phone or a web page can start sending input without the PC owner having allowed it.
- Turning on game streaming makes the voice (Mic) worse: video must yield to gamepad, control and voice (DESIGN §13).
- Jargon on screen: no "bitrate", "códec", "latencia", "FPS" outside Advanced.

## 2. Prior art, and how this should differ

| Product | What it streams | Input | Trust | Notes |
|---|---|---|---|---|
| Moonlight + Sunshine | A whole display (Sunshine "apps" are launch commands; the stream follows the display) [S10] | Virtual gamepad (ViGEm on Windows), keyboard/mouse | PIN pairing | Best-in-class latency, open source, GPL-3; dedicated gamers configure it |
| Steam Link / Remote Play | The display while Steam runs the game | Steam Input | Steam account | Free, polished, account-bound |
| Parsec | A whole display | Virtual Xbox/DS4 via its own virtual USB driver [S12] | Account | Built for remote desktop and co-op |

None of them, by default, shows **one window only**; all of them want an account or a separate app on each side; none
of them is also the phone's microphone and speaker. **Recommendation:** do not try to beat Moonlight on raw latency.
Differentiate on what PCphonic already is:

- **Privacy by construction:** one window and one process's audio, never the desktop (§4).
- **Same app, same QR, no account:** the phone that is already the PC's microphone becomes its controller and screen.
- **Host-owned permissions:** the person at the PC decides, per game and per phone, who can do what (§6).
- **Non-technical:** no configuration screens before the first game; honest messages when a game will not cooperate.

**Decision D1** (§12) asks whether this is the product direction, or whether PCphonic should stop at "the phone as a
controller for a game you play on the PC monitor" (stage G1, which needs no video at all) and leave remote play to
Moonlight/Steam Link.

## 3. Approaches

### A. Own single-window pipeline inside PCphonic (recommended)
Window capture with Windows.Graphics.Capture (WGC) by window handle → GPU hardware encoder → our QUIC connection as
datagrams → Rust `AMediaCodec` decode into a `SurfaceView` on the phone. Game audio by WASAPI process loopback of the
game's process tree. Input through the gamepad module (virtual controller from the own-driver work) and a new input
module for keyboard/mouse/touch.
- **For:** the only option that captures one window and one process's audio; one connection, one trust model, one
  clock (A/V sync and input timestamps for free); fits DESIGN §13 (Video and Gamepad modules already reserved).
- **Against:** the most work: encoder integration, loss handling (FEC, intra refresh), bitrate adaptation, a video
  scheduler in the transport. Exclusive-fullscreen games may not be capturable by window capture (§4.3, spike G0).

### B. Reuse Moonlight/Sunshine (bundle Sunshine on the PC, Moonlight's core in the phone app)
- **For:** years of tuning for free (encoders, FEC, pacing); fastest path to "it works".
- **Against:** streams a display, not a window — breaks requirement 1. Its own pairing (PIN), its own ports and its own
  encryption — breaks "trust only via our QR" (principle 5) and doubles the security review. GPL-3 licensing against our
  `deny.toml` policy. A second installer-sized component the user can see. **Rejected.**

### C. A private virtual display per session (indirect display driver) and move the game onto it
The PC creates an invisible monitor sized to the phone, the game is moved there, and that whole (private) display is
captured with Desktop Duplication.
- **For:** works with exclusive fullscreen; the resolution matches the phone; nothing else is on that display by
  construction; keyboard focus is easier to reason about.
- **Against:** needs a signed driver (IddCx) — ties into the own-driver package; moves the game off the user's real
  monitor (surprising if someone is at the PC); other windows can still be dragged or popped onto it (a notification
  toast opens on the primary monitor, but an app dialog may open "on the same monitor as its parent").
- **Ruling:** C is not the base. It is kept as the **fallback for games that window capture cannot see** (stage G5),
  and its driver is listed as an input to the own-driver research.

**Recommendation: A**, with C as a later fallback. Both share everything after capture.

## 4. Choosing and capturing one application (PC)

### 4.1 Picking the application
- The PC app lists **visible top-level windows of running applications** that have a title and are not ours, grouped by
  application (icon + name from the executable's version info). No window titles are sent to the phone, only the
  application name the PC owner chose to share (titles can contain document names, chat names).
- The PC owner **shares** an application once ("Compartir con el móvil"). Only shared applications ever appear on the
  phone. Identity of a shared application: full executable path + its Authenticode signer (if signed) + a hash of the
  file (§6.4). A different file with the same name is a different application.
- **Ruling:** selection is per process, capture is per window. The PC follows the main window of the chosen process
  (and of its process tree, for launcher → game hand-offs) and asks the PC owner before switching to a window of a
  **new** process that was not part of the shared tree. A game launcher (Rockstar Launcher → `GTA5.exe`) is handled by
  sharing the tree started by the launcher; if that is unreliable, the PC owner shares the game executable itself.

### 4.2 Capture
- `GraphicsCaptureItem` created **from the window handle** (`IGraphicsCaptureItemInterop::CreateForWindow`), frames as
  D3D11 textures that go straight to the encoder without leaving the GPU.
- WGC draws a **yellow border** around a captured window by default; `IsBorderRequired = false` removes it but needs the
  app to have been granted borderless capture (Windows 10 2104 / build 20348+) [S1]. **Ruling:** keep the border by
  default — it is an honest "this window is being shown on your phone" indicator on the PC — and offer "Ocultar el
  borde amarillo" in Advanced, which triggers Windows' own consent.
- Cursor: hidden in the capture; the phone draws its own pointer only when mouse input is allowed.
- **Overlays drawn into the game's own image are captured.** Steam, Discord, NVIDIA and Xbox Game Bar overlays render
  inside the game's frames, so a Discord message popping up in the Discord in-game overlay would reach the phone.
  Honest limit, told once when sharing a game: "Si usas avisos dentro del juego (por ejemplo de Discord), también se
  verán en el móvil."
- Minimized window: WGC delivers no new frames (WebRTC and OBS both special-case it [S2][S3]; to confirm in G0). The phone
  shows "El juego está minimizado en el PC" over the last frame; no other window is ever substituted.
- Occluded window (another window on top): WGC captures the window's own content, not the screen, so the covering window
  does not leak. To confirm in G0 with a real game.

### 4.3 Exclusive fullscreen and other capture failures
Reports from OBS users show window capture of some fullscreen games giving black or frozen frames, with no official
statement of the rule [S4]. Windows 10/11 "fullscreen optimizations" turn most DirectX 11/12 fullscreen games into
borderless flip-model windows, which WGC can capture (our understanding, no official source found; confirmed in G0); true exclusive mode (and some Vulkan/OpenGL titles) may not.
**Ruling:** detect, do not guess: if the first 2 s of a session give no frames or uniform black frames while the
process is rendering, the phone says "Este juego no se deja mostrar a pantalla completa. Ponlo en «ventana sin bordes»
en sus ajustes." and the PC shows the same with a picture. Approach C fixes this later (G5). Never fall back to
capturing the monitor.

### 4.4 Game audio
- WASAPI **process loopback** (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, include mode, target = the game's process,
  its **process tree** included), activated with `ActivateAudioInterfaceAsync`; Windows 10 build 20348+ [S5][S6]. Only
  that process tree's sound is captured: Discord, the browser and notification sounds are not.
- **Ruling:** while streaming, the game is **not muted on the PC** by default (someone may be watching at the PC);
  "Silenciar el juego en el PC mientras juegas en el móvil" is one switch, done by muting the app's session volume (and
  restoring it on stop/crash, also after a PC crash on next start).
- Transport: reuse the **Speaker** module (`ModuleId::Speaker = 2`, PC → phone) with a "source = application"
  parameter, instead of a new module. The speaker-mode session owns the Speaker format; this spec only adds the
  requirement (§7.3, flagged). 48 kHz stereo; Opus at 5–10 ms frames over wifi, PCM over cable, as Speaker decides.
- Sync: audio and video carry capture timestamps on the shared clock; the phone plays audio against video presentation
  times (lip sync within ±20 ms), and prefers dropping late video to delaying audio.

## 5. Video pipeline

| Step | Choice | Ruling / reason |
|---|---|---|
| Encoder | Hardware encoder through **Media Foundation** hardware MFTs (NVENC, AMF, Quick Sync behind one API), `CODECAPI_AVLowLatencyMode`, no B-frames, CBR/low-delay VBR, 1 slice or a few | One code path for all vendors and no vendor SDK licences. **Gate (G0):** if MF encode at 1080p60 exceeds 6 ms p95 or lacks intra refresh on NVIDIA, add a direct NVENC path for NVIDIA only |
| Codec | **H.264 by default**; HEVC when both sides support it (negotiated); AV1 only where the phone has a hardware AV1 decoder | H.264 decoders are on every phone and the most predictable at low latency; HEVC saves ~30–40 % bitrate |
| Resolution / rate | Fit the window into the phone's screen (never above the window's own size), 60 fps cap, 30 fps on "save battery" | Phones rarely benefit from more; battery (principle 6) |
| Bitrate | Start ~10 Mbps (1080p60 H.264), adapt 3–25 Mbps | Adaptation driven by phone reports (§7.1) |
| Loss | No retransmission. **FEC** (Reed–Solomon over each frame's fragments, ~10–20 % parity, adaptive), **intra refresh** instead of periodic keyframes, keyframe on request | A lost fragment costs one frame, not a freeze; a keyframe burst would clump on wifi (D7) |
| Phone decode | Rust + NDK `AMediaCodec` into the `ANativeWindow` of a `SurfaceView` (DESIGN §13); `KEY_LOW_LATENCY` = 1 where the decoder reports `FEATURE_LowLatency` (Android 11+, vendor-dependent [S7]); on Android 10 (minSdk 29) the vendor low-latency keys are tried and the result is measured | Zero copies, Compose out of the video path |
| Present | Render each frame as soon as decoded (`releaseOutputBuffer` with render = true, no timestamp scheduling); drop frames older than the newest when more than one is ready | Lowest delay; smoothness is secondary for games |

## 6. Permissions and the administrator phone

### 6.1 Model (all stored on the PC)

```
Phone (paired by QR, identified by its pinned key)
  role: normal | administrator              ← set only on the PC
Shared application (identity §6.4)
  per phone:
    ver y oír                yes | ask | no      (default: ask)
    mando (gamepad)          no | ask | yes      (default: no; admin phones only)
    toques como clics        no | ask | yes      (default: no; admin phones only)
    teclado y ratón          no | ask | yes      (default: no; admin phones only)
```

- **Viewing and hearing** a shared application may be requested by any paired phone. "Ask" shows a prompt on the PC.
- **Any input** (gamepad, touch-as-click, keyboard/mouse) can only be requested by an **administrator** phone. For a
  normal phone the phone app does not even show the controls; the PC also refuses at the protocol level (the phone's
  UI is never the enforcement point).
- The role is granted **only on the PC**, never from the phone ("Hacer administrador a este móvil"). No phone is
  administrator by default, not even the first paired one (**Decision D3**).
- "Yes" grants are per (phone, application) and survive restarts; "ask" prompts each session; every grant is listed on
  the PC with a one-click "Quitar".
- **Ruling:** the on-screen controller on the phone counts as gamepad input (same permission as a paired gamepad).
- **Ruling:** one session with input at a time per PC. A second phone can watch (if allowed) but never sends input
  while another phone holds it.

### 6.2 Who starts a session
The phone starts it ("Jugar en el móvil" → list of shared apps). Whether that needs a person at the PC is
**Decision D2**: my proposal is "ask" by default (a prompt on the PC that times out after 30 s = no), with the PC owner
able to switch a (phone, application) pair to "sin preguntar" for both viewing and input. Unattended use is therefore
possible, but only after an explicit choice on the PC.

### 6.3 What the PC owner always sees
- While streaming: a small always-on-top banner on the PC, not inside the captured window: "**Pixel de Ana** está jugando
  a **GTA V** · Detener". Plus a tray icon state. The yellow border (§4.2) by default.
- While input is active, the banner says so: "… y puede usar el mando y el teclado".
- **Local override:** a key combination on the PC (default `Ctrl` + `Alt` + `Fin`, shown in the banner) stops input at
  once and releases every key and button; the session continues view-only until the PC owner resumes it. Local mouse or
  keyboard use is not treated as an override by default (someone at the PC might be watching), configurable.

### 6.4 Threat model (input is remote control; `/review-security` applies)

| Threat | What could happen | Mitigation |
|---|---|---|
| **Stolen or lost phone** | Thief opens PCphonic and controls the game, or keystrokes reach the PC | Input needs the PC's grant; "Olvidar este móvil" on the PC revokes at once (existing pairing revocation). **Ruling:** starting a session with input asks for the phone's own screen lock (Android `BiometricPrompt` with device credential), once per session. Away from home, input is off by default (**Decision D4**) |
| **Second paired phone** (family member) | Uses the same pairing to send input | Role is per phone and set on the PC; normal phones cannot request input; the PC refuses input from non-admin phones at the protocol level; one input session at a time |
| **A phone tries to make itself admin** | Crafted control message | There is no message that grants a role; roles only change through the PC UI |
| **Malicious web page / app on the phone** | A link or intent starts a session or sends input | The phone app exports no intent or deep link that starts sessions (App Links only open the pairing screen); sessions start only from the app's own UI in the foreground. On the PC, no localhost HTTP/WebSocket endpoint that a browser could reach; the Tauri UI talks to the service through an authenticated local channel (named pipe with an ACL), not an open port |
| **Malicious web page on the PC** | A page draws a window over the game and receives the keystrokes | Keyboard/mouse are injected **only while the shared window is the foreground window and belongs to the shared process** (checked before every event); otherwise dropped and all held keys released (§6.5) |
| **Focus change mid-game** (alt-tab, chat pops up, UAC prompt, game crashes and a desktop window is underneath) | Keystrokes type into a chat or the desktop | Same foreground check per event; key-ups for every held key on focus loss; mouse coordinates are clamped to the window's client area; UAC runs on the secure desktop, out of reach of `SendInput` (to confirm in G0); the phone shows "El juego no está delante en el PC" |
| **Dangerous key combinations** | Win, Win+R, Alt+F4, Ctrl+Esc, Alt+Tab, Ctrl+Shift+Esc | Blocked by default; Alt+Enter and Esc allowed. **Ruling:** blocked list is fixed, not user-editable in the first release |
| **Elevated game** | `SendInput` into a window of a higher integrity level is blocked by UIPI and fails silently [S8] | We do not run elevated and do not request `uiAccess`. If the game runs as administrator the phone says "Este juego se está ejecutando como administrador y no acepta teclado desde el móvil. El mando sí funciona." (the virtual gamepad is a device, not a window message, so UIPI does not apply — to confirm in G0) |
| **Gamepad reaching other apps** | The virtual controller is global: Steam Big Picture or Xbox Game Bar react to it (Guide button) | The Guide/Home button is not forwarded by default; the virtual controller is plugged in only while a session with gamepad permission is active, and unplugged at the end |
| **Replay / injection on the network** | Captured packets replayed | All traffic is inside the QUIC/TLS 1.3 connection with pinned keys (phase 2); nothing to add |
| **Logs and reports** | Keystrokes in logs | Never log input contents, window titles or application paths; diagnostics count events only |
| **A game update replaces the executable** | Hash changes | Grants keyed by (path, signer); a changed hash with the same signer keeps the grant; a changed signer or unsigned changed hash asks again on the PC |

### 6.5 Input delivery on the PC
- **Gamepad** (paired to the phone, or the on-screen one): virtual Xbox-compatible controller from the PCphonic driver
  package. **Source of truth for the driver: `docs/superpowers/specs/2026-12-19-own-driver-research.md`** (sibling
  research). ViGEmBus is not an option for a product: retired and archived in November 2023 [S9]. Rumble comes back to
  the phone and vibrates the paired gamepad (`InputDevice.getVibratorManager()`, API 31+) or the phone.
- **Keyboard and mouse:** `SendInput` with scan codes (games read scan codes / Raw Input), relative mouse for games
  that capture the pointer, absolute (window-mapped) mouse otherwise. Injected events carry the "injected" flag
  (`LLKHF_INJECTED`); **Ruling:** we do not hide it (§9.3).
- **Touch as click** (admin + permission): tap = left click at the mapped point, long press = right click, two-finger
  drag = scroll. Coordinates sent normalized to the window (0..1), clamped on the PC.
- Every input event carries its phone timestamp on the shared clock; the PC drops events older than 200 ms (a stall
  must not replay a burst of old presses), and state-based messages make that safe (§7.2).

### 6.6 Strong proof on the phone (D3, D4)

Goal: only the phone's owner can start a session that controls the PC, at home or away, even if the phone is lost
while unlocked, and the PC can verify it cryptographically, not by trusting the app's screens.

- **Administrator key.** When a phone is made administrator (on the PC, confirmed with **Windows Hello**), the phone
  creates a second key in the **Android Keystore**, in **StrongBox** where the phone has it, that can only be used
  after **strong biometrics or the device PIN/pattern** (`setUserAuthenticationRequired`, BIOMETRIC_STRONG |
  DEVICE_CREDENTIAL) and is **invalidated if a new fingerprint or face is enrolled**
  (`setInvalidatedByBiometricEnrollment(true)`), so a thief who adds their own fingerprint kills the key. The PC
  stores its public key next to the phone's pairing key. Optional: Android key attestation lets the PC check that the
  key really lives in secure hardware (verified offline against Google's published roots). `/review-security`.
- **Why not "real" passkeys:** passkeys (FIDO2, Credential Manager) are made for websites with a domain, and synced
  passkeys travel through the Google Password Manager cloud, so a taken-over Google account could restore them on
  another phone. A device-bound, biometric-locked Keystore key gives the same protection (hardware key, biometric
  unlock, phishing-proof challenge signing) without a domain, without the cloud (principle 5) and without an account.
  Ruling: device-bound key, no synced passkeys.
- **Per session:** the PC sends a fresh random challenge; the phone shows the system biometric prompt ("Confirma que
  eres tú para usar el mando en el PC"), signs the challenge with the administrator key, and the PC checks it before
  granting any input. Without it the phone can still view (per D2), never control.
- **Timings (Ruling):** at home, one proof per session. Away from home, one proof per session and again after 10 min
  of no input, and every 60 min. Biometric failures fall back to the device PIN, never to a PCphonic password.
- **Lost or stolen phone:** "Olvidar este móvil" on the PC or on any other administrator phone revokes both its keys
  at once (propagated to every device of the home, §18.2). The PC also notifies on every away-from-home session with
  input ("Pixel de Ana está usando el mando desde fuera de casa · Detener"). Five failed proofs in a row lock that
  phone's input until it is confirmed again on the PC.
- **Administrator actions also need the proof:** adding a TV, changing permissions from the phone, or starting with
  no one at the PC (D2).
- Copy (Spanish, to `/review-copy`): "Confirma que eres tú" · "Por seguridad, vuelve a confirmar que eres tú" ·
  "Este móvil ya no puede usar el mando en el PC. Confírmalo de nuevo en el PC."

## 7. Protocol additions (flagged for `/review-protocol`; proto is not changed here)

All are new kinds or messages inside the existing phase-2 framing (`module u8, kind u8, body`, ALPN + `Hello` minor
gate new kinds). Numbers below are proposals; `/review-protocol` assigns them.

### 7.1 Video (`ModuleId::Video = 3`, PC → phone datagrams; control on the reliable stream)
- `VideoFragment`: `stream_id u8, frame_id u32, frag_index u16, frag_count u16, fec_count u16, capture_time_us u64,
  flags u8 (keyframe, end_of_frame), payload` — fragments sized to fit one QUIC datagram on every path (1 140 bytes payload, 1 162 with the header: see `2026-12-19-transport-video-readiness-design.md` §1).
- `VideoReport` (phone → PC datagram, every 50–100 ms): highest frame decoded, fragments lost/recovered, decode time,
  arrival jitter — drives bitrate and FEC adaptation.
- Control messages: `VideoOffer` (codecs and decoder limits the phone supports: max resolution, fps, low-latency
  flag), `VideoConfig` (chosen codec, size, rate; codec config data), `KeyframeRequest` (reliable, rate-limited).
- **Transport impact (flag for `/review-security` and transport owner):** today `DATAGRAM_SEND_BUFFER` is 4 400 bytes
  (~4 Mic frames) and the congestion controller has a floor tuned for voice (`crates/transport/src/config.rs`). Video at
  10–25 Mbps needs an **application-level scheduler** that drains gamepad → control → mic → speaker → video in priority
  order (DESIGN §13) and paces video, plus bitrate adaptation from `VideoReport`. Without it a video burst would queue
  in front of voice. This is a transport change and must be designed and measured on its own.

### 7.2 Input
- **Gamepad** stays in `ModuleId::Gamepad = 4` as DESIGN §13 describes (full state on every change, sent twice). Adds
  `controller_index u8` (later co-op), and `GamepadRumble` PC → phone.
- **Keyboard, mouse and touch: new `ModuleId::Input = 5`** (new value, never reused), real-time datagrams, priority
  just after Gamepad. **Ruling:** state-based, like the gamepad, so a lost or duplicated datagram is harmless:
  - `KeyState`: `seq u32, time_us u64, pressed: list of up to 16 scan codes` (the full set of held keys; empty = all up),
    sent on each change and repeated every 100 ms while any key is held. The PC diffs against the previous state.
  - `MouseState`: `seq u32, time_us u64, buttons u8, rel_x_total i32, rel_y_total i32, wheel_total i32, abs_x u16,
    abs_y u16` — running totals, not deltas, so a lost datagram loses no motion.
  - `Touch` is translated on the phone into `MouseState` (no separate format).
  - On silence > 300 ms from the phone, the PC releases everything (dead-man switch).
- New `ModuleId` values need `/review-protocol` and `/new-module`.

### 7.3 Game audio
Speaker (`ModuleId::Speaker = 2`) frames from the speaker-mode design, plus one `ModuleOpen` parameter: source =
default device | application session id. Owned by the speaker-mode spec; listed here as a dependency.

### 7.4 Session and permissions (Control, reliable stream)
- `AppList` (PC → phone): shared applications this phone may view: `app_id u32, display name, icon (small PNG)`.
  No paths, no window titles.
- `PlayRequest { app_id, want_input: bitset(gamepad, touch, keyboard_mouse) }` (phone → PC).
- `PlayResult { app_id, granted: bitset, reason }` — reasons: `asked_and_denied`, `timeout`, `not_admin`, `busy`,
  `not_running`, `cannot_capture`, `away_input_off`.
- `InputGrant { granted: bitset }` (PC → phone, any time): the PC can narrow or widen input mid-session (local override,
  owner revokes). The phone must stop sending what is no longer granted; the PC drops it regardless.
- `PlayState { app_id, state: running | minimized | not_in_front | ended }`.
- Enforcement is always on the PC; every message from the phone is checked against the PC's current grant table.

## 8. Latency budget (home wifi, 1080p60, H.264)

| Stage | Target p50 | Target p95 | Note |
|---|---|---|---|
| Game renders → WGC delivers frame | 4 ms | 10 ms | WGC on compositor; measured in G0 |
| Hardware encode | 4 ms | 6 ms | low-latency mode, gate in §5 |
| Packetize + FEC + pacing | 1 ms | 3 ms | |
| Wifi PC → phone | 5 ms | 15 ms | **only after D7 is fixed**; today the link flips to ~55 ms [D7] |
| FEC wait + reassembly | 1 ms | 5 ms | |
| Phone decode | 6 ms | 12 ms | vendor-dependent; low-latency decoder |
| Display | 8 ms | 16 ms | half/one refresh at 60 Hz; less at 120 Hz |
| **Image, glass to glass** | **~30 ms** | **≤ 65 ms** | DESIGN §13 said 20–40 ms over wifi |
| Input: phone → PC → injected | 6 ms | 15 ms | plus the gamepad's own Bluetooth link to the phone, 4–8 ms |
| **Press → visible result** | **~45 ms + one game frame** | **≤ 90 ms** | what the player feels |

**Per receiver** (image, glass to glass, home network, p50 target / realistic p95; "TV lag" is the panel's own
processing, which PCphonic only controls through game mode, §16):

| Receiver | Network + decode + display | TV / head-unit lag | Image total | Source of the extra |
|---|---|---|---|---|
| Phone (above) | as above | — | ~30 / 65 ms | — |
| Android TV / Google TV / Fire TV app, TV in game mode (ALLM) | ~25 / 55 ms (TV SoC decoders are slower than phones) | +10–20 ms | **~40 / 75 ms** | panel |
| Same, TV not in game mode | same | +40–120 ms | ~80 / 170 ms | motion smoothing, noise reduction |
| Dongle on Ethernet (Google TV Streamer, Shield) | −3–10 ms network | as above | ~35 / 65 ms | — |
| Samsung/LG web receiver (§14.2) | unknown: +1–3 frames if the platform decoder buffers | as above | ~60–120 ms, to measure | platform media pipeline |
| Miracast / Windows "Proyectar" (§14.4) | not ours | — | ~70–120 ms reported [S24] | whole-desktop encode, receiver buffer |
| Android Auto, parked (§15.2) | phone path, then Android Auto re-encodes for the car | +60–150 ms (estimate, DESIGN §13) | **~100–180 ms** | second encode/decode, 30 fps when idle [S25] |
| Android Automotive car (§15.3), parked, on home wifi | like a TV app | car screen ~0–10 ms | ~40 / 80 ms | car SoC |

Input never goes through the TV or the car: it stays phone → PC (or car touch → phone → PC for Android Auto), so the
input row above is unchanged for every receiver.

Cable (USB tethering) roughly halves the network rows. Away from home (relay/4G): +30–80 ms (DESIGN §13); playable for
slow games only, and heavy on mobile data — warned in plain words.

**Hard dependency: wifi clumping (D7, `docs/measurements/2026-12-phase3.md`).** The phone's network delay flips between
~4 ms and ~55 ms every few seconds, with bursts. For voice that costs a deeper jitter buffer; for a game it means
visible stutter and +50 ms spikes. Stage G2 does not start until D7 is understood (screen-on with app in front holds
`WIFI_MODE_FULL_LOW_LATENCY`, which is exactly the game-streaming situation, so the game case may already be the good
one — G0 measures it). Measurement: `/measure-latency` extended with a video row (a timestamp drawn into a test window,
read back from the phone's decoded frame).

Voice must not get worse while a game streams (principle 4): G2's exit criterion includes Mic p50/p99 unchanged within
1 ms with video at full bitrate.

## 9. Honesty toward the user

### 9.1 Anti-cheat
- Many games accept a virtual controller; some with kernel anti-cheat do not, or may treat injected input as
  suspicious. Community reports say virtual HID input is not recognized under Valorant's Vanguard [S11]; there is no
  official statement from EAC or BattlEye about virtual controllers that we found.
- **GTA V:** Rockstar added BattlEye to GTA V on PC in September 2024; GTA Online's anti-cheat check is why Steam Deck
  lost GTA Online [S13]. Story mode can run with BattlEye disabled [S13]. We cannot promise GTA Online accepts our
  controller; we will test story and Online in G1 and report what we see, nothing more.
- Copy shown once per game that has a known anti-cheat (detected by its service/driver files, no network lookup):
  "Algunos juegos en línea tienen protección contra trampas y pueden no aceptar el mando del móvil. No le pasa nada a
  tu PC, pero no podemos prometer que el juego lo acepte."

### 9.2 What we never claim
Not "no risk of a ban": we cannot know. Not "zero lag".

### 9.3 Ruling: no evasion
PCphonic never hides that input is virtual (no flag stripping, no driver that spoofs a real vendor's hardware ID for
the purpose of passing anti-cheat). The own driver presents itself honestly (its own name, a standard Xbox-compatible
report descriptor so games understand it). If a game refuses it, we say so.

## 10. User flows (Spanish copy, no jargon; all strings to `/review-copy`)

### 10.1 PC: sharing a game (first time)
```
PCphonic › Juegos
  [ + Compartir un juego ]
     → Elige qué mostrar en el móvil
        (●) GTA V                       ← icono + nombre, una fila por aplicación
        ( ) Steam
        Solo se verá esta ventana. El resto del PC no se ve.
        [ Compartir ]
```
After sharing, the game's card shows, per paired phone: "Ver y oír: Preguntar ▾", and for administrator phones only:
"Mando: No ▾ · Toques: No ▾ · Teclado y ratón: No ▾".

### 10.2 PC: making a phone administrator
```
PCphonic › Móviles › Pixel de Ana
  Administrador   [ off ]
  Un móvil administrador puede pedir permiso para usar el mando, el teclado y el ratón en los juegos que compartas.
```
Turning it on asks once: "¿Seguro? Desde este móvil se podrá manejar el juego como si estuvieras delante. [Sí] [No]".

### 10.3 Phone: starting a game
```
PCphonic
  Jugar en el móvil
    GTA V                       [ Jugar ]
```
- Normal phone: "Jugar" requests view + sound only. Admin phone: "Jugar" requests view + sound + the input the PC
  allows; if the paired gamepad is connected, it is used; otherwise the on-screen controller appears.
- While the PC is asked: "Esperando a que aceptes en el PC…" (30 s), then either the game or
  "No se ha aceptado en el PC." / "Este juego no está abierto en el PC." / "Otro móvil está jugando ahora."

### 10.4 PC: the request prompt
```
┌───────────────────────────────────────────────┐
│ Pixel de Ana quiere jugar a GTA V              │
│ Verá y oirá solo este juego.                   │
│ ☐ Dejar que use el mando                       │   ← only for admin phones, pre-ticked if "Sí"
│ ☐ Dejar que use el teclado y el ratón          │
│ ☐ No volver a preguntar para este móvil        │
│              [ No ]   [ Aceptar ]              │
└───────────────────────────────────────────────┘
```

### 10.5 During the game
- Phone: full screen, landscape, no status bar; a small tab at the edge opens: "Salir", "Mando en pantalla",
  "Sonido en el PC: sí/no". Messages over the image: "El juego está minimizado en el PC", "El juego no está delante en
  el PC", "La conexión va lenta: bajando la calidad" (no numbers; numbers only in Advanced).
- PC: banner of §6.3, `Ctrl+Alt+Fin` to take input back.

### 10.6 Permissions on the phone (principle 2)
None new for viewing. A Bluetooth gamepad needs no permission to read (`InputDevice`). The screen lock check (§6.4)
uses the existing lock, no permission. Notifications permission only if the session runs with the screen off (it
does not: game streaming is foreground only). `/review-permissions` checks it.

### 10.7 Phone input capture (Kotlin shell → Rust engine)
- Gamepad: the activity receives `KeyEvent` (`KEYCODE_BUTTON_*`, D-pad) and `MotionEvent` with
  `InputDevice.SOURCE_JOYSTICK` axes (`AXIS_X/Y/Z/RZ`, `AXIS_LTRIGGER/RTRIGGER` or `AXIS_BRAKE/GAS`, `AXIS_HAT_X/Y`);
  Kotlin folds them into one state struct and passes it to Rust on change. **Flag for `/review-realtime`:** this is an
  exception to "only commands and low-rate state cross Kotlin ↔ Rust" — up to ~250 small calls/s. Proposal: a
  preallocated direct `ByteBuffer` shared with Rust plus one non-allocating JNI call per change, measured.
- Keyboard: a hardware keyboard on the phone (USB/Bluetooth) maps to scan codes; the soft keyboard is not offered for
  games (it covers the image). Mouse: `View.requestPointerCapture()` for relative motion.
- On-screen controller: Compose overlay above the `SurfaceView`, layout fixed in the first release.

## 11. Staged roadmap

| Stage | What | Needs | Exit criterion |
|---|---|---|---|
| **G0 spikes** (throwaway, user present, on the dev PC with the user's go-ahead) | WGC window capture of a real game (borderless, fullscreen, minimized, occluded, elevated); MF encode timing per vendor; phone low-latency decode timing; process loopback of a game tree; D7 with screen on + app in front | nothing | answers for every "to confirm in G0" here |
| **G1 Phone as controller** (no video) | Paired gamepad and on-screen controller → virtual controller; admin role; permissions; local override | own driver (sibling) | GTA V story mode playable on the PC monitor with the phone's gamepad; Online tested and reported honestly |
| **G2 View and hear one app** | Video module, game audio via Speaker, transport scheduler, `/measure-latency` video row | G0, D7, speaker mode | §8 targets p50/p95; Mic unchanged ±1 ms |
| **G3 Play on the phone** | G1 + G2 together; touch as clicks; on-screen controller over the image | G1, G2 | 30 min session without stuck input or focus leaks (scripted focus-change tests) |
| **G4 Keyboard and mouse** | `Input` module, foreground guard, blocked combos | G3 | security review passes; red-team list of §6.4 replayed |
| **G5 Hard games** | Approach C virtual display for exclusive fullscreen | own driver | named games that failed in G0 work |
| **TV1 TV as the screen** (parallel to G3) | **The user's LG webOS 4.0 TV first** (D6, §14.7): spike of the webOS receiver, then the app; TV pairing by QR (§14.5); phone becomes the controller. Then the Android TV / Google TV / Fire TV app (§14.1) for everyone else | G2 | delay measured on the user's TV and stated honestly; no step beyond install + one scan |
| **ANY1 Best path, automatically** (with TV1) | Devices of the home trust each other after one introduction; each flow (video, sound, controller) picks and re-picks its path: same network, Wi‑Fi Direct, PC hotspot, through the phone (§18) | TV1 | PC → TV goes direct when possible; a path switch shows no visible gap; the phone carries no video when a direct path exists |
| **ANY2 Any screen to any screen** | Phone → TV, TV → phone, TV → PC, PC → TV, phone → PC (§18.4) | ANY1 | each direction works with one tap and its system consent |
| **CAR1 Parked play on Android Auto** (after G3; chosen by the user, D9) | The phone app declared in the Games parked category; stops and goes silent when the car moves | G3; phone on Android 15+ | Play review passes; image and touch work parked; blocked on moving, audio stops |
| **TV2 Web TVs** (after G5, only if D6 says so) | Samsung (Tizen WASM player) and/or LG (webOS) packaged apps | TV1, G0-style spike per platform | measured ≤ 120 ms on one model per brand |
| **CAR2 Android Automotive** (with G6) | Same TV app as a Games/Video parked app on cars with Google built in | TV1, away-from-home relay if not on home wifi | parked play on one AAOS car or the emulator |
| **G6 Later ideas** | Away from home (with D4), several controllers (local co-op), per-game controller layouts | relay work | — |

G1 is useful alone (and is what DESIGN §13 phase 7 already planned); if D1 says "controller only", the roadmap stops
there.

## 12. Decisions for the user

1. **D1 — Product direction.** Build remote play of one window (approach A, stages G2–G4), or stop at "phone as
   controller" (G1) and leave remote play to Moonlight/Steam Link? My recommendation: A, because single-window privacy
   + same QR + host-owned permissions is something none of them offer, but only after G1 ships.
2. **D2 — Unattended start.** May a phone start a game with nobody at the PC? Proposal: "ask" by default, with
   "sin preguntar" per (phone, game) chosen on the PC.
3. **D3 — Administrator rules.** Is there a limit (one administrator per PC, or several)? Proposal: several allowed, none
   by default, set only on the PC, and the phone's screen lock is asked when starting a session with input.
4. **D4 — Away from home.** Allow input (and video, with its mobile data) over the relay when away? Proposal: view-only
   away from home at first; input away from home only if the PC owner turns it on per phone.
5. **D5 — Keyboard and mouse at all.** Ship keyboard/mouse (G4), or gamepad + touch only? It is the riskiest piece
   (focus leaks, UIPI, anti-cheat flags injected input). Proposal: ship it last, admin-only, off by default.
6. **D6 — Which TVs.** Android TV / Google TV / Fire TV only (one app, same engine, covers most smart TVs sold with
   those systems and every cheap dongle), or also packaged apps for Samsung (Tizen) and LG (webOS), which are separate
   code bases, separate store reviews and an unproven latency? Proposal: Android-based TVs only; for other TVs, say
   "conecta un Chromecast con Google TV o un Fire TV Stick" and revisit after measuring one Samsung and one LG (TV2).
7. **D8 — Adding a TV.** Is scanning the TV's code with an **administrator** phone enough, or must someone also accept
   on the PC? Proposal: admin phone scan + a notification on the PC ("Se ha añadido la tele del salón · Quitar"), no
   blocking prompt; a normal phone cannot add a TV.
8. **D9 — Cars.** (a) Build parked play on Android Auto (needs a phone with Android 15 or newer, the Play review of a
   game-streaming app in the car Games category is uncertain, and the image is ~100–180 ms behind)? (b) Offer the PC's
   sound as a car media app while driving (allowed, but of limited use)? Proposal: (a) yes, after G3, as an extra;
   (b) only if speaker mode wants it; never video while moving (not allowed, and we would not want it).

### 12.1 The user's answers (2026-12-19)

- **D1 — answered: B, the complete product.** Remote play of one window (approach A, G2–G4) and everything around it.
  In the user's words: everything very dynamic and "pluggable" in a natural way, so that whatever you want to do
  from one device to another, you can. This makes §18 (any source to any sink, best path chosen automatically) a core
  principle of the feature, not an extra: screens, game sound, microphone and controllers are all flows that can be
  routed between any devices of the home where the platform allows it. The order stays G1 (controller) first.
- **D2 — answered:** an **administrator phone starts a session without anyone at the PC**. Any other phone sends a
  request, and the PC shows it with three answers: **"Sí, esta vez" / "Sí, siempre" / "No"** ("siempre" is stored per
  phone and game, and listed on the PC with "Quitar"). No answer in 30 s = no. This replaces the proposal in §6.2.
- **D3 — answered (left to my judgement):** several administrators per PC, none by default, made administrator only on
  the PC (confirmed there with Windows Hello), and **strong proof on the phone** for every session with input, designed
  in §6.6: a hardware-held, biometric-locked key per phone, which works like a passkey bound to the device.
- **D4 — answered: everything is allowed away from home** (viewing and input), with special care for a lost or stolen
  phone: §6.6 applies with stricter timings away from home, and losing the phone is handled in §6.6.
- **D5 — answered: B.** Keyboard and mouse ship last (G4), administrators only, off by default, enabled per game on
  the PC.
- **D6 — answered:** start with **one TV, the user's own**, so it can be tested at home; the goal is every TV later.
  The user's TV is an **LG 55SK8100PLA (webOS 4.0)**: TV1 starts there (§14.7); the Android TV app follows.
- **D8 — answered:** an **administrator phone is enough** to add a TV. The user goes further: after the scan, the
  devices must find **on their own** the best way to talk to each other (same network, Wi‑Fi Direct, whatever gives the
  lowest delay), and the phone should only be the "configurator + controller" (and relay a gamepad when that is best),
  **not** a relay of the video, unless that is what works best at that moment. Everything dynamic. And streaming must
  work **between any two screens at any time**: phone → TV, TV → phone, TV → PC, PC → TV. Designed in §18.
- **D9 — answered "no", with a conflict still open:** the user rejects "never video while moving" because **the
  passenger (copilot) must be able to play while driving**. What the platforms allow is in §18.5; in short, the car's
  own central screen cannot show it while moving, but the passenger's phone or tablet can.
  **Settled (2026-12-19):** after §18.5, the user chose **the car's central screen while parked** (CAR1). The
  central screen is never used while moving. A passenger's own phone or tablet keeps working as an ordinary receiver
  (no car-specific work), so CAR-P is not a separate build stage.

## 13. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| D7 wifi clumping not fixable for video | Stutter, +50 ms spikes | Measure screen-on case in G0; cable mode; lower bitrate and fps; stop at G1 |
| WGC cannot capture a given game | Black screen | Detect and explain (§4.3); approach C in G5 |
| Encoder latency on MF higher than vendor SDKs | Over budget | G0 gate; NVENC direct path |
| Phone decoders without low-latency mode (some Android 10, low-end) | +1–3 frames | Measure per device; tell the user "este móvil va algo más lento con juegos" (no numbers) |
| Video starves voice/gamepad on the shared connection | Breaks principle 4 | Transport scheduler is a G2 prerequisite with its own review |
| Anti-cheat refuses or flags virtual input | Game unusable online | Honest copy (§9); no evasion |
| In-game overlays leak messages | Privacy | Warned once when sharing a game |
| Own driver late or not signable | No gamepad | G1 blocks; no ViGEm fallback in a release (retired) |
| Thermal/battery on the phone during long sessions | Throttling, drops | Thermal API lowers fps/resolution; "save battery" 30 fps |
| Licensing of encoder paths | — | MF is part of Windows; vendor SDK licences reviewed before a direct NVENC path |
| TV decoders slower or buffering more than phones; 32-bit TV userlands | TV over budget; build gaps | Per-model measurement; `armeabi-v7a` build; game-mode hint |
| Play rejects a game-streaming client in the car Games category | No Android Auto | It is an extra (D9); nothing else depends on it |
| A TV in a shared space shows a game to the wrong people | Privacy | TV cannot start sessions; sessions end with the phone; banner on the PC (§14.5) |
| Samsung/LG need separate apps and reviews with unproven latency | Cost | Only after measuring (TV2, D6); otherwise recommend a Google TV / Fire TV dongle |

## 14. The TV as the screen

The PC still runs the game, the **phone stays the controller** (gamepad paired to the phone, on-screen controller,
touch), and the **TV only shows the image and plays the sound** of the one shared application. Same single-window rule,
same permissions (§6): the TV is a display, never an input source.

### 14.1 Android TV / Google TV / Fire TV app (recommended, TV1)
- A third build of the same Android shell (leanback launcher entry, D-pad navigable, no touch) with the **same Rust
  engine**: QUIC, Video, Speaker; no Mic, no input modules. Fire OS is Android without Google Play services, so the app
  must not depend on them (Cast Connect is optional, §17).
- Decode with `AMediaCodec` into a `SurfaceView` exactly as on the phone; ask the TV for game mode with
  `Window.setPreferMinimalPostProcessing(true)` (Android 11+). Over HDMI this makes the player send **ALLM** and the
  **Game content type**; `Display.isMinimalPostProcessingSupported()` says whether the TV supports either [S18].
- Match the TV's refresh to the stream (`Surface.setFrameRate(60)`) so frames are not held for a 50 Hz panel; only at
  session start (a mode switch blanks HDMI for 1–2 s).
- **Builds:** many TV SoCs and older Fire TV Sticks run 32-bit Android; the engine must also build for
  `armeabi-v7a` (today `build-rust.ps1` targets arm64-v8a only).
- Covers: TVs running Google TV/Android TV (Sony, TCL, Hisense, Philips…), every Chromecast with Google TV / Google TV
  Streamer, Nvidia Shield, Fire TV sticks and Fire TV-based TVs.

### 14.2 Web receiver for other TVs (Samsung Tizen, LG webOS) — later, D6
- There is no single "TV browser" path: each brand needs its own packaged app and store review.
- **Samsung:** Samsung documents MSE/EME for web apps, and a Samsung-specific **Tizen WASM Player** that accepts
  encoded elementary-stream packets and decodes them in the TV's media pipeline [S19]. That packet-level API is the
  only promising low-latency path found; WebCodecs support on Tizen was not documented anywhere we found.
- **LG:** webOS TV 24 uses Chromium 108, webOS 23 Chromium 94 [S20]. WebCodecs and WebTransport exist in those Chromium
  versions on desktop, but LG documents neither for TV apps; WebRTC is reported as partner-only or unreliable in web
  apps [S21]. Unproven.
- **Transport idea (unusual, to verify):** a browser cannot speak our QUIC with pinned certificates directly, but
  WebTransport's `serverCertificateHashes` option pins a server certificate by hash, which matches our fingerprint-in-
  the-QR trust model. Only worth a spike if D6 includes these TVs.
- MSE-based playback buffers by design (hundreds of ms) and is rejected for games.

### 14.3 Google Cast custom receiver — rejected
The Cast Web Receiver SDK is built around DASH/HLS/Smooth Streaming media playback [S22]; nothing documents a
low-latency interactive path, the receiver page must be hosted online (an online piece that is not the blind relay,
against principle 5), and every Cast device that can run a fast decoder today is a Google TV device, which TV1 already
covers. **Ruling:** no custom Cast receiver. Cast is used only to **launch** the TV app (Cast Connect, §17).

### 14.4 Miracast / Windows "Proyectar" (Win + K) — zero-install fallback, outside PCphonic
- Built into Windows and into most TVs; nothing to install. But it shows **the whole desktop** (breaks the
  single-window promise) and measured latency is roughly 70–120 ms, with no maximum in the certification [S24].
- **When acceptable:** to watch someone play, slow or turn-based games, or the TV has no app store PCphonic supports.
- **Ruling:** PCphonic does not drive Miracast. When no TV app is found, the phone may show one hint, with the privacy
  warning: "Sin instalar nada: en el PC pulsa Windows + K y elige tu tele. Ojo: se verá todo el escritorio, no solo el
  juego." (Unusual combination for later: project the private virtual display of approach C over Miracast, which
  would keep the single-window promise. Not planned.)
- If the TV is next to the PC, an **HDMI cable** beats everything; the TV flow says so when the PC reports an HDMI
  display that is a TV (name from EDID, not shown in logs).

### 14.5 Adding a TV without typing (TV pairing)
The TV has no camera, so the trust runs the other way round from phone pairing, with the same ingredients
(certificate fingerprint + single-use token):
1. The TV app, on first open, creates its own key and shows a **QR** with its fingerprint, a single-use token (valid
   5 minutes) and its local addresses: "Escanea este código con PCphonic en tu móvil."
2. An **administrator** phone scans it (Google code scanner, no camera permission) and **introduces** the TV to the PC
   over the existing trusted connection: `TvIntroduce { tv_fingerprint, token, addresses }` (flag for
   `/review-protocol` and `/review-security`).
3. The PC connects to the TV, both pin each other, the TV checks the token (single use), and the PC stores the TV with
   role **screen**. Notification on the PC (D8).
4. The TV now trusts only that PC; "Olvidar esta tele" on the PC, or "Olvidar este PC" on the TV, revokes.

**Threat model of a TV in a shared space** (living room, shared flat, hotel, office):

| Threat | Mitigation |
|---|---|
| Anyone with the TV remote opens PCphonic on the TV and starts watching a game | The TV **cannot start or request** a session; only a phone (with view permission for that game) or the PC sends video to a TV. The TV app idle screen shows only "Elige «Ver en la tele» en tu móvil." |
| Someone photographs the TV's QR and pairs their own phone or PC | The token is single-use and expires in 5 min; only an admin phone of the PC can introduce it; the PC notifies; a TV paired to a PC shows no QR until "Olvidar" |
| A hostile TV app / a TV on a hotel network | The TV only receives the shared game's image and sound, which the user chose to show on it; it never gets input, the PC's addresses beyond the session, or other games' names. The PC shows the TV's name in the banner (§6.3) |
| Stream left on after the player leaves | The session ends when the controlling phone disconnects for 30 s; the TV returns to its idle screen |
| Logs on the TV | Same rules as phone and PC: no names, addresses or tokens |

### 14.6 Session with a TV
- On the phone: "Jugar en el móvil" gains a choice **"En la tele del salón"** when a paired TV is on the network.
- The PC sends Video + Speaker **directly to the TV** (its own QUIC connection, not through the phone); the phone
  keeps its connection to the PC for input and control, shows the on-screen controller or "Mando conectado", and dims
  its screen (battery).
- Protocol (flag): a device **role** in `Hello` (phone | screen | car), a `PlayRequest` target (this phone | a TV id),
  and a `VideoOffer` from the TV listing its decoder limits (the TV's own, not the phone's).

### 14.7 The user's TV first (D6): LG 55SK8100PLA

- **What it is:** a 2018 LG model running **webOS TV 4.0** [S27], whose web engine is **Chromium 53**, fixed for the
  life of the TV (no separate browser updates) [S20][S28]. It is not an Android TV, so the TV1 Android app does not run
  on it.
- **What that engine lacks:** WebCodecs (Chromium 94) and WebTransport (Chromium 97) arrived much later, and
  WebAssembly arrived in Chromium 57, so none of them exists here. What is left is the TV's own media pipeline through
  Media Source Extensions, which buffers by design. No ALLM or game-content signalling is documented for this model
  [S27]; the TV has a manual "Juego" picture mode, which is one line of instructions (§17).
- **Project constraint:** zero budget (user's ruling for PCphonic). Buying a Google TV or Fire TV dongle would be the
  lowest-latency way for this TV, but it costs money, so it is not the plan. It stays the general recommendation for
  other people's TVs (TV1 Android app).

Free paths for this TV, ranked:

| # | Path | Single window? | Expected image delay | Cost / risk |
|---|---|---|---|---|
| a | **webOS app for this TV** (web app + a JavaScript background service). Unusual trick: the service runs Node.js on the TV and can open plain sockets, so it can receive our stream with a pinned certificate (Node TLS with a fingerprint check). It then feeds short fragments to the web app's MSE player, trimming the buffer and always jumping to the newest frame | yes | **~100–250 ms (estimate, to measure in a spike)** | Testing uses LG's free Developer Mode (needs an LG account; the developer session must be renewed periodically). Publishing in LG's store comes later. The Node version, service-to-app throughput and MSE minimum buffer on webOS 4 are unverified |
| b | **The phone as the TV's receiver over a USB-C to HDMI cable**, only if the user's phone supports video out (many recent Samsung and Pixel phones do). The phone decodes as in G2, and the TV is just its monitor | yes | ~35–60 ms + TV lag | A cable the user may already own; needs a phone with video out; the phone is tied to the TV |
| c | **Miracast** ("Screen Share" on LG / Windows + K) | **no, whole desktop** | ~70–120 ms [S24] | Built in, nothing to build; breaks the single-window promise (§14.4) |

**User's phone (2026-12-19): Xiaomi 14T Pro.** User reports say its USB-C port is USB 2.0 with no video output
[S29] (no official Xiaomi statement found), so **path (b) is out** for the user. One more free path that keeps the
single window: **(d)** the phone receives the game as in G2 and HyperOS's built-in screen casting (Miracast) mirrors
the phone's screen to the LG. That is two encodes, so roughly ~120–250 ms (estimate); useful as a comparison point
in the spike, not as the plan.

**LG's own phone link, for the "do nothing" part (user's pointer, 2026-12-19).** LG's phone apps (LG ThinQ, the
older LG TV Plus, third-party remotes) control webOS TVs over LG's second-screen protocol (SSAP over a WebSocket on
the TV, secure port 3001 on webOS 4.x+; undocumented by LG, with the open-source Connect SDK as the reference)
[S30]. PCphonic's phone app can speak it too, for **control only, never for the video**:
- find the TV on the network, and **launch the PCphonic TV app** from the phone ("Jugar en la tele" opens it by itself);
- **turn the TV on** over the network (Wake-on-LAN), if the TV's network power-on setting is enabled (name and
  default on webOS 4 to verify);
- the first time, the TV asks with its own dialog to accept the phone: one line, "Acepta en la tele con el mando."
  That is the TV's rule, not ours; after that, nothing.
- Security: the TV's SSAP pairing key is stored only on the phone, never logged or sent to the PC (`/review-security`).

**Ruling:** TV1 for this TV becomes a **spike of path (a)** that measures glass-to-glass delay on the real set, with
path (b) offered as the fast option only to users whose phone has video out. If (a) measures above ~150 ms, it is "good for watching
and slow games" and the copy says so plainly. The Android TV app (§14.1) follows for everyone else.

## 15. Cars: Android Auto and Android Automotive

### 15.1 What Google allows (checked 2026-12-19)
- Apps for use **while driving** are limited to Google's categories (media, navigation, messaging, points of interest,
  weather and similar) built from the **Car App Library templates** or the media framework; the car's system draws the
  UI, and no custom drawing is possible except a navigation app's map surface.
- **Parked categories:** **Video** (Android Automotive only), **Games** (Android Auto and Android Automotive) and
  **Browsers** (Android Automotive only) [S14]. Parked apps are **blocked by the system while the car moves**; a game
  must stop its audio when driving starts and not let it resume while moving [S15]. Video apps must pause when driving
  restrictions are active; audio-while-driving for video apps is limited to early-access partners [S16].
- The **Games** category reached general availability in September 2026; games declare `android:appCategory="game"`,
  are reviewed against the car app quality guidelines, and on Android Auto need **a phone with Android 15 or newer**
  [S15][S17].

### 15.2 Android Auto (the phone projects onto the car screen)
- **While driving: no image at all** — not allowed, and PCphonic would not want it. What is allowed and possibly useful:
  the PC's sound (or one app's sound) as a **media app** (MediaSession/MediaBrowserService, controls drawn by the car).
  Value is low; D9 (b).
- **While parked:** PCphonic's phone app declared as a **Games parked app** is the honest path: the game image is the
  phone app's own activity shown on the car screen; touches on the car screen reach the app; the gamepad paired to the
  phone keeps working. Android Auto re-encodes what the phone shows for the car, so the image runs ~100–180 ms behind
  (estimate; head units also drop to 30 fps when idle [S25]). Good for slow games while waiting in the car, not for
  action games. Wired Android Auto beats wireless.
- **Risk:** Play's car review of a game-*streaming* client in the Games category is uncertain; we find out only by
  submitting. Phones below Android 15 do not get it.
- This **replaces** DESIGN §13's experimental "navigation map surface" idea, which needed sideloading and Android Auto
  developer mode (against principle 3): with the Games category generally available, the sanctioned path exists.
- Impossible or excluded: video or game image while moving; custom UI while driving; installing anything on the car
  itself; sideloading for users.

### 15.3 Android Automotive (cars with Google built in)
- The app runs **on the car**, so the TV app (§14.1) can be published as a Games/Video parked app for cars: it decodes
  our stream directly with no second encode, so latency is like a TV (~40–80 ms) — the best car option.
- The car must reach the PC: on home wifi (car in the garage) it is local; elsewhere it needs the away-from-home relay
  (DESIGN §13) and mobile data. Blocked while moving like every parked app.

### 15.4 Copy (Spanish)
- Car screen, parked: "Elige el juego en tu móvil." · when the car moves: "Seguimos cuando pares el coche." (the system
  blocks the activity; this text is what shows on our side, image and sound stop).
- Phone, phone below Android 15: "Para jugar en la pantalla del coche hace falta un móvil más nuevo."

## 16. Latency: every trick

Gains are per stage, not additive guarantees; "G0" means the number is to be measured in the spike before it is
relied on.

| # | Trick | Where | Expected gain | Cost | Risk / note |
|---|---|---|---|---|---|
| 1 | **Fix wifi clumping [D7]** (hard dependency) | phone/TV radio | removes 50 ms spikes and bursts | investigation | game streaming is foreground with the screen on, the case where `WIFI_MODE_FULL_LOW_LATENCY` applies; G0 measures it |
| 2 | **TV game mode**: `setPreferMinimalPostProcessing` → ALLM + Game content type [S18] | TV app | 20–100 ms of TV processing | none | TV may ignore it; then a one-line hint (§17) |
| 3 | Refresh matching (`Surface.setFrameRate`) | TV/phone | 0–10 ms of pacing judder | 1–2 s blank at start (TV) | only when the panel is not already at 60/120 Hz |
| 4 | Low-latency decoder: `KEY_LOW_LATENCY` where `FEATURE_LowLatency` [S7], plus vendor keys on decoders that predate it | receiver | 1–3 frames (16–50 ms) on buffering decoders | per-vendor testing | vendor keys are undocumented; detect, measure, keep a per-model list |
| 5 | SurfaceView direct, render on decode, newest frame wins | receiver | ~1 frame vs TextureView/composition | none | already in §5 |
| 6 | Tunneled playback | TV | none expected | — | built for media A/V sync with audio clock; rejected unless G0 shows otherwise |
| 7 | No B-frames, **intra refresh** instead of keyframes | PC encoder | avoids 10–30 ms queueing spikes from 5–10× keyframes | slightly lower quality | already in §5 |
| 8 | **Sub-frame transport**: send each slice as the encoder finishes it | PC → receiver | 2–5 ms (encode/network overlap) | high: slice-level output (vendor SDK) and decoders that accept partial frames | G5+; MF may not expose slice output |
| 9 | FEC instead of retransmission | transport | a lost fragment costs 0 instead of one round trip (5–60 ms) | 10–20 % bandwidth | already in §7.1 |
| 10 | **Delay-first adaptation**: keep the send queue under one frame; drop to 720p/30 fps before letting delay grow | PC | prevents +50–200 ms build-up | quality drops on bad wifi | copy: "La conexión va lenta: bajando la calidad" |
| 11 | Input above video in the scheduler; send each input event immediately; WMM voice/video marking (DSCP) for input | transport | input never waits behind a video frame (0–10 ms) | scheduler work (§7.1) | DSCP is ignored by some routers; harmless |
| 12 | **Uplink keep-awake**: the phone already sends input/reports every ≤ 10–50 ms, which keeps its radio out of power save | phone | may remove the downlink clumping without root access | a little battery | unusual; G0 measures whether it changes [D7] |
| 13 | **Direct link: PC hotspot / Wi‑Fi Direct** (phone or TV joins the PC's own Windows hotspot) | network | removes the router hop and its power-save buffering (2–20 ms, maybe most of [D7]) | PC needs a wifi adapter; phone loses internet unless the PC shares it | unusual; offered only as an Advanced "Conexión directa" |
| 14 | Detect cable/5–6 GHz and hint | PC, phone, TV | avoids the slow 2.4 GHz band (5–20 ms + jitter) | none | must not read network names (principle 5); band/link type only, `/review-permissions` |
| 15 | Minimal audio buffering (10–20 ms AAudio), sync by dropping late video, never delaying audio | receiver | 20–60 ms vs a media-style audio buffer | rare audio glitches | — |
| 16 | **Local pointer**: draw the mouse/touch pointer on the receiver at once, hide the PC cursor | receiver | pointer feels 0 ms | pointer and game can disagree briefly | gamepad has no prediction |
| 17 | MMCSS priority for the capture/encode thread on the PC ("Games"/"Capture" task) | PC | avoids scheduler stalls under game load (0–5 ms p99) | none | — |
| 18 | Capture newest frame only; let the game render faster than the stream | PC | ~half a frame of capture wait | GPU load | user-facing: none |
| 19 | In-process game hook capture (OBS "game capture" style) | PC | 1–4 ms vs WGC | **injects a DLL into the game** | **Rejected**: anti-cheat flags it (§9.3) |
| 20 | HDMI cable when the TV is next to the PC | — | everything | none | hint only (§14.4) |

## 17. "Do nothing" setup

What PCphonic does on its own, and the few lines that remain for the user (all strings to `/review-copy`):

| Moment | Automatic | What the user may have to do (one line) |
|---|---|---|
| Install the TV app | On Google TV, the phone's Play Store can install it to the TV where Google offers "install on device" (to verify) | "En la tele, abre la tienda de aplicaciones y busca «PCphonic»." |
| First open on the TV | Shows its code at once | "Escanea el código de la tele con PCphonic en tu móvil." |
| Finding the TV later | TV announces itself on the home network (mDNS, like the PC); the phone lists it by the name it gave itself ("Tele del salón", editable on the PC) | nothing |
| Turning the TV on and switching input | Google TV devices: the phone launches the TV app with **Cast Connect** [S23] and the device wakes the TV and switches its input over HDMI-CEC (system behavior of Google TV devices, not an app API) | Fire TV and others: "Abre PCphonic en la tele." |
| Game mode | ALLM / Game content type requested automatically (§16 #2) | if the TV does not support it: "Si ves retraso, pon la tele en «modo juego» desde los ajustes de imagen." |
| Sound | Goes with the image (TV); the phone mutes | nothing |
| Controller | Gamepad already paired to the phone is used; else the on-screen controller | "Para jugar mejor, conecta un mando a tu móvil por Bluetooth." (once) |
| Slow wifi | Detected (§16 #14) | "Tu tele va por cable o por la otra wifi del router (suele llamarse igual con «5G»): irá más fluido." |
| Car | Android Auto shows PCphonic in the launcher when parked | "Aparca y abre PCphonic en la pantalla del coche." |

**Ruling:** no setup screen before the first game on any receiver; every hint appears once, at the moment it matters.

## 18. Any screen to any screen, over the best path (user's answer to D8)

### 18.1 Model
- The PC, the phones and the TVs form one **home**: devices that trust each other. Each device offers **sources** (the
  PC's shared app window, a screen, game sound, a gamepad attached to it, a microphone) and **sinks** (a display, a
  speaker, the PC's virtual gamepad, the PC's virtual microphone).
- A session is a set of **flows**, each from one source to one sink: for "play on the TV", PC window → TV display,
  game sound → TV speaker, gamepad on the phone → PC virtual gamepad. Each flow is routed **on its own**.
- The phone is the **remote**: it starts, stops and redirects flows. It carries a flow itself only when it is the
  source or sink (its own screen, its own gamepad), or when relaying through it is measured to be the best path.

### 18.2 Trust between all devices (extends §14.5; flag `/review-security`)
- Phase 2 trust is a star (each phone ↔ the PC). Any-to-any needs **pairwise trust** without a CA (principle 5 keeps
  "no CA, no cloud"): when an administrator phone adds a device, it **introduces** it over its existing trusted links
  to every device of the home; each pair stores the other's pinned key. One scan, no extra step.
- The PC keeps the **home list** and is the authority for removals: "Olvidar" on the PC (or on an administrator
  phone) is sent to every device, which drops that key. A device that was off learns it on next contact with any
  device of the home.
- Permissions (§6) stay on the PC for everything that touches the PC (its windows, its input). A flow between two
  non-PC devices (phone → TV) needs consent on the **source** device only, as today with casting.

### 18.3 Picking the path, and switching it live
- **Candidates per flow:** same home network (wifi or Ethernet); **Wi‑Fi Direct** between Android devices
  (phone ↔ TV); the **PC's own hotspot**; USB cable; **through the phone** (two radio hops); the away-from-home relay.
- **Measure, then choose:** each candidate gets probes (round trip, jitter, loss, a short throughput burst), like the
  phase-2 address race (`crates/transport/src/race.rs`). Score = delay first (p95), then loss, then battery. Through-
  the-phone is penalized: the phone's radio would receive and resend every packet, halving air time.
- **Keep watching:** alternatives are re-probed at a low rate during the session; a better path must win by a margin
  for a few seconds before switching (no flapping). Switch is **make-before-break**: the new path starts carrying the
  flow, the receiver takes the first intra-refreshed frame from it, then the old path closes, so the user sees no gap
  (QUIC connection migration for the same pair; a new connection for a new pair).
- **Controller routing:** input goes **straight from the device the gamepad is attached to** to the PC. A gamepad
  paired to the TV (Android TV reads gamepads too) sends from the TV; one paired to the phone sends from the phone.
- **Permissions on demand:** Wi‑Fi Direct needs Android's nearby-devices permission (Android 13+), asked only the
  first time that path is the best one, with one line: "Para conectar el móvil directamente con la tele."
  `/review-permissions`.
- Protocol (flag `/review-protocol`): `FlowOpen { flow_id, source, sink, kind }`, `FlowClose`, `PathReport` (per-path
  measurements), `PathSwitch`; Video becomes symmetric (DESIGN §13 already reserves "either direction").

### 18.4 The directions the user asked for

| Flow | Capture on the source | Honest limits |
|---|---|---|
| PC → TV | The shared app window (§4), never the desktop | as §4 |
| PC → phone | same | as §4 |
| Phone → TV | Android screen capture (MediaProjection) | Android asks consent **every time** (system rule); apps that protect their content (banking, video services) appear black |
| TV → phone / TV → PC | Screen capture on the Android TV app (MediaProjection) | Consent on the TV every time; protected content (streaming apps, often live TV and HDMI inputs) appears black; whether each TV model offers the consent dialog is a G0-style spike |
| Phone → PC | Same capture as phone → TV; on the PC a window (or later a virtual webcam, DESIGN §13 stage 9) | as phone → TV |

UX: one sheet on the phone, **"Enviar pantalla"**, with the devices as big icons ("Este móvil", "Tele del salón",
"PC"): choose *what* ("El juego del PC", "Mi pantalla", "La tele") and *where*. One tap each, the system consent where
Android requires it, and an indicator on the source device for as long as it is shown elsewhere.

### 18.5 The passenger while driving (user's answer to D9)
- **The car's central screen while moving: not possible.** On Android Auto, parked-category apps (games, video) are
  blocked by the system while the car moves [S14][S15]; on Android Automotive, video apps are blocked while driving and
  car makers enforce that drivers cannot watch [S16][S26]. These are system rules, not review rules: no Play app gets
  around them, and the central screen is in the driver's view (many countries forbid video visible to the driver).
  The reference car (DESIGN §13) uses projected Android Auto, so this applies to it.
- **Separate passenger screens** exist on some Android Automotive cars (multi-display, co-watching [S26]), but we found
  no public rule that lets a third-party app play video there while moving. Watch it; nothing to build now.
- **What works for the copilot: their own phone or tablet as the receiver.** It is the phone receiver of G2/G3, not a
  car feature, so nothing blocks it while moving. Away from home it needs the relay connection (DESIGN §13) and mobile
  data (a game at ~5–10 Mbps is ~2–4 GB per hour: said in plain words before starting). The car may still play the
  game's **sound** through its speakers as a media app if the passenger wants (allowed while driving).
- **Ruling:** PCphonic never shows game or video on the car's central screen while the car moves.
- **User's follow-up (2026-12-19): "Quiero la pantalla"** — the user wants the car's screen for the passenger. The
  design does **not** include any way around the system's driving lock (sideloading, Android Auto developer mode,
  hacked projection apps or anything similar): the central screen is in the driver's view, showing video there while
  driving is a driver-distraction hazard and prohibited by Spanish traffic rules (as in many countries), and the
  lock exists exactly for that. This stays closed unless a car maker or Google offers a sanctioned passenger display.
  What gives the passenger a real screen: (1) a **tablet or phone in a holder on the passenger side or the headrest**,
  out of the driver's view, as a PCphonic receiver (it can be powered from the car's USB); (2) the **central screen
  while parked** (CAR1); (3) a car with a sanctioned **passenger display**, if Google opens one to third-party apps
  (watched, §18.5 above).

## 19. Sources (checked 2026-12-19)

- [S1] `GraphicsCaptureSession.IsBorderRequired` — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired
- [S2] WebRTC WGC capture session (minimized-window handling) — https://webrtc.googlesource.com/src/+/main/modules/desktop_capture/win/wgc_capture_session.cc
- [S3] OBS WinRT capture (`IsIconic` check) — https://sources.debian.org/src/obs-studio/32.0.4%2Bds1-1/libobs-winrt/winrt-capture.cpp
- [S4] OBS forum reports on window/game capture black frames (anecdotal) — https://obsproject.com/forum/threads/black-screen-with-display-capture-affects-some-games-100-of-the-time-and-others-0.183968/
- [S5] `AUDIOCLIENT_ACTIVATION_TYPE` (process loopback, build 20348) — https://learn.microsoft.com/windows/win32/api/audioclientactivationparams/ne-audioclientactivationparams-audioclient_activation_type
- [S6] Screen capture overview (WGC) — https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture
- [S7] Android low-latency media decoding — https://source.android.com/docs/core/media/low-latency-media
- [S8] `SendInput` and UIPI (silent failure); UIAccess secure-location policy — https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput , https://technet.microsoft.com/en-us/library/jj852244.aspx
- [S9] ViGEm end of life — https://docs.nefarius.at/projects/ViGEm/End-of-Life/
- [S10] Sunshine usage (apps are launch commands; "Desktop" streams the display) — https://docs.lizardbyte.dev/projects/sunshine/v0.20.0/about/usage.html
- [S11] Apollo issue on virtual HID under kernel anti-cheat (community report) — https://github.com/ClassicOldSong/Apollo/issues/1202
- [S12] Parsec gamepad emulation — https://support.parsec.app/hc/en-us/articles/32381705301908-Setup-Gamepad
- [S13] GTA V gets BattlEye; Online breaks on Steam Deck; story mode can run without it — https://www.gamingonlinux.com/2024/09/grand-theft-auto-v-gets-battleye-anti-cheat-breaks-online-play-on-steam-deck-linux , https://pcgamer.com/games/grand-theft-auto/gta-online-is-no-longer-compatible-with-steam-deck-thanks-to-its-new-anti-cheat-software-despite-battleye-having-an-opt-in-system-for-this-sort-of-thing
- [S14] Android for Cars, parked app categories (Video AAOS only, Games AA + AAOS, Browsers AAOS only) — https://developer.android.com/training/cars/parked
- [S15] Build games for cars (blocked while moving, audio must stop, `appCategory="game"`, Android 15+ phones) — https://developer.android.com/training/cars/parked/games
- [S16] Build video apps for Android Automotive OS (pause under driving restrictions, audio-while-driving early access only) — https://developer.android.com/training/cars/parked/video
- [S17] Games category GA, Android Developers Blog, September 2026 — https://android-developers.googleblog.com/2026/09/bring-android-game-to-car-screen.html ; car app quality guidelines — https://developer.android.com/docs/quality-guidelines/car-app-quality
- [S18] Minimal post-processing API (ALLM + Game content type over HDMI; `isMinimalPostProcessingSupported`), AOSP framework commit (mirror) — https://gerrit.omnirom.org/plugins/gitiles/android_frameworks_base/+/ea9457585a043c3cc2822a1db195375496652fb7%5E%21 ; TV-side ALLM behavior varies by model (Sony support) — https://www.sony.ca/en/electronics/support/articles/00277404
- [S19] Samsung media specifications (MSE/EME) and Tizen WASM Player (elementary-stream packets) — https://developer.samsung.com/smarttv/develop/specifications/media-specifications.html , https://developer.samsung.com/smarttv/develop/extension-libraries/webassembly/tizen-wasm-player/overview.html
- [S20] LG webOS TV web engine versions (webOS 24 = Chromium 108, 23 = Chromium 94) — https://webostv.developer.lge.com/develop/specifications/web-api-and-web-engine
- [S21] webOS TV developer forum on WebRTC (partner-only / failures; community) — https://forum.webostv.developer.lge.com/t/inquiry-regarding-webrtc-support-on-webos-tv/28059 , https://forum.webostv.developer.lge.com/t/webrtc-getusermedia-webos-24/27587
- [S22] Cast Web Receiver streaming protocols (DASH, HLS, Smooth) and live streaming — https://developers.google.com/cast/docs/mpl/streaming_protocols , https://developers.google.com/cast/docs/web_receiver/live
- [S23] Cast Connect: launching an Android TV app from a Cast sender — https://developers.google.com/cast/docs/android_tv_receiver/core_features
- [S24] Miracast latency (no maximum in certification; ~70–120 ms in 2015 tests, dated) — https://en.wikipedia.org/wiki/Miracast , https://www.umpcportal.com/2015/05/casting-and-in-windows-10-greatly-improved-ms-miracast-actiontec-test/
- [S25] Head units run Android Auto at 30 fps when idle (community project notes) — https://github.com/andreknieriem/open-headunit/wiki/Troubleshooting
- [S27] LG 55SK8100 specifications (2018, webOS 4.0) — https://www.lg.com/de/tv/lg-55SK8100 , https://devicebeast.com/display/lg-55sk8100pla-546
- [S28] webOS TV web engine notes (a TV keeps the engine it shipped with; 4.x parses ES2016), webOS Homebrew — https://www.webosbrew.org/develop/guides/web-app/web-engine
- [S29] Xiaomi 14T Pro: USB 2.0, no HDMI output (user reports, GSMArena) — https://www.gsmarena.com/xiaomi_14t_pro-reviews-13328p6.php
- [S30] LG webOS second-screen protocol (SSAP over WebSocket, port 3001 on webOS 4.x+, Connect SDK as reference; community sources) — https://forum.webostv.developer.lge.com/t/connecting-mobile-apps-to-lg-webos-tv/3082 , https://driverstore.rticontrol.com/driver/david-bowdler-lg-webos-tv
- [S26] Video apps on Android Automotive (blocked while driving, OEMs ensure drivers cannot watch) and multi-display / co-watching controls — https://developers.google.com/cars/design/automotive-os/apps/video/overview , https://source.android.com/docs/automotive/unbundled_apps/control-center
- [D7] `docs/measurements/2026-12-phase3.md`, device run 1 findings.

Not checked against current docs (builder re-checks with context7 before code): Google Play "install on device" for
Google TV, WebTransport `serverCertificateHashes` on TV browsers, vendor low-latency decoder keys, Media Foundation
low-latency encoder properties per vendor, the `windows` crate WGC bindings, the `ndk` crate `MediaCodec` API, quinn datagram scheduling.
