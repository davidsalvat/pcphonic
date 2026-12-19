# Desktop app (first visual version) — design

Status: approved by the controller under the user's standing go-ahead (2026-12-18) to self-approve
phase designs. The user chose the colours and the minimal window in conversation on 2026-12-19, and
asked to bring this work ahead of phase 4 (speaker mode). Measurements: `docs/measurements/2026-12-desktop-app.md`.

## 1. Intent

Today the PC side is a console program. The user wants a real window that a non-technical person
understands at a glance, with PCphonic's own look: a large microphone button that shows your voice
level, the connection, and nothing else until something needs attention.

Success: the user sees at once whether the PC hears them and can mute with one press; the window
always agrees with what the voice chain is doing; nothing in the window uses jargon (CLAUDE.md
principle 1).

## 2. Goals

1. A Tauri 2 desktop app (Svelte + TypeScript frontend in `ui/`) that runs the same receiver the
   console program runs today (QUIC, voice stage, VB-CABLE output), in one process.
2. A small window (420 x 480):
   - **Microphone button**, large and centred (§7): it rests on the raised blue background and
     fills green from the bottom with the voice level; orange and slashed when muted. Mutes what
     goes to the PC's virtual microphone, on the PC, instantly.
   - **One line under the button, only when something needs the user** ("Tu voz puede cortarse",
     "Buscando tu móvil…") with at most one action. When all is well there is no sentence: the
     button and the bars say it.
   - **Top right, one row**: the active connection route as an icon (wifi or cable) with four
     signal bars, a hairline divider, and the settings icon. Clicking the route opens a folded
     list of the routes available now, the active one marked. No words next to the bars.
   - **Pairing**: with no phone connected and a code open, the pairing QR fills the window with one
     instruction.
   - **Ajustes** (a plain page, back arrow top left): "Dónde está el móvil" (Automático / Elegir
     yo, which reveals the four positions), "Quitar ruidos de fondo" (on/off), "Tus móviles" (each
     with "Quitar") and "Conectar otro móvil" (shows the pairing QR in the window). Collapsed under
     "Opciones avanzadas": "Mostrar números" (delay, loss, jitter, drift) and "Comparar" (hold to
     hear the original voice; today's `c`).
3. A **tray icon**: green (connected), amber (searching / unstable), red (problem). Closing the
   window hides it to the tray; "Salir" in the tray menu quits.

## 3. Non-goals (later phases)

- Installer, signing, start with Windows (phase 5). Light theme (v2; dark only now).
- Settings seen in the mockups but not backed by the receiver yet: noise-removal strength levels
  (the chain has on/off only), voice volume, the anti-dropout margin, forcing a route, Bluetooth,
  the support report. They appear when their feature exists, not as dead controls.
- Diagnostic assistants UI, settings sync with the phone, speaker mode (phase 4).
- Changing how the voice chain decides the profile.

Anti-goals: anything that worsens the voice latency budget; any visible number outside Advanced;
the window being required (the receiver keeps working with the window hidden or closed to tray).

## 4. Approach

For the app shell: Tauri 2 (already decided in DESIGN §9). The console binary stays: the
measurement and test commands (`measure`, `soak`, `listen`, `voice-file`) are developer tools and
remain in `pcphonic-desktop`. The receiver code moves into a library both binaries use.

## 5. Desktop architecture

```
apps/desktop          (crate pcphonic-desktop)
  src/lib.rs          receiver as a library: start(config) -> ReceiverHandle
                      ReceiverHandle: snapshot() -> UiSnapshot, set_mute(bool), set_position(Choice),
                      set_denoise(bool), compare(bool), open_pairing(), shutdown()
  src/main.rs         the console tool, now a thin client of lib.rs (unchanged behaviour)
apps/pc               (crate pcphonic-pc, Tauri 2, the user-facing app; binary "PCphonic")
  src/main.rs         tray, window, commands, the UI bridge
  tauri.conf.json
ui/                   Svelte 5 + TypeScript + Vite, built into apps/pc
```

- **UiSnapshot** (≈10 Hz): connection state, phone present, muted, profile + whether the user
  chose it, voice level, route and bars, the Advanced numbers. A plain serde struct; the strings
  shown to the user are **keys**, translated in the frontend from `es.json`.
- Commands: `set_mute`, `set_position(auto|ear|hand|table|far)`, `set_denoise`, `compare(down|up)`,
  `open_pairing`, `forget_phone`.
- **Mute** is done on the PC, at the output to VB-CABLE, with a 10 ms fade (no click), so it
  works with any phone version. Real-time review applies.
- The app replaces `pcphonic-desktop run` for daily use, and `/dev-desktop` switches to it.
  `run` stays as a developer tool. Both share one single-instance lock (moved into the library)
  and the same port, so they never run at the same time. Opening the app twice focuses the
  existing window; starting `run` while the app is open fails with a clear message.
- The data dir, identity, pairing and firewall behaviour are the existing ones; no change.
- The wire format is untouched.

## 6. Visual identity (v1, dark)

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

Contrast: all text pairs meet WCAG AA (4.5:1) on `--bg` and `--bg-raised`; checked in a test.
Font (OFL, bundled): Onest, chosen by the user over three other sans faces; 600 for
headings, 400-500 for the rest.

**Logo** (concept C, chosen by the user): an orange disc (the microphone button) with a phone-shaped
hole, and a green arc (the connection) **concentric with the disc**. Geometry on a 100 grid: disc
centre (47,50) r 31; hole 17 x 38 rx 5.5 centred on the disc; arc r 42 from -56 to +56 degrees,
stroke 7.5, round caps. A one-colour version (hole cut out) for the tray and light backgrounds.
The word mark is lowercase pcphonic in Onest 700, phonic in orange.

**Microphone button** (§7): large and centred, no ring around it. No cards, pills or icon rail:
settings are a plain page with hairline rules, and a faint paper grain covers the surface.

**UI rules from the user, for the whole program**: never write what the visuals already show
(four bars need no "very good connection"); avoid the generic AI-app look. Connection: every
route (wifi, cable, Bluetooth) can be up at once; the active one shows as its icon and bars and
the rest fold out below; switching is automatic and must not click or drop audio (transport
work, a later phase).

## 7. The microphone button

It rests on the raised blue background (`--bg-raised`) and fills green (`--ok`) from the bottom
with the voice level, smoothed so it looks calm (~300 ms release). Muted: it turns orange with a
slashed microphone. No phone connected: grey. `prefers-reduced-motion`: no pulse.

## 8. Copy

All strings in `ui/src/i18n/es.json` (Spanish) and `en.json`; keys in English; `/review-copy`
before commit. No numbers outside Advanced.

## 9. Testing

- desktop lib: mute fade has no step > the signal's own, no allocation in the callback, snapshot
  mapping, route and bars thresholds, a second receiver on the same data dir is refused.
- UI: Vitest for the window state mapping (no redundant text), the settings and their stored
  choices, i18n key coverage and contrast; a smoke run of the built frontend with a fake bridge,
  checked by screenshots of every state.
- Device: pair by QR, connect, watch the level on the button, mute, open the route menu;
  `/measure-latency` with the chain on, compared with the phase 3 device run.

## 10. Left to the builder

The Svelte component structure; the meter ballistics (must look calm: ~300 ms release); the tray
icon artwork (three coloured dots on the PCphonic mark).
