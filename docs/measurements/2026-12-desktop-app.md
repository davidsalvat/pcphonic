# Desktop app measurement report (Task 14: device run)

Spec: `docs/superpowers/specs/2026-12-19-desktop-app-design.md` (with its post-run amendment). Guide:
`.claude/skills/measure-latency/SKILL.md`. Numbers only: no audio was recorded, kept or committed.

**Verdict.** Pairing, connection and the route bars work on the device and were understood by the user. The delay is
the same as the phase 3 device run (wifi pattern being fixed by another workstream); this branch adds nothing to it.
One start failure was seen once and its cause is open.

## Conditions

- Date 2026-12-19. Xiaomi 14T Pro, wifi. PC with VB-CABLE.
- Debug `PCphonic.exe` on a scratch data folder; the console tool `pcphonic-desktop` (release) for the delay.

## 1. Device run

| Check | Result |
|---|---|
| Pairing: the window's QR scanned with the phone's in-app scanner (QR is dark-on-light since Task 7) | PASS |
| Connected: mic button green, route bars shown | PASS |
| Route bars and their menu understood by the user | PASS |
| First start showed "PCphonic no ha podido arrancar" once, while a `pcphonic-desktop` measurement run from another session was open; a second start was fine | OPEN (cause not captured) |

## 2. User findings and what was done

- **D1.** The firewall hint ("Puede que Windows esté bloqueando PCphonic. Marca tu wifi como red privada.") appeared
  while the phone was paired but had not pressed Empezar, which was confusing. The PC now expects a phone only while
  the pairing code is on screen.
- **D2.** The user decided to remove the 3D drawing (scene, figure, phone) and the visible position title. Position
  detection stays internal for the voice profile. The Pose module (phone orientation at 30 Hz, phone shape) was
  removed end to end to save battery and code; `crates/proto` is identical to main (`PROTO_MINOR` 1).
- **D3.** The mic level was barely visible on the green button. The button now rests on the raised blue background and
  fills green from the bottom with the voice level, orange when muted; large and centred in a smaller 420x480 window.
- **D5.** Settings: "Opciones avanzadas" instead of "para expertos", height setting removed, no Discord wording
  (PCphonic is a microphone for all of Windows). The "pocket" choice was removed from the manual position chooser (it
  used the Hand profile); a saved pocket choice falls back to Auto.

## 3. Delay (method A, `run --voice hand`, wifi, ~75 s)

Raw file `20261219T193549Z.csv`, kept under the git-ignored `target/measurements`.

| Stage | Value |
|---|---|
| Total p50 | 184-194 ms |
| Network | ~55 ms |
| Jitter wait | ~72-83 ms (target 12-13 frames) |
| Output | ~35 ms |
| Capture | ~11 ms |
| Loss | 0 % most seconds |

Same as the phase 3 device run (178.6-197.5 ms, `docs/measurements/2026-12-phase3.md`): the wifi pattern another
workstream is fixing; nothing new from this branch.

## 4. Not applicable

The plan's "window open vs hidden <= 1 ms" comparison no longer applies: with Pose removed, an open window sends
nothing extra.
