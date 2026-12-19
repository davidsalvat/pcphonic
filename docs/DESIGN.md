# PCphonic design

> Draft v2. The phone as a PC peripheral: it starts with microphone and speaker,
> and grows through modules (video, gamepad…). See §13.

---

## 0. What changes from the first approach

Reviewing the plan against the criterion "anyone can install it without doing anything weird" reveals flaws and gaps:

| # | Problem in the previous plan | Fix |
|---|---|---|
| 1 | Installing a standalone APK forces the user to enable "install unknown apps": that scares a non-technical user | **Google Play** as the main channel. The standalone APK is kept only for internal testing |
| 2 | An unsigned Windows installer shows "Windows protected your PC". It looks like a virus | **Sign the installer** (Azure Trusted Signing if we are in a supported country; otherwise an OV certificate) |
| 3 | VB‑CABLE is a second installer, with its own window and in English only | Ask VB‑Audio for a **distribution license** to bundle it in our installer, or move to our own driver. In the meantime, the app installs it in a guided way with a button |
| 4 | Windows 11 marks new networks as **Public**. A firewall rule for private networks only would fail | Rule on all profiles, but **restricted to the local subnet** (`RemoteAddress=LocalSubnet`) and to our executable |
| 5 | When USB tethering is enabled, Windows may **route internet through the phone** and burn mobile data | The PC service raises that interface's metric so it is never the default route, and the app warns the user |
| 6 | **Clock drift** was not taken into account: the phone's 48 kHz clock and the PC's do not run at exactly the same rate. Within minutes the buffer drains or fills up and dropouts appear | **Adaptive resampling** on the PC (`rubato` crate) driven by the buffer level |
| 7 | Android puts Wi‑Fi into power saving: the radio "sleeps" and introduces 100–300 ms spikes | `WifiLock` in **low-latency** mode (`WIFI_MODE_FULL_LOW_LATENCY`) only while streaming |
| 8 | The QR required the app to be installed already | The QR is an **https link** (App Link): if the app is missing, it opens Google Play; if it is installed, it opens the app and pairs directly |
| 9 | Reading the QR required the camera permission | **Google Play Services code scanner**: does not require the camera permission |
| 10 | Reading the Wi‑Fi name (SSID) requires the location permission on Android, and also on Windows 11 24H2 | We never use the SSID. To know whether phone and PC are on the same network we compare subnets and run a reachability test |

---

## 1. Installation: what the user does

Goal: **under 2 minutes** and **zero technical terms**.

```
PC                                         Phone
──                                         ─────
1. Download "Install.exe" from the website
2. Next → Next (1 Windows prompt asking
   for permission, once)
   · installs the app
   · installs the virtual microphone
   · adds the firewall rule
3. The app opens and shows a QR       ──► 4. Point the camera at the QR
                                              · no app → opens Google Play → Install
                                              · app installed → opens and connects on its own
                                           5. "To send your voice to the computer" → Allow
6. "Choose 'Phone mic' in Discord"
   (with a picture) or "Do it for me" button
   = set it as the default mic
```

From then on: open the phone app, or tap the quick settings tile. It connects on its own.

**What the user never has to do:** developer options, USB debugging, ADB, typing IPs or ports, touching the firewall, installing drivers by hand, or enabling unknown sources.

**What cannot be avoided:**
- One Windows permission prompt (UAC) during installation, because a driver and a firewall rule need administrator rights.
- Choosing the mic in Discord once, although this is mitigated by the "set it as default" button.
- On Xiaomi/HyperOS, sometimes enabling "Autostart" by hand. The app detects it and guides the user with screenshots.

---

## 2. Permissions: only when needed, explained in one line

Rule: **no permission when the app opens**. Each one is requested at the moment it is used, with a jargon-free sentence before the system dialog. If the user says no, the app keeps working as far as it can and explains what is lost.

