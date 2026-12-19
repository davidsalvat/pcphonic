# Own Windows driver(s) instead of VB-CABLE and ViGEmBus: research

Date: 2026-12-19. Status: research and design only. Nothing was installed, no test signing was enabled, no boot
setting was changed and nothing ran elevated. Scope: `docs/DESIGN.md` §11 phase 6 and extended phase 10 (our own
driver package: virtual microphone, virtual speaker, virtual gamepad).
Prototype plan, if the gates below pass: `docs/superpowers/plans/2026-12-19-own-driver-prototype.md`.

Facts about Windows, signing and third-party projects were checked on the web on 2026-12-19; sources are listed in
§10 and cited as [n]. Where a source is a forum or a vendor page and not Microsoft documentation, the text says so.
Anything marked **(verify)** must be re-checked before money or code is spent on it.

---

## 1. Question and short answer

**Question.** Should PCphonic ship its own Windows driver(s) instead of VB-CABLE, so that (a) the phone's voice
reaches Discord with less delay, (b) we can observe (log) the stage where Discord reads our audio, (c) the user sees
one installer with our name and Spanish text, and (d) the same package gives games a virtual gamepad now that
ViGEmBus is retired?

**Short answer.**

1. **Not yet, and not first.** The biggest delay in the product today is not VB-CABLE: it is the wifi clumping D7
   (`docs/measurements/2026-12-phase3.md` §6), which moves the total from ~85 ms to ~195 ms, i.e. ~110 ms. A driver
   cannot touch that: it sits after the network and the jitter buffer. D7 must be fixed first.
2. **The virtual microphone is worth it, later, if a cheap user-mode experiment confirms where the time goes.** The
   VB-CABLE path costs ~45 ms on our render side alone (measured in every run) and, from the cable test, a further
   ~42–60 ms before a capture app sees the samples (part of which is the capture app's own buffering, which every
   design keeps). A virtual mic that we push into directly can plausibly bring "playout → Discord reads it" down from
   ~90–110 ms to ~15–25 ms (§4). That is the largest PC-side saving left, and it also gives exact logging and "is
   anyone listening" at the stage that matters.
3. **The virtual speaker does not need a driver** for a first speaker mode: WASAPI loopback and per-process loopback
   capture work without one (§5). A virtual render endpoint is a polish item that can ride in the same package later.
4. **The virtual gamepad has no driverless path, and the cheapest own driver (user-mode HID) is invisible to XInput
   games.** Shipping a gamepad well means either an HID pad that works through Steam Input / DirectInput / SDL /
   GameInput, or our own XUSB (Xbox 360) emulation in kernel mode, which is the ViGEmBus job again and a known
   anti-cheat target (§6).
5. **Distribution is feasible for a small team**: attestation signing through Partner Center with an EV certificate
   (≈ US$150–700 per year), no HLK needed, installed by our own installer behind the one UAC prompt the design already
   accepts (§7). The cross-signed route is closed since the April 2026 policy [9].

**Recommendation:** proceed with the **staged prototype** in the plan, gated by measurements, and only after D7 is
fixed or understood. Stage 1 is user-mode only and decides whether the driver work is worth starting. No driver
goes to a user before stage 4 (signing and installer), and test signing is used only in a virtual machine.

## 2. What we have today (from the repository)

- `apps/desktop` plays the playout's output into **"CABLE Input"** through cpal 0.18 (WASAPI shared mode, 48 kHz f32).
  The stream is always a **480-frame (10 ms) callback with a 1 056-frame (22 ms) ring**; requesting 240 frames does
  not change it (experiment E1, `docs/measurements/2026-12-phase3.md` §3). Discord reads **"CABLE Output"**.
- **Render side ("output stage")**: the reported output latency (playback time − callback time) is **43–46 ms** in
  every phase-1 and phase-3 run (phase 1 calm: 45.3 ms of an 82 ms total; device run 2: 44.6 ms of 197.5 ms).
- **Cable test** (chirp written into CABLE Input, found on CABLE Output by our own capture stream): raw median
  **88–122 ms** depending on the session (bimodal, fixed when the streams start); minus the reported output latency,
  **42–60 ms** remain. That remainder is VB-CABLE's internal buffer plus the capture stream's own buffering.
  VB-Audio staff have said the cable's internal buffer defaults to 7 168 samples at 48 kHz [16] (forum, **verify**),
  and VB-CABLE's latency can only be changed in its own control panel (a "weird step" for our users).
