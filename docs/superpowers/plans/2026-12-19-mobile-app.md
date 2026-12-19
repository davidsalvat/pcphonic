# Android app (final UI) and phone ↔ PC sync — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the Android app the desktop app's identity (tokens, logo, Onest, components, copy) from one shared source, rebuild its screens per the spec (with the desktop's figure live on the phone, drawn only when something moves), sync mute, position, noise removal, numbers and problems with the PC, and turn the microphone off after a long unanswered mute.

**Architecture:** `design/` holds tokens, shared strings, icons and logo; a Rust generator (`tools/design-tokens`) writes the CSS/TS files of `ui/` and the Kotlin/XML files of the Android app, and `--check` keeps them in step. The phone UI is a pure `viewOf()` mapping rendered by a few Compose components. Sync uses one owner per value: the PC broadcasts `PcState`, the phone sends `PhoneWish` and `PhoneState` (protocol minor 3).

**Tech Stack:** Rust (edition 2024, serde_json for the generator), Kotlin + Jetpack Compose (Material 3 as a base only), `androidx.core:core-splashscreen`, UniFFI, Svelte 5 + TypeScript (desktop, regenerated files only), Bun.

**Spec:** `docs/superpowers/specs/2026-12-19-mobile-app-design.md` (mockups: `docs/superpowers/specs/2026-12-19-mobile-app/mockups-v1.png`).

## Global Constraints

- Start only after `test/phase3-device-run` and `feat/desktop-app` are merged to main. Rebase this plan's branch on main first; if `ui/`, proto minor 2 (`T_POSE_WANTED = 8`, `T_PHONE_SHAPE = 9`, `ModuleId::Pose = 5`) are not on main, stop and ask.
- Colours exactly: bg `#1B2532`, bg-raised `#223042`, bg-sunken `#16202B`, line `#33455B`, text `#E6ECF2`, text-2 `#9FB0C3`, accent `#F28A3C`, on-accent `#2A1405`, ok `#34C98B`, on-ok `#0D2A1E`, warn `#F2C94C`, bad `#EB5757`, figure `#C9D6E3`, figure fills as in today's `ui/src/styles/tokens.css`. The logo arc uses `ok` (`#34C98B`), not `#3CCB8F`.
- Phone type: title 44 sp/600/−1.1 sp, line 19 sp/500, heading 30 sp/500, body 16 sp, note 13.5 sp, label 12 sp caps +0.08 em. Desktop values unchanged (54/22/34/15/13.5/12 px).
- Mic button 80 dp (phone), 72 px (desktop). Screen margin 22 dp. Rows ≥ 60 dp. Motion: fast 100 ms, base 200 ms, wait 1200 ms.
- No dynamic colour, no light theme, no cards/pills/FAB/spinners. Waiting = the logo arc turning.
- No permission at app open. Camera and location never.
- Visible strings only in `values-es/strings.xml` (Spanish) + `values/strings.xml` (English), shared ones generated into `strings_shared.xml`. Keys English. Code, comments, commits English.
- Protocol additions gated by both `Hello.minor ≥ 3`; wire values never reused; `/review-protocol` before merging Task 9.
- No `unwrap()` outside tests; no `unsafe` in `crates/`; nothing allocated or locked on audio threads.
- Before each commit: `/tests`. Reviews per CLAUDE.md table (copy, permissions, protocol, realtime, security).

## Review Focus