| Permission | When it is requested | Text the user sees |
|---|---|---|
| Microphone | When tapping "Start" for the first time | "To send your voice to the computer." |
| Notifications | When starting the first session | "So you can see and stop the connection from the top bar." |
| Unrestricted battery | Only if the system has ever killed us, or on the first session longer than 10 min on Xiaomi | "So it doesn't cut out when you turn off the screen." |
| Local network (Android 17+, apps targeting API 37) | Right before the first search for the computer | "To find your computer on your wifi." |
| Bluetooth | Only if the user chooses "Bluetooth headphones" | "To check whether you have headphones connected." |
| Camera | **Never** with Play Services (Google scanner). Only as a last resort on phones without Play Services | "To read the code shown on the computer." |
| Sensors (proximity, motion) | No permission required | — |
| Confirm it's you (`USE_BIOMETRIC`, game streaming administrators) | Install-time, no dialog; the system prompt appears only when an administrator proof is needed (§6.6 of the game streaming spec) | "Confirma que eres tú…" (the system prompt's title) |
| Location | **Never** | — |

Install-time permissions (no dialog, granted with the app): `INTERNET`, `ACCESS_WIFI_STATE`, `ACCESS_NETWORK_STATE`, `WAKE_LOCK`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_MICROPHONE`, and `VIBRATE` (one short vibration for the long-mute question when the phone is on silent, the only way to vibrate there).

On the PC there is only the Windows prompt during installation. Capturing the PC's audio (loopback) does not need the microphone permission.

---

## 3. An app for non-technical people

**Principle:** the user sees states and actions, never technology.

| Instead of… | We say… |
|---|---|
| Pair / pairing | "Connect to your computer" |
| Latency: 38 ms | "Delay: very low" with a quality bar (ms only in "Advanced") |
| Packet loss 4 % | "Unstable connection, your voice may break up" |
| Error QUIC handshake timeout | "We couldn't find your computer. Let's look into it together" + assistant button |
| USB network tethering | "Connect with a cable" |
| Opus 96 kbps | "Voice quality: high" |
| RNN noise suppression | "Clean up background noise" |

- Interface built around **one big button** (talk/mute) and a **status indicator** with a color and a sentence.
- "Advanced" hidden behind a toggle, for those who want numbers.
- Spanish first, ready for translation (i18n) from day one.
- Copy review on every change with a project skill (`/review-copy`).

---

## 4. Battery and delay (ping)

### Delay

| Measure | Effect | Cost |
|---|---|---|
| Low-latency `WifiLock` while streaming | Removes the 100–300 ms spikes caused by Wi‑Fi power saving | Some battery, only during the session |
| Mark voice packets as "voice" (DSCP 46 → router's WMM voice queue) | Over-the-air priority on routers with WMM, which is almost all of them | None |
| AAudio in exclusive, low-latency mode (MMAP path) | ~10 ms capture with fewer CPU wakeups | None |
| Adaptive jitter buffer with time stretching (WebRTC NetEQ style) | Adapts to the real jitter without audible dropouts | Minimal CPU on the PC |
| Opus in-band FEC + packet loss concealment (PLC) | A lost packet is not heard | ~10–20 % more data |
| Duplicate packets when Wi‑Fi is bad | Near-zero loss | Double the data (still little: ~130 kbps) |
| USB cable: uncompressed audio | Saves ~12 ms of codec delay | No practical cost |
| Recommend 5 GHz if jitter is high | Less interference | — |

### Battery

| Measure | Effect |
|---|---|
| **Automatic pause:** the PC detects whether any app (Discord) is using the virtual mic. If nobody is, the phone turns off capture and radio | By far the biggest saving |
| **Heavy processing runs on the PC** (see §6) | The phone only captures, cancels echo and compresses |
| Opus DTX: very few packets are sent during silence | Less radio time |
| "Best quality / Balanced / Save battery" modes (10/20/40 ms frames and bitrate) | The user decides |
| Sensors at low rate and batched. Proximity only "on change" | Near-zero cost |
| Android thermal API: if the phone heats up, it drops to a lower mode on its own | Prevents the system from killing us |
| Screen off allowed (foreground service) | — |

---

## 5. Voice quality: from "sounds like a phone" to "sounds clean"

### Noise sources and what we do about each one

| Source | Solution | Where |
|---|---|---|
| Ambient noise (fan, street, keyboard) | AI noise suppression: **RNNoise** (`nnnoiseless`, Rust port, 48 kHz, 10 ms delay) by default, behind a `Denoiser` trait, with a 25 dB attenuation limit so a natural room floor stays. **DeepFilterNet 3** is a later "strong" candidate ("Quitar más ruido"): better on changing noise, but 30 ms of delay (DF3) or a git dependency (the 10 ms DF3-ll), see phase-3 spec §2.a | PC |
| Room reverberation ("sounds like a bathroom") | Dereverberation as its own stage is phase 6 (a dedicated model via ONNX with `ort`/`tract`); DeepFilterNet would help if it becomes the strong mode | PC |
| **What plays through the phone itself** (speaker mode) | Echo cancellation using the exact signal we play back (`webrtc-audio-processing`, AEC3) | **Phone**: that is where we know precisely when each sample plays |
| System sounds (notifications) | During the session we request audio focus in communication mode (other apps duck or go silent) and offer to enable "Do not disturb" with a button | Phone |
| **The phone's own vibrations** | Phase 3: the phone flags its own vibrations and handling as time spans (no permission, low rate); the PC adds 10 dB of noise removal during the span plus 100 ms. Using the vibration as a reference signal to cancel its waveform is revisited in phase 4, with echo cancellation | Phone (detection) + PC (attenuation) |
| Knocks, rubbing when picking it up | High-pass filter (rumble, knocks) + the noise AI + the accelerometer flags "handling" (same span ducking) | PC |
| Poor or distant microphone | Per-profile leveler (loudness to −18 LUFS, gain applied before the noise AI) + equalization + de-esser + compressor + limiter | PC |

The 14T Pro's multiple mics: with the `VOICE_COMMUNICATION` source, Android applies the manufacturer's beamforming. With `UNPROCESSED` we get the raw signal. **Both must be tested in the prototype**, keeping whichever works best for each profile.

### "Studio voice" chain (on the PC)

Built in phase 3 (`crates/dsp::voice`, run by the engine's voice stage on its own `pcphonic-voice` thread between
the network and the jitter buffer). Exact parameters: `docs/superpowers/specs/2026-12-19-phase3-voice-quality-design.md` §5.

```
received voice (one 480-sample frame, 10 ms)
  → input meter (level, clipping at the phone)
  → high-pass filter (80 Hz, 4th order: rumble, knocks, mains hum)
  → leveler gain (loudness to −18 LUFS; applied here, early, so the noise AI and its voice detector see a normal level)
  → RNNoise (noise removal, 25 dB limit; it always runs, because its voice detector drives the leveler)
  → leveler measurement (K-weighted, speech only: voice detector + energy gate)
  → profile EQ (close-up bass, "mud" 250–300 Hz, presence 3.5–4 kHz, air 10 kHz)
  → de‑esser (sibilance)
  → compressor (gentle: −14 dBFS, 2.5:1, +4.5 dB make-up)
  → "Original / clean" compare crossfade ("Original" = the delay-matched signal after the leveler gain)
  → limiter (−1 dBFS ceiling, 1 ms lookahead): the last stage, every mode goes through it, "Original" included
  → jitter buffer → virtual microphone → Discord