- **Unexplained tone breaks** on CABLE Output in the phase-3 soaks (21 and 7 in 30 min, 1 in the instrumented 12 min
  run), with all our own counters at 0. We cannot see inside VB-CABLE, so we cannot tell a cable glitch from a mix
  change (ducking, another client). This is the "logging in that stage" gap.
- **Installation**: VB-CABLE is a second installer, English only, donationware, not redistributable without an
  agreement with VB-Audio (`docs/DESIGN.md` §0 row 3, §10). VB-Audio allows bundling only where the user sees it as a
  VB-Audio product and can donate; otherwise a volume licence priced by quantity, quoted on request [17].
- **Gamepad**: not built. `docs/DESIGN.md` §13 plans a ViGEmBus prototype (phase 7) and our own package later.

### Where the delay goes, end to end (calm wifi, phase 1 run 3, plus the cable test)

| Stage | ms | Can a driver change it? |
|---|---|---|
| Phone capture → send | ~5 | No |
| Network (calm / clumping D7) | ~5 / ~55 | No |
| Jitter buffer wait (calm / clumping D7) | ~21 / ~74 | No (it follows the network) |
| Voice chain (phase 3) | ~11 | No |
| **Our render stream into CABLE Input** | **~45** | **Yes: removed** |
| **VB-CABLE internal + capture-side buffering until an app reads it** | **~42–60** | **Partly: the internal part is removed; the reading app's own buffering stays** |
| Discord's own processing and Opus | unknown | No |

So today, in calm wifi, the voice is ~82–93 ms old when it reaches CABLE Input and roughly **125–150 ms old when
Discord reads it**. With clumping the same figures are ~195 ms and ~240–255 ms.

## 3. Options for the virtual microphone

There is **no Microsoft API that creates a capture endpoint from user mode**. Every product that offers a virtual mic
(VB-CABLE, VAC, Voicemeeter, commercial SDKs) installs a kernel audio driver; Microsoft's own samples are kernel
drivers; Windows 11's user-mode audio APIs are for processing objects (APOs) on existing devices, not for creating
devices [1][2][3][4][20]. An APO cannot help: it processes a real device's stream and cannot inject a stream that
comes from the network.

| # | Option | What it is | Cost to us | Delay "playout → app reads" (estimate) | Risk | Users see |
|---|---|---|---|---|---|---|
| A | **VB-CABLE, guided install (today)** | Third-party donationware cable | 0 | ~90–110 ms (measured: ~45 render + ~42–60) | Second installer, English; unexplained breaks we cannot observe; licence for bundling unknown | "VB-Audio" device names, a donation window |
| A2 | VB-CABLE bundled under a VB-Audio agreement | Same driver, our installer | Licence quote [17] | Same | Same breaks, still not ours; terms on request | Still "CABLE Input/Output" |
| B | **User-mode tuning into VB-CABLE** | Our render stream with `IAudioClient3` low-latency shared periods or WASAPI exclusive, bypassing cpal's fixed ring | Days | Saves part of our ~22 ms ring only if VB-CABLE reports small engine periods (**unknown: stage 1 measures it**) | Exclusive mode locks other clients out of CABLE Input | Nothing new |
| C | Licensed commercial virtual-audio SDK (e.g. Thesycon TVirtAudio [19]) | Vendor's signed kernel driver, branded, with a user-mode API | Licence (quote) + our signing of the branded build **(verify who signs)** | Likely good (vendor-dependent) | Vendor lock-in, closed source in our kernel footprint | Our name |
| D | **Own PortCls WaveRT driver from SysVAD** [3] | C++ kernel miniport; one capture endpoint ("Micrófono del móvil"), optional render endpoint; a private push interface for our app | High: weeks to a first prototype, ongoing maintenance | ~15–25 ms (§4) | Kernel code: a bug is a blue screen for the user; security surface (§8) | Our name, Spanish |
| E | Own **ACX** driver [5][6] | Microsoft's newer WDF-based audio class extension (WaveRT-style streaming only), side by side with PortCls | High, similar to D; KMDF makes the plumbing simpler | Same as D | Windows 11 only **(verify minimum build)**; fewer examples in the wild | Same as D |
| F | Fork an open-source virtual audio driver (e.g. Virtual-Audio-Driver, reported MIT [18] **(verify licence and SysVAD lineage)**; AudioMirror, MIT, SysVAD-derived, last pushed 2022) | Head start on D | Medium | Same as D | Unknown quality; we still own every line once we sign it | Our name |

