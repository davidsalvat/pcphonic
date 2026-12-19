# Android app (final UI) and phone ↔ PC sync — design

Status: approved by the controller under the user's standing go-ahead (2026-12-18) to self-approve
phase designs. Design only: no product code changes until phase 3 (`test/phase3-device-run`) and the
desktop app (`feat/desktop-app`) are merged to main. Mockups: `2026-12-19-mobile-app/mockups-v1.png`
(source, git-ignored: `.superpowers/brainstorm/mobile/mobile-v1.html`). The drawings in the mockups
are placeholders; the app uses frames of the desktop's 3D figure (§6.2).

## 1. Intent

The user wants the phone app and the desktop app to be **one product**: the same colours, logo,
letter, words, button and rules, and the two screens always telling the same story (muted on one is
muted on the other, the same position, the same problem). Today the phone shows one Material
button with dynamic system colours and a status sentence; the desktop has its own identity
(`docs/superpowers/specs/2026-12-19-desktop-app-design.md` §8). This spec brings the phone to that
identity and defines what each side tells the other.

Success:
- Put side by side, a non-technical person recognises the same app on both screens.
- Tapping the mic on either device changes both buttons in under 100 ms (LAN), with no click in the
  voice.
- No visible string on the phone uses jargon or repeats what the drawing, bars or button show.
- Every colour, size and shared string has exactly one source in the repository.

## 2. Goals, non-goals, anti-goals

Goals:
1. One design-token source for both apps, generated into CSS (desktop) and Kotlin/XML (Android).
2. One catalog for the strings both apps show (positions, problems, permission reasons, settings).
3. The phone's screens and states (§6), its permission moments (§7), notification (§8), settings
   (§9), the problem page (§10) and a debug-only developer page (§11).
4. Logo, adaptive icon, themed icon, notification icon and splash from the desktop logo geometry (§5).
5. The sync model and the protocol additions it needs (§13), flagged for `/review-protocol`.

Non-goals (later, each gets its control when its feature exists — no dead controls, desktop §3):
speaker mode ("Oír el ordenador en el móvil", "Sonar por"), battery modes, push to talk with the
volume key, voice volume, Bluetooth, forcing a route, the quick settings tile, light theme, the
away-from-home relay.

Anti-goals: any permission asked when the app opens; any number outside "Opciones para expertos";
Material You dynamic colour (it would replace the brand with the wallpaper's colours); a
generic-looking app (cards, pills, FAB, icon rail, spinners, gradients); worsening the voice delay
budget; a sync design where the two screens can disagree for longer than one message round trip.

## 3. Approaches considered

### A. The drawing on the phone

| | Approach | Trade-off |
|---|---|---|
| A1 | Frames of the desktop's figure, rendered in portrait and shipped as images; cross-fades between scenes | Zero GPU cost, but not live and the transitions are fades (against the desktop's rule) |
| **A2** (chosen, user 2026-12-19: "sí, pero ultra óptimo") | **The desktop's own figure bundle in a WebView, fed by the phone's own sensors, drawn only on demand** (§6.2), with A1's still frames as the instant first image and the fallback | Identical and live from one source of art; the cost is held near zero by drawing only when something moved (§6.2 budget) |
| A3 | Native port (Filament/SceneView) | Cheaper per frame than a WebView, but two renderers of one rig to keep identical: the opposite of "one source" |

The user asked for live motion on the phone with battery use kept to the minimum. What costs
battery is drawing frames, not having a WebView: A2 draws nothing while the phone and the scene
are still, so its idle cost is that of a static image.

### B. One source of truth for tokens

| | Approach | Trade-off |
|---|---|---|
| **B1** (chosen) | **`design/tokens.json` (W3C Design Tokens format) + a small Rust generator** (`tools/design-tokens`) writing `ui/src/styles/tokens.css`, `Tokens.kt` and `colors.xml`; CI fails if generated files are stale | One file to edit; Rust-only tooling (project rule); generated files stay committed so neither build needs the tool |
| B2 | Desktop `tokens.css` stays the source; a parser writes Kotlin | CSS is the wrong source format (no types, no per-platform sizes) |
| B3 | Style Dictionary (Node) | Another Node tool in the Rust build; heavier than the problem |

### C. Sync model

| | Approach | Trade-off |
|---|---|---|
| **C1** (chosen) | **One owner per value.** The owner applies it and broadcasts it; the other side sends a *wish*; the screen shows the wish at once and settles on the owner's answer | No conflicts by construction; mute stays where it is applied (the PC, sample-exact with a fade); trivial to test |
| C2 | Replicated state, last writer wins by hybrid logical clock (DESIGN §7 first idea) | Needed only when two sides can both apply a value. None can today; adds clocks and merge rules for nothing |

C1 changes DESIGN §7's "most recent wins" wording: there is nothing to win, each value has one
owner. `crates/sync` keeps the clock sync; its HLC is not needed for settings (§13.6).

## 4. Shared design system

### 4.1 Source and generated files

```
design/
  tokens.json            the only place a colour, size, radius or duration is written
  i18n/es.json, en.json  strings shown by both apps (§12.1)
  icons.json             the line icons on a 24 grid (wifi, cable, settings, mic, mic slash, back)
  logo.json              the logo paths on a 100 grid (disc, hole, arc) and their colours (token refs)
tools/design-tokens/     Rust bin: `cargo run -p design-tokens` (also `-- --check` for CI)
```