```

**Gain early, limiter last.** The first design put loudness normalization after the limiter, which can push peaks
past the ceiling. Gain first (where it also helps the voice detector), then shaping, then a hard ceiling, is the safe
order. Added delay: 10 ms (RNNoise) + 1 ms (limiter lookahead) = 11 ms in the default "clean" mode; the "less delay"
mode keeps RNNoise only as a voice detector and adds 1 ms. The fixed delay is always reported (`voice_delay_us`) and
added to the measured total.

**Optional calibration:** "Read this sentence out loud". With a 10 s sample the EQ is tuned to your voice.

**What is realistic:** in real time we can achieve a voice that is **clean, noise-free, with constant volume and warm**. Turning a very bad recording into true "studio" voice requires generative models that today add too much delay and need a GPU. It remains as a future experimental "Studio (graphics card)" mode, not as a product promise.

---

## 6. Process on the phone or on the PC?

**Yes: the heavy work, on the PC.** But not all of it.

| On the phone | On the PC |
|---|---|
| Capture | AI noise suppression |
| Echo cancellation (needs to know what is playing and when) | Dereverberation |
| Position and vibration detection with the sensors | EQ, compressor, limiter, normalization |
| Light high-pass filter | Resampling for clock drift |
| High-quality Opus compression (96–128 kbps), or uncompressed over cable | Choose the level based on the PC's free CPU (if you are gaming, it lowers itself) |

Why:
- **Battery:** noise AI on the phone would drain a lot.
- **Power:** the PC has more CPU and, if needed, a GPU.
- **Improvements without updating the phone:** new models are updated on the PC only.
- **Quality:** high-quality audio is sent so the PC works with good material; Opus at that bitrate is transparent.

Along with the audio, the phone sends timestamped **metadata** so the PC processes each chunk knowing what was
happening at that instant. Phase 3 defines it as **sensor events** in the Mic module itself (its only consumer, so no
new `ModuleId`): a new Mic datagram, **kind 1 `MicEvent`** — `event_seq u16, capture_time_us u64, kind u8, value i16`.
Kinds (values never reused): 0 proximity (far/near), 1 posture (handheld, lying still, moving), 2 handling
(start/end), 3 the phone's own vibration (start/end); unknown kinds are ignored. Each event is repeated in the next
two `MicEvent` datagrams (same `event_seq`) to survive loss and is sent before the next Mic frame, so it reaches the
voice stage before the audio it refers to. The phone sends them only to a PC whose `Hello` says it decodes them. The
phone only reduces its sensors to these classes at a low rate; picking the profile from them is done on the PC
(phase-3 spec §8, 3b).

---

## 7. Interface on both sides and synchronization

### What is shown

- **Phone:** the same composition as the desktop window, in portrait, on the grained background: the route row top right, the title block bottom left and the mic button bottom right. Settings and the problem page are separate pages. The full screens, states and copy are in `docs/superpowers/specs/2026-12-19-mobile-app-design.md` §6.
- **PC:** tray icon (green, amber, red) + window with the same status, voice meters before and after cleanup, "original / clean" compare button, settings and trusted devices.

### Synchronization

- **One owner per value:** every setting and state has exactly one owner that applies it and broadcasts it. The other side sends a *wish*; its screen shows the wish at once and settles on the owner's answer, so there are no conflicts by construction. A wish that is never answered reverts after a short time and says so. The hybrid logical clock stays for clock synchronization and event time stamps only, not for settings. **Planned, not built yet:** the PC broadcasts `PcState`, the phone sends `PhoneWish` and `PhoneState` (protocol minor 3, gated on both sides' `Hello.minor`), with PC-owned mute and noise removal. Until those messages exist the phone applies its own mute, position and cleanup locally (see the mobile app spec §3 C and §13).
- **Common clock:** we synchronize clocks over the connection itself, with an NTP/PTP-style method using several samples and a filter. On a local network the error is **below one millisecond**.
- **Sample-exact audio changes:** mute, profile changes, etc. are scheduled "at instant T" and both sides apply them **on the same audio sample**, with a short fade so there is no click.
- **Visuals:** the meters carry timestamps and the PC draws them aligned with the audio that is actually playing.

Honest caveat: data and audio are synchronized below one millisecond. What is shown on screen depends on the display refresh rate (60–120 Hz, i.e. 8–16 ms), and that is instantaneous to the eye.

### Settings

**Basic** (what everyone sees):
- Mute / **push to talk** (on-screen button or **physical volume button**: works on our mic without configuring anything in Discord)
- Position: Automatic / Ear / In hand / Table / Far away
- Voice cleanup: Natural / Clean / Maximum
- Mic volume
- Hear the computer on the phone: No / Discord only / Everything
- Play through: Automatic / Earpiece / Speaker / Headphones
- Battery: Best quality / Balanced / Save battery

**Advanced** (behind a toggle):
- Show numbers (delay, loss, bitrate)
- Force wifi or cable
- Buffer size
- Trusted devices (view, rename, remove)
- Diagnostic log
- PC: start with Windows, process on CPU or graphics card, language

---

## 8. Troubleshooting assistants

They launch **on their own** when something fails (and also from "Something not working?"). Each check gives a clear sentence and, when possible, a button that fixes it or opens the exact place in the settings.

| Automatic check | What the user sees | Fix |
|---|---|---|
| The phone has no wifi or is on mobile data | "Your phone isn't connected to any wifi." | Button that opens the system wifi panel |
| Phone and PC on different networks (different subnet) | "Your phone and computer are on different networks." | Instructions with a picture |
| Same network but they can't see each other (guest network, router isolation) | "Your router doesn't let your devices talk to each other." | Option 1: "Use a cable". Option 2: **"Create a direct connection"**: the PC turns on its Wi‑Fi hotspot and the phone joins on its own, because the QR carries the network |
| Firewall rule broken or deleted | "Windows is blocking the connection." | "Fix" button (one Windows prompt) |
| VPN active on the phone or PC | "You have a VPN turned on and it may block the connection." | Explanation of how to pause it |
| Virtual microphone not installed | "A piece is missing on your computer." | "Install" button |
| Discord open but not using our mic | "Discord isn't using your phone as its microphone." | Picture with the 3 clicks, or "Do it for me" |
| Discord's noise suppression enabled alongside ours | "Voice cleanup is on twice, it may sound metallic." | Guide |
| HyperOS/MIUI killed the app in the background | "Your phone closed the app to save battery." | Brand-specific guide with screenshots |
| USB cable without data (the connection doesn't appear) | "This cable seems to be charge-only. Try another one." | — |
| USB tethering using mobile data | "Your computer might use your phone's mobile data." | Automatic fix (metric) + warning |
| Bluetooth headphones connected | "With Bluetooth headphones there will be some delay." | Suggest a cable or the earpiece |
| Unstable wifi (high jitter) | "Your wifi is choppy. If your router has a 5 GHz network, connect to it." | — |
| Speech arrives very quiet (below −45 dBFS for 10 s of speech) | "Your voice is arriving very quietly. Move the phone closer to your mouth or take off its case if it covers the microphone." | — |
| The phone's microphone clips (more than 0.1 % of speech samples for 5 s of speech) | "Your voice is arriving distorted. Move the phone a little further away or speak a little more softly." | — |

**"Copy report":** generates a diagnostic report **without personal data** (no public IPs or names) to ask for help.

**Bluetooth as transport:** we do not use it for voice at first. As a "plan C" for when there is neither wifi nor cable, classic Bluetooth (RFCOMM) can be explored: it has plenty of bandwidth for Opus, but more delay, and it requires the Bluetooth permission.

---

## 9. Code architecture

```
/
├─ crates/
│  ├─ proto/        messages, modules, QR format, phase-1 wire format (no I/O)
│  ├─ sync/         shared state, hybrid logical clock, clock synchronization, drift estimation
│  ├─ transport/    phase 1: UDP link + LAN discovery; phase 2: QUIC (quinn + rustls), pairing, mDNS
│  ├─ dsp/          fixed-capacity jitter buffer and the voice chain (RNNoise; DF3 later candidate); later resampling and AEC bridges
│  ├─ engine/       platform-independent sender/receiver pipelines (lock-free SPSC ring), stats,
│  │                acoustic test signal; shared by both apps
│  └─ diagnostics/  assistant checks (platform-independent)
├─ apps/
│  ├─ desktop/      receiver library (`ReceiverHandle`) + console tool (WASAPI via cpal, VB-CABLE, measurements)
│  ├─ pc/           Tauri 2 (Windows): window and tray running the receiver in-process (minimal window: mic
│  │                button with live level, connection bars, settings, pairing QR); loopback later
│  └─ mobile/
│     ├─ rust/      phone engine (cdylib): AAudio capture, UDP sender, clock-sync responder,
│     │             UniFFI API (start / stop / stats); built with cargo-ndk (build-rust.ps1)
│     └─ android/   Gradle project: Kotlin + Jetpack Compose shell. One activity (main screen, settings
│                   and problem pages, permissions on demand) and one foreground service
│                   (type microphone) that owns the Rust engine and the low-latency Wifi lock; a debug-only
│                   developer page; Roborazzi screenshot tests. Later: Google scanner, quick settings tile
├─ design/          the shared design source: tokens.json (colours, type, sizes, motion), icons.json,
│                   logo.json and i18n/{es,en}.json (the strings both apps show)
├─ ui/              desktop frontend (Svelte 5 + TypeScript) for apps/pc
└─ tools/
   ├─ design-tokens/ Rust generator: `cargo run -p design-tokens` writes the files derived from design/,
   │                `-- --check` fails when they are stale (part of /tests). Today it writes the Android outputs
   │                (Tokens.kt, colors.xml, drawables, launcher and notification icons, strings_shared.xml);
   │                the CSS/TS/i18n outputs for `ui/` are planned
   ├─ netsim/       network simulator (loss, jitter, reordering) for tests
   └─ latency-rig/  automatic end-to-end delay measurement
