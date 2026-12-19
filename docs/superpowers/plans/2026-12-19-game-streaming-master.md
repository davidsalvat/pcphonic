# Game Streaming — Master Plan (workstreams and parallel order)

> **For agentic workers:** this file is the index. Each workstream has its own plan file; execute those with
> superpowers:subagent-driven-development or superpowers:executing-plans. Do not execute this file directly.

**Goal:** Build the approved game-streaming design (one PC window to the phone, the TV and the parked car, with input
back under PC-owned permissions, and any flow routable between any devices of the home) as independent workstreams that
run in parallel wherever nothing forces an order.

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` (approved 2026-12-19; cited as §n).

## How the work is split

The spec covers several subsystems. Each workstream produces working, tested software on its own, owns its own files,
and does **not** edit files another workstream owns, so several sessions can run at once without conflicts.

| WS | What | Owns (only these files) | Needs to start | Plan |
|---|---|---|---|---|
| **WS1 Access** | Home devices, roles, administrator, shared-app identity, grants (Ask/Yes/No), D2 decisions (Once/Always/No), admission, administrator challenge verification, re-auth timings, lockout, revocation (§6, §6.6, §12.1, §14.5, §18.2) | new `crates/access/**` | nothing | `2026-12-19-game-streaming-ws1-access.md` |
| **WS2 Input safety** | Key/mouse/gamepad state model, PC-side input gate: state diffing, release-all, dead-man 300 ms, stale > 200 ms, blocked combos, Guide filter, coordinate clamping, focus guard behind a trait (§6.4, §6.5, §7.2) | new `crates/input/**` | nothing | `2026-12-19-game-streaming-ws2-input.md` |
| **WS3 Video core** | Fragmenting, reassembly, FEC, receiver reports, delay-first rate control, newest-frame-wins (§5, §7.1, §16 #7 #9 #10) | new `crates/video/**` | nothing | `2026-12-19-game-streaming-ws3-video.md` |
| **WS4 Routing** | Flows, path candidates, probe scoring, hysteresis, make-before-break switch state machine (§18.1, §18.3) | new `crates/route/**` | nothing | `2026-12-19-game-streaming-ws4-route.md` |
| **WS5 Scheduler** | Priority + pacing of outgoing datagrams (gamepad → control → mic → speaker → video) so video never queues ahead of voice (§7.1 transport impact, §16 #11) | `crates/transport/src/scheduler.rs` (new) and its wiring in `crates/transport/src/lib.rs` only | nothing | `2026-12-19-game-streaming-ws5-scheduler.md` |
| WS6 Protocol | Wire formats of §7 and §14.6/§18.3 in `crates/proto`, version-gated by `Hello.minor` | `crates/proto/**` | WS1–WS4 interfaces merged | written after WS1–WS4 land |
| WS7 PC capture spike (G0) | WGC window capture, MF encode timing, process loopback, on a real game | `tools/spikes/pc-capture/**` | **user present + go-ahead** (captures on the PC) | written when the user books the session |
| WS8 Phone decode spike (G0) | `AMediaCodec` low-latency decode on the Xiaomi 14T Pro | `tools/spikes/phone-decode/**` | user's phone | same |
| WS9 LG webOS spike (TV1) | webOS 4.0 service + MSE receiver on the LG 55SK8100PLA, glass-to-glass delay (§14.7) | `tools/spikes/webos/**` | user's TV + LG Developer Mode | same |
| WS10 Phone admin key | Android Keystore biometric key, challenge signing (§6.6) | `apps/mobile/**` admin-key files | coordinate with the mobile-app design session | after WS1 |
| WS11 Virtual gamepad | Own driver | — | sibling `2026-12-19-own-driver-research.md` | owned by the driver work |
| Wifi clumping [D7] | Hard dependency for G2 measurements (§8) | existing phase-3 work | — | not part of this plan |

## Parallel order

```
Now, unattended, in parallel:   WS1   WS2   WS3   WS4   WS5
Now, with the user, in parallel: WS7   WS8   WS9   (+ D7 investigation)
After WS1–WS4 merge:            WS6 (proto)  ─┐
After WS1:                      WS10          ├─→ integration plans: G1 (needs WS11), G2, G3, TV1, ANY1, CAR1, G4
After the spikes report:        plans for the real capture/encode/decode code ─┘
```

**Ruling:** each of WS1–WS5 runs in its own session and its own worktree/branch (`feat/gs-ws1-access`, …), cut
from `main`, one PR each, merged by Claude after review and green CI (user's standing rule). The new crates join the
workspace through the existing `members = ["crates/*", …]` glob, so no shared manifest edit is needed; a workstream
that needs a new workspace dependency adds it to the root `Cargo.toml` `[workspace.dependencies]` in its own PR (a
one-line conflict at worst, resolved on merge).

## Shared contracts between workstreams

The workstreams never import each other in this wave; integration (WS6 and later) converts between their types.
These names are fixed here so the later glue is mechanical:

- Device identity everywhere: `DeviceKey([u8; 32])` = SHA-256 of the device's pinned certificate (phase-2 fingerprint).
  WS1 and WS4 each define it locally with this exact name and representation.
- Input kinds, one bit each, matching spec §7.4 `want_input` / `granted`: gamepad = `0b001`, touch = `0b010`,
  keyboard_mouse = `0b100`. WS1 exposes `InputRights` and WS2 exposes `InputMask`, both with `fn bits(self) -> u8` and
  `fn from_bits(u8) -> Self` using these values.
- Times are `u64` microseconds on the shared clock (`crates/sync`), passed in by the caller: no crate in WS1–WS5 reads
  a clock itself, so every timing rule is testable.

## Integration notes found while planning (for WS6 and the integration plans)

- **WS1 → WS10/WS6:** the administrator proof signs a fixed 121-byte message (domain tag, PC key, phone key, purpose,
  nonce) with ECDSA P-256 / SHA-256 in ASN.1 DER, the form Android Keystore produces; challenges live 60 s. The phone
  side must build exactly that message (WS1 plan, Task 4).
- **WS2 → phone + WS6:** the phone repeats KeyState, MouseState and GamepadState every 100 ms while anything is held or
  off-neutral (the spec said KeyState only; without it the 300 ms dead-man would release a held stick or drag); the
  absolute pointer starts at the centre (32768, 32768); wheel in Windows units (120 per notch); the PC app calls the
  gate's `tick` at least every 50 ms and `focus_lost` on foreground changes. WS2 also blocks Alt+Esc (switches windows
  like Alt+Tab), beyond the spec's literal list.
- **WS3 → WS6:** the frame length travels inside the FEC-coded data, so §7.1's `VideoFragment` needs no length field;
  `/review-protocol` must check that layout. FEC crate: `reed-solomon-simd` (MIT AND BSD-3-Clause).
- **WS5 → transport owner (follow-up, not in any WS):** the voice-tuned 64 KiB congestion floor allows only ~5 Mbit/s
  at the ~100 ms clumped RTT, below video's 10 Mbit/s start, and quinn 0.11 does not expose bytes in flight to the
  scheduler. Needs its own small design before G2. **Done** in
  `docs/superpowers/specs/2026-12-19-transport-video-readiness-design.md`: 1 140-byte fragments that fit every path,
  a congestion floor that rises while video is open, and 2 MiB receive buffers for a clump of video. Also: the desktop app must request 1 ms timer resolution while
  streaming (Windows sleeps default to 15.6 ms), and send-call CPU cost at 25 Mbit/s is measured in G2.

## Global Constraints (every workstream)

- Rust stable, edition 2024, `rust-version` 1.89, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden
  in `crates/`, `thiserror` in libraries, no `anyhow` in crates, `tracing` for logs.
- Crates in `crates/` do not depend on the platform (no `windows`, no `ndk`, no Tauri) and do no I/O except WS5
  (inside `crates/transport`, already async/quinn).
- Never log names, addresses, tokens, keys, window titles, application paths or input contents (§6.4 "Logs").
- New dependencies: check licence against `deny.toml` and the current API with context7 before use.
- English everywhere in code and docs; no user-facing strings in WS1–WS5 (copy lives in the apps, Spanish first).
- Each task ends with `/tests`; WS1 and WS4 also `/review-security`; WS2 and WS5 also `/review-realtime`;
  WS3 `/review-realtime`.