**Choice between D and E** (if we build): both stream through a shared cyclic buffer; Microsoft does not claim one is
faster than the other [5][6]. ACX is the direction Microsoft is investing in and is WDF-based (less boilerplate,
better tooling); PortCls/SysVAD runs on Windows 10 too and has a decade of public examples. Windows 10 consumer
support ended in October 2025, so the Windows 11 limit of ACX is acceptable. **Prefer E (ACX), with D as fallback
if the ACX sample cannot expose a virtual endpoint fed by user mode cleanly.** Stage 2 starts from Microsoft's
samples, not from a third-party fork, so that the licence (the Windows-driver-samples repository is MIT **(verify)**)
and lineage are clean.

## 4. The delay win, quantified

What a driver removes:

1. **Our render stream** (~45 ms reported: the 22 ms WASAPI ring, the engine period and whatever VB-CABLE reports as
   its render latency). With our own driver the app does not open a render stream at all: it writes 10 ms frames
   into a ring shared with the driver (a mapped section or an IOCTL with a small queue), and the driver's capture
   pin hands those samples to the audio engine.
2. **VB-CABLE's internal buffer**, sized for safety against unknown clients (thousands of samples by default).

What stays:

- The **audio engine's capture period** for the virtual mic: 10 ms by default in shared mode. A WaveRT driver can
  advertise smaller periods to `IAudioClient3` clients [21], but Discord is a default shared-mode client, so plan on
  10 ms.
- **A safety margin in our push ring**: 1 frame (10 ms) at first; 5 ms if the soak allows it.
- **The reading app's own buffering** (Discord's capture buffer, its 20 ms Opus frames, its processing). It is the
  same with any device.

Estimate, playout → the engine delivers the samples to the capture client: **~10 ms (period) + 5–10 ms (our ring)
≈ 15–20 ms**, versus today's ~45 ms + VB-CABLE's internal share of the 42–60 ms. **Expected saving: ~30–45 ms for
certain (our render stream), and up to ~70–90 ms if most of the 42–60 ms is VB-CABLE's internal buffer rather than
the capture client's buffering.** Stage 1 splits that 42–60 ms (the capture stream's own reported latency is
available from the WASAPI timestamps we already read), so the saving will be known before any driver code exists.

What it does **not** fix, stated plainly: the phone side and the network. Capture → send (~5 ms), the network (~5 ms
calm, ~55 ms with D7) and the jitter wait (~21 ms calm, ~74 ms with D7) are untouched. With D7 present a driver
saves ~40 ms of a ~250 ms path; with D7 fixed it saves ~40 ms of a ~130 ms path. Fix D7 first.

**Logging in that stage.** A driver can count exactly what Windows' audio engine read from our ring: underruns
(the engine read before we wrote), late frames, stream start/stop (someone opened the mic), and the engine's period.
That would settle the unexplained breaks. Two things do **not** need a driver and should be done in stage 1:
knowing whether any app is capturing from CABLE Output (WASAPI audio session enumeration on that endpoint) and the
capture-side timestamps. The driver does not know *which* app is reading (the audio engine is its only client).

**Clock.** The virtual device's clock is the PC's clock, as with VB-CABLE. The phone's 48 kHz drifts against it, so
our playout keeps its drift handling; nothing changes there.

## 5. Virtual speaker (PC audio → phone)

| Option | Driver? | Notes |
|---|---|---|
| WASAPI **loopback** of the default output device | No | Captures everything the PC plays. The PC also plays it on its own speakers unless the user mutes them; `docs/DESIGN.md` §12 already asks whether Discord keeps rendering with the speakers muted. |
| **Process loopback** (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, Windows 10 2004+) | No | Captures one process tree (e.g. Discord) or everything except one. Best first version of speaker mode **(verify against the speaker-mode design being written in parallel)**. |
| A **virtual render endpoint** ("Altavoz del móvil") in our driver package | Yes (same driver as the mic) | Discord's output can be set to it; nothing plays on the PC; we read it with a private pull interface and the delay is the engine period plus our ring. Worth it only once the mic driver exists. |

Conclusion: speaker mode does not depend on this decision. If the mic driver is built, add the render endpoint to
the same package at little extra cost.

## 6. Virtual gamepad