```

**Android is not Tauri** (decided in phase 1, see `docs/superpowers/specs/2026-12-18-phase1-latency-prototype-design.md` §3–4):
capturing the microphone with the screen off needs a foreground service that owns the engine, and most Android-only work
(service, permissions, Wifi lock, scanner, tiles) is Kotlin anyway. Kotlin + Compose draws the few screens; everything
real-time is Rust in the `.so`. Only commands and low-rate state cross the Kotlin ↔ Rust boundary (UniFFI); audio never does.
User-facing Android strings live in `app/src/main/res/values-es/strings.xml` (Spanish, primary) and `values/strings.xml`
(English default); the strings both apps show are written once in `design/i18n/` and generated into `strings_shared.xml`.
The phone UI is a pure `viewOf()` mapping rendered by a few Compose components that take their colours, type and sizes
from the generated `Tokens.kt`.

---

## 10. Development, debugging and tests

**Tools:** stable Rust (rustup), MSVC Build Tools, Bun, Node LTS (Vite and Vitest run on it), Android Studio (SDK + NDK), `cargo-tauri`, `cargo-ndk`, `cargo-nextest`, `cargo-deny`.

**Tests:**
| Type | What it covers | Tool |
|---|---|---|
| Unit | Pure logic of each crate | `cargo nextest` |
| Property | Protocol, jitter buffer, synchronization ("no packet order breaks it") | `proptest` |
| Simulated network | Full sessions with loss, jitter, IP changes, no real network, deterministic | `tools/netsim` |
| "Golden" audio | The DSP chain against reference recordings (noise, echo, vibration) with objective metrics (SNR, STOI) | integration tests |
| Fuzzing | Packet and QR parser | `cargo-fuzz` (on WSL2/Linux) |
| UI | Main flows and copy | Playwright on the frontend |
| End to end | Real PC ↔ phone delay: the PC plays a chirp through the phone's speaker and receives it through its mic | `tools/latency-rig` |

**Debugging:**
- `tracing` throughout the Rust code. Phone logs can be viewed **live from the PC** over the control channel (in developer mode).
- Android: `adb logcat` and the Android Studio profiler. USB debugging is for us developers, never for the user.
- Hidden development panel in both apps: graphs of jitter, buffer level, clock drift and DSP CPU.

**Continuous integration (GitHub Actions):** formatting (`rustfmt`), warning-free `clippy`, tests on Windows and Linux, Android build, `cargo-deny` (licenses and vulnerabilities), and signed release builds when a tag is created.

**Licenses to watch:** Opus (BSD), WebRTC APM (BSD), DeepFilterNet (MIT/Apache), VB‑CABLE (donationware, **not redistributable without a license**).

---

## 11. Phases

1. **Latency prototype:** PC ↔ phone over wifi, without encryption or QR, measure real delay and clock drift.
2. **Easy and secure connection:** QR/App Link, QUIC with pinned keys, mDNS, reconnection, cable mode.
3. **Voice quality:** DSP chain on the PC, profiles, sensors, vibrations.
   *Status (2026-12-19):* **3a done** (PC only): the §5 chain, profiles, the voice stage and thread, `--voice` /
   `--less-delay` / the compare key, `voice-file`, the voice diagnostics, golden tests and the in-process
   end-to-end check; measured in `docs/measurements/2026-12-phase3.md` (+11.0 ms on the in-process path, as
   designed; output-buffer experiment E1 not adopted). **3b implemented:** `MicEvent` sensor events, the automatic
   profile, the phone's sensors and the debug mic-source switch. **Pending:** the on-device run and the listening
   test (plan Task 14).
4. **Speaker mode:** loopback, echo cancellation, earpiece.
5. **Polish for the public:** assistants, guided permissions, copy, settings, UI synchronization, signed installer, Google Play.
6. **Optional:** our own signed driver (mic + speaker with our name), GPU "Studio" mode, Bluetooth as plan C.

## 12. Open risks (to validate in the prototype)

- Does Discord's loopback keep capturing with the PC speaker muted?
- Which mic source sounds better on the 14T Pro (`VOICE_COMMUNICATION` or `UNPROCESSED`)?
- Is the 14T Pro's proximity sensor reliable?
- QUIC congestion control with datagrams on lossy wifi: measure it; if it gets in the way, voice over our own encrypted UDP and QUIC only for control.
- VB‑Audio license for distribution.
- Google Play requirements for new accounts (closed testing period with testers before publishing).
- The `pcphonic.app` domain in the QR is provisional: we need to register our own for App Links.

---

## 13. Modular architecture

PCphonic is not "a mic app": it is **a secure connection between phone and PC** into which modules plug.
Pairing, encryption, reconnection, clock synchronization and the assistants are shared and done only once.

```
              ┌────────────────── one encrypted QUIC connection ──────────────────┐
 Phone        │ Control (reliable) · Mic · Speaker · Video · Gamepad  (real-time) │        PC
              └───────────────────────────────────────────────────────────────────┘
