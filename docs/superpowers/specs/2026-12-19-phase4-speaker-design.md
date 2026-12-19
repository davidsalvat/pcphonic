# Phase 4 — speaker mode: design

Date: 2026-12-19. Status: approved by the controller (the user pre-approved the designs and plans of every phase). Open questions answered by the user the same day (§14).
Scope: phase 4 of `docs/DESIGN.md` §11: the PC's audio (Discord's output, or everything the PC plays) heard on the
phone, with low delay, over the existing encrypted QUIC connection, as the `Speaker` module (`ModuleId` 2, already
reserved in `crates/proto/src/module.rs`). Includes echo handling, routing on the phone (earpiece, loudspeaker,
wired headphones), measurement, failure modes and copy.
Builds on phase 2 (`2026-12-18-phase2-secure-connection-design.md`: QUIC, pairing, datagrams, clock sync) and phase 3
(`2026-12-19-phase3-voice-quality-design.md`: voice chain, `MicEvent`, mic source). Transport, pairing and the Mic
module are not redesigned; the Mic path changes only where §3.c says (the mic source while the phone plays sound).
Planning starts after phase 3 is on `main`.

**Ruling (no physical speakers on the PC):** no test, spike or measurement plays sound through the PC's physical
speakers. PC-side tests render into VB-CABLE ("CABLE Input") or run in-process. **Ruling (sound on the phone):**
anything that makes the phone itself play sound out loud (echo test, acoustic delay test, listening) runs only in a
user-present task, at a volume the user picks. **Ruling (personal data):** what the PC plays (other people's voices
in Discord, the user's media) is personal data: it is never recorded to disk except in the git-ignored measurement
folder for a user-present test, never committed, attached or logged. Process names are matched in memory only and
never logged.

Decisions are written as **Decision: … — why — cost if wrong.** Library facts were checked on 2026-12-19 in the
cargo registry sources (`windows 0.62.0`, `cpal 0.18.2`, `ndk 0.9.0`, `quinn 0.11.12`); Windows and Android platform
behaviour that could not be checked from source is marked *verify* and is a gate in the plan.

---

## 1. Intent, goals, non-goals, anti-goals

**Intent.** In a Discord call the user talks into the phone (phases 1–3) but still hears the call on the PC. Phase 4
closes the loop: the phone becomes the whole headset. The user holds it to the ear like a call, leaves it on the
table on loudspeaker, or plugs headphones into it, and hears Discord (or everything the PC plays) there, with a delay
that keeps a conversation natural, and without the other people in the call hearing themselves back.

**Goals**
1. One choice on the phone, "Oír el ordenador en el móvil: No / Solo Discord / Todo" (`DESIGN.md` §7), and one
   "Sonar por: Automático / Al oído / Altavoz / Auriculares". Nothing to configure on the PC, in Discord or in
   Windows.
2. Delay on calm wifi: speaker path p50 ≤ 65 ms, p99 ≤ 110 ms (§8); over cable p50 ≤ 50 ms. The mic budget of phase 3
   does not get worse with the speaker on (measured, §9).
3. No echo for the other people in the call when the phone plays out loud (earpiece or loudspeaker): the echo that
   reaches Discord is below the "voice very quiet" floor (§9.3 gate).
4. Battery: the phone only receives, buffers and plays. No decoding, no DSP of its own beyond the platform's echo
   canceller (which runs in the vendor's audio DSP, §3.c). When the PC is silent, nothing is sent (§3.f).
5. Everything measurable without the phone is measured in-process or through VB-CABLE, as in phase 3.

**Non-goals (phase 4)**
- Away-from-home (relay) audio: Opus (4d, §3.b) makes it affordable, but the relay is its own phase.
- Bluetooth headphones as a route (they switch the mic too, §3.e); they stay the existing "some delay" diagnostic.
- Windows 10 (user's answer, §14). Process loopback needs Windows 11 (§3.a); Windows 10 gets a plain sentence, not a
  fallback.
- Our own "PCphonic speaker" Windows device (phase 6 driver).
- PC-side echo cancellation with a reference signal (designed as the fallback, §3.c option B; built only if the
  gate of §9.3 fails, as phase 4c with its own spec).
- The Tauri desktop UI (phase 5). The PC stays a console app; its Spanish strings go to `ui/src/i18n/es.json` now.

**Anti-goals (would be a failure even if it "works")**
- The other people in the call hear themselves (echo), even faintly, with the phone at the ear or on the table.
- The user's own voice comes back into their ear with a delay (a feedback loop through the PC: §3.a guard).
- The speaker makes the mic worse: higher mic delay, more mic loss, or a glitch on the mic when the speaker starts or
  stops (other than the documented mic-source switch, §3.c).
- Anything plays out loud on the PC in a test, or the phone suddenly plays loud through the loudspeaker (headphones
  unplugged mid-call must never move the sound to the loudspeaker: §7.4).
- Any allocation, lock, log or I/O on the phone's output callback or on the PC's loopback capture thread.
- A permission dialog, Windows prompt or Discord setting the user must touch to turn the speaker on.

---

## 2. What exists today (findings that shape the design)

- `ModuleId::Speaker = 2`, real-time delivery, priority 3 (after Mic) already exist (`crates/proto/src/module.rs`).
- Datagrams are `module u8, kind u8, body` with no per-datagram version; the `Hello.minor` (now 1) gates new kinds
  (`crates/proto/src/datagram.rs`, `version.rs`). Mic frames are PCM i16 mono, 480 samples (10 ms at 48 kHz),
  985 bytes with the 25-byte header; both sides refuse a path whose `max_datagram_size()` is under
  `MIN_MIC_DATAGRAM = 985` (`transport/src/server.rs`, `mobile/rust/src/net.rs`).
- Control messages: `ModuleOpen` (phone → PC: module, sample rate, samples per frame, codec), `ModuleState`
  (PC → phone: Open, Busy, Closed, Unsupported), TLV bodies so a later minor can append fields
  (`crates/proto/src/control.rs`). The phone closes a module by sending `ModuleState { module, Closed }` itself
  (`PhoneSession::close_mic`); the Speaker uses the same message (§5).
- The transport server is wired to the Mic only: `PC_MODULES` is a constant (`0b11`), any non-Mic `ModuleOpen` is
  answered `Unsupported`, `deliver` drops non-Mic datagrams, and the one hook is the `MicSink` trait. Fast clock pings
  go to the phone that owns the Mic (`transport/src/server.rs`). §6.0 decides how the Speaker plugs in.
- The mic preset is fixed when the phone engine starts (`EngineConfig.input_preset` → `CaptureMic::new`); capture is
  only reopened on reconnect, with the same preset. Switching the source mid-session is new code, and the one
  recorded in-session switch (phase-3 device run 1, debug selector) ended with the phone disconnecting, cause unknown.
- QUIC config: datagram send buffer 4 400 bytes with drop-oldest (a stall costs old audio, never delay), receive
  buffer 64 KiB, Cubic with a 64 KiB window floor, initial MTU 1 200 (`transport/src/config.rs`,
  `congestion.rs`). These are per connection and per direction: the speaker's frames go PC → phone, the mic's
  phone → PC, so they never share a send queue.
- `crates/dsp`: `JitterBuffer` + `Playout` (adaptive target from arrival spread, drift correction by one sample per
  interval, shedding, base 2 frames, max 14 frames) are platform-independent and allocation-free; today they run in
  the PC's output callback. `crates/sync`: `ClockSync` (offset from ClockPing/Pong) and `DriftEstimator`.
- `crates/engine::sender` (CaptureSide → ring → SendSide) builds 985-byte Mic datagrams from arbitrary bursts.
  `engine::receiver` is the Mic path with the voice stage; it is measured and is not touched by this phase.
- Phone: AAudio capture through `ndk 0.9` (`mobile/rust/src/capture.rs`), a send thread, a tokio net thread that
  already reads datagrams (clock pings). Kotlin: one activity, one foreground service `MicService` of type
  `microphone`, a `WIFI_MODE_FULL_LOW_LATENCY` lock while streaming.
- `ndk 0.9` `AudioStreamBuilder` has `direction`, `performance_mode`, `sharing_mode`, `usage`, `content_type`,
  `input_preset`, `session_id`, `frames_per_data_callback`, and the stream has `timestamp(clock)`,
  `frames_written`, `x_run_count`: everything the output path needs.
- `windows 0.62` exposes `ActivateAudioInterfaceAsync`, `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`,
  `AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS`, `PROCESS_LOOPBACK_MODE_{INCLUDE,EXCLUDE}_TARGET_PROCESS_TREE` and
  `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`. `cpal 0.18` does endpoint loopback (an input stream on an output device,
  `AUDCLNT_STREAMFLAGS_LOOPBACK`) but not process loopback.
- **Device run 2 (D7):** on real wifi the phone's network delay flips every few seconds between ~4 ms and ~55 ms, and
  frames arrive in clumps; the PC's jitter buffer then holds 8–13 frames and the mic total goes from ~85 to ~195 ms.
  The suspected cause is power save on the phone's radio, which buffers **the PC → phone direction at the access
  point** — exactly the direction the speaker uses. The speaker will see the same clumping (§10 R1), and it may
  also change it: a steady 100 datagrams/s downlink may keep the radio awake (§9.4 measures both).

---

## 3. Approaches and decisions

### 3.a Where the PC's audio is captured

| Option | Discord only | Everything | Format | Feedback-loop risk | Cost |
|---|---|---|---|---|---|
| A. A second virtual cable: Discord's output set to it, we capture it | yes | no | ours | none | the user changes Discord's output; VB-CABLE's free version has one cable (ours is the mic) → a second paid driver or phase 6 |
| B. Endpoint loopback (cpal) of a chosen render device (default speakers) | no (everything on that device) | yes | device mix format (44.1/48/96 kHz, 2–8 ch): resampler needed | if the default device is "CABLE Input" we capture our own mic | small; works on Windows 10 |
| **C. Process loopback** (`VAD\Process_Loopback`): include Discord's process tree, or exclude our own tree | **yes** | **yes** (exclude PCphonic) | **we ask for 48 kHz i16** and Windows converts | **none by construction**: "Everything" excludes our own process, which is the one writing the mic into CABLE Input | own WASAPI code (`windows` crate, `unsafe` in `apps/desktop`); Windows 11 only |

**Decision: C, process loopback, for both choices.** "Solo Discord" = `INCLUDE_TARGET_PROCESS_TREE` of Discord's root
process; "Todo" = `EXCLUDE_TARGET_PROCESS_TREE` of our own process. — why: one capture path serves both choices,
follows Discord whatever output device it uses, needs no change in Discord or Windows, asks Windows for exactly
our format (no resampler on the PC either), and cannot loop the user's own voice back because our process is the
only one rendering the mic. — cost if wrong: if process loopback misbehaves on real machines (§10 R3), fall back to
B for "Todo" only (cpal loopback of the default device, refusing a VB-CABLE device, plus a resampler); that is a
contained change in `apps/desktop`.

Facts to **verify** in the gate (plan Task 1), each with what happens if it is false:
1. Minimum Windows build. Microsoft documents build 20348; consumer Windows 10 (19045) lacks it, Windows 11 has it.
   We check the build at run time and say "Para oír el ordenador en el móvil hace falta Windows 11." on older ones.
2. `GetMixFormat` is not available on a process-loopback client; `Initialize` takes our format with
   `AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`.
   *Verify* that a **mono** 48 kHz i16 request is accepted and down-mixes; if not, ask for stereo and average the two
   channels in the capture thread (no allocation).
3. *Verify* event-driven mode delivers 10 ms packets and that `GetBuffer`'s QPC position is valid; if the QPC
   position is zero or bogus, stamp the packet with read time minus the buffered frames (as phase 1 did for input).
4. *Verify* what a process with nothing playing delivers (no packets, or silent-flagged packets). Both are handled
   (§3.f).
5. *Verify* whether muting the PC's default render endpoint (`IAudioEndpointVolume::SetMute`) also silences process
   loopback. This decides goal "no double sound" (§6.4): if loopback is unaffected, 4b adds "mute the computer while
   you hear it on the phone"; if it is affected, the phone app suggests turning the PC down instead.
6. Discord's root process: the Discord family of executables (stable, PTB, Canary) runs several processes; the audio
   is rendered by a child. Including the **root's tree** must capture it; *verify* with a real Discord install
   (the user's; read-only, no call needed: Discord's notification sounds or its voice settings "Let's check" test
   render audio — the builder asks the controller before touching Discord).

The gate runs on the development PC with **VB-CABLE only**: a helper process (the desktop binary in a test mode)
renders a quiet tone into "CABLE Input", and the spike captures it by including the helper's PID, and again by
excluding another PID. Nothing reaches a physical speaker. Because "CABLE Output" is the user's Discord mic, the
spike runs only while Discord is closed (checked by process name; if Discord is open the builder asks the
controller).

### 3.b Codec and frame

| Option | Bitrate | Datagram (10 ms) | Codec delay | Loss | Dependencies |
|---|---|---|---|---|---|
| **PCM i16 mono, 480 samples** | 788 kbit/s | 985 bytes (same as Mic) | 0 | jitter buffer + silence (no PLC) | none |
| PCM i16 stereo, 480 | 1.58 Mbit/s | 1 945 bytes: over the 1 200-byte minimum MTU | 0 | same | none; needs 5 ms frames (200 datagrams/s) |
| Opus, `RESTRICTED_LOWDELAY` (CELT only), 10 ms, 256 kbit/s stereo | 0.26 Mbit/s | ~345 bytes | 2.5 ms lookahead + 10 ms frame | built-in PLC (no in-band FEC: FEC needs SILK, which this mode excludes) | libopus (C) for Windows and Android (cargo-ndk), decode on the phone |

**Decision: PCM i16 mono, 48 kHz, 480-sample frames, the Mic format mirrored.** — why: zero codec delay, no C
dependency to build for two platforms, no decoding on the phone (battery goal 4), and the same 985-byte datagram
the path is already checked for. On a LAN 0.8 Mbit/s is noise; airtime and radio wake-ups are set by the 100
datagrams/s, which Opus would not change. Discord's voice is effectively mono. — cost if wrong: music and games in
"Todo" lose stereo; away-from-home audio needs ~0.8 Mbit/s of mobile data. Both are covered later by a codec value
already reserved: `CODEC_OPUS = 1` (named in `proto`, refused by `ModuleOpen` until implemented), so adding Opus is a
minor bump, not a redesign.

**Ruling after the user's answer (Q1: "the most professional", stereo is wanted): 4d adds Opus stereo right after
4a and makes it the default for both sources.** 4a keeps PCM mono so the pipeline, the echo gate and the delay are
proven with nothing else moving; 4d then swaps the codec behind the same frame header:
- Opus `RESTRICTED_LOWDELAY` (CELT only, 2.5 ms lookahead), 48 kHz stereo, 10 ms frames (480 samples per channel),
  constrained VBR at 256 kbit/s (transparent for music; ~345-byte datagrams, far under the MTU), complexity 10 on the
  PC (it is the PC's CPU). No in-band FEC (CELT has none); lost frames are concealed by the decoder's PLC (1–5
  frames), which replaces the silence PCM leaves.
- The phone decodes off the output callback, in a decode step between the net thread's ring and the playout's ring
  (a 10 ms CELT frame decodes in roughly 0.1 ms on a current ARM core; measured in 4d). PLC needs the decoder, so for
  Opus streams the decode step, not `Playout`, turns a gap of 1–5 frames into concealed frames.
- Stereo is played as stereo only where Android keeps it: the headphones route (see §3.e, 4d). The earpiece and the
  loudspeaker in communication mode are mono paths; there the decoder is created with one output channel and Opus
  down-mixes (no extra work).
- PCM mono stays in the protocol as the fallback when Opus fails to initialise on either side, and for tests.
- `ModuleOpen` gains a `channels u8` TLV tag in minor 2 already (absent = 1; until 4d only 1 is accepted), so 4d needs
  no protocol bump: it only starts accepting `codec = 1, channels = 2`.
- Added delay: +2.5 ms (lookahead) + decode; the budget of §8 keeps its numbers (the 2.5 ms fits the capture row's
  range), and 4d re-measures method S.
- Battery: decoding costs a little CPU on the phone, radio airtime falls by two thirds; the §9.4 battery run is
  repeated in 4d and must stay within 5 % of 4a's mic + speaker figure.

Down-mix: `(L + R) / 2` in i32, then saturate to i16 (no gain change, no limiter: the PC mix is already limited by
Windows; a saturation counter is published).

### 3.c Echo: the phone's mic hears the phone's speaker

When the phone plays the call out loud, its mic picks it up, the PC forwards it to Discord, and the other people hear
themselves about 200–400 ms later. Three ways to remove it:

| Option | Where | Reference alignment | Battery | Quality risk | Effort |
|---|---|---|---|---|---|
| **A. Platform echo canceller**: mic `input_preset(VoiceCommunication)` in `MODE_IN_COMMUNICATION`, output `usage(VoiceCommunication)` | phone, **in the vendor's audio DSP** | exact (the HAL sees what it plays) | near zero (DSP, not app CPU) | the vendor's processing on the mic: phase 3's listening test ranked `VOICE_COMMUNICATION` below the raw source | small: Kotlin audio mode + one preset |
| B. AEC3 on the PC with the reference | PC (`webrtc-audio-processing`) | hard: the echo path includes downlink jitter buffer, drift correction (dropped/repeated samples), output, acoustics, capture, uplink jitter buffer; it moves whenever either playout adapts. Needs the phone's per-frame play-time reports (§5, which we send anyway) and a delay-tracking AEC | zero on the phone | misalignment during D7 clumping (the downlink depth changes by 50–100 ms in seconds) → echo leaks exactly when the network is bad | large: C++ dependency on Windows, alignment logic, tests |
| C. AEC3 on the phone (`webrtc-audio-processing` via cargo-ndk) | phone app CPU | exact | measurable CPU on the phone every 10 ms | low | large: C++ build for Android, real-time integration |

**Decision: A, the platform echo canceller, whenever the phone plays out loud (earpiece or loudspeaker); the raw
source otherwise.** — why: it is the only option that is both exactly aligned and free for the battery: the
cancellation runs in the audio DSP that also plays the sound, which is what `DESIGN.md` §5 asked for ("on the phone,
where we know precisely when each sample plays") without spending app CPU (§6, battery principle). B looks like the
battery-friendly choice but fails exactly in our measured weak spot (D7 clumping moves the echo path by tens of ms in
seconds). C costs CPU on every frame and a C++ build. — cost if wrong: if the 14T Pro's canceller leaves audible echo
(§9.3 gate fails), phase 4c builds B on the PC, using the `SpeakerReport` play times already in the protocol; no
protocol change.

Consequences, decided here:
- **Mic source rule** (extends phase 3 §8 3b.4): the Mic uses the raw source (`UNPROCESSED`, else
  `VOICE_RECOGNITION`) unless the Speaker module is playing through the earpiece or the loudspeaker; then it uses
  `VOICE_COMMUNICATION`. Wired headphones keep the raw source (no acoustic path). The rule lives in Rust
  (`mic_preset(playing, route)`); Kotlin reports the route. `EngineConfig.input_preset` becomes "the preset when the
  phone is not playing out loud" (the debug selector still sets it, debug builds only).
- **Switching the source mid-session is new code** (§2): the engine closes and reopens the capture stream with the
  new preset on the capture's own control path, waits for a pause in speech (300 ms, at most 2 s) before switching,
  and the PC sees it as a sequence restart (existing rule). Because the last in-session switch disconnected the phone,
  the switch has its own host tests and a device check (plan Tasks 7 and 12).
- **The capture is pinned to the phone's built-in mic** (`device_id` of the `TYPE_BUILTIN_MIC` device, passed by
  Kotlin): in communication mode Android otherwise moves capture to the call device, so a wired headset with a mic
  would silently become the microphone, and the phase-3 posture and proximity profiles assume the phone's own mic.
  *Verify* on the device that `UNPROCESSED` with an explicit built-in device is honoured in communication mode.
- The phone tells the PC which source is live with a new `MicEvent` kind 4 `MIC_SOURCE` (value 0 raw, 1 voice
  communication). **The PC voice chain follows the source:** raw → the configured chain (phase 3); voice
  communication → the "less delay" setting (no RNNoise removal: the phone's call processing already suppresses noise,
  and phase 3's listening test ranked `VOICE_COMMUNICATION` + full chain last in the quiet room), with the leveler,
  EQ and limiter kept, and separate leveler state per source. This saves the 10 ms of RNNoise exactly when the
  speaker is on. Task 12's listening step compares it with the chain off for this source.
- The capture stream is opened with a session id (`session_id(Some(Allocate))`), handed to Kotlin, which checks
  `AcousticEchoCanceler.isAvailable()` and, when the HAL does not apply AEC by default for the preset, creates and
  enables it on that session. The engine reports `aec_active` in its stats (counted, shown only in Advanced).
- Discord's own "echo cancellation" setting may also act (it uses what Discord plays as its reference). It is not
  relied on: its delay range and behaviour are Discord's, and it adds nothing when ours works.

### 3.d The downlink on the phone: reuse, not a copy of the Mic receiver

**Decision: a new, small `engine::downlink` (net side → SPSC ring → audio side owning a `JitterBuffer` + `Playout`),
reusing `crates/dsp`, `engine::seq`, `engine::frame` and `engine::stats`, and leaving `engine::receiver` (the Mic
path) untouched.** — why: the Mic receiver carries the voice stage, `MicEvent` handling and phase-3 measurements;
generalising it would put a measured real-time path at risk for no user benefit. The downlink needs only the
platform-free parts. — cost if wrong: some duplication between `receiver` and `downlink` (estimated < 150 lines),
to be extracted later once both are stable.

The same applies on the PC: the loopback capture feeds `engine::sender::CaptureSide` (made module-generic: it already
builds frames from arbitrary bursts), and a new `SendSide::next_speaker_datagram` builds Speaker frames next to
`next_mic_datagram` (`next_datagram` is taken: it writes the phase-1 wire format).

### 3.e Routing on the phone

| Route | How (Kotlin) | Output usage | Mic source (§3.c) |
|---|---|---|---|
| Al oído (earpiece) | `MODE_IN_COMMUNICATION` + `setCommunicationDevice(TYPE_BUILTIN_EARPIECE)` (API 31+; API 29–30: `isSpeakerphoneOn = false`) | `VoiceCommunication` | voice communication |
| Altavoz (loudspeaker) | same, `TYPE_BUILTIN_SPEAKER` (API 29–30: `isSpeakerphoneOn = true`) | `VoiceCommunication` | voice communication |
| Auriculares (wired or USB headset) | same, the wired/USB device | `VoiceCommunication` | raw |
| Automático | headphones if connected; else earpiece while the proximity sensor says near, loudspeaker when far (hysteresis: near → earpiece at once, far → loudspeaker after 1 s far) | | follows the route |

**Decision: always communication mode with `VoiceCommunication` usage while the speaker plays.** — why: the earpiece is
only reachable in communication mode, and the platform echo canceller (§3.c) needs it. — cost if wrong: music in
"Todo" may sound a little "phone-like" (the vendor's call processing on the output). Revisit with Opus/stereo.

- **Bluetooth headsets are not a route in phase 4.** In communication mode a Bluetooth headset becomes the call device
  for both directions: the mic would silently move to the headset's narrowband mic. If one is connected, Automático
  ignores it and the existing diagnostic ("Con auriculares Bluetooth habrá algo de retraso.") is replaced by a
  speaker-specific sentence (§11). *Verify* on the device that the default communication device does not jump to a
  connected Bluetooth headset while we set the device explicitly.
- **Audio focus:** `AUDIOFOCUS_GAIN` with `USAGE_VOICE_COMMUNICATION` while the speaker plays. Loss (a phone call):
  stop the output stream, keep the module open, resume on gain.
- **Headphones unplugged** (`ACTION_HEADSET_PLUG` / `AudioDeviceCallback` removal): switch to the earpiece, never the
  loudspeaker, and keep playing. In Automático the next proximity "far" may then move it to the loudspeaker only after
  the 1 s hold and only if the user picked Automático.
- **Proximity:** while the earpiece route is active, a `PROXIMITY_SCREEN_OFF_WAKE_LOCK` (covered by `WAKE_LOCK`, no
  dialog) turns the screen off at the ear, like a call.
- **Volume keys control the volume while the speaker plays** (user's answer, Q2; Android does this in communication
  mode). Push-to-talk on a volume key (`DESIGN.md` §7) is available only while the speaker is off; with the speaker
  on, push-to-talk is the on-screen button.
- **4d, headphones in stereo:** the headphones route leaves communication mode (`MODE_NORMAL`, output
  `usage(Media)`, `content_type(Music)`, 2 channels), because communication mode is a mono call path. No echo path
  exists with headphones, so nothing is lost; the capture stays pinned to the built-in mic with the raw source
  (§3.c). Switching between headphones and earpiece/loudspeaker reopens the output stream (a route change, not
  mid-word: the same pause rule as the mic source switch).

### 3.f Silence: send nothing when the PC is silent

**Decision: the PC stops sending after 300 ms below −70 dBFS (or with no loopback packets), sends a `SpeakerIdle`
datagram three times, and restarts with a fresh sequence anchor when sound comes back.** — why: in a call most of the
time nobody is talking to you; 100 datagrams/s of zeros keep the phone's radio and CPU awake for nothing (battery
goal 4). — cost if wrong: the first frame after idle waits for the base target (20 ms) before playing; word onsets
are not cut because the gate opens on the first frame above −70 dBFS, with no attack time.

- The gate is on the PC (`engine::sender` gains an idle gate, allocation-free): open at once on any frame whose peak is
  above −70 dBFS; close after 30 frames below. A frame with no loopback data is a silent frame.
- `SpeakerIdle { next_seq }` tells the phone that a gap is silence, not loss: the phone's playout plays out what it
  holds, then outputs silence without counting underruns or losses, and re-anchors on `next_seq` (no 1 s resync
  wait). If all three idles are lost, the existing resync rule (a frame 100 frames ahead re-anchors) still recovers;
  the gap is then counted as lost (visible in stats, harmless to the ear).
- The arrival-spread estimate of the playout survives idle (the network does not change in a pause).
- The phone keeps the AAudio output stream open while idle (reopening costs 50–100 ms and a click risk); it writes
  silence. *Measure* the phone's current with the stream open and idle (§9.4); if it costs, pause the stream after
  10 s idle and accept the restart.

### 3.g Clock drift and jitter buffer

- The PC sends at the loopback's clock (the PC audio engine); the phone plays at its DAC clock. The phone's
  `Playout` corrects by dropping or repeating one sample per `correction_interval`, exactly as the PC does for the Mic
  (phase 1 measured ~±20 ppm; one sample per 1 000–2 400 is inaudible on speech and acceptable on music).
- The phone keeps a `DriftEstimator` on `(arrival time, PC capture time)` for the report (Advanced only).
- **Base target 2 frames (20 ms), adaptive up to 14 (140 ms)**, the same `Playout` constants as the Mic. D7 clumps
  will raise the target; the existing fast drain brings it down when the clumps stop. No new constants until the
  device run shows a reason (the plan's device task compares them).
- The output callback on the 14T Pro will be a burst of 96–192 frames (2–4 ms); `Playout::fill` takes any length. The
  depth smoothing is per output sample, so its time constant does not depend on the burst size.

### 3.h Priority against the Mic

The Mic and the Speaker travel in opposite directions: they share no send queue, no congestion window and no thread.
What they do share is the wifi air, the phone's CPU and the phone's net thread.

**Decision: the Mic wins every shared resource.** — why: the user's voice in Discord is the product's first job;
`ModuleId::priority` already orders Mic (2) before Speaker (3). — cost if wrong: on a very bad link the speaker
degrades first (more buffering, dropped frames), which is the intended order.
- Phone threads: the output callback is a separate AAudio stream; the net thread only copies a frame into the
  downlink ring (no work proportional to anything but 960 bytes); the send thread is untouched.
- Air: 0.8 Mbit/s each way is far below any wifi link; no shaping.
- PC: the PC's 4 400-byte datagram send buffer now holds Speaker frames and the once-a-second ClockPing. Drop-oldest
  could drop a ping during a stall; sync takes the best of many samples, so this costs nothing. Unchanged.
- If the phone's measured mic stats get worse with the speaker on (§9.2 gate), the first lever is the phone's net
  thread (move downlink reads to their own task), not the Mic.

---

## 4. Architecture and data flow

```
PC                                                                                         Phone
──                                                                                         ─────
Discord / all apps (except PCphonic)
  │ process loopback (WASAPI, 48 kHz i16 mono, event-driven, 10 ms packets)
  ▼
pcphonic-speaker thread (MMCSS "Pro Audio")
  CaptureSide.push_samples(packet, qpc_time_us)        ── SPSC ring (frames) ──►
  idle gate (−70 dBFS, 300 ms)                                                         
pcphonic-speaker-send thread (unparked per frame)
  SendSide → Speaker Frame datagram (kind 0, 985 B) ──► QUIC (PC→phone) ──► net thread (tokio)
  SpeakerIdle (kind 2, ×3)                                                     DownlinkNet: classify seq, copy
                                                                                 ── SPSC ring ──► AAudio output callback
                                                                                 DownlinkAudio: JitterBuffer+Playout.fill
                                                                                 (earpiece / loudspeaker / headphones)
PC stats  ◄── SpeakerReport (kind 1, every 10th frame played) ◄── net thread ◄── atomics from the callback
ClockSync (existing ClockPing/Pong) maps phone times to PC time
```

- Opening: the phone sends `ModuleOpen { module: Speaker, 48 000, 480, PCM, source }` when the user picks "Solo
  Discord" or "Todo". The PC answers `ModuleState { Speaker, Open }` once the loopback client is running, or
  `Unsupported` (Windows too old, or the PC has the module disabled), or `Closed` with a reason tag (Discord not
  running, §5). A second `ModuleOpen{Speaker}` with another source switches source without closing the stream on the
  phone (the PC swaps the loopback client; the phone sees an idle, then a new anchor).
- Closing: the phone sends `ModuleState { Speaker, Closed }` ("No"), as it already does for the Mic, or the
  connection ends. The PC stops the loopback client
  within 100 ms.
- 4a: only the phone that owns the Mic gets the speaker; any other phone gets `Busy`.
- **4b, several phones listen** (user's answer, Q3): up to 4 trusted, connected phones can listen at once. The PC
  runs one loopback client per source (two at most: Discord and everything), encodes each frame once and sends the
  same datagram to every listener of that source; each listener has its own sequence anchor only through idle
  (idle is per source, so all listeners of a source see the same sequence). Reports, stats and the 4-listener limit
  are per phone; a fifth gets `Busy`. Listening without owning the Mic needs the speaker-only session (§7.2), so it
  comes after it. **Echo:** a listener that is not the mic phone cannot cancel its sound from the mic phone's
  microphone; when such a phone plays on its loudspeaker it shows once "Si este móvil está cerca del que usas para
  hablar, los demás podrían oírse." (earpiece and headphones need no warning).

---

## 5. Protocol (minor 2) — `/review-protocol`

All additions are gated by `PROTO_MINOR = 2`; the major (ALPN `pcphonic/2`) does not change. A side sends Speaker
traffic only when the other side's `Hello.modules` has bit 2 set **and** its `Hello.minor ≥ 2`
(`SPEAKER_MIN_MINOR = 2`, with a `const fn peer_takes_speaker(minor, modules)` like `pc_takes_mic_events`). An older
peer never receives any of it.

**Datagrams (module 2 Speaker):**

| kind | direction | body (little-endian) | length |
|---|---|---|---|
| 0 Frame | PC → phone | `seq u32, capture_time_us u64, send_time_us u64, codec u8, samples u16`, payload | 25 + payload (985 for PCM 480) |
| 1 SpeakerReport | phone → PC | `seq u32, arrival_time_us u64, play_time_us u64, depth_frames u8, lost u32, underruns u32, late u32` | 2 + 33 = 35; longer accepted (fields appended later) |
| 2 SpeakerIdle | PC → phone | `next_seq u32, send_time_us u64` | 2 + 12 = 14; longer accepted |

- Frame: the same header and length rules as the Mic frame (PCM: payload exactly `samples × 2`, `samples ≤ 480`);
  `capture_time_us` is on the **PC** clock (the first sample at the loopback), `send_time_us` on the PC clock.
  Decoding shares the Mic header code (a `FrameHeader` type used by both modules; the wire bytes do not change).
- SpeakerReport: sent by the phone every 10th frame played (10 per second while playing, none while idle).
  `seq` = a frame that just started playing; `arrival_time_us` = when that frame reached the phone's net thread and
  `play_time_us` = when its first sample reaches the DAC (from `AAudioStream_getTimestamp(CLOCK_MONOTONIC)` and
  `frames_written`), both on the **phone** clock; counters are cumulative since `ModuleOpen` and wrap.
  It feeds the PC's measurement (§9) and, in 4c, the reference alignment.
- SpeakerIdle: repeated 3 times, 10 ms apart; repeats are identical, so duplicates are harmless.
- Each side counts and drops a Speaker datagram of a kind it does not expect in its direction.

**Control:**
- `ModuleOpen`: new optional TLV tag `source u8` (0 Discord, 1 everything; unknown values → `Closed` with reason
  `SourceUnsupported`). Absent tag on a Speaker open = Discord. Mic opens never carry it. The PC validates
  `sample_rate = 48 000`, `samples_per_frame = 480`, `codec = PCM` and answers `Unsupported` otherwise.
- `ModuleOpen`: new optional TLV tag `channels u8` (absent = 1). 4a accepts only 1; 4d accepts 2 with `codec = 1`
  (Opus). For Opus, the frame header's `samples` is samples per channel and the payload is the Opus packet.
- No new message type: the phone closes the Speaker with `ModuleState { Speaker, Closed }`, the existing phone → PC
  use of `ModuleState` (`PhoneSession::close_mic`). It is only sent to a PC that opened the Speaker.
- `ModuleState` for Speaker gains an optional TLV tag `reason u8`: 0 none, 1 Discord not running, 2 Windows too old,
  3 capture failed, 4 source unsupported. Values never reused; unknown values are shown as the generic failure.
- `MicEvent` kind 4 `MIC_SOURCE` (value 0 raw, 1 voice communication), sent on every capture (re)open while the
  peer's minor ≥ 2.
- `proto` names `CODEC_OPUS = 1` (reserved; refused until implemented).

**Minimum path size:** unchanged (985). The phone already refuses a path under 985 bytes for the Mic; the PC applies
the same check before opening the Speaker.

Review focus for `/review-protocol`: version gating in both directions (phone minor 2 + PC minor 1, and the reverse),
unknown kinds and tags ignored, no allocation in datagram decode, fuzz targets extended (`cargo-fuzz` on WSL2 when
available, proptest round-trips always), values recorded in the `proto` docs and never reused.

---

## 6. PC side (`apps/desktop`, `crates/engine`)

### 6.0 How the Speaker plugs into the transport server (`crates/transport/src/server.rs`)

**Decision: a small per-module registry in the server instead of a second Mic-shaped special case.** — why: CLAUDE.md
principle 7 ("a new feature does not touch transport") is only true after transport stops naming the Mic; the
Speaker is the second module and the right moment, and video and gamepad would otherwise each add another special
case. — cost if wrong: one larger refactor of `server.rs` now (queue, reservation and its tests), done behind the
existing Mic tests, which must pass unchanged.
- `PC_MODULES` becomes the runtime set of registered modules (Control always; Mic when a `MicSink` is registered;
  Speaker when a speaker handler is registered **and** the Windows build supports process loopback).
- `ModuleOpen` and phone → PC `ModuleState` are routed to the module's handler; an unregistered module still gets
  `Unsupported`. `deliver` dispatches datagrams by module to the handler; Mic behaviour (owner, single sink, `Busy`,
  fast pings to the Mic owner) is unchanged.
- The Speaker handler gets a send handle for its owner's connection (`send_datagram` to that phone only), and the
  owner must be the phone that owns the Mic (§7.2); otherwise the open is answered `Busy`.
- `MicSink` stays as the Mic handler's interface so phase-3 code and tests keep compiling.

### 6.1 Loopback capture (`apps/desktop/src/speaker/loopback.rs`)
- Own WASAPI code via the `windows` crate (`unsafe` isolated in this file, each block commented, as `cable.rs` and
  `devices.rs` do). `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, IAudioClient, params)` with a
  completion handler; `Initialize(SHARED, LOOPBACK | EVENTCALLBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY, 20 ms,
  48 kHz i16 mono)`; one `pcphonic-speaker` thread waits on the event, reads packets with `GetBuffer`, down-mixes if
  needed (§3.a fact 2) and calls `CaptureSide::push_samples(samples, capture_time_us)`.
- Real time: the thread is registered with MMCSS "Pro Audio" (`AvSetMmThreadCharacteristicsW`, as cpal does) and
  allocates nothing after start; errors are atomics read by the control thread, never logs from the loop.
- The process target: "Solo Discord" finds the root of the Discord process family (stable, PTB, Canary executables)
  with a ToolHelp snapshot (`CreateToolhelp32Snapshot`, parent PID). If none, `ModuleState{Closed, reason 1}`; the PC
  re-checks every 2 s and, when Discord appears, opens the loopback and sends `Open` (an unsolicited `Open` for an
  already-requested module, as the Mic does). If Discord restarts, the loopback client ends (*verify* how: an error
  from `GetBuffer`/`AUDCLNT_E_DEVICE_INVALIDATED`, or silence): the PC re-finds the root every 2 s while idle and
  re-activates when the PID changed.
- "Todo" excludes our own process tree (`GetCurrentProcessId()`).
- Windows build check at start (`RtlGetVersion` or the registry `CurrentBuildNumber`); below the verified minimum the
  module is advertised as not supported (`Hello.modules` bit 2 clear) and the phone shows the Windows 11 sentence.

### 6.2 Send path (`crates/engine`)
- `engine::sender` gains `SendSide::next_speaker_datagram(now_us, out)` next to `next_mic_datagram`, sharing one
  private frame writer (the Mic call keeps its name and bytes; a test pins the Mic datagram byte-for-byte).
- `engine::sender::IdleGate` (§3.f): allocation-free, decides per frame "send", "send idle ×3", or "nothing".
- A `pcphonic-speaker-send` thread (unparked by the capture thread per frame, as the phone's send loop) calls
  `conn.send_datagram`. The PC's `run` keeps one per session.

### 6.3 Stats and console (`engine::stats`, `apps/desktop/src/run.rs`, `report.rs`)
- New atomics: speaker frames sent, idle transitions, loopback packets, loopback discontinuities
  (`AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY`), down-mix saturations, and, from `SpeakerReport`: phone lost, underruns,
  late, depth, and the per-stage delays of §9.1.
- `run --speaker discord|all` (development flag: lets the PC offer the module without a phone UI) and a one-line
  console status every second, English, numbers allowed (developer tool). The report/CSV gains speaker columns.

### 6.4 Not hearing it twice (4b, decided by gate fact 5)
- If process loopback is unaffected by the endpoint mute: an option "Silenciar el ordenador mientras lo oyes en el
  móvil", changeable on the phone. **Default (user's answer, Q5: it depends on the previous session):** the PC
  remembers the last choice in its settings; the first time it is on (the phone is the headset, hearing the call
  twice is never wanted). It is implemented on the PC with `IAudioEndpointVolume` on the default
  render endpoint: remember the previous mute state, mute when the speaker starts playing, restore when it stops.
  The previous state is written to the app's state file first, so a crash is repaired at the next start. Never
  touches "CABLE Input" (the mic sink).
- If it is affected: no mute; the phone shows once "Baja el volumen del ordenador para no oírlo dos veces."

---

## 7. Phone side (`apps/mobile/rust`, `apps/mobile/android`) — `/review-permissions`, `/review-realtime`

### 7.1 Rust engine
- `playback.rs`: AAudio output via `ndk 0.9`: `direction(Output)`, `performance_mode(LowLatency)`,
  `sharing_mode(Exclusive)` (falls back to shared; the granted mode is reported like the capture's),
  `format(I16)`, `channel_count(1)`, `sample_rate(48 000)`, `usage(VoiceCommunication)`,
  `content_type(Speech)`, a data callback that runs `DownlinkAudio::fill` and an error callback that flags a
  restart (handled off the callback). Host stub like `capture.rs`, so the engine builds and tests on the PC.
- Buffer size: start at 2 bursts (`set_buffer_size_in_frames(2 × burst)`); on an underrun the callback counts it and
  the control side raises it one burst at a time up to 4 (the AAudio "tuning" pattern), never from the callback.
- `speaker.rs`: the downlink wiring: the net thread decodes Speaker datagrams into `DownlinkNet`, builds a
  `SpeakerReport` every 10th played frame from the callback's atomics (play time computed off the callback from the
  latest `timestamp()` sample), and sends it.
- UniFFI API: `set_speaker(source: Option<SpeakerSource>)`, `set_route(route)` (Rust needs it only for the mic
  source rule and the stats), `speaker_stats()`; `EngineState` gains `speaker: SpeakerState` (Off, Starting,
  Playing, Idle, Unavailable(reason)).
- The capture opens with an allocated session id; the API exposes it so Kotlin can attach `AcousticEchoCanceler`
  (§3.c). The mic source rule (§3.c) is applied in Rust when the route or the speaker state changes.

### 7.2 Kotlin service
- `MicService` keeps its name (a rename touches the manifest and the notification channel; not worth it now) and
  declares `android:foregroundServiceType="microphone|mediaPlayback"`, adding the install-time permission
  `FOREGROUND_SERVICE_MEDIA_PLAYBACK` (no dialog). It calls `startForeground(id, notification, types)` with only the
  types in use: `microphone` while the mic streams, `mediaPlayback` while the speaker plays, both together when both.
  *Verify* the current Android rules for changing types on a running service and any `mediaPlayback` time limit for
  targetSdk 37.
- **4a requires the Mic:** the Speaker is offered only to the phone that owns the Mic (that is the phone whose echo
  the rule of §3.c handles, and it already gets the fast clock pings). A speaker-only session (mic paused, or the
  microphone permission denied) restructures the phone engine's lifecycle (`api::start` always builds the capture
  today; `EngineState::Streaming` means the mic streams) and the PC's ping logic, so it is 4b. Until then, with the
  microphone permission denied the speaker choice stays at "No" and explains why in the same sentence as the mic.
- Audio mode, communication device, focus, headset events and the proximity lock (§3.e) live in a new
  `SpeakerRouting` Kotlin class owned by the service; the engine's state drives it.
- The Wifi lock is held while either module streams (today: only while the mic streams).

### 7.3 Permissions (on demand, `DESIGN.md` §2)
- Hearing the computer needs **no runtime permission**: playback and `FOREGROUND_SERVICE_MEDIA_PLAYBACK` are
  install-time; `MODIFY_AUDIO_SETTINGS` (install-time, normal) is needed for `setMode`/`setCommunicationDevice`.
- Listing audio devices with `AudioManager.getDevices`/`availableCommunicationDevices` needs no Bluetooth permission;
  phase 4 asks for none (Bluetooth is not a route). *Verify* on API 31+.
- Notifications: unchanged (asked on the first session).

### 7.4 Safety rules on the phone (anti-goals)
- Never start on the loudspeaker at a high volume: when the route becomes the loudspeaker because the user chose it,
  the call volume is left as the user set it; when Automático moves to the loudspeaker, likewise (the system keeps a
  separate call volume per device). Unplugging headphones goes to the earpiece (§3.e).
- When the module stops, restore the audio mode to `MODE_NORMAL`, clear the communication device and abandon focus.

---

## 8. Latency budget (speaker path)

| Stage | Calm wifi (estimate) | How it is measured (§9.1) |
|---|---|---|
| PC audio engine → loopback packet (process loopback period) | 10–20 ms | QPC position vs packet read time |
| Framing to 480 samples | 0–10 ms (0 when packets are 10 ms and aligned) | included in "capture" |
| Send + network | 2–6 ms (≈ 55 ms in a D7 slow state) | phone arrival (mapped to PC clock) − PC send time |
| Jitter buffer (base target 2) | 15–25 ms | play time − arrival time − output stage |
| AAudio output (MMAP, 2 bursts + HAL/DAC) | 8–20 ms (14T Pro unmeasured) | `getTimestamp` vs `frames_written` |
| **Total (capture to DAC)** | **≈ 40–65 ms** | play time (PC clock) − capture time |

**Budget: p50 ≤ 65 ms, p99 ≤ 110 ms on calm wifi; cable p50 ≤ 50 ms.** On D7-clumped wifi the total will follow the
mic's behaviour (~150–200 ms); that is recorded, not a pass criterion, until D7 is fixed. Delay to the ear is a
conversation matter: the round trip for the other people is mic + speaker ≈ 130 ms calm, under the ~150 ms where
talk-over starts.

---

## 9. Measurement plan (`/measure-latency` extension)

### 9.1 Method S: per-stage timestamps, always on (no sound anywhere)
- The PC has, per reported frame: `capture_time_us` and `send_time_us` (PC clock), `arrival_time_us` and
  `play_time_us` (phone clock, mapped with `ClockSync`'s offset). Stages: capture (send − capture), network
  (arrival − send), wait+output (play − arrival), total (play − capture). p50/p95/p99 per run, in the report JSON and
  the CSV, like method A for the Mic.
- In-process (CI): `transport/tests/speaker_e2e.rs`: real QUIC server and client in one process, a fake loopback
  source (a tone with known frame times) and a fake output callback on a simulated DAC clock (+20 ppm), 6 000 frames:
  clean, loss (gaps of 1–5), idle/resume every 2 s, and a clumped pattern (4 ↔ 55 ms every 5 s, from netsim).
  Asserts: total p50 ≤ base target + 1 frame on clean; no lost frames on idle/resume; drift corrected with zero
  underruns over 60 s; mic path figures (run alongside) unchanged within 0.5 ms.

### 9.2 Device: speaker on vs off for the Mic (user present, no sound needed)
- Method A for the Mic: 10 min speaker off, 10 min speaker on, 10 min speaker off again. While on, the PC's test
  source (inside our process, `run --speaker-test`; nothing is rendered to a PC device) sends −30 dBFS pink noise
  through the speaker path and the phone plays it into wired headphones, or on the earpiece at the minimum call
  volume, so nothing is loud. Pass: with the speaker on, mic total p50 and loss stay within the spread of the two
  speaker-off runs. The same run records the speaker's method S.

### 9.3 Device: echo (user present, the phone plays out loud)
- The PC sends a known speech-shaped signal (a CC0 speech fixture at −20 dBFS) through the speaker path; the phone
  plays it on the loudspeaker on the table, then at the earpiece held at the ear, at the user's normal call volume;
  the user is silent. The PC cross-correlates the received mic stream with the sent signal (delay search 0–600 ms
  using the method S total + mic method A as the centre).
- **Gate:** residual echo in the mic stream below −50 dBFS (5 dB under the "voice very quiet" check's −45 dBFS) in
  95 % of 100 ms blocks, for both routes, with the voice chain as set for the voice communication source (§3.c). Double talk: the user reads the phase-3 text while
  the signal plays; the speech level (`voice_speech_rms_dbfs`) drops by ≤ 3 dB against the same text without it.
- Fail → phase 4c (PC-side AEC3 with the reference, §3.c option B) gets its own spec; until then the phone shows the
  echo advice of §11 on the loudspeaker route.

### 9.4 Device: acoustic delay check and battery (user present)
- **Acoustic (method B for the speaker):** the PC sends a chirp through the speaker path; the phone plays it on the
  loudspeaker at low volume; the phone's own mic (raw source, so the platform AEC does not remove it) records it and
  the Mic path brings it back. Round trip (chirp sent → found in the mic stream) − mic method A total = speaker
  total; it must agree with method S within 5 ms (checks the `getTimestamp` mapping).
- **D7 interplay:** method A for the Mic with and without the speaker downlink running (§9.2 data): does a steady
  downlink change the 4 ↔ 55 ms flips? Recorded for the D7 investigation either way.
- **Battery:** 30 min each, screen off, phone unplugged: mic only; mic + speaker playing (Discord-like duty: the test
  source alternates 3 s of speech with 7 s of silence); mic + speaker idle. Current from `dumpsys batterystats`
  (charge counter) — numbers only. Recorded, no pass bound in phase 4 (no baseline exists); the idle run must be
  within the mic-only run's spread, else §3.f's stream pause is built.

`/measure-latency` gains a "speaker" section: how to run method S (`run --speaker`), the in-process test, the device
procedures above and the report fields; the skill file is updated in the plan's docs task.

---

## 10. Risks

| # | Risk | Effect | Mitigation |
|---|---|---|---|
| R1 | D7 power-save clumping on the downlink | speaker delay ~150–200 ms on wifi in that state | adaptive playout (existing); measure whether the steady downlink changes it (§9.4); D7 fix belongs to its own investigation |
| R2 | The 14T Pro platform AEC is weak, or the vendor's comm processing on the mic sounds worse | echo for others, or a duller voice on the loudspeaker | §9.3 gate → 4c (PC AEC3); the headphones route keeps the raw source; Q6 asks the user |
| R3 | Process loopback misbehaves (format, QPC, Discord's process tree, restarts) | no "Solo Discord" | Task 1 gate before any other PC work; fallback B for "Todo" |
| R4 | Communication mode moves the mic to a Bluetooth headset | silent mic change, narrowband voice | explicit communication device; Bluetooth not a route; verify on device |
| R5 | `mediaPlayback` + `microphone` type changes or limits under targetSdk 37 | service killed or refused | verify in Task 8 against current docs; the service already handles restarts |
| R6 | Windows "Listen to this device" on CABLE Output renders the mic to the speakers | in "Todo", the user's own voice comes back to the phone delayed | detect (registry/endpoint property) and warn: "Windows está repitiendo tu voz en el ordenador" (§11); verify feasibility in Task 1 |
| R7 | Opening the speaker reopens the mic (source switch) mid-sentence | a 10–20 ms gap in the user's voice | switch only on route/state changes, never while speech is detected for 300 ms (the engine waits for a pause, max 2 s) |
| R8 | The PC's process-loopback period is longer than 10 ms | +10 ms | measured in Task 1; the budget's capture row is the place it shows |

---

## 11. Failure modes and what the user sees (Spanish first; `/review-copy`; phase 5 puts them on screen)

Copy follows `DESIGN.md` §3 and the "no redundant text" rule: the speaker state is shown as an icon with a live
level, not a sentence, when everything works.

| Situation | Detected by | Phone shows | Action |
|---|---|---|---|
| Discord is not open ("Solo Discord") | PC, `reason 1` | "Abre Discord en el ordenador para oírlo aquí." | resumes on its own when Discord opens |
| Windows older than 11 | PC, `Hello` bit clear / `reason 2` | "Para oír el ordenador en el móvil hace falta Windows 11." | the choice stays at "No" |
| Capture failed | PC, `reason 3` | "No hemos podido coger el sonido del ordenador." | "Reintentar" |
| The PC is silent | idle | the level shows nothing; no text | — |
| Phone call volume at minimum | Kotlin (call stream volume = min) | "El volumen del móvil está al mínimo." | — |
| Echo risk on the loudspeaker (only while 4c is not built and §9.3 failed) | route = loudspeaker | "Con el altavoz, los demás podrían oírse. Mejor al oído o con auriculares." (once per session) | "Al oído" button |
| Bluetooth headset connected | Kotlin | "Los auriculares Bluetooth aún no sirven para oír el ordenador. Suena por el móvil." | — |
| Choppy sound (speaker underruns/lost > 2 % for 5 s) | phone stats | "Se oye a tirones: tu wifi va a golpes. Si tu router tiene una red de 5 GHz, conéctate a ella." (shares the existing wifi check) | — |
| Four phones already listen (4b), or the phone does not own the mic (4a) | PC, `Busy` | "Otro móvil está oyendo este ordenador." | — |
| A listener that is not the mic phone plays on its loudspeaker (4b) | phone | "Si este móvil está cerca del que usas para hablar, los demás podrían oírse." (once) | "Al oído" button |
| Hearing it twice (gate fact 5 negative) | once | "Baja el volumen del ordenador para no oírlo dos veces." | — |
| Windows repeats the mic on the PC (R6) | PC | "Windows está repitiendo tu voz en el ordenador y te llegaría con eco." | guide |

New strings (keys in English): `ui/src/i18n/es.json` for the PC-side diagnostics, Android `values-es/strings.xml`
(Spanish) and `values/strings.xml` (English default) for the phone: the setting "Oír el ordenador en el móvil"
(No / Solo Discord / Todo), "Sonar por" (Automático / Al oído / Altavoz / Auriculares), and the sentences above.
The 5 GHz sentence reuses the existing key. New diagnostic checks follow `/new-diagnostic`.

---

## 12. Split: 4a, 4d, 4b, 4c

- **4a — the speaker works** (PC + phone, unattended code, then one user-present device run): gate (process
  loopback), protocol minor 2, engine downlink and idle gate, PC loopback and send, phone output and wiring, Kotlin
  service type, routing (earpiece / loudspeaker / headphones, manual choice), mic source rule, diagnostics, method S,
  in-process e2e. Device run: method S, §9.2, §9.3, §9.4.
- **4b — comfort**: a speaker-only session (mic off or not allowed, §7.2), then several phones listening (§4);
  Automático routing with proximity and the screen-off lock; "mute the computer" (if gate fact 5
  allows); the idle stream pause if the battery run asks for it.
- **4c — only if §9.3 fails, or the voice-quality check of §14 Q6 asks for it**: echo removal that keeps the raw
  source, own spec (PC-side AEC3 with the reference, or AEC3 on the phone, chosen then from the measured D7 state).
- **4d — stereo** (right after 4a, before 4b): Opus stereo as the default codec, stereo on headphones (§3.b, §3.e).

---

## 13. Left to the builder

- Module and file names inside each crate, as long as `engine::receiver` is untouched and `unsafe` stays in
  `apps/desktop` (and the existing isolated FFI files on the phone).
- How the PC re-checks for Discord (timer on the control task or the speaker thread), within the 2 s bound.
- The exact console line and CSV column names for the speaker stats.
- Whether the downlink ring holds `Frame`s (as the Mic's ring A) or raw sample blocks.
- The test-source implementation for §9.2–9.4 (a `--speaker-test` mode of `run`), as long as it renders nothing to a
  PC device.

## 14. Open questions: the user's answers (2026-12-19)

- **Q1 Stereo and Opus** — answer: the most professional result. → 4d, Opus stereo as the default right after 4a
  (§3.b ruling), stereo on headphones (§3.e).
- **Q2 Volume keys** — answer: volume. → While the speaker plays they set the volume; push-to-talk uses the on-screen
  button (§3.e). `DESIGN.md` §7 is updated in the plan's docs task.
- **Q3 Several phones** — answer: they can. → Up to 4 listeners in 4b, after the speaker-only session (§4).
- **Q4 Windows 10** — answer: Windows 11 only. → No endpoint-loopback fallback (§1 non-goals).
- **Q5 Muting the PC by default** — answer: it depends on the previous session; otherwise the controller's call. →
  The PC remembers the last choice; the first time it is on (§6.4), only if gate fact 5 allows muting at all.
- **Q6 Call processing on the mic while the phone plays out loud** — answer: the controller's call. → **Ruling:** keep
  the platform echo canceller (exact, free for the battery) in 4a, and let the device decide: Task 12 adds a blind
  listening comparison, phone in the hand on headphones (no echo, so only the source differs), of the voice
  communication source with its PC setting against the raw source with the default chain, in the quiet and the noisy
  room. If the user ranks raw first in both rooms, 4c is opened even when the echo gate passes, to keep the raw source
  with a software echo canceller; otherwise the platform canceller stays. Either way the evidence is recorded.

---

## 15. Builder-check rulings (2026-12-19)

A fresh reader planned from this document and checked it against the code. Its questions, and the controller's
rulings (all minor or answerable from the code; none needed the user):

1. **Speaker without the mic?** Not in 4a: the Speaker is offered only to the phone that owns the Mic; speaker-only
   is 4b (§7.2, §12).
2. **Where the Speaker lives in the transport server.** A per-module registry replaces the Mic-only wiring (§6.0).
3. **Wired headsets with a mic.** Capture is pinned to the phone's built-in mic (§3.c); verified on the device.
4. **Voice chain on the voice communication source.** The PC switches to the "less delay" setting for that source
   (§3.c); the device listening step compares it with chain off.
5. **Who owns the mic-source decision.** Rust (`mic_preset(playing, route)`); Kotlin reports the route; the debug
   selector sets the not-playing preset in debug builds (§3.c).

Corrections to claims about the code: the phone already closes a module with `ModuleState{Closed}`, so the proposed
`ModuleClose` message is dropped (§5); switching the mic source mid-session is new code, not an existing restart
path (§2, §3.c); `SendSide::next_datagram` is taken, so the new method is `next_speaker_datagram` (§6.2).