### What games see

- **XInput** sees only Xbox-class (XUSB) controllers, i.e. devices bound to Microsoft's Xbox 360 controller driver
  (`xusb22.sys`) or Xbox One/Series pads. A generic HID gamepad is **invisible to XInput**. Many PC games read
  XInput only (anecdotally "almost all" [14]); Steam Input works around it by presenting non-Xbox pads to Steam games
  as Xbox pads [14].
- **DirectInput, Raw Input, SDL/HIDAPI, browsers, `Windows.Gaming.Input` (as a raw controller) and GameInput** see
  HID gamepads [10]. How GameInput classifies a generic HID pad varies **(verify per Windows version)**.

### Options

| # | Option | Mode | Visible to | Cost | Risk |
|---|---|---|---|---|---|
| G1 | **ViGEmBus** (BSD-3) | Kernel bus driver emulating Xbox 360 / DS4 | XInput and everything else | Prototype only: low | **Retired and archived since Nov 2023** [7][8]; bundling an unmaintained kernel driver is a security liability; flagged by some anti-cheat (EA Javelin moved to block the virtual hardware and the driver behind it [13]). Fine for a developer prototype, not for users. |
| G2 | **UMDF2 HID minidriver** from Microsoft's `vhidmini2` sample [11][12] | **User mode** (runs in a WUDFHost process under `MsHidUmdf.sys`) | HID clients and Steam Input, **not XInput** | Medium | A crash kills the host process, not Windows. Device lifetime: a root-enumerated device is always present (a phantom pad when the module is off), so "plug/unplug" needs a design (stage 3 question). |
| G3 | **VHF** (Virtual HID Framework) HID source driver [10] | **Kernel only** (Microsoft: VHF supports HID source drivers only in kernel mode) | Same as G2 | Medium | Kernel code for no visibility gain over G2; its advantage is creating and deleting pads at run time (`VhfCreate`/`VhfDelete`). libvirtualhid (LizardByte) uses a UMDF2 control driver backed by VHF and **deliberately does not emulate XUSB** [10]. |
| G4 | **Own XUSB emulation** (a kernel bus driver that enumerates a virtual Xbox 360 USB device, as ViGEmBus did) | Kernel | XInput and everything else | High | Re-doing ViGEmBus; same anti-cheat exposure; kernel attack surface. |
| G5 | USB/IP based (e.g. VIIPER [7]) | Needs a USB/IP client driver on Windows **(verify which, and its signing)** | Whatever the emulated device is | Unknown | Third-party kernel dependency again. |

**Anti-cheat.** Kernel anti-cheats (Easy Anti-Cheat, BattlEye, Javelin, Vanguard) block or flag virtual input
devices in some games, mainly because virtual Xbox pads are used to obtain aim assist with mouse and keyboard
[13][15]. No vendor publishes its rules. Any virtual pad, ours included, may be refused by some competitive games;
the user-facing copy must say so plainly, and we must never try to hide that our device is virtual (that would be
evasion, and it would make PCphonic itself look like a cheat).

**Recommendation for the gamepad:** prototype with G1 on a developer machine only (as `docs/DESIGN.md` §13 already
plans), measure, then build **G2 (user-mode HID)** as the shipped device and document that XInput-only games need
Steam Input. Revisit G4 only if the stage-3 visibility matrix shows that the games our users want are XInput-only
and outside Steam.

## 7. Signing and distribution in 2026

- **Kernel drivers must carry Microsoft's signature** on Windows 10/11 desktop. Since the April 2026 update Windows
  11 (24H2, 25H2, 26H1) and Server 2025 stop trusting the old cross-signed program by default, except an allow list
  of known drivers [9]. Our driver therefore needs either attestation signing or WHCP.
- **Attestation signing** (Partner Center hardware program): submit the driver package (CAB signed with our EV
  certificate) and Microsoft signs it. **No HLK tests.** Works on Windows 10 desktop and later. The driver **cannot
  be published to retail users through Windows Update**; it must be installed by our own installer, which is what
  we want anyway [8a][8b].