Generated (committed, header "generated by tools/design-tokens, do not edit"):

| Output | Used by |
|---|---|
| `ui/src/styles/tokens.css` | desktop (replaces today's hand-written file; `contrast.test.ts` keeps parsing it) |
| `ui/src/i18n/shared.es.json`, `shared.en.json` | desktop, merged into its `es.json`/`en.json` at load |
| `ui/src/window/icons.ts`, `ui/src/lib/logo.ts` | desktop icons and `Logo.svelte` |
| `app/src/main/java/app/pcphonic/ui/Tokens.kt` | Compose theme: `object Tokens { val Bg = Color(0xFF1B2532) … }`, sizes as `Dp`/`TextUnit` |
| `res/values/colors.xml` | launcher, splash and notification (XML needs resources) |
| `res/values/strings_shared.xml`, `res/values-es/strings_shared.xml` | phone (keys flattened: `position.ear` → `position_ear`) |
| `res/drawable/ic_*.xml` | icons and logo as VectorDrawables (§5) |

`/tests` runs `design-tokens --check`. A token change is one commit touching `design/` plus the
regenerated files of both apps: they cannot drift.

### 4.2 Colours (unchanged from desktop §8)

`bg #1B2532`, `bg-raised #223042`, `bg-sunken #16202B`, `line #33455B`, `text #E6ECF2`,
`text-2 #9FB0C3`, `accent #F28A3C`, `on-accent #2A1405`, `ok #34C98B`, `on-ok #0D2A1E`,
`warn #F2C94C`, `bad #EB5757`, `figure #C9D6E3` and the figure fills. Dark only (v1, as desktop).

Fix found while reading: `Logo.svelte` draws the arc in `#3CCB8F`, not the `ok` token `#34C98B`.
In `logo.json` the arc references `ok`; the desktop logo becomes `#34C98B` (a 2 % shift no one will
see, and one green in the product). Controller's call.

On Android: `PcphonicTheme` builds a Material 3 `darkColorScheme` from the tokens
(`primary = accent`, `onPrimary = onAccent`, `background = surface = bg`,
`surfaceContainer = bgRaised`, `outline = line`, `error = bad`…) so stock widgets that remain
(dialogs from the system aside) are on brand. `dynamicDarkColorScheme` and the light scheme are
removed. System bars: edge-to-edge, transparent, light icons. Manifest theme becomes a dark
`Theme.PCphonic` (window background `bg`) so no white flash before Compose draws.

### 4.3 Letter

Onest (OFL), bundled as `res/font/onest_{400,500,600,700}.ttf` (latin + latin-ext, from the same
release as the desktop's `@fontsource/onest 5.3.2`; `OFL.txt` alongside). The type scale is in
`tokens.json` with a `desktop` and a `phone` value; the phone values are smaller where the phone
is narrower (a 360 dp screen must fit "En el bolsillo" on one line):

| Token | Desktop | Phone | Weight | Use |
|---|---|---|---|---|
| `type.title` | 54 px, −1.4 | 44 sp, −1.1 | 600 | Position title |
| `type.line` | 22 px | 19 sp | 500 | The one line under the title |
| `type.heading` | 34 px | 30 sp | 500 | Page headings (Ajustes) |
| `type.body` | 15 px | 16 sp | 400–500 | Rows, buttons |
| `type.note` | 13.5 px | 13.5 sp | 400 | Secondary text in rows |
| `type.label` | 12 px, +0.08em, caps | 12 sp, same | 500 | Section labels |
| `type.numbers` | 13 px | 13 sp | 400/500 | Advanced numbers |

The phone's text scales with the system font size (sp); layouts wrap, never clip (tested at 200 %).

### 4.4 Shape, space, motion

- Spacing on a 4 grid; screen margin 22 dp (phone), 36 px (desktop).
- Radii: buttons are full-round (height/2); menus 14; the phone frame has no cards at all.
- Hairlines: 1 dp `line`. Paper grain: the same 120 px noise tile at 3 % over the whole screen
  (a tiled `ImageBitmap` drawn once with `drawWithCache`; skipped if it costs > 1 ms a frame).
- Motion tokens: `motion.fast 100 ms` (button press), `motion.base 200 ms` (state colour, scene
  cross-fade), `motion.wait 1200 ms` (one turn of the waiting arc). `prefers-reduced-motion` /
  Android "remove animations" (animator duration scale 0): instant changes, the arc stands still.

### 4.5 Shared components (same look, two implementations)

| Component | Spec |
|---|---|
| **Mic button** | Round, no ring. Desktop 72 px, phone 80 dp, bottom right. `live`: `ok` fill, `on-ok` icon, brightness 0.85→1.10 and scale ≤ +5 % with the voice level. `muted`: `line` fill, `text-2` icon with slash. `idle` (no session): `line` fill, no slash. `waiting` (searching/connecting): the disc in `line` with the logo's green arc turning around it (`motion.wait`). Press: scale 0.95. |
| **Route row** | Top right: route icon 18 + four bars (3 × 5/8/11/14, gap 2), hairline divider, settings icon 20. No words. Tap target 40 dp each. |
| **Title block** | Bottom left: title (`type.title`), then at most one line (`type.line`), then at most one action: an orange full-round button (main action) or an underlined `text-2` link (secondary: "Volver a automático", "Cancelar"). |
| **Plain page** | Back arrow + "Volver" top left, heading, sections with caps labels, rows ≥ 60 dp separated by hairlines. Segmented control (`bg-sunken` track, orange selected), switch (`ok` when on), radio (orange ring). |
| **Folded menu** | `bg-raised`, radius 14, `menu-shadow`, rows 48 dp, the active choice marked by a 6 dp orange dot. |
| **Waiting arc** | The only progress indicator in the product, on both apps (desktop adopts it for "Buscando tu móvil…"). No spinners, no progress bars. |

## 5. Logo and icons

Geometry from desktop §8 (100 grid): disc centre (47,50) r 31 `accent`; phone-shaped hole 17 × 38
rx 5.5 centred on the disc (cut out, `evenodd`); arc r 42 from −56° to +56°, stroke 7.5, round caps,
`ok`. Word mark: lowercase **pc**phonic, Onest 700, "phonic" in `accent`.

- **Adaptive launcher icon** (`mipmap-anydpi-v26/ic_launcher.xml`): background = `bg` colour;
  foreground = the logo as a VectorDrawable on a 108 viewport. The logo's visual bounds are
  x 16–92.75, y 11.4–88.6, centre (54.4, 50), farthest point 42.1 units from it (the arc's caps).
  To sit inside the 66 dp safe circle with 2 dp to spare: `scale 0.736`, `translate (13.95, 17.2)`
  (a point p maps to 0.736·p + t; the centre lands on (54, 54)). The hole is cut out so the
  background shows through.
- **Themed icon** (Android 13+, `<monochrome>`): the one-colour logo (disc with hole + arc) with the
  same transform.
- **Legacy icon** (API < 26 is below minSdk 29: not needed). Play Store icon 512 px rendered by the
  generator from the same paths.
- **Notification small icon** (`ic_notification.xml`, 24 dp, white): the one-colour logo, viewport
  100, no transform (bounds fit). Status-bar size makes the arc 1.8 dp: still legible.
- **Splash** (Android 12+ SplashScreen API, `core-splashscreen`): background `bg`, icon = the
  adaptive foreground, no branding image, no animation; dismissed on the first Compose frame.
- **In-app**: the word mark appears only on the first-run screen and at the foot of Ajustes (with
  the version). Nowhere else: the colours already say whose app it is.

## 6. Screens and states (phone)

### 6.1 Layout of the main screen

Same composition as the desktop window, in portrait: the scene fills the screen; the route row is
top right; the title block bottom left; the mic button bottom right. Nothing else. Safe-drawing
insets respected; the scene draws under the system bars.

### 6.2 Scenes

The scenes are the desktop's: `pairing` (desk, computer showing a code), `searching` (desk at 55 %
opacity, no person), `ear`, `hand`, `pocket` (person seated, three-quarter back), `table` (desk,
computer, phone lying on it, no person), `far` (phone alone on a side table, no computer). The
desktop's figure code gets a portrait camera per scene (same rig, same edge pass, same transitions
as human motion).

**Live figure (§3 A2).** The desktop's `ui/src/figure` is also built as a small stand-alone bundle
(`ui/figure-embed/`, no Svelte, no Tauri bridge) packed into the APK's assets and loaded in one
`WebView` behind the Compose screen (`WebViewAssetLoader`, no network access, JavaScript bridge
limited to one inbound method). It receives the scene from `viewOf` and the phone's orientation,
and draws the drawn phone exactly as the real one is held, like the desktop. The phone's own size
comes from its own display metrics and model (the same `PhoneShape` values it sends to the PC).

Orientation source: `TYPE_GAME_ROTATION_VECTOR` read in Kotlin (`SensorManager`, no permission, no
magnetometer) **only while the main screen is visible**, at the sensor's UI rate, and posted to the
page as at most 30 updates a second. This is display only and never touches the Rust engine or
the voice (the Kotlin ↔ Rust rule is about the engine; the audio path is unaffected).

Battery rules (the user's "ultra óptimo"), each one tested (§15):
1. **Draw on demand, never in a loop.** The page renders a frame only when the pose changed by more
   than 0.5° or 1 mm, or a transition or prediction is running; otherwise it requests no frame. A
   still phone costs zero frames per second after 300 ms.
2. **At most 30 frames a second**, even on 120 Hz screens; device pixel ratio capped at 1.5;
   antialiasing by the edge pass only (no MSAA); shadows off on the phone.
3. **Only while seen.** The WebView is paused (`onPause` + `pauseTimers`) and the sensor listener
   unregistered when the app leaves the screen, the screen turns off, or another page (Ajustes)
   covers it. Nothing runs in the background, ever.
4. **Lazy and cached.** The WebView is created the first time the main screen is shown in a session
   and kept while the activity lives; the first image on screen is the still frame of the current
   scene (A1, `res/drawable-nodpi/scene_<name>.webp`), replaced when the live frame is ready. No
   cold-start flash.
5. **Steps down on its own.** System battery saver on, thermal status ≥ moderate
   (`PowerManager.getCurrentThermalStatus`), or "remove animations": the live figure is off and the
   still frames are shown (cross-fade `motion.base`). No setting for it: the app decides.
6. **Budget, measured on the reference phone** (Xiaomi 14T Pro) with `dumpsys batterystats` and the
   GPU profiler: phone still, app open → ≤ 1 frame/s average over a minute; phone moving in hand →
   ≤ 30 frames/s; extra drain of the live figure versus the still frame ≤ 5 % of the screen-on
   drain. If a device cannot meet it, the app keeps the still frames there (rule 5 decides by a
   measured frame time > 20 ms over 2 s).

Until the figure bundle and the still frames exist (they need `feat/desktop-app` merged), the app
ships the placeholder line drawings of the mockups as VectorDrawables.

### 6.3 State table

The phone's view is a pure function `viewOf(session, pcState, local)` (`ui/View.kt`), mirroring
the desktop's `view.ts`, unit-tested like it. The first row that matches wins.

| # | State | Scene | Title | Line | Action | Mic | Route row |
|---|---|---|---|---|---|---|---|
| 1 | A permission moment is open (§7) | current | current | the reason | "Seguir" | as below | as below |
| 2 | A permission was refused | current | — | what is lost | "Intentar otra vez" or "Abrir ajustes" (if blocked) | idle | hidden |
| 3 | First run: no computer saved | pairing | — | "Abre PCphonic en tu ordenador y escanea el código que aparece." | "Escanear el código" | hidden | hidden |
| 4 | A link arrived (code from the system camera) | pairing | — | "¿Conectar este móvil con tu ordenador?" | "Conectar" + link "Cancelar" | hidden | hidden |
| 5 | Preparing the code reader / connecting | pairing | — | "Preparando el lector de códigos…" / "Conectando con tu ordenador…" | — | waiting | hidden |
| 6 | Pairing failed (expired, used, not ours, not found) | pairing | — | today's `code_*` / `pc_not_found` sentence | "Escanear el código" | hidden | hidden |
| 7 | Computer forgot this phone / identity damaged | pairing | — | `forgotten` / `identity_damaged` | "Conectar de nuevo" | hidden | hidden |
| 8 | Idle: computer saved, no session | searching | — | first time only: "Toca el micrófono para que te oigan." | — | idle (tap = start) | settings only |
| 9 | Searching (session started, PC not reached) | searching | — | "Buscando tu ordenador…" (or the phone diagnostic's sentence, §10) | "Ver qué pasa" when a diagnostic has a page | waiting | route, 0 bars |
| 10 | PC away (known, not answering) | searching | — | "Esperando a tu ordenador…" | — | waiting | route, 0 bars |
| 11 | Connected, a problem from either side (§13.4) | position | position | the problem's short line | "Ver qué pasa" | live/muted | route + bars |
| 12 | Connected, the position was chosen by hand | position | position | — | link "Volver a automático" | live/muted | route + bars |
| 13 | Connected | position (`hand` until the PC says) | position | — | — | live/muted | route + bars |
| 14 | Busy / update needed / failed to start | searching | — | `busy` / `update_*` / `failed` | "Intentar otra vez" when retrying helps | idle | settings only |

Rules carried from the desktop: no sentence when all is well; one line and at most one action;
"Volver a automático" whenever the position was chosen by hand **on either device**.

### 6.4 The mic button is the start, the mute and the unmute

- **Idle → tap**: walks the permission moments (§7), starts the foreground service and the search.
  A session started by this tap starts **unmuted** (the user tapped to talk): the phone sends
  `mute: false` as its first wish. An automatic reconnection (wifi blip, PC restart) keeps the mute.
- **Live ↔ muted → tap**: a mute wish (§13). The button changes at once (optimistic) and settles on
  the PC's answer; if no answer comes in 1 s, it goes back and the line says
  "No hemos podido silenciar. Inténtalo otra vez.".
- **Waiting → tap**: nothing (a short press animation only). Stopping is in the route menu and the
  notification.
- The voice never starts by itself (phase 2 rule), including after pairing: pairing ends in state 8.

### 6.5 Route menu

Tapping the route opens the folded menu (mockup "Cómo está conectado"): first line the computer's
name in `text-2` (from its `Hello.name`), then the routes available now with the active one dotted,
a hairline, and **"Desconectar"** (stops the session: Bye `UserStopped`, service stops, state 8).
When the cable is offered (today's `offerCable` cases) the "Cable" row is present even if not up;
tapping it shows the cable guidance as the line ("Conecta el cable al ordenador y activa «Compartir
conexión por USB».") with "Abrir ajustes".

### 6.6 A long mute: reminder, then the microphone turns off

Muting is done on the PC, so the phone keeps recording and Android keeps its green microphone dot.
The user decided (2026-12-19) that a long mute asks, from the lock screen, whether to keep the
microphone on, and turns it off when nobody answers:

1. After **5 minutes** muted (`mute.reminder_after`), the phone plays a short sound, or vibrates
   if the phone is on silent or vibrate (it follows the ringer mode; nothing in Do Not Disturb
   unless the channel is allowed through), and posts a notification: "Sigues silenciado. ¿Apagamos
   el micrófono?" with the actions **"Apagar"** and **"Dejarlo encendido"**. The actions work from
   the lock screen without unlocking (public visibility, no authentication on the actions; the
   text has no personal data).
2. **"Dejarlo encendido"**: the notification goes away and the 5 minutes start again.
3. **"Apagar"**, or **no answer in 30 seconds** (`mute.answer_window`): the phone stops capturing
   (the AAudio stream is stopped, the green dot goes away) and releases the low-latency wifi lock.
   The session stays connected (control only), the button stays muted on both screens, and the
   notification becomes "Micrófono apagado" with "Volver a hablar" and "Parar".
4. **Unmuting from anywhere** (phone button, notification, PC button) restarts capture, then the PC
   unmutes when the first frame arrives (`PhoneState.mic_off` goes false), so the PC never fades in
   onto silence. Restarting takes about 100–300 ms; the button shows the waiting arc meanwhile.
5. While the mic is off, the PC shows nothing new (it is muted anyway) and never reports the
   missing stream as a problem.

New strings: `mute_reminder` "Sigues silenciado. ¿Apagamos el micrófono?", `mute_reminder_off`
"Apagar", `mute_reminder_keep` "Dejarlo encendido", `notif_mic_off` "Micrófono apagado". The
reminder uses its own channel "Avisos de silencio" (default importance, so it can sound) next to
the quiet connection channel. To verify on the device: restarting an input stream while the
microphone foreground service runs with the screen off is allowed on Android 14+ (the service was
started from the foreground); if a build refuses, the reminder still works and "Apagar" stays as
the only way to turn it off, with unmute asking to open the app.

## 7. Permissions on demand (phone)

Today's logic in `MainActivity` (reason first, then the system dialog on "Seguir", blocked-detection,
`onResume` re-check) is kept; only where it is shown changes: the reason is the title block's line
and "Seguir" its action (state 1). Order and triggers (DESIGN §2):

| Moment | Permission | Line (es) | If refused |
|---|---|---|---|
| First tap on the mic | Microphone | "Para enviar tu voz al ordenador." | "Sin permiso del micrófono no podemos enviar tu voz." + "Intentar otra vez" / "Abrir ajustes" |
| First session, right after | Notifications (13+) | "Para que puedas ver y parar la conexión desde la barra de arriba." | Nothing shown; the session goes on |
| Before the first pairing or search | Local network (17+) | "Para encontrar tu ordenador en tu wifi." | "Sin este permiso no podemos encontrar tu ordenador." + retry |
| Only after the system killed the service once, or on the first session > 10 min on Xiaomi | Unrestricted battery | "Para que no se corte cuando apagues la pantalla." | Nothing; asked again only after another kill |
| Phase 4+, choosing Bluetooth | Bluetooth | "Para saber si tienes auriculares conectados." | — |

Camera and location: never. Strings are the shared catalog's `permissions.*` (§12).

## 8. Notification

Channel "Conexión con el ordenador" (low importance, no sound). Outside the app there is no
drawing, so here text is needed:

| State | Text | Actions |
|---|---|---|
| Live | "Enviando tu voz al ordenador" | "Silenciar", "Parar" |
| Muted | "Silenciado" | "Volver a hablar", "Parar" |
| Searching | "Buscando tu ordenador…" | "Parar" |
| Stopped by the search timeout | "Conexión parada: no encontramos tu ordenador." | — |
| Muted 5 min (separate channel, §6.6) | "Sigues silenciado. ¿Apagamos el micrófono?" | "Apagar", "Dejarlo encendido" |
| Microphone off after a long mute | "Micrófono apagado" | "Volver a hablar", "Parar" |

Small icon: the one-colour logo; colour (`setColor`) `accent`. Tapping opens the app. "Silenciar"
sends the same mute wish as the button. The quick settings tile is a later item (non-goal) because
starting a microphone service from a tile needs the activity in front on Android 14+.

## 9. Settings (phone)

A plain page (mockups "Ajustes", "Opciones para expertos"), reached from the settings icon. Values
owned by the PC (§13) are shown and changed here as wishes; they are hidden when the connected
computer does not support them (an older PC) or when no computer is connected (they live on the
PC: the phone does not pretend to know them).

| Row | Owner | Notes |
|---|---|---|
| "Dónde está el móvil": Automático / Elegir yo + the five positions | PC | Same control as the desktop |
| "Quitar ruidos de fondo" | PC | |
| "Tus ordenadores": each name with "Quitar" (confirm "¿Quitar este ordenador?" Sí/No) | phone | Replaces the developer menu's "Olvidar este ordenador"; also tells the PC (§13.3) |
| "Conectar otro ordenador" | phone | Opens the code reader |
| "Opciones para expertos" (folded) | | |
| ↳ "Mostrar números" | each device, local | Shows Retraso, Pérdidas, Variación, Desfase del reloj top left over the scene, same as desktop, values from the PC (§13.2) |
| ↳ "Comparar" with a hold button "Original" | PC (action) | Hold = Discord hears the unclean voice; release = clean. Hidden when not connected |
| ↳ "Copiar informe" | phone | Phase 5 (diagnostic report without personal data); appears when it exists |
| Foot: word mark + version | | Long press on it opens the developer page in debug builds only |

"Tu altura" stays desktop-only (it sizes the PC's drawing and is stored on the PC).

## 10. "Ver qué pasa": the problem page

A plain page per problem: the problem's sentence large (`type.heading`-ish, 28 sp/600), one or two
lines of explanation (`text-2`), a line drawing of the situation (same line-art language, drawn as
VectorDrawables), and its fix: one orange button (the main fix) and at most one link. Problems,
sentences and fixes are the shared catalog's `diagnostics.*` and the DESIGN §8 table, so the
desktop's assistant (phase 5) reuses the same copy. The phone page exists for the problems whose
fix is on the phone: no wifi ("Abrir wifi"), different networks / router isolation / unstable wifi
("Conectar con cable", the cable guidance), cable without data, VPN, battery killed (brand guide),
voice quiet / clipping (from the PC: the fix is how you hold the phone). Problems whose fix is on
the PC (virtual mic missing, firewall, Discord not using our mic) show on the phone as the line
"Mira la pantalla del ordenador." without a page.

## 11. Developer page (debug builds only)

`BuildConfig.DEBUG` only: the code path and its strings are excluded from release (a `debug` source
set holds `DeveloperPage.kt` and `values/strings_dev.xml`; release has a no-op). Reached by long
press on the version at the foot of Ajustes (no longer the status line). Contents as today's menu:
mic source (raw / voice communication / voice recognition), transport (QUIC / phase-1 UDP),
congestion controller, engine numbers, sensor event counters, plus the new sync fields (`PcState`
revision, peer minor). English, technical, as today. The debug-only mic source selector on the main
screen goes away (it lives here). Same plain-page look, with a yellow `DEBUG` tag top right.

## 12. Copy

All visible strings in `values-es/strings.xml` (Spanish, primary) and `values/strings.xml`
(English), keys in English; `/review-copy` on every change. Vocabulary is the desktop's: "tu
ordenador", "tu móvil", "conectar", "Silenciar" / "Volver a hablar", "Ajustes", "Opciones para
expertos", "Quitar ruidos de fondo", positions "En la oreja / En la mano / En la mesa / En el
bolsillo / Lejos de ti". Never: emparejar, IP, puerto, latencia, red local, QUIC, códec, paquetes.

### 12.1 Shared catalog (`design/i18n`)

Moved out of both apps into the catalog (one wording each): `position.*`, `diagnostics.*`,
`permissions.*`, `route.*`, `window.mute`, `window.unmute`, `settings.where/auto/chooseYourself/
whichPosition/denoise/remove/removeAsk/yes/no/experts/showNumbers/compare/compareNote/compareHold/
back`, `advanced.numbers.*`. Conflicts found, resolved (controller's call):

| Key | Desktop today | Phone today | Catalog |
|---|---|---|---|
| `diagnostics.different_networks.message` | "El móvil y el ordenador están en redes diferentes." | "Tu móvil y tu ordenador están en redes distintas." | "Tu móvil y tu ordenador están en redes distintas." |
| `settings.phones` / phone list | "Tus móviles" | — | stays app-specific; the phone says "Tus ordenadores" |

### 12.2 New phone strings (es)

| Key | Text |
|---|---|
| `scan_code` | Escanear el código |
| `tap_to_talk` | Toca el micrófono para que te oigan. |
| `mute_failed` | No hemos podido silenciar. Inténtalo otra vez. |
| `see_what_happens` | Ver qué pasa |
| `look_at_pc` | Mira la pantalla del ordenador. |
| `disconnect` | Desconectar |
| `computers` | Tus ordenadores |
| `connect_another` | Conectar otro ordenador |
| `remove_computer_ask` | ¿Quitar este ordenador? |
| `open_settings` | Abrir ajustes |
| `notif_muted` | Silenciado |
| `voice_may_cut` | Tu voz puede cortarse. |
| `route_menu` (accessibility) | Cómo está conectado tu móvil |

Existing phone strings kept: `connect_hint`, `scanner_*`, `connecting`, `pc_away`, `busy`,
`forgotten`, `reconnect`, `update_*`, `code_*`, `identity_damaged`, `pc_not_found`,
`confirm_link_*`, `cancel`, `cable_*`, `searching`, `failed`, `retry`, `continue_` ("Seguir"),
`notif_*`, `search_stopped_notif`. Removed: `start`, `stop`, `stopped`, `connected`, `paired`
(the screen says these with the button and the drawing), `mic_source_testing` (moved to debug).

Accessibility: the mic button's content description is "Silenciar" / "Volver a hablar" /
"Empezar" by state; the title block is a polite live region (as today's status line).

## 13. Sync between the apps

### 13.1 Who owns what

| Value | Owner | Phone shows | PC shows | Message |
|---|---|---|---|---|
| Connection, route | each side its own link | route icon, bars, states 9–14 | tray colour, route icon | (QUIC itself) |
| Link bars 0–4 | PC (it sees loss and jitter of the voice) | bars | bars | `PcState.bars` **new** |
| Mute | PC (applied at its VB-CABLE output, 10 ms fade) | mic button | mic button | `PcState.muted` / `PhoneWish.mute` **new** |
| Position + chosen by hand | PC (the profile decision lives there) | scene, title, "Volver a automático" | figure, title | `PcState.position, chosen` / `PhoneWish.position` **new** |
| Noise removal on/off | PC | Ajustes | Ajustes | `PcState.denoise` / `PhoneWish.denoise` **new** |
| Compare (hold) | PC (action, not stored) | "Original" button | "Original" button | `PhoneWish.compare` **new** |
| Advanced numbers | PC measures | when "Mostrar números" is on | same | `PcState.numbers` **new**, only while wanted |
| Problems | the side that detects it | line + page | line (+ assistant, phase 5) | `PcState.problems` / `PhoneState.problems` **new** |
| Voice level (button glow) | phone, local capture level | mic button | PC's own meter | none |
| Phone name | phone | — | "Tus móviles" | `Hello.name` (exists) |
| Computer name | PC | route menu, "Tus ordenadores" | — | `Hello.name`, `PairResult.pc_name` (exist) |
| Phone size and model | phone | — | drawn phone | `PhoneShape` (desktop branch, minor 2) |
| Live pose | phone | — | figure | Pose module + `PoseWanted` (desktop branch, minor 2) |
| Phone forgets the PC | phone | "Tus ordenadores" | removes the phone from "Tus móviles" | `Bye(PhoneForgot)` **new value** |
| PC forgets the phone | PC | state 7 | — | `Bye(Forgotten)` (exists) |
| Tu altura, Mostrar números, mic source | local to each device | — | — | none |

### 13.2 Protocol additions (for `/review-protocol`; proto is not changed by this spec)

On top of `feat/desktop-app` (minor 2, control types 8 `PoseWanted`, 9 `PhoneShape`, module 5 Pose):

- `PROTO_MINOR = 3`, `SYNC_MIN_MINOR = 3`. Both sides send and accept the messages below only when
  both `Hello.minor ≥ 3`. Unknown TLV fields inside them are ignored (forward-compatible).
- **Control type 10 `PcState`** (PC → phone, reliable). Sent once right after `Hello`, then on every
  change; changes are coalesced to at most one message per 100 ms, **except mute, which is sent at
  once**. Fields (TLV):
  `rev u32` (increments per message; the phone drops older ones),
  `acked u16` (the last `PhoneWish.seq` the PC has applied),
  `muted u8`, `position u8` (wire enum below), `chosen u8`, `denoise u8`, `bars u8 (0–4)`,
  `problems` (repeated `u16` `ProblemId`, at most 4, most important first),
  `numbers` (optional, only while the phone asked: `delay_us u32, loss_permille u16, jitter_us u32,
  drift_ppm i16`; at most twice a second).
- **Control type 11 `PhoneWish`** (phone → PC, reliable). `seq u16` plus any of: `mute u8`,
  `position u8` (0 = automatic), `denoise u8`, `compare u8` (1 down, 0 up), `numbers u8` (1 = send
  numbers). The PC applies the wish if it can and always answers with a `PcState` carrying `acked`.
- **Control type 12 `PhoneState`** (phone → PC, reliable, on change): `problems` (repeated `u16`),
  `mic_off u8` (1 = capture stopped after a long mute, §6.6; the PC then expects no frames and
  unmutes only when it goes back to 0 and frames arrive).
- **Wire enum `Position`** (u8, never reused): 0 unknown, 1 ear, 2 hand, 3 table, 4 pocket, 5 far.
  Unknown values show as unknown (`hand` scene, no title).
- **Wire table `ProblemId`** (u16, never reused, in `crates/proto/src/problem.rs`, mapped to
  `crates/diagnostics` checks): 1 phone_no_wifi, 2 different_networks, 3 router_isolation,
  4 charge_only_cable, 5 vpn_active, 6 virtual_mic_missing, 7 voice_quiet, 8 voice_clipping,
  9 firewall_blocking, 10 discord_not_using_mic, 11 double_noise_removal, 12 battery_killed,
  13 cable_mobile_data, 14 bluetooth_delay, 15 unstable_wifi, 16 output_stopped.
  Unknown ids are not shown (the other app is newer; it has its own screen).
- **`ByeReason::PhoneForgot = 5`** (phone → PC): the user removed this computer on the phone; the
  PC removes the phone from its trusted list. An older PC sees `Other(5)` and treats it as a
  normal close (no harm: the phone deleted its side anyway).

No personal data in any of them; none is logged with values (names stay redacted as today).

### 13.3 Flows

- **Mute from the phone**: tap → button flips (optimistic) → `PhoneWish{seq, mute}` → PC fades
  within 10 ms of receipt → `PcState{acked: seq, muted}` → both buttons settled. Round trip on LAN
  ≈ 5–20 ms; the voice itself is muted from the next PC output block, so what Discord hears matches
  the button within one block plus the fade.
- **Mute from the PC**: PC applies → `PcState` at once → phone button changes. No wish needed.
- **Both at once**: each side's request reaches the one owner, which applies them in arrival
  order; the last `PcState` is the truth on both screens. No conflict rule needed.
- **Position**: the PC decides (auto, from MicEvents and voice) or applies the chosen one, and
  sends it. The phone never decides the position it shows.
- **Session start**: phone `Hello` → PC `Hello` → PC `PcState` → phone sends `PhoneWish{mute: false}`
  only if this session was started by a tap (§6.4) → steady state.
- **Older PC (minor < 3)**: no `PcState`. The phone hides the PC-owned settings, shows `hand` with no
  title, and mutes **itself**: the engine multiplies the capture by a 10 ms ramp to zero and keeps
  sending (silence), so the PC sees a steady stream. Real-time review applies (no allocation, an
  atomic target gain read per frame).
- **Older phone (minor < 3)**: the PC never sends `PcState`; the desktop keeps working as its spec
  says (its own mute, its own position).

### 13.4 Problems on both screens

Each side runs its own checks (`crates/diagnostics`) and sends the active ones. Each screen shows
the most important active problem, from either side, in its title-block line: the phone shows a
PC problem whose fix is the phone (voice quiet or clipping) with its page, and other PC problems as
"Mira la pantalla del ordenador."; the PC shows a phone problem (battery killed, Bluetooth delay)
as its sentence plus, in phase 5, "Mira la pantalla del móvil." The ordering table lives with the
ids in `crates/diagnostics` so both apps pick the same "most important".

### 13.5 Kotlin ↔ Rust

The phone engine (Rust) owns the connection, so it receives `PcState` and sends `PhoneWish` /
`PhoneState`. Over UniFFI only low-rate state crosses (CLAUDE.md): `Engine.pcState(): PcStateView?`
(polled with the existing 4 Hz loop; mute changes also wake a callback so the button settles
without waiting a poll), `Engine.wish(Wish)`, `Engine.setPhoneProblems(list)`. The voice level for
the button comes from the engine's existing stats at 15 Hz while the screen is visible (an atomic
peak meter written by the capture callback, read without locks).

### 13.6 DESIGN.md changes when implemented

§7 "Synchronization": replace "the most recent wins" with the one-owner rule (§3 C); the HLC stays
for clock sync and event time stamps only. §7 "What is shown" phone list becomes this spec's §6.
§2 table: unchanged. §9: add `design/` and `tools/design-tokens`.

## 14. Android structure

```
app/src/main/java/app/pcphonic/
  MainActivity.kt          activity: permissions moments, link handling, navigation (3 pages)
  ui/Tokens.kt             generated
  ui/Theme.kt              PcphonicTheme (colour scheme, Onest family, type scale), grain
  ui/View.kt               viewOf(...) pure mapping (§6.3), unit-tested
  ui/MainScreen.kt         scene, route row, title block, mic button
  ui/components/           MicButton, RouteRow, TitleBlock, Scene, PlainPage, Segmented, Hairline, WaitingArc
  ui/SettingsPage.kt, ui/ProblemPage.kt, ui/RouteMenu.kt
src/debug/java/.../DeveloperPage.kt   debug only
```

Navigation is a `when` over a small sealed `Page` with `BackHandler` (three pages: no navigation
library). Compose Material 3 stays as the base (theme, `Text`, `Switch` restyled); the visible
widgets are ours. `PairingFlow`, `MicService`, `ComputerStore`, `Engine`, `Scanner`, `Sensors` keep
their roles; `StatusText.kt` folds into `View.kt`.

## 15. Testing

- Generator: snapshot tests of every output; `--check` fails on a stale file; contrast of every
  text/background pair ≥ 4.5:1 computed from `tokens.json` (moves the desktop's contrast test to
  the source).
- Shared strings: every key used by either app exists in es and en; no key defined twice
  (app file vs catalog).
- `View.kt`: one test per row of §6.3 and for "no line when all is well", "Volver a automático when
  chosen on either side", "unknown position → hand, no title", optimistic mute and its 1 s revert.
- Compose screenshot tests (Roborazzi or Paparazzi, chosen at implementation after checking current
  docs with context7) of every state in §6.3 at 360 × 760 and at font scale 2.0.
- proto (when implemented): round-trip, truncation, unknown fields, minor gating, enum values fixed.
- Engine: wish → state round trip over a real QUIC pair with a fake PC; phone-side mute ramp has no
  step larger than the signal's own; nothing allocated on the audio thread.
- Live figure: a frame counter in the page (debug builds) proves rule 1 (0 frames/s 300 ms after
  the last pose change), rule 2 (≤ 30 frames/s while moving), rule 3 (0 frames and no sensor
  listener with the app in the background or under Ajustes) and rule 5 (battery saver or thermal
  status → still frame); the budget of rule 6 measured once per release on the reference phone.
- Long mute (§6.6), with a fake clock: reminder at 5:00 exactly, sound vs vibration by ringer mode,
  "Dejarlo encendido" restarts the 5 minutes, no answer in 30 s stops capture and sends
  `mic_off = 1`, unmute restarts capture before the PC unmutes; on the device, the actions work on
  the lock screen without unlocking.
- Device (`/dev-android`, mobile-mcp): every screen against the mockups; mute from each side flips
  both in < 100 ms (screen recording); `/measure-latency` shows no change in voice delay with the
  live figure on screen.
- Reviews: `/review-copy`, `/review-permissions` (manifest theme, MainActivity), `/review-protocol`,
  `/review-realtime` (phone-side mute, level meter), `/review-security` (Bye PhoneForgot removes trust).

## 16. Order and dependencies

1. Needs `test/phase3-device-run` merged (touches `MainActivity`, `Sensors.kt`, strings) and
   `feat/desktop-app` merged (`ui/`, proto minor 2, figure renderer).
2. Tokens + strings catalog + generator first (touches both apps; desktop files are regenerated,
   not hand-edited).
3. Phone look (theme, font, icons, splash, components, main screen with current data, settings
   local parts, developer page) — no protocol change, shippable alone.
4. Protocol minor 3 + engine + PC side + synced settings + problems.
5. Still frames, then the live figure (needs the desktop figure's portrait camera and embed bundle).
6. Long-mute reminder (needs `PhoneState.mic_off`, step 4).

## 17. Questions asked and answered (user, 2026-12-19)

1. **Live figure on the phone**: yes, at the lowest possible battery cost → §3 A2, §6.2 rules 1–6.
2. **Long mute and the microphone light**: sound or vibration, a notification with direct actions
   that work without unlocking, the microphone turns off when nobody answers in 30 s, and keeping
   it on restarts the wait → §6.6. (Reading of the answer; the 5-minute wait is the controller's
   call.)
3. **Idle screen hint** (still open, asked again in plainer words): after the first session, the
   screen where nothing is being sent yet shows only the grey microphone button; is that enough, or
   should "Toca el micrófono para que te oigan." always be there? Until answered: only the first
   time.
4. **"Tus ordenadores" in Ajustes even with one computer**: yes.

## 18. Left to the builder

Exact VectorDrawable placeholder paths; the problem-page illustrations; component internals;
the grain tile cost check; the screenshot-test library; the exact coalescing timer; how the 15 Hz
level is exposed (atomic read through UniFFI or a callback).