1. **Font scale 200 % on a 360 dp screen**: "En el bolsillo" and two-line problem sentences wrap without covering the mic button. → Task 6 screenshot test at fontScale 2.0.
2. **Mute wish lost or PC never answers** (PC crashed mid-session): button reverts after 1 s and shows `mute_failed`, never stays wrong. → Task 5 test `optimistic_mute_reverts_after_1s`.
3. **Stale `PcState` arriving after a newer one** (reordered by reconnection): the phone keeps the higher `rev`. → Task 10 test `older_rev_is_dropped`.
4. **Older PC (minor 2)**: no PC-owned settings shown; mute still works on the phone side without clicks. → Task 10 `old_pc_mutes_locally` and Task 11 ramp test.
5. **Process death / rotation during a permission moment or a pairing**: the screen comes back actionable (today's behaviour must survive the rewrite). → Task 7 test `permission_moment_survives_recreation`.

---

### Task 1: Design source and generator (tokens, icons, logo)

**Files:**
- Create: `design/tokens.json`, `design/icons.json`, `design/logo.json`
- Create: `tools/design-tokens/Cargo.toml`, `tools/design-tokens/src/{main.rs,model.rs,css.rs,ts.rs,kotlin.rs,android_xml.rs,contrast.rs}`
- Modify: workspace `Cargo.toml` (member), `.claude/skills/tests` command list (add `cargo run -p design-tokens -- --check`)
- Generated: `ui/src/styles/tokens.css`, `ui/src/window/icons.ts`, `ui/src/lib/logo.ts`, `apps/mobile/android/app/src/main/java/app/pcphonic/ui/Tokens.kt`, `apps/mobile/android/app/src/main/res/values/colors.xml`, `res/drawable/ic_{wifi,cable,settings,mic,mic_slash,back}.xml`, `res/drawable/logo_color.xml`, `res/drawable/logo_mono.xml`
- Modify: `ui/src/lib/Logo.svelte` (paths and colours from `logo.ts`)
- Test: `tools/design-tokens/tests/{outputs.rs,contrast.rs}`

**Interfaces:**
- Produces: `tokens.json` in W3C DTCG shape: `{"color": {"bg": {"$type":"color","$value":"#1B2532"}, …}, "type": {"title": {"desktop": {...}, "phone": {...}}}, "size": {...}, "motion": {...}}`; token names kebab-case, emitted as CSS `--bg-raised`, Kotlin `Tokens.BgRaised`, XML `@color/bg_raised`.
- Produces: `design-tokens [--check]` — exit 0 when all generated files match, 1 and the stale paths on stderr otherwise.
- Produces (Kotlin): `object Tokens { val Bg: Color; …; val TitleSize: TextUnit; val MicButton: Dp; val MotionBase: Int }`.

- [ ] **Step 1: Write failing tests**: `css_matches_today` (generated `tokens.css` declares exactly today's custom properties and values, arc colour aside); `kotlin_has_every_colour` (each colour token appears as `Color(0xFFRRGGBB)`); `xml_is_valid_resources`; `check_detects_stale_file` (edit a temp copy, `--check` exits 1); `every_text_pair_meets_aa` (text, text-2, on-accent/accent, on-ok/ok on bg and bg-raised ≥ 4.5).
- [ ] **Step 2: Run** `cargo nextest run -p design-tokens` → FAIL (crate missing).
- [ ] **Step 3: Write** `design/*.json` from today's `tokens.css`, `icons.ts`, `Logo.svelte` (arc → `ok`), and implement the emitters (string building, no template engine). VectorDrawables: icons on a 24 viewport, stroke 2 (mic) / 1.8 (top row) with round caps; logo on a 100 viewport, hole as `fillType="evenOdd"`.
- [ ] **Step 4: Run** `cargo run -p design-tokens` then `cargo nextest run -p design-tokens` and `bun test` in `ui/` (desktop contrast and component tests still pass) → PASS.
- [ ] **Step 5: Commit** `feat(design): one token source for both apps`.

### Task 2: Shared strings catalog

**Files:**
- Create: `design/i18n/es.json`, `design/i18n/en.json`; `tools/design-tokens/src/strings.rs`
- Generated: `ui/src/i18n/shared.es.json`, `shared.en.json`; `apps/mobile/android/app/src/main/res/values/strings_shared.xml`, `values-es/strings_shared.xml`
- Modify: `ui/src/lib/i18n.ts` (merge `shared.<lang>.json` under the app file; a duplicate key is an error), `ui/src/i18n/{es,en}.json` (remove moved keys), Android `values*/strings.xml` (remove moved keys)
- Test: `tools/design-tokens/tests/strings.rs`, `ui/src/lib/i18n.test.ts`

**Interfaces:**
- Produces: Android names = dotted key with `.` → `_` (`position.ear` → `position_ear`, `diagnostics.voice_quiet.message` → `diagnostics_voice_quiet_message`); `{name}` placeholders → `%1$s` in order.
- Moved keys: spec §12.1 list. `diagnostics.different_networks.message` = "Tu móvil y tu ordenador están en redes distintas."

- [ ] **Step 1: Failing tests**: `es_and_en_have_same_keys`, `android_names_are_flattened`, `placeholders_become_positional`, `xml_escapes_apostrophes_and_quotes`; in `i18n.test.ts`: `shared_and_app_keys_do_not_overlap`.
- [ ] **Step 2: Run** both suites → FAIL.
- [ ] **Step 3: Implement** `strings.rs` and the merge in `i18n.ts`; move the keys.
- [ ] **Step 4: Run** generator, `cargo nextest run -p design-tokens`, `bun test`, `./gradlew :app:testDebugUnitTest` → PASS. Run `/review-copy`.
- [ ] **Step 5: Commit** `feat(i18n): one catalog for the strings both apps show`.

### Task 3: Android identity (font, theme, icons, splash)

**Files:**
- Create: `res/font/onest_{400,500,600,700}.ttf` + `res/font/OFL.txt`, `res/font/onest.xml` (font family), `ui/Theme.kt`, `res/mipmap-anydpi-v26/ic_launcher.xml`, `res/drawable/ic_launcher_foreground.xml`, `ic_launcher_monochrome.xml`, `res/values/themes.xml`
- Modify: `AndroidManifest.xml` (icon `@mipmap/ic_launcher`, theme `@style/Theme.PCphonic.Starting`), `res/drawable/ic_notification.xml` (one-colour logo), `gradle/libs.versions.toml` + `app/build.gradle.kts` (`androidx.core:core-splashscreen`, version checked with context7), `MainActivity.kt` (`installSplashScreen()`, `PcphonicTheme` from `Theme.kt`; delete the old `PcphonicTheme`); delete `res/drawable/ic_launcher.xml`
- Test: `app/src/test/java/app/pcphonic/ui/ThemeTest.kt`

**Interfaces:**
- Produces: `@Composable fun PcphonicTheme(content: @Composable () -> Unit)`; `val Onest: FontFamily`; `object PcType { val Title: TextStyle; val Line; val Heading; val Body; val Note; val Label; val Numbers }`.
- Launcher foreground group: `scaleX = scaleY = 0.736`, `translateX = 13.95`, `translateY = 17.2` on a 108 viewport (spec §5).

- [ ] **Step 1: Failing tests**: `scheme_uses_brand_colours` (`primary == Tokens.Accent`, `background == Tokens.Bg`, `outline == Tokens.Line`); `type_scale_matches_tokens` (Title 44.sp, weight 600).
- [ ] **Step 2: Run** `./gradlew :app:testDebugUnitTest --tests '*ThemeTest'` → FAIL.
- [ ] **Step 3: Implement**. Theme `Theme.PCphonic.Starting`: parent `Theme.SplashScreen`, `windowSplashScreenBackground @color/bg`, `windowSplashScreenAnimatedIcon @drawable/ic_launcher_foreground`, `postSplashScreenTheme @style/Theme.PCphonic` (`android:Theme.Material.NoActionBar`, `windowBackground @color/bg`, light status icons off). Edge-to-edge kept.
- [ ] **Step 4: Run** tests → PASS; `/dev-android`, check launcher (round and squircle masks, themed icon on), splash, notification icon against the mockup. Run `/review-permissions` (manifest touched).
- [ ] **Step 5: Commit** `feat(mobile): PCphonic look: Onest, brand theme, adaptive icon and splash`.

### Task 4: Components

**Files:**
- Create: `ui/components/{MicButton.kt,RouteRow.kt,TitleBlock.kt,SceneView.kt,PlainPage.kt,Segmented.kt,PcSwitch.kt,Hairline.kt,WaitingArc.kt,Grain.kt,FoldedMenu.kt}`; placeholder scenes `res/drawable/scene_{pairing,searching,ear,hand,table,pocket,far}.xml` (the mockup line drawings)
- Test: `app/src/test/java/app/pcphonic/ui/components/*Test.kt` (Robolectric Compose tests) and screenshot tests (library chosen after checking Roborazzi/Paparazzi docs with context7; record it in `apps/mobile/android/README` comment of `build.gradle.kts`)

**Interfaces:**
- `enum class MicLook { Live, Muted, Idle, Waiting }`
- `@Composable fun MicButton(look: MicLook, level: Float /*0..1*/, onTap: () -> Unit, modifier: Modifier = Modifier)` — content description `R.string.window_mute` / `window_unmute` / `start_talking` ("Empezar", new key, add to `values*/strings.xml`) by look.
- `@Composable fun RouteRow(route: Route?, bars: Int, onRoute: () -> Unit, onSettings: () -> Unit)`; `enum class Route { Wifi, Cable }`
- `@Composable fun TitleBlock(title: String?, line: String?, action: TitleAction?)`; `sealed interface TitleAction { data class Main(val label: String, val onClick: () -> Unit); data class Link(val label: String, val onClick: () -> Unit); data class MainAndLink(val main: Main, val link: Link) }`
- `enum class Scene { Pairing, Searching, Ear, Hand, Table, Pocket, Far }`; `@Composable fun SceneView(scene: Scene)` (cross-fade `Tokens.MotionBase`, bottom-anchored `ContentScale.Fit`).
- `@Composable fun PlainPage(title: String, onBack: () -> Unit, content: LazyListScope.() -> Unit)`.

- [ ] **Step 1: Failing tests**: `mic_live_is_green_and_scales_at_most_5_percent`, `mic_muted_shows_slash`, `waiting_arc_is_static_when_animations_off` (animator scale 0), `route_row_has_no_text_nodes`, `title_block_never_shows_two_actions`, `grain_skipped_when_draw_exceeds_1ms` (inject a clock).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** to spec §4.5 using `Tokens`/`PcType` only (no literal colours or sizes; a lint test greps `ui/` for `Color(0x` outside `Tokens.kt`).
- [ ] **Step 4: Run** tests + record screenshots of each component state → PASS.
- [ ] **Step 5: Commit** `feat(mobile): PCphonic components`.

### Task 5: The view mapping

**Files:**
- Create: `ui/View.kt`; Delete: `StatusText.kt` (its mapping and tests fold in)
- Test: `app/src/test/java/app/pcphonic/ui/ViewTest.kt` (replaces `StatusTextTest.kt`)

**Interfaces:**
- Consumes: `PairState`, `EngineState`, `Diagnostic`, `SavedComputer` (existing); `PcStateView` (Task 10, nullable until then).
- Produces:
  ```kotlin
  data class Inputs(val notice: Notice?, val pairing: PairState?, val session: Session,
      val engine: EngineState, val diagnostic: Diagnostic?, val computer: SavedComputer?,
      val pc: PcStateView?, val pendingMute: PendingMute?, val firstSessionDone: Boolean,
      val nowMs: Long, val showNumbers: Boolean)
  data class MainView(val scene: Scene, @StringRes val title: Int?, @StringRes val line: Int?,
      val action: ActionKind?, val mic: MicLook, val route: Route?, val bars: Int,
      val backToAuto: Boolean, val numbers: Numbers?)
  fun viewOf(i: Inputs): MainView
  data class PendingMute(val wanted: Boolean, val sentAtMs: Long)
  ```
  `Notice` moves from `MainActivity` to `View.kt` (public enum, same values).

- [ ] **Step 1: Failing tests**: one per spec §6.3 row (`row1_permission_reason_wins` … `row14_busy`), plus `no_line_when_all_is_well`, `back_to_auto_when_chosen_on_either_side`, `unknown_position_is_hand_without_title`, `optimistic_mute_shows_wish`, `optimistic_mute_reverts_after_1s` (nowMs − sentAtMs ≥ 1000 and `pc.acked` < seq → mic shows PC value, line `mute_failed`), `pc_problem_with_phone_fix_offers_page`, `pc_problem_with_pc_fix_says_look_at_pc`, `idle_hint_only_before_first_session`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** `viewOf` as an ordered `when` matching §6.3 top to bottom.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat(mobile): one pure mapping from state to screen`.

### Task 6: Main screen, route menu, notification

**Files:**
- Create: `ui/MainScreen.kt`, `ui/RouteMenu.kt`
- Modify: `MainActivity.kt` (replace `Screen()`, `DeveloperMenu`, `MicSourceSelector`, `RadioGroup` with `MainScreen` + page navigation; mic tap = start/mute per spec §6.4; "Desconectar" = `MicService.stop`), `MicService.kt` (notification texts and actions "Silenciar"/"Volver a hablar"/"Parar", `setColor(Tokens.Accent)`), `values*/strings.xml` (spec §12.2 add/remove)
- Test: `ui/MainScreenTest.kt` (screenshots of every §6.3 row at 360×760 and fontScale 2.0), `MicServiceNotificationTest.kt`

**Interfaces:**
- `sealed interface Page { data object Main; data object Settings; data class Problem(val id: ProblemId); data object Developer }`
- `MicService.setMuteFromNotification(on: Boolean)` routes to the same wish as the button (Task 10; before it, the phone-side mute).

- [ ] **Step 1: Failing tests**: screenshot set; `notification_live_has_mute_and_stop`, `notification_muted_has_unmute_and_stop`, `notification_searching_has_stop_only`; `tap_while_waiting_does_nothing`; `session_started_by_tap_starts_unmuted`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**. Keep the permission machinery of `MainActivity` intact; only its rendering moves to `TitleBlock`.
- [ ] **Step 4: Run** tests; `/dev-android` and compare each state with `mockups-v1.png` via mobile-mcp screenshots. `/review-copy`, `/review-permissions`.
- [ ] **Step 5: Commit** `feat(mobile): the new main screen`.

### Task 7: Permission moments and pairing in the new layout

**Files:**
- Modify: `MainActivity.kt`, `PairingFlow.kt` (only if needed for state 8 after pairing)
- Test: `app/src/test/java/app/pcphonic/MainActivityPermissionTest.kt` (Robolectric)

- [ ] **Step 1: Failing tests**: `no_permission_requested_on_open`, `mic_reason_before_dialog`, `notifications_denied_still_starts`, `local_network_before_pairing_on_api37`, `blocked_mic_offers_open_settings`, `permission_moment_survives_recreation`, `pairing_ends_idle_not_streaming`.
- [ ] **Step 2: Run** → FAIL where behaviour moved.
- [ ] **Step 3: Implement** the fixes.
- [ ] **Step 4: Run** → PASS; `/review-permissions`.
- [ ] **Step 5: Commit** `fix(mobile): permission moments in the title block`.

### Task 8: Settings page (local parts) and developer page

**Files:**
- Create: `ui/SettingsPage.kt`; `src/debug/java/app/pcphonic/DeveloperPage.kt`, `src/debug/res/values/strings_dev.xml`; `src/release/java/app/pcphonic/DeveloperPage.kt` (no-op)
- Modify: `values*/strings.xml` (remove `dev_*` from main), `ComputerStore.kt` (rename on PC name change, if not already)
- Test: `ui/SettingsPageTest.kt`, `src/testDebug/.../DeveloperPageTest.kt`

**Interfaces:**
- `@Composable fun SettingsPage(state: SettingsState, on: SettingsActions)`; `data class SettingsState(val computers: List<SavedComputer>, val pc: PcStateView?, val showNumbers: Boolean, val connected: Boolean, val version: String)`; `interface SettingsActions { fun forget(pc: SavedComputer); fun connectAnother(); fun setShowNumbers(on: Boolean); fun wish(w: Wish); fun openDeveloper() }`

- [ ] **Step 1: Failing tests**: `pc_owned_rows_hidden_without_pc_state`, `forget_asks_then_removes`, `experts_folded_by_default`, `long_press_version_opens_developer_in_debug`, `release_has_no_developer_strings` (assert `R.string` has no `dev_title` in the release variant test).
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**.
- [ ] **Step 4: Run** → PASS; `/review-copy`.
- [ ] **Step 5: Commit** `feat(mobile): settings page; developer page in debug builds only`.

### Task 9: Protocol minor 3 (`PcState`, `PhoneWish`, `PhoneState`, `Position`, `ProblemId`, `Bye PhoneForgot`)

**Files:**
- Modify: `crates/proto/src/control.rs`, `crates/proto/src/version.rs`; Create: `crates/proto/src/problem.rs`, `crates/proto/src/position.rs`
- Test: `crates/proto/src/control.rs` tests, `crates/proto/tests/vectors.rs` + `tests/vectors/phase5-sync.txt`

**Interfaces:**
- `pub const PROTO_MINOR: u8 = 3; pub const SYNC_MIN_MINOR: u8 = 3; pub const fn sync_allowed(a: u8, b: u8) -> bool`
- `ControlMsg::PcState(PcState)`, `ControlMsg::PhoneWish(PhoneWish)`, `ControlMsg::PhoneState { problems: Vec<ProblemId>, mic_off: bool }`; type numbers 10, 11, 12.
- `pub struct PcState { pub rev: u32, pub acked: u16, pub muted: bool, pub position: Position, pub chosen: bool, pub denoise: bool, pub bars: u8, pub problems: Vec<ProblemId>, pub numbers: Option<Numbers> }`
- `pub struct Numbers { pub delay_us: u32, pub loss_permille: u16, pub jitter_us: u32, pub drift_ppm: i16 }`
- `pub struct PhoneWish { pub seq: u16, pub mute: Option<bool>, pub position: Option<PositionChoice>, pub denoise: Option<bool>, pub compare: Option<bool>, pub numbers: Option<bool> }`
- `pub enum Position { Unknown = 0, Ear = 1, Hand = 2, Table = 3, Pocket = 4, Far = 5, Other(u8) }`; `pub enum PositionChoice { Auto, Fixed(Position) }` (wire 0 = auto)
- `pub struct ProblemId(pub u16)` with constants 1–16 as spec §13.2; `ByeReason::PhoneForgot = 5`.
- Limits: `problems` ≤ 4 (more → `BadField`), `bars` ≤ 4.

- [ ] **Step 1: Failing tests**: round trip of each message; `unknown_tlv_field_ignored`; `truncated_never_panics` (proptest over prefixes); `five_problems_rejected`; `bars_over_4_rejected`; `position_values_fixed` (Ear=1…Far=5); `problem_ids_fixed` (each constant's number); `phone_forgot_is_5`; vectors file entries.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-proto` → FAIL.
- [ ] **Step 3: Implement** with the existing TLV helpers.
- [ ] **Step 4: Run** → PASS; `/review-protocol`; `/review-security` (PhoneForgot changes trust).
- [ ] **Step 5: Commit** `feat(proto): minor 3: shared state between phone and PC`.

### Task 10: Phone engine and UniFFI for sync

**Files:**
- Modify: `apps/mobile/rust/src/{lib.rs,session.rs (or the existing connection module)}`, `apps/mobile/android/.../Engine.kt`
- Create: `apps/mobile/rust/src/sync.rs`, `apps/mobile/rust/src/mute.rs`
- Test: `apps/mobile/rust/src/sync.rs` tests, `apps/mobile/rust/tests/sync_e2e.rs` (fake PC over a real QUIC pair), `EngineTest.kt`

**Interfaces:**
- UniFFI: `fn pc_state() -> Option<PcStateView>`; `fn wish(w: Wish) -> u16` (returns seq); `fn set_phone_problems(ids: Vec<u16>)`; `fn voice_level() -> f32`; callback `PcStateListener::on_change()` (mute and position only).
- `PcStateView { rev: u32, acked: u16, muted: bool, position: Position, chosen: bool, denoise: bool, bars: u8, problems: Vec<u16>, numbers: Option<Numbers>, synced: bool /* peer minor ≥ 3 */ }`
- `mute.rs`: `struct LocalMute { target: AtomicU32 /* f32 bits */ }`, `fn apply(&self, frame: &mut [i16], state: &mut RampState)` — 10 ms linear ramp (480 samples at 48 kHz), used only when `!synced`.

- [ ] **Step 1: Failing tests**: `older_rev_is_dropped`, `wish_seq_increments_and_wraps`, `wish_sent_only_when_synced`, `old_pc_mutes_locally`, `ramp_has_no_step_larger_than_1_480th`, `ramp_does_not_allocate` (counting allocator), `start_by_tap_sends_mute_false_after_first_state`, `reconnect_keeps_mute`; e2e `phone_wish_round_trip_under_50ms_loopback`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-mobile` → FAIL.
- [ ] **Step 3: Implement**; the level meter is an `AtomicU32` peak written by the capture callback.
- [ ] **Step 4: Run** → PASS; `/review-realtime`; `/measure-latency` (no change in p50).
- [ ] **Step 5: Commit** `feat(mobile): sync state with the PC`.

### Task 11: PC side of the sync

**Files:**
- Modify: `apps/desktop/src/lib.rs` (receiver: owner of mute/position/denoise/compare; emits `PcState`; applies `PhoneWish`; stores phone problems; removes the phone on `PhoneForgot`), `ui/src/bridge/types.ts` (`UiSnapshot.phoneProblems: number[]`), `ui/src/window/view.ts` (phone problem line), `crates/diagnostics` (ordering table `fn rank(id: ProblemId) -> u8` shared by both apps)
- Test: `apps/desktop/src/lib.rs` tests, `apps/desktop/tests/sync_e2e.rs`, `ui/src/window/view.test.ts`, `crates/diagnostics` tests

- [ ] **Step 1: Failing tests**: `state_sent_after_hello_when_minor3`, `mute_sent_without_coalescing`, `other_changes_coalesced_100ms`, `wish_always_answered_with_acked`, `phone_forgot_removes_trust`, `numbers_only_while_wanted_max_2hz`, `both_mute_at_once_last_arrival_wins`, `phone_problem_shown_on_desktop`, `rank_is_total_order`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**; mute keeps the desktop's 10 ms fade at the VB-CABLE output.
- [ ] **Step 4: Run** → PASS; `/review-realtime`, `/review-security`.
- [ ] **Step 5: Commit** `feat(desktop): own and share the session state with the phone`.

### Task 12: Synced settings, numbers and the problem page on the phone

**Files:**
- Create: `ui/ProblemPage.kt`, `res/drawable/problem_*.xml` (line drawings)
- Modify: `ui/SettingsPage.kt` (PC-owned rows, compare hold), `ui/MainScreen.kt` (numbers overlay), `MainActivity.kt` (wire wishes)
- Test: `ui/ProblemPageTest.kt`, `ui/SettingsPageTest.kt` additions

- [ ] **Step 1: Failing tests**: `choose_position_sends_wish`, `back_to_auto_sends_auto`, `compare_down_up_sends_two_wishes`, `numbers_requested_only_while_shown`, `problem_page_per_phone_fixable_id`, `pc_fixable_problem_has_no_page`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**.
- [ ] **Step 4: Run** → PASS; device check: mute from each side flips both buttons < 100 ms (screen recording); `/review-copy`.
- [ ] **Step 5: Commit** `feat(mobile): synced settings, numbers and problem pages`.

### Task 13: Rendered scenes

**Files:**
- Modify: `ui/src/figure/stage.ts` (portrait camera per scene), Create: `ui/scripts/render-scenes.ts`
- Generated: `apps/mobile/android/app/src/main/res/drawable-nodpi/scene_*.webp` (1080 × 1620); delete the placeholder `scene_*.xml`
- Test: `ui/src/figure/stage.test.ts` (`portrait_camera_keeps_phone_in_frame` for every scene), Android screenshot set re-recorded

- [ ] **Step 1: Failing test** for the portrait camera.
- [ ] **Step 2: Run** `bun test` → FAIL.
- [ ] **Step 3: Implement**; render with `bun run scripts/render-scenes.ts` in the smoke harness.
- [ ] **Step 4: Run** tests, re-record screenshots, eyeball each scene on the device.
- [ ] **Step 5: Commit** `feat(mobile): still scenes from the desktop figure`.

### Task 14: Live figure on the phone, on demand

**Files:**
- Create: `ui/figure-embed/{main.ts,vite.config.ts}` (stand-alone build of `ui/src/figure`, no Svelte/Tauri), `ui/src/figure/demand.ts` (the on-demand frame scheduler)
- Generated: `apps/mobile/android/app/src/main/assets/figure/` (built bundle; `bun run build:embed` copies it)
- Create: `ui/LiveFigure.kt` (WebView host: `WebViewAssetLoader`, network blocked, one `@JavascriptInterface`-free channel via `WebMessagePort`), `ui/PoseSource.kt` (game rotation vector listener), `ui/FigurePolicy.kt`
- Modify: `ui/MainScreen.kt` (`LiveFigure` over the still `SceneView`)
- Test: `ui/src/figure/demand.test.ts`, `app/src/test/java/app/pcphonic/ui/FigurePolicyTest.kt`, `PoseSourceTest.kt`

**Interfaces:**
- `demand.ts`: `export function createScheduler(opts: { maxFps: 30; minAngleDeg: 0.5; minMoveMm: 1; settleMs: 300 }, render: () => void, now: () => number): { pose(q: Quat, motion: number): void; scene(s: SceneName): void; frameCount(): number }` — calls `requestAnimationFrame` only while something changed, a transition or prediction runs, or within `settleMs` after the last change.
- Page entry: `window.pcphonicFigure = { setScene(name), setPose(w,x,y,z,motion), setPhone(widthMm, heightMm, depthMm) }`, called through the message port only.
- `enum class FigureMode { Live, Still }`; `fun figureMode(batterySaver: Boolean, thermal: Int, animationsOff: Boolean, slowFrames: Boolean, visible: Boolean): FigureMode` (Still if any of the first four, or not visible).
- `class PoseSource(sensors: SensorManager) { fun start(onPose: (FloatArray) -> Unit); fun stop() }` — registers `TYPE_GAME_ROTATION_VECTOR` at `SENSOR_DELAY_UI`, throttles to 30/s; registered only between `ON_RESUME` and `ON_PAUSE` of the main screen.

- [ ] **Step 1: Failing tests**: `no_frames_300ms_after_last_change`, `at_most_30_frames_per_second_while_moving`, `tiny_moves_below_threshold_draw_nothing`, `scene_change_runs_transition_then_stops`; Kotlin: `still_in_battery_saver`, `still_when_thermal_moderate_or_worse`, `still_when_animations_off`, `still_after_2s_of_frames_over_20ms`, `sensor_unregistered_on_pause`, `throttled_to_30_per_second`.
- [ ] **Step 2: Run** `bun test` and `./gradlew :app:testDebugUnitTest` → FAIL.
- [ ] **Step 3: Implement**. DPR capped at 1.5, MSAA and shadows off in the embed build; WebView `onPause()` + `pauseTimers()` when the main screen is not visible; the still frame stays under the WebView until its first frame posts `ready`.
- [ ] **Step 4: Run** tests → PASS. On the 14T Pro: debug frame counter shows ~0 frames/s with the phone still and ≤ 30 moving; `dumpsys batterystats` live vs still over 10 min: extra drain ≤ 5 % of screen-on drain; `/measure-latency` unchanged with the figure on screen. Record the numbers in `docs/measurements/`.
- [ ] **Step 5: Commit** `feat(mobile): the live figure, drawn only when something moves`.

### Task 15: Long-mute reminder and microphone off

**Files:**
- Create: `MuteReminder.kt` (timer, notification on channel "Avisos de silencio", sound or vibration by ringer mode)
- Modify: `MicService.kt` (start/stop capture without ending the session, release/reacquire the low-latency wifi lock, notification "Micrófono apagado"), `apps/mobile/rust/src/lib.rs` (UniFFI `fn set_capture(on: bool)`; `PhoneState.mic_off`), `apps/desktop/src/lib.rs` (unmute waits for `mic_off = 0` and the first frame; no "voz puede cortarse" while `mic_off`), `values*/strings.xml` (`mute_reminder`, `mute_reminder_off`, `mute_reminder_keep`, `notif_mic_off`, channel name)
- Test: `MuteReminderTest.kt`, `apps/mobile/rust` tests, `apps/desktop` tests

**Interfaces:**
- `class MuteReminder(clock: () -> Long, post: (Reminder) -> Unit, turnOff: () -> Unit) { fun onMuted(); fun onUnmuted(); fun onKeep(); fun onOff(); fun tick() }`; constants `REMIND_AFTER_MS = 300_000`, `ANSWER_WINDOW_MS = 30_000`.
- `enum class Alert { Sound, Vibrate, None }`; `fun alertFor(ringerMode: Int, dndBlocks: Boolean): Alert`.

- [ ] **Step 1: Failing tests**: `reminds_at_5_minutes_exactly`, `keep_restarts_5_minutes`, `no_answer_in_30s_turns_mic_off`, `off_action_turns_mic_off_at_once`, `unmute_cancels_reminder`, `alert_follows_ringer_mode`, `actions_have_public_visibility_and_no_auth`; Rust: `mic_off_sent_in_phone_state`, `capture_restart_before_unmute_ack`; desktop: `unmute_waits_for_first_frame_after_mic_off`, `no_dropout_problem_while_mic_off`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**; the notification actions are `PendingIntent`s to `MicService` (no activity, so they work on the lock screen).
- [ ] **Step 4: Run** → PASS. Device: lock the phone, mute, wait 5 min (debug build allows a 20 s test interval from the developer page): sound/vibration, actions work locked, the green mic dot goes away after 30 s, unmute from the PC brings the voice back. Verify a stopped input stream restarts with the screen off on Android 14+; if not, unmute from the lock screen opens the app (spec §6.6 fallback). `/review-permissions`, `/review-realtime`, `/review-copy`.
- [ ] **Step 5: Commit** `feat(mobile): turn the microphone off after a long unanswered mute`.

### Task 16: Docs and final checks

**Files:** Modify: `docs/DESIGN.md` (§7 one-owner rule, phone list → spec §6, §9 `design/` and `tools/design-tokens`), `CLAUDE.md` (Structure: `design/`, `tools/design-tokens`; Conventions: shared strings live in `design/i18n`).

- [ ] **Step 1:** Edit the docs.
- [ ] **Step 2:** `/tests` (fmt, clippy, nextest, deny, design-tokens --check), `./gradlew :app:testDebugUnitTest :app:assembleRelease`, `bun test`.
- [ ] **Step 3:** `/measure-latency`: voice p50 unchanged within 1 ms.
- [ ] **Step 4: Commit** `docs: shared design source and the one-owner sync rule`.