- **WHCP** (HLK test passes, then Windows Update distribution) is not needed and is heavy for audio; skip it.
- **EV code signing certificate**: required to register for and submit attestation [8a][8b] (one Microsoft page says
  a standard Authenticode certificate can sign submissions; the requirements page says EV: **assume EV**). Costs
  quoted between ~US$149/yr (SSL.com, 5-year term) and ~US$685/yr (DigiCert) [22]; since February/March 2026 a
  certificate is valid at most ~459 days, so renew yearly [22]. Keys live on a hardware token or a cloud HSM
  (eSigner-style hosted signing avoids buying an HSM [22]). EV needs a registered organisation (some CAs sell EV to
  sole proprietors **(verify for Spain)**). Azure Trusted/Artifact Signing reportedly cannot replace the EV
  certificate for the hardware dashboard (community answer, April 2026 [8c]) **(verify)**.
- **UMDF drivers** (the gamepad G2) are user mode but install as a PnP driver package with a catalog; sign them
  through the same attestation submission so one package covers mic, speaker and gamepad.
- **Test signing** (`bcdedit /set testsigning on`) is for development only, in a Hyper-V VM, and only with the
  user's go-ahead for that VM. Never on a user's machine (principle 3), never as an install step.
- **Installer impact.** The design already accepts one UAC prompt at install (`docs/DESIGN.md` §1). The installer
  adds the driver package to the driver store and creates the root-enumerated device(s) (`pnputil /add-driver
  /install` or SetupAPI `UpdateDriverForPlugAndPlayDevices`); uninstall removes the devices and the package. Audio
  endpoints appear without a reboot in the normal case. The VB-CABLE step disappears.

## 8. Security (principle 5)

- A kernel driver is a privileged attack surface on every user's PC. Rules for any driver we build: it touches no
  network, parses no file, holds no secret; it only moves PCM and HID reports.
- The private interface (push ring for the mic, pull ring for the speaker, report queue for the pad) is opened only
  by our process: device object with a restrictive SDDL (SYSTEM, Administrators and the interactive user at most), a
  fixed and versioned IOCTL set, every length and offset validated, no user pointer kept beyond the call, mapped
  buffers of fixed size allocated by the driver. Fuzz the IOCTL surface in the VM before any release.
- Prefer user mode where it gives the same result (G2 over G3/G4).
- Logs from the driver (WPP/ETW) carry counters only, never audio or names, in line with the no-personal-data rule.
- Run `/review-security` on the driver, its interface and the installer when they exist.

## 9. Language and licensing

- **Rust.** `windows-drivers-rs` builds valid WDM, KMDF and UMDF drivers that load on Windows 11, but still needs
  "significant amounts of unsafe Rust"; safe WDF abstractions are being designed; the crates.io releases are tested
  only with KMDF 1.33 / UMDF 2.33 and `cargo-wdk` is at 0.1.x [23]. There are **no bindings for PortCls or ACX audio
  miniports** and no Rust audio driver samples. Conclusion: audio driver in **C/C++ from Microsoft's samples**; the
  UMDF gamepad could be Rust (`windows-drivers-rs` UMDF) or C from `vhidmini2`. Either way this is an exception to
  the "all code is Rust" rule in `CLAUDE.md` and to the "no `unsafe` under `crates/`" rule (a driver would live in
  its own directory, e.g. `drivers/`, outside `crates/`): **a decision for the user**.
- **Licences.** Microsoft's Windows-driver-samples: MIT **(verify the LICENSE file at the commit we start from)**.
  ViGEmBus: BSD-3 (prototype only). VB-CABLE: donationware, bundling only on VB-Audio's terms [17]. Commercial SDKs:
  per-vendor licence. `cargo deny` does not cover C sources: record the driver's licence in `docs/` by hand.

## 10. Sources

1. Microsoft Learn, *Windows 11 APIs for Audio Processing Objects*, https://learn.microsoft.com/en-gb/windows-hardware/drivers/audio/windows-11-apis-for-audio-processing-objects
2. Microsoft Learn, *Simple audio sample device driver* (ACX), https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/simple-audio-sample-device-driver
3. Microsoft Learn, *SysVAD virtual audio device driver sample*, https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sysvad-virtual-audio-device-driver-sample
4. OSR community, *How to create virtual input and output devices in Windows 11* (forum), https://community.osr.com/t/seeking-assistance-how-to-create-virtual-input-and-output-devices-in-windows-11/59143
5. Microsoft Learn, *ACX audio class extensions overview*, https://learn.microsoft.com/en-gb/windows-hardware/drivers/audio/acx-audio-class-extensions-overview
6. Microsoft Learn, *ACX streaming*, https://learn.microsoft.com/windows-hardware/drivers/audio/acx-streaming ; *Introducing the WaveRT port driver*, https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/introducing-the-wavert-port-driver
7. ViGEmBus repository (archived), https://github.com/nefarius/ViGEmBus ; VIIPER, https://github.com/Alia5/VIIPER
8. Nefarius docs, *ViGEm end of life*, https://docs.nefarius.at/projects/ViGEm/End-of-Life/
   8a. Microsoft Learn, *Attestation sign Windows drivers*, https://learn.microsoft.com/windows-hardware/drivers/dashboard/code-signing-attestation
   8b. Microsoft Learn, *Driver code signing requirements*, https://learn.microsoft.com/en-ca/windows-hardware/drivers/dashboard/code-signing-reqs
   8c. Microsoft Q&A, *Hardware program verification using Azure's Trusted Signing* (community), https://learn.microsoft.com/en-us/answers/questions/5866910/hardware-program-verification-using-azures-trusted