```

- Each module has a fixed `ModuleId` (`crates/proto/src/module.rs`), a delivery mode (reliable or real-time) and a **priority**.
  If the network saturates, the order is: gamepad → control → mic → speaker → video. Video is the first to give up quality.
- Each module is enabled and disabled separately, and only requests its permissions when the user turns it on.
- The common clock (§7) serves all of them: audio and video are aligned by timestamp (lip sync), and gamepad events carry their exact instant.

### Video module (PC ↔ phone)

**Realistic: 20–40 ms end to end over wifi, ~15–25 ms over cable.** Below 1 ms is not physically possible:
the refresh of a 120 Hz display alone is already 8 ms, and capturing, encoding and decoding a frame adds several more.
What does go below one millisecond is the **synchronization** between both sides.

| Step | How | Approx. cost |
|---|---|---|
| PC capture | Windows.Graphics.Capture / Desktop Duplication | ~1 frame or less |
| PC encoding | Graphics card hardware encoder (NVENC, AMF, QuickSync), H.264/HEVC/AV1, low-latency mode, no B-frames, sliced | 2–5 ms |
| Network | QUIC datagrams, FEC, no retransmissions | 1–10 ms |
| Phone decoding | Hardware decoder through NDK `AMediaCodec` (from Rust), low-latency mode | 3–8 ms |
| Display | Direct SurfaceView, no extra composition | up to 1 frame |

On the phone, video is decoded **from Rust with the NDK `AMediaCodec` API straight into the surface of a `SurfaceView`**
that Kotlin hands over once (as an `ANativeWindow`). Frames never cross into Kotlin and Compose is not in the video path:
zero copies, the same "Kotlin shell, Rust engine" split as audio. Not built yet; phase 1 only keeps it possible.

Phone → PC direction (phone camera or screen): MediaCodec encodes and the PC decodes. For the PC to see it as a **webcam**,
Windows 11 allows driverless virtual cameras (Media Foundation virtual camera). To share the phone's screen, Android
asks for the screen recording permission every time: it is a system rule that cannot be avoided.

### Gamepad module

**Phone:** Android reads gamepads connected over Bluetooth or USB (`InputDevice`, button and axis events) **without requesting permissions**.
The full gamepad state is sent on every change (a few bytes), with maximum priority and repeated twice so a loss goes unnoticed.
Rumble in the opposite direction: the PC game requests vibration → the phone makes the gamepad vibrate.

**PC:** for Windows and games to believe a real gamepad is connected, a **virtual gamepad** is needed, and that requires a driver:
- **ViGEmBus**: signed driver that emulates Xbox 360 and DualShock 4 controllers, the de facto standard. It has been **retired** by its author
  (unmaintained), but it still works and can be installed. Quick option for a prototype.
- **Our own driver** (Virtual HID Framework): the same signing effort as our own virtual microphone in phase 6.
  If we do it, it is best to make **a single PCphonic driver package** (mic + speaker + gamepad) so the user sees a single installation prompt.

Expected gamepad delay: 3–10 ms over wifi, 1–3 ms over cable, plus whatever the gamepad's own Bluetooth link to the phone takes (typically 4–8 ms).
Beware of games with anti-cheat: some block virtual gamepads.

### Idea: connecting away from home (to evaluate at phase 2)

- **Goal:** the phone reaches the PC from anywhere with zero user steps: scan the QR once, then it just works at home and away.
  No port forwarding, no UPnP, no fixed IPs, no domains, no accounts.
- **How:** [iroh](https://iroh.computer) over QUIC, dialing by public key. The PC (always on) keeps one outbound connection to a
  relay/rendezvous; the phone always initiates. They hole-punch a direct encrypted path (works through most NATs, CGNAT
  included). If punching fails (symmetric NAT on both sides), the relay forwards the still end-to-end encrypted traffic.
  The PC never listens on the internet, so it exposes no open port.
- **Relays:** start with iroh's public relays; later run our own (open source) as primary with the public ones as fallback.
  Optional BitTorrent DHT publishing as a backup way to find the PC. Check iroh's current docs before relying on any option.
- **Waking the phone:** an empty FCM push as a "doorbell"; the phone then dials the PC. No data in the push.
- **Risks to cover:** device revocation from the other side, single-use short-lived QR, rotating published identifiers so
  the PC's IP changes cannot be tracked, minimal work before authenticating unknown peers.
- **Cost:** away from home adds ~30–80 ms on 4G/5G; voice stays usable, video uses a lot of mobile data.

**Open questions (loose ends), most important first:**

1. **One transport or two.** Phase 2 plans quinn with certificate pinning; iroh uses its own QUIC with public keys as identity.
   Proposal: iroh is the only transport, at home too, so there is one path and one trust model.
2. **QR content changes.** It would carry the PC's public key (plus our relay, if any) and the single-use token instead of the
   certificate fingerprint. The QR is a wire format: version it (`/review-protocol`).
3. **Multiple paths at once** (wifi, USB cable, relay): which one voice prefers and how it switches mid-call without a gap.
   The USB tethering routing rule still applies.
4. **Clock sync over the internet** will not stay below 1 ms; measurements and the jitter buffer must tolerate a worse, variable error.
5. **Away-from-home latency budget** (e.g. voice < 150 ms) and the behavior when traffic goes through the relay.
6. **Network change mid-session** (home wifi → 4G): rely on QUIC migration; the call must not drop and the buffer grows on its own.
7. **Mobile data:** plain-language warning or limit for video outside wifi.
8. **Device revocation:** "forget this computer" on the phone and "forget this phone" on the PC, including when the PC is stolen.
9. **Our own relay:** who runs and pays for it, a no-personal-data logging policy, and behavior when it is down (direct only).
10. **The doorbell needs a sender.** FCM requires a server credential that cannot ship inside the desktop app, so a small
    server appears; phones without Play Services cannot be woken. Alternative: the relay doubles as the doorbell. This partly
    conflicts with "only a blind relay" and must be settled before building.
11. **DHT:** probably unnecessary once relays exist; if kept, publish rotating identifiers.
12. **What the user sees:** "connected from away (may be a bit slower)" and new diagnostics (PC off, no internet, relay
    unreachable), all through `/review-copy`.
13. **PC always reachable:** tray app, start with Windows, no network sleep; tell the user that away from home the PC must stay on.
14. **Dependencies and permissions:** iroh is MIT/Apache; the Firebase SDK must pass `deny.toml`; Android 13+ notification
    permission is requested on use (`/review-permissions`).
15. **Car experiment:** away from the home wifi it inherits relay/4G latency (likely > 200 ms end to end).

Settle first: 1–2 (transport and QR), 10 (doorbell) and 5 (latency budget).

### Extended phases

7. **Gamepad** (prototype with ViGEmBus).
8. **Video PC → phone** (PC screen on the phone, second screen).
9. **Video phone → PC** (phone camera as a webcam).
10. **Our own driver package** unifying mic, speaker and gamepad.

### Experimental idea: PC app on the car screen (Android Auto)

Not a product feature: a personal experiment to try after phase 8.

- **Goal:** show a PC application on the car's screen through Android Auto, with the lowest possible delay.
  Reference car: Cupra Formentor (2025), wired or wireless Android Auto. Its built-in system has no Google Play,
  so nothing can be installed on the car: Android Auto is the only path.
- **Path:** PC capture + GPU encoding (same as phase 8) → wifi → phone decodes with `AMediaCodec` from Rust
  straight into the drawing surface that Android Auto gives to **navigation** apps (Car App Library) → Android Auto
  re-encodes the phone's output and sends it to the car.
- **Expected delay:** ~120–200 ms end to end over wired Android Auto (the phone → car hop is controlled by Google
  and adds ~60–150 ms). Fine for watching an app, noticeable for interaction or games. Wired beats wireless.
- **Safety:** image only while parked; cut it as soon as Android Auto reports the car is moving.
- **Limits:** Google Play would reject a "navigation" app that streams other content, so it needs sideloading and
  Android Auto's developer mode with unknown sources. This conflicts with the "zero weird steps" principle, which is
  why it stays an experiment. Away from home it would depend on the relay-based connection idea above.
- **Better targets if available:** a car with Google built-in (Android Automotive) or an aftermarket Android head
  unit can run the PCphonic app directly and skip Android Auto's re-encoding.
