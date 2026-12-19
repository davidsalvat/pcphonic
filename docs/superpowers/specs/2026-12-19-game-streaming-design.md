# Play a PC game on the phone: design

Date: 2026-12-19. **Status: draft for the user's review. Not approved** (the user asked to review this one; the
self-approval go-ahead for phases does not cover it).
Scope: design only. Implementation is wave 3, after the own-driver research
(`docs/superpowers/specs/2026-12-19-own-driver-research.md`, sibling session, not written yet when this was drafted)
and speaker mode (sibling session). No product code, no proto change, nothing captured or injected on any PC.

Rulings in this document are marked **Ruling:** (my calls, open to correction). Decisions only the user can make are
marked **Decision D1–D5** and collected in §12. Facts about platform APIs are cited in §14; where a source was thin
or anecdotal it says so, and the item becomes a spike (§11, stage G0) rather than an assumption.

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

## 7. Protocol additions (flagged for `/review-protocol`; proto is not changed here)

All are new kinds or messages inside the existing phase-2 framing (`module u8, kind u8, body`, ALPN + `Hello` minor
gate new kinds). Numbers below are proposals; `/review-protocol` assigns them.

### 7.1 Video (`ModuleId::Video = 3`, PC → phone datagrams; control on the reliable stream)
- `VideoFragment`: `stream_id u8, frame_id u32, frag_index u16, frag_count u16, fec_count u16, capture_time_us u64,
  flags u8 (keyframe, end_of_frame), payload` — fragments sized to fit one QUIC datagram (≤ ~1150 bytes payload).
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

## 14. Sources (checked 2026-12-19)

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
- [D7] `docs/measurements/2026-12-phase3.md`, device run 1 findings.

Not checked against current docs (builder re-checks with context7 before code): Media Foundation low-latency encoder
properties per vendor, the `windows` crate WGC bindings, the `ndk` crate `MediaCodec` API, quinn datagram scheduling.