9. Microsoft Windows IT Pro blog, *Advancing Windows driver security: removing trust for the cross-signed driver program*, https://techcommunity.microsoft.com/blog/windows-itpro-blog/advancing-windows-driver-security-removing-trust-for-the-cross-signed-driver-pro/4504818 ; Microsoft Support, *The Windows driver policy*, https://support.microsoft.com/en-US/Windows/Hardware/Drivers/the-windows-driver-policy
10. Microsoft Learn, *Write a HID source driver by using Virtual HID Framework (VHF)*, https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/virtual-hid-framework--vhf- ; libvirtualhid docs, https://docs.lizardbyte.dev/projects/libvirtualhid/latest/md_docs_2windows-driver.html
11. Microsoft Learn, *Creating WDF HID minidrivers*, https://learn.microsoft.com/en-us/windows-hardware/drivers/wdf/creating-umdf-hid-minidrivers
12. Microsoft Learn, *HID minidriver sample (UMDF version 2)*, https://learn.microsoft.com/pt-br/samples/microsoft/windows-driver-samples/hid-minidriver-sample-umdf-version-2
13. EA forums, *Input spoofing via virtual gamepad driver ViGEmBus* and Javelin anti-cheat notice (forum), https://forums.ea.com/idea/apex-legends-bug-reports-en/input-spoofing-via-virtual-gamepad-driver-vigembus/13176788 , https://forums.ea.com/discussions/ea-forums-general-discussion-en/ea-javelin-anticheat--recent-software-blocks/12218073
14. Steamworks, *Steam Input: getting started for developers*, https://partner.steamgames.com/doc/features/steam_controller/getting_started_for_devs ; Nefarius, *DsHidMini XInput mode explained*, https://docs.nefarius.at/projects/DsHidMini/v3/XInput-Mode-Explained/
15. secret.club, *How anti-cheats detect system emulation*, https://secret.club/2020/04/13/how-anti-cheats-detect-system-emulation.html
16. VB-Audio forum, internal buffer size (staff answer), https://forum.vb-audio.com/viewtopic.php?p=1612 ; VB-CABLE reference manual, https://vb-audio.com/Cable/VBCABLE_ReferenceManual.pdf
17. VB-Audio, *Licensing*, https://vb-audio.com/Services/licensing.htm
18. Virtual Drivers project listing (third-party page), https://download.plaud.ai/VirtualDrivers ; AudioMirror, https://github.com/JannesP/AudioMirror
19. Thesycon, *TVirtAudio virtual audio driver SDK*, https://thesycon.de/eng/virtual_audiodriver.shtml
20. Microsoft Q&A, *Create virtual audio input/output devices like VAC*, https://learn.microsoft.com/en-us/answers/a/144545
21. Microsoft Learn, *IAudioClient3::InitializeSharedAudioStream*, https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient3-initializesharedaudiostream ; *Low latency audio*, https://learn.microsoft.com/en-sg/windows-hardware/drivers/audio/low-latency-audio
22. SSL.com, *EV code signing* and *eSigner pricing*, https://www.ssl.com/certificates/ev , https://ssl.com/guide/esigner-pricing-for-code-signing/ ; Sectigo, *Code signing*, https://sectigo.com/ssl-certificates-tls/code-signing
23. Microsoft Windows Driver Dev blog, *Towards Rust in Windows drivers* (Sept 2025), https://techcommunity.microsoft.com/blog/WindowsDriverDev/towards-rust-in-windows-drivers/4449718 ; `cargo-wdk`, https://lib.rs/crates/cargo-wdk

## 11. Open questions (for the user)

1. **Order:** confirm that D7 (wifi clumping) comes before any driver work.
2. **Language exception:** accept C/C++ for a kernel audio driver (Rust has no audio driver bindings), in a
   `drivers/` directory outside `crates/`?
3. **Legal entity and money:** an EV certificate needs a registered organisation (or a CA that sells EV to a sole
   proprietor in Spain) and ~US$150–700 per year, plus a Partner Center hardware account. Who holds them?
4. **VB-Audio:** ask VB-Audio for a bundling quote anyway, as the fallback if the driver stalls?
5. **Gamepad scope:** is "works in Steam games and DirectInput/SDL games, not in XInput-only games outside Steam"
   acceptable for the first shipped gamepad?
6. **Development VM:** go-ahead to create a Hyper-V VM with test signing for stages 2–3 (the dev host is never put in
   test mode).

## 12. The user's answers (2026-12-19) and what they change

1. **D7 first: yes.** Stage 1 waits for D7.
2. **Separate folder: yes** (`drivers/`). Why C/C++ rather than Rust: `windows-drivers-rs` generates raw bindings from
   the WDK headers, so a Rust ACX (KMDF-based) audio driver is possible in principle, but nobody has published one,
   there are no safe wrappers for ACX or PortCls, and almost all of it would be `unsafe` FFI to C APIs, i.e. Rust
   without most of Rust's guarantees, plus being first to hit every toolchain problem. **Decision:** the gamepad
   (UMDF) is tried in Rust first; the audio driver starts in C from the ACX sample, and a Rust port is a stage-2
   side experiment once the C version measures well.
3. **Zero budget: nothing is paid** (open-source project). This blocks stage 4 as written: Windows loads a
   third-party kernel driver on a user's PC only with Microsoft's signature, and attestation signing requires a
   Partner Center hardware account with an EV certificate, which costs money every year (§7). Paths that may be free,
   none confirmed, to check before stage 4:
   - **SignPath Foundation** gives open-source projects a free code-signing certificate (key on their HSM) [24]. It is
     not an EV certificate; whether Partner Center accepts it to register or to sign submissions is **unknown**
     (one Microsoft page says submissions may be signed with a standard Authenticode certificate [8b]; the
     registration rule says EV). Ask SignPath and Microsoft.
   - **Upstreaming into an open-source driver project that already ships signed builds** (Virtual-Audio-Driver reports
     signed releases [18], **verify**): we contribute the push/pull interface, they sign. Users would still get a
     driver that is not ours by name, but it is open source and bundling it is allowed by its licence.
   - **A sponsor** (a company or foundation that holds an EV certificate and signs for us).
   - **User-mode drivers (the gamepad, G2)**: whether a UMDF driver package installs on 64-bit Windows 11 with a
     non-Microsoft Authenticode signature (for example SignPath's) is **not confirmed**; forum reports show failures
     on Arm64 and with publisher trust [25]. Stage 3 tests it in the VM.
   If none works, users keep downloading VB-CABLE themselves (guided, never bundled) and the driver stays a
   developer-only build.
4. **Do not bundle VB-CABLE.** Agreed: bundling is dropped (option A2 out). Until our driver can be signed for free,
   the guided download of VB-CABLE stays as the interim path, as in `docs/DESIGN.md` §0 row 3.
5. **Gamepad scope:** for now it must work with the user's own PS4-style controller (connected to the phone). The
   phone reads it as an Android `InputDevice`; the PC side is the virtual pad of stage 3. Coverage of XInput-only
   games is deferred.
6. **VM: yes.** Stages 2–3 run in a Hyper-V VM with test signing; the dev host is untouched.

24. SignPath Foundation, https://signpath.org/ ; SignPath open-source offer, https://signpath.io/product/open-source
25. Microsoft Q&A, *Signed Arm64 native printer driver will not install* (community),
    https://learn.microsoft.com/en-us/answers/questions/2225246/signed-arm64-native-printer-driver-will-not-instal ;
    OSR, *Publisher of an Authenticode signed catalog has not yet been established as trusted* (forum),
    https://community.osr.com/t/on-arm-64-win-11-we-are-facing-this-issue-error-0xe0000242-the-publisher-of-an-authenticode-tm-signed-catalog-has-not-yet-been-established-as-trusted/59509
