# Game Streaming WS2 Input Safety Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pure-Rust crate `pcphonic-input` (`crates/input`) holding the in-memory key, mouse and gamepad state model and the PC-side `InputGate` that turns the phone's state messages into a short, safe list of `InjectAction`s: never stale, never out of order, never into a window that is not the shared game, never a blocked key combination, never a kind of input the PC did not grant, and with every held key and button released the moment any safety condition fails.

**Architecture:** State messages (`KeyState`, `MouseState`, `GamepadState`) are diffed against what the PC has already injected by three small trackers (`KeyTracker`, `MouseTracker`, `PadTracker`) built on fixed-capacity arrays. `InputGate` owns the trackers, the per-stream sequence checks, the 200 ms stale rule, the 300 ms dead-man, the `InputMask` grant and a `Foreground` trait that the Windows app implements; it appends to a caller-owned fixed-capacity `Actions` list that the app later turns into `SendInput` calls and virtual-pad reports. No clock reads, no I/O, no allocation after construction.

**Tech Stack:** Rust 2024 stable; `thiserror` (workspace); dev-only `proptest` (workspace) and `allocation-counter = "0.8.1"` (MIT OR Apache-2.0, the version `crates/dsp` already uses, used the same way: only in its own test binary).

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` — §6.4 (threat model), §6.5 (input delivery), §7.2 (input messages), §10.7 (phone input capture). Master plan: `docs/superpowers/plans/2026-12-19-game-streaming-master.md` (this is **WS2**).

## Global Constraints

- Branch `feat/gs-ws2-input`, cut from `main`, own worktree; one PR to `main`, merged by Claude after review and green CI.
- **Ownership:** only new files under `crates/input/**`. No edit to `crates/proto`, any other crate, the root `Cargo.toml` (the crate joins through the `members = ["crates/*", …]` glob; every dependency used here is already in `[workspace.dependencies]` or is crate-local), `CLAUDE.md` or `docs/` other than this plan.
- Rust stable, edition 2024, `rust-version` 1.89 (workspace), `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden, `thiserror` for errors, no `anyhow`, no platform crates (`windows`, `ndk`, Tauri), no I/O.
- **No logging at all in this crate** (it runs per input event). Counters only (`GateStats`); never log or expose key codes, coordinates, window titles or application paths (§6.4 "Logs").
- **Real time:** no allocation, lock, log or I/O in any `InputGate` method after `InputGate::new`. All storage is fixed arrays.
- **Times:** `u64` microseconds on the shared clock, always passed in (`now_us`, `time_us`). The crate never reads a clock.
- **Shared contract:** `InputMask` with `bits()`/`from_bits()`; gamepad = `0b001`, touch = `0b010`, keyboard_mouse = `0b100` (same values as WS1 `InputRights` and spec §7.4 `want_input`/`granted`).
- **Fixed numbers:** stale when `now_us − time_us > 200_000`; dead-man when `now_us − last_accepted_us > 300_000` and anything is held; at most **16** held keys per `KeyState`; absolute coordinates `0..=65535` per axis; `Actions` capacity **48**.
- **Key identity = Windows scan code set 1**, `u16`: `0x00nn` (base) or `0xE0nn` (E0-extended), `nn` in `0x01..=0x7F`. The keys the rules name, exactly:
  `ESC 0x0001`, `TAB 0x000F`, `ENTER 0x001C`, `LCTRL 0x001D`, `RCTRL 0xE01D`, `LSHIFT 0x002A`, `RSHIFT 0x0036`, `LALT 0x0038`, `RALT 0xE038`, `F4 0x003E`, `LWIN 0xE05B`, `RWIN 0xE05C`.
- **Blocked (fixed list, not configurable, §6.4):** `LWIN`/`RWIN` never injected, alone or with anything (so Win+R reaches the game as plain R); a key-down of `F4`, `TAB` or `ESC` while `LALT` or `RALT` is injected (Alt+F4, Alt+Tab, Alt+Esc); a key-down of `ESC` while `LCTRL` or `RCTRL` is injected (Ctrl+Esc, Ctrl+Shift+Esc). **Allowed:** `ESC` alone, `ESC` with Shift, `ENTER` with Alt (Alt+Enter).
- **Mouse buttons** (`MouseState.buttons`): left `0x01`, right `0x02`, middle `0x04`, X1 `0x08`, X2 `0x10`; other bits ignored.
- **Gamepad buttons** (XInput layout, `u16`): D-pad up `0x0001`, down `0x0002`, left `0x0004`, right `0x0008`, Start `0x0010`, Back `0x0020`, left thumb `0x0040`, right thumb `0x0080`, LB `0x0100`, RB `0x0200`, **Guide `0x0400`**, A `0x1000`, B `0x2000`, X `0x4000`, Y `0x8000`; `0x0800` is reserved and always cleared. Guide is cleared unless `GateConfig::allow_guide` (default `false`).
- Each task ends with `/tests` and `/review-realtime`. Commits: conventional, English, by path (`git add -- <paths> && git commit -m "…" -- <paths>`), ending with the attribution trailer.

## Review Focus

1. **Phone clock not yet synchronized** (every event looks > 200 ms old) → every event is dropped as stale, nothing is ever pressed, nothing stays held (dead-man still releases), and `GateStats::dropped_stale` counts it so the app can explain it. Test in Task 6.
2. **Alt-tab away while holding W (or a mouse button, or a pad button), then back** → on return W is not pressed again until the phone releases and re-presses it; the gamepad sticks resume at once. Tests in Tasks 3, 4, 5, 6.
3. **Game minimized** (the shared process is in front but its client area is 0×0) → treated as not in front: everything released, nothing injected. Test in Task 6.
4. **Phone app killed mid-drag** and the app's tick thread is late → the dead-man also fires at the start of the next event or tick, whichever comes first, and releases the held button before anything else. Test in Task 6.
5. **Wifi stall then burst of mouse states** → the stale states are dropped but their running totals become the new baseline, so the motion during the stall is not replayed as a camera snap when fresh states resume. Test in Task 4 and Task 6.

### Integration requirements this plan relies on (for WS6 and the phone, not built here)

- The phone repeats **every** state stream (`KeyState`, `MouseState`, `GamepadState`) every 100 ms while anything in it is held or off-neutral; otherwise the 300 ms dead-man releases a held mouse button or a held stick. (§7.2 states the repeat for `KeyState` only.)
- The phone initializes `abs_x`/`abs_y` to the window centre `(32768, 32768)` at session start; the gate moves the cursor to the first absolute position it accepts.
- `wheel_total` is in Windows wheel units (120 per notch).
- The app calls `InputGate::tick` at least every 50 ms during a session with input, and `focus_lost` from its foreground-change hook.
- Scan codes outside the format above (e.g. the `E1` Pause sequence) are dropped by the wire conversion (WS6).

---

### Task 1: Crate, `InputMask`, `ScanCode`, state types, sequence rule

**Files:**
- Create: `crates/input/Cargo.toml`, `crates/input/src/{lib.rs,mask.rs,scancode.rs,state.rs,seq.rs}`

**Interfaces:**
- Produces:
  - `Cargo.toml`: `name = "pcphonic-input"`, `description = "Input safety: key, mouse and gamepad state and the PC-side input gate"`, workspace `version/edition/rust-version/license`, `publish = false`; `[dependencies] thiserror.workspace = true`; `[dev-dependencies] proptest.workspace = true` (Task 6 adds `allocation-counter`); `[lints] workspace = true`.
  - `mask.rs`: `#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)] pub struct InputMask(u8);` consts `NONE = 0`, `GAMEPAD = 0b001`, `TOUCH = 0b010`, `KEYBOARD_MOUSE = 0b100`, `ALL = 0b111`; `pub const fn bits(self) -> u8`; `pub const fn from_bits(bits: u8) -> Self` (unknown bits dropped); `pub const fn contains(self, other: Self) -> bool`; `pub const fn union(self, other: Self) -> Self`; `pub const fn removed_from(self, old: Self) -> Self` (= `old & !self`, the kinds a narrowing takes away).
  - `scancode.rs`: `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct ScanCode(u16);` `pub const fn from_raw(raw: u16) -> Option<Self>` (valid iff high byte is `0x00` or `0xE0` and low byte in `0x01..=0x7F`); `pub const fn raw(self) -> u16`; `pub const fn code(self) -> u8`; `pub const fn is_extended(self) -> bool`; `pub mod sc` with the twelve constants of Global Constraints (`sc::ESC`, `sc::TAB`, `sc::ENTER`, `sc::LCTRL`, `sc::RCTRL`, `sc::LSHIFT`, `sc::RSHIFT`, `sc::LALT`, `sc::RALT`, `sc::F4`, `sc::LWIN`, `sc::RWIN`); `pub const fn is_win(k) -> bool`, `is_alt(k)`, `is_ctrl(k)`.
  - `state.rs`: `pub const MAX_HELD_KEYS: usize = 16;` `#[derive(Debug, thiserror::Error, PartialEq, Eq)] pub enum InputError { #[error("{count} keys held, at most 16")] TooManyKeys { count: usize } }`; `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct KeyState { pub seq: u32, pub time_us: u64, /* private */ len: u8, keys: [ScanCode; 16] }` with `pub fn new(seq: u32, time_us: u64, keys: &[ScanCode]) -> Result<Self, InputError>` (duplicates removed keeping the first, order kept; the 16 limit applies after removing duplicates) and `pub fn keys(&self) -> &[ScanCode]`; `pub mod mouse_button { LEFT = 0x01, RIGHT = 0x02, MIDDLE = 0x04, X1 = 0x08, X2 = 0x10, KNOWN = 0x1F }` (`u8`); `#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct MouseState { pub seq: u32, pub time_us: u64, pub buttons: u8, pub rel_x_total: i32, pub rel_y_total: i32, pub wheel_total: i32, pub abs_x: u16, pub abs_y: u16 }`; `pub mod pad_button` with the Global Constraints values plus `KNOWN: u16 = 0xF7FF`; `#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)] pub struct PadReport { pub buttons: u16, pub lx: i16, pub ly: i16, pub rx: i16, pub ry: i16, pub lt: u8, pub rt: u8 }` with `pub const NEUTRAL: PadReport` (all zero); `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct GamepadState { pub seq: u32, pub time_us: u64, pub controller: u8, pub pad: PadReport }`.
  - `seq.rs`: `#[derive(Clone, Copy, Debug, Default)] pub(crate) struct SeqTracker { last: Option<u32> }` with `fn accept(&mut self, seq: u32) -> bool` (no previous → accept; else accept iff `seq.wrapping_sub(last) as i32 > 0`, and then `last = seq`) and `fn reset(&mut self)`.
  - `lib.rs`: crate doc (one paragraph naming the rules of Global Constraints and that the crate never logs), `pub mod` for each file and re-exports of every `pub` type above.

- [ ] **Step 1: Write failing unit tests** (in each file):
  - `mask_bits_round_trip`: `InputMask::from_bits(0b101).bits() == 0b101`; `from_bits(0xFF) == ALL`; `GAMEPAD.bits() == 1`, `TOUCH.bits() == 2`, `KEYBOARD_MOUSE.bits() == 4`; `ALL.contains(TOUCH)`; `!TOUCH.contains(KEYBOARD_MOUSE)`; `GAMEPAD.removed_from(ALL) == from_bits(0b110)`.
  - `scancode_accepts_base_and_e0_only`: `from_raw(0x0001)`, `from_raw(0xE05B)`, `from_raw(0x007F)` are `Some`; `from_raw(0x0000)`, `from_raw(0x0080)`, `from_raw(0xE000)`, `from_raw(0xE11D)`, `from_raw(0x011D)` are `None`; `sc::RALT.code() == 0x38 && sc::RALT.is_extended()`; `!sc::LALT.is_extended()`.
  - `named_keys_have_exact_values`: each `sc::*` `raw()` equals the Global Constraints value (12 asserts); `is_win(sc::LWIN) && is_win(sc::RWIN) && !is_win(ScanCode::from_raw(0x005B).unwrap())`; `is_alt` true for exactly `LALT`, `RALT`; `is_ctrl` for exactly `LCTRL`, `RCTRL`.
  - `key_state_limits_to_16`: 16 distinct codes → `Ok`, `keys().len() == 16`; 17 → `Err(TooManyKeys { count: 17 })`; `[A, B, A]` → `keys() == [A, B]`; 17 entries with one duplicate → `Ok` with 16.
  - `pad_known_mask_clears_reserved_bit`: `pad_button::KNOWN & 0x0800 == 0`; `pad_button::GUIDE == 0x0400`; `PadReport::NEUTRAL == PadReport::default()`.
  - `seq_rejects_duplicates_and_old`: fresh accepts 7; then 7 → false; 6 → false; 8 → true; after `u32::MAX`, `0` → true; after 10, `10 + 0x8000_0000` → false, `10 + 0x7FFF_FFFF` → true; `reset()` then 3 → true.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-input` — expected: compile failure.
- [ ] **Step 3: Implement** the five files (`KeyState` dedup with a linear scan over at most 16 entries; no `Vec`).
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(input): input state model, scan codes and input mask`.

### Task 2: Actions and the target window

**Files:**
- Create: `crates/input/src/{action.rs,target.rs}`
- Modify: `crates/input/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 `ScanCode`, `PadReport`.
- Produces:
  - `action.rs`: `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum MouseButton { Left, Right, Middle, X1, X2 }` with `pub const fn bit(self) -> u8` (the `mouse_button` values) and `pub const ALL: [MouseButton; 5]` in that order; `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum InjectAction { KeyDown(ScanCode), KeyUp(ScanCode), MouseMoveTo { x: i32, y: i32 } /* screen pixels, inside the client rect */, MouseMoveBy { dx: i32, dy: i32 }, MouseButtonDown(MouseButton), MouseButtonUp(MouseButton), MouseWheel { delta: i32 }, Pad(PadReport) }`; `pub const ACTIONS_CAP: usize = 48;` `pub struct Actions { len: usize, buf: [InjectAction; ACTIONS_CAP] }` with `pub const fn new() -> Self`, `pub fn as_slice(&self) -> &[InjectAction]`, `pub fn len(&self) -> usize`, `pub fn is_empty(&self) -> bool`, `pub fn clear(&mut self)`, `pub(crate) fn push(&mut self, a: InjectAction) -> bool` (`false` and nothing stored when full), `impl Default`.
  - `target.rs`: `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct ClientRect { pub left: i32, pub top: i32, pub width: u32, pub height: u32 }` (virtual-desktop pixels) with `pub const fn is_empty(self) -> bool` (width or height 0); `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum TargetWindow { NotInFront, InFront { client: ClientRect, cursor_inside: bool } }`; `pub trait Foreground { fn query(&mut self) -> TargetWindow; }` (doc: "is the shared process's window the foreground window right now, where is its client area, is the cursor inside it"; called once per event and per tick; the implementation must not allocate, block or log); `pub fn map_abs(abs_x: u16, abs_y: u16, client: ClientRect) -> (i32, i32)` — for a non-empty rect, `x = left + ((abs_x as u64 * (width − 1) as u64 + 32_767) / 65_535) as i32`, same for `y` with `top`/`height`, so every result lies inside the rect.

- [ ] **Step 1: Write failing unit tests:**
  - `actions_hold_48_and_refuse_the_49th`: 48 pushes return `true`, the 49th `false`, `len() == 48`, the last stored item is the 48th pushed; `clear()` → `is_empty()`.
  - `map_abs_exact_points`: rect `{ left: 100, top: 50, width: 1920, height: 1080 }`: `(0, 0) → (100, 50)`; `(65535, 65535) → (2019, 1129)`; `(32768, 32768) → (1060, 590)`.
  - `map_abs_negative_origin_and_one_pixel`: `{ left: -1920, top: -200, width: 1920, height: 1080 }`: `(0, 0) → (-1920, -200)`, `(65535, 65535) → (-1, 879)`; `{ left: 5, top: 6, width: 1, height: 1 }`: `(65535, 0) → (5, 6)`.
  - `proptest! map_abs_stays_inside`: any `abs_x`, `abs_y`, `left`/`top` in `-10_000..10_000`, `width`/`height` in `1..=8192` → `left ≤ x ≤ left + width − 1` and the same for `y`.
  - `empty_rect`: `{ width: 0, .. }.is_empty()`, `{ height: 0, .. }.is_empty()`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-input` — expected: compile failure.
- [ ] **Step 3: Implement** both files.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(input): inject actions, target window trait and coordinate mapping`.

### Task 3: `KeyTracker` (diff, latching, blocked combinations)

**Files:**
- Create: `crates/input/src/keys.rs`
- Modify: `crates/input/src/lib.rs` (`mod keys;`)

**Interfaces:**
- Consumes: Task 1 `ScanCode`, `sc`, `is_win`, `is_alt`, `is_ctrl`, `MAX_HELD_KEYS`; Task 2 `Actions`, `InjectAction`.
- Produces (crate-private; Task 6 uses them):
  - `pub(crate) struct KeySet` (fixed `[ScanCode; 16]` + `len`, insertion order kept): `contains`, `insert` (no-op if present or full), `remove`, `iter`, `clear`, `len`.
  - `#[derive(Default)] pub(crate) struct KeyCounters { pub blocked_combos: u32, pub blocked_win: u32 }`.
  - `pub(crate) struct KeyTracker { desired: KeySet, injected: KeySet, suppressed: KeySet }`, `Default`:
    - `fn apply(&mut self, keys: &[ScanCode], out: &mut Actions, c: &mut KeyCounters)` — `desired = keys`; drop from `suppressed` every key not in `desired`; then **releases first**: `KeyUp` for each injected key not in `desired`, in injection order; then **presses** in the order of `keys`, for each key not injected and not suppressed: if `is_win` → suppress, `blocked_win += 1`; else if it is `F4`/`TAB`/`ESC` and an Alt is injected, or `ESC` and a Ctrl is injected → suppress, `blocked_combos += 1`; else `KeyDown` and mark injected (so a modifier earlier in the same list counts for a later trigger).
    - `fn hold_off(&mut self, keys: &[ScanCode], out: &mut Actions)` — `KeyUp` for every injected key (injection order), `desired = keys`, `suppressed = keys` (latched until the phone releases each).
    - `fn release_all(&mut self, out: &mut Actions)` — `KeyUp` for every injected key; `suppressed = desired`.
    - `fn reset(&mut self)` — all three sets cleared (after `release_all`).
    - `fn any_held(&self) -> bool` — `injected` not empty.

- [ ] **Step 1: Write failing unit tests** (`keys.rs`; `A = 0x001E`, `R = 0x0013`, `W = 0x0011` built with `from_raw`):
  - `press_then_release_emits_down_then_up`: `[W]` → `[KeyDown(W)]`; `[W]` again → `[]`; `[]` → `[KeyUp(W)]`.
  - `releases_come_before_presses`: `[W, A]` then `[A, R]` → `[KeyUp(W), KeyDown(R)]`.
  - `win_is_never_injected`: `[LWIN]` → `[]`, `blocked_win == 1`; `[LWIN, R]` → `[KeyDown(R)]` (Win+R arrives as plain R; no second count); `[]` → `[KeyUp(R)]`; `[RWIN]` → `[]`, `blocked_win == 2`.
  - `alt_f4_alt_tab_alt_esc_blocked`: from empty, `[LALT, F4]` → `[KeyDown(LALT)]`, `blocked_combos == 1`; same for `[RALT, TAB]` and `[LALT, ESC]` (fresh tracker each).
  - `ctrl_esc_and_ctrl_shift_esc_blocked`: `[LCTRL, ESC]` → `[KeyDown(LCTRL)]`; `[RCTRL, LSHIFT, ESC]` → `[KeyDown(RCTRL), KeyDown(LSHIFT)]`; `blocked_combos == 1` each.
  - `esc_alone_shift_esc_and_alt_enter_pass`: `[ESC]` → `[KeyDown(ESC)]`; `[LSHIFT, ESC]` → both downs; `[LALT, ENTER]` → `[KeyDown(LALT), KeyDown(ENTER)]`.
  - `blocked_trigger_stays_off_until_released`: `[LALT]`, `[LALT, F4]` (F4 suppressed), `[F4]` (Alt released) → `[KeyUp(LALT)]` only, no `KeyDown(F4)`; `[]` → `[]`; `[F4]` → `[KeyDown(F4)]`.
  - `alt_after_f4_is_not_a_close`: `[F4]` → `[KeyDown(F4)]`; `[F4, LALT]` → `[KeyDown(LALT)]` only.
  - `release_all_latches_held_keys` (**Review Focus 2**): `[W]`, `release_all` → `[KeyUp(W)]`; `[W]` → `[]`; `[]` → `[]`; `[W]` → `[KeyDown(W)]`.
  - `hold_off_releases_and_latches`: `[W]`; `hold_off([W, A])` → `[KeyUp(W)]`; `apply([W, A])` → `[]`; `apply([W])` then `apply([W, A])` → `[KeyDown(A)]`.
  - `sixteen_swapped_for_sixteen_fits`: 16 keys held, then 16 other keys → 16 `KeyUp` followed by 16 `KeyDown`, 32 actions.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-input keys` — expected: compile failure.
- [ ] **Step 3: Implement** `keys.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(input): key state diffing with Win and system-combination blocking`.

### Task 4: `MouseTracker` (totals to deltas, absolute mapping, buttons, touch-only rights)

**Files:**
- Create: `crates/input/src/mouse.rs`
- Modify: `crates/input/src/lib.rs` (`mod mouse;`)

**Interfaces:**
- Consumes: Task 1 `MouseState`, `mouse_button`, `InputMask`; Task 2 `Actions`, `InjectAction`, `MouseButton`, `ClientRect`, `map_abs`.
- Produces (crate-private):
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub(crate) struct MouseRights { pub relative: bool, pub buttons: u8 }` with `fn from_mask(m: InputMask) -> Option<Self>`: `KEYBOARD_MOUSE` → `{ relative: true, buttons: KNOWN }`; only `TOUCH` → `{ relative: false, buttons: LEFT | RIGHT }` (tap, long press, two-finger scroll: absolute + left/right + wheel, §6.5); neither → `None`.
  - `#[derive(Default)] pub(crate) struct MouseCounters { pub dropped_not_granted: u32, pub dropped_outside: u32 }`.
  - `pub(crate) struct MouseTracker { totals: Option<(i32, i32, i32)>, last_abs: Option<(u16, u16)>, desired: u8, injected: u8, suppressed: u8 }`, `Default`:
    - `fn apply(&mut self, s: &MouseState, rights: MouseRights, client: ClientRect, cursor_inside: bool, out: &mut Actions, c: &mut MouseCounters)` — order of emitted actions: (1) `MouseMoveTo(map_abs(..))` when `(abs_x, abs_y) != last_abs` (also the first state after start, `hold_off` or `release_all`); (2) `MouseMoveBy { dx, dy }` with `dx = rel_x_total.wrapping_sub(prev_x)` (same for `dy`) when non-zero, `rights.relative` and a previous baseline exists, otherwise counted in `dropped_not_granted` when non-zero and not relative; (3) `MouseButtonUp` for injected bits not in `desired`, in `MouseButton::ALL` order; (4) `MouseButtonDown` for desired bits not injected and not suppressed, in that order, only if the bit is in `rights.buttons` (else suppress + `dropped_not_granted += 1`) and `cursor_inside || step (1) emitted` (else suppress + `dropped_outside += 1`); (5) `MouseWheel { delta }` from `wheel_total` the same way as `dx`, when non-zero. Unknown button bits are masked off first; bits the phone released leave `suppressed`. The totals baseline is always updated, granted or not.
    - `fn rebase(&mut self, s: &MouseState)` — only the totals baseline moves to `s` (stale state: motion is consumed, not replayed).
    - `fn hold_off(&mut self, s: &MouseState, out: &mut Actions)` — `MouseButtonUp` for each injected bit; `rebase(s)`; `desired = suppressed = s.buttons & KNOWN`; `last_abs = None`.
    - `fn release_all(&mut self, out: &mut Actions)` — ups for injected; `suppressed = desired`; `last_abs = None`.
    - `fn reset(&mut self)`; `fn any_held(&self) -> bool` (`injected != 0`).

- [ ] **Step 1: Write failing unit tests** (`mouse.rs`; `RECT = { left: 100, top: 50, width: 1920, height: 1080 }`, `KM = MouseRights::from_mask(KEYBOARD_MOUSE)`):
  - `rights_from_mask`: `KEYBOARD_MOUSE` → `{ true, 0x1F }`; `TOUCH` → `{ false, 0x03 }`; `TOUCH ∪ KEYBOARD_MOUSE` → `{ true, 0x1F }`; `GAMEPAD` → `None`; `NONE` → `None`.
  - `first_state_moves_to_abs_and_sets_baseline`: totals `(500, -20, 240)`, abs `(32768, 32768)` → exactly `[MouseMoveTo { x: 1060, y: 590 }]`.
  - `totals_become_deltas`: then totals `(510, -25, 480)`, same abs → `[MouseMoveBy { dx: 10, dy: -5 }, MouseWheel { delta: 240 }]`.
  - `lost_state_loses_no_motion`: totals `0 → 10 → 30` with the middle state never applied → one `MouseMoveBy { dx: 30, .. }`.
  - `totals_wrap`: previous `rel_x_total = i32::MAX - 5`, next `i32::MIN + 4` → `dx == 10`; previous `i32::MIN + 2`, next `i32::MAX - 1` → `dx == -5`.
  - `move_comes_before_click`: from a baseline, state with new abs and `LEFT` → `[MouseMoveTo{..}, MouseButtonDown(Left)]`; then `buttons = 0` → `[MouseButtonUp(Left)]`.
  - `touch_only_drops_relative_and_extra_buttons`: rights `TOUCH`: totals change by `(40, 40)` and buttons `LEFT | MIDDLE | X1` → no `MouseMoveBy`, only `MouseButtonDown(Left)`, `dropped_not_granted == 3`; wheel change `-120` → `MouseWheel { delta: -120 }`.
  - `relative_click_outside_window_is_suppressed`: baseline, then `cursor_inside = false`, same abs, `LEFT` → `[]`, `dropped_outside == 1`; next state still `LEFT` with `cursor_inside = true` → `[]` (latched); `buttons = 0` then `LEFT` → `[MouseButtonDown(Left)]`.
  - `stale_motion_is_rebased_not_replayed` (**Review Focus 5**): baseline totals `(0, 0, 0)`; `rebase` with `(900, 300, 0)`; apply `(905, 300, 0)` → `[MouseMoveBy { dx: 5, dy: 0 }]`.
  - `release_all_latches_buttons_and_recentres` (**Review Focus 2**): held `RIGHT`; `release_all` → `[MouseButtonUp(Right)]`; next state with `RIGHT` and unchanged abs → `[MouseMoveTo{..}]` only (abs re-sent, button latched).
  - `unknown_button_bits_ignored`: `buttons = 0xE0` → `[]`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-input mouse` — expected: compile failure.
- [ ] **Step 3: Implement** `mouse.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(input): mouse totals to deltas, window-mapped absolute moves and button rights`.

### Task 5: `PadTracker` (Guide filter, neutral, latching)

**Files:**
- Create: `crates/input/src/pad.rs`
- Modify: `crates/input/src/lib.rs` (`mod pad;`)

**Interfaces:**
- Consumes: Task 1 `PadReport`, `pad_button`; Task 2 `Actions`, `InjectAction`.
- Produces (crate-private):
  - `#[derive(Default)] pub(crate) struct PadCounters { pub guide_filtered: u32 }`.
  - `pub(crate) struct PadTracker { last: PadReport, desired_buttons: u16, suppressed: u16 }`, `Default` (`last = NEUTRAL`):
    - `fn apply(&mut self, pad: &PadReport, allow_guide: bool, out: &mut Actions, c: &mut PadCounters)` — `desired_buttons = pad.buttons & KNOWN`; bits the phone released leave `suppressed`; report = `pad` with `buttons = desired & !suppressed`, and `GUIDE` cleared unless `allow_guide` (`guide_filtered += 1` on each state where Guide goes from up to down); axes and triggers copied as they are; emit `Pad(report)` only if `report != last`.
    - `fn hold_off(&mut self, pad: &PadReport, out: &mut Actions)` — emit `Pad(NEUTRAL)` if `last != NEUTRAL`; `desired_buttons = suppressed = pad.buttons & KNOWN`.
    - `fn release_all(&mut self, out: &mut Actions)` — emit `Pad(NEUTRAL)` if `last != NEUTRAL`; `suppressed = desired_buttons`.
    - `fn reset(&mut self)`; `fn any_held(&self) -> bool` (`last != NEUTRAL`).

- [ ] **Step 1: Write failing unit tests** (`pad.rs`):
  - `state_change_emits_report_once`: `{ buttons: A, lx: 1200 }` → one `Pad` with those values; same state again → `[]`.
  - `guide_filtered_by_default`: `{ buttons: GUIDE | A }` → `Pad` with `buttons == A`, `guide_filtered == 1`; same state again → `[]`, counter still 1; `{ buttons: 0 }` → `[Pad(NEUTRAL)]`; `{ buttons: GUIDE }` → `[]` (the filtered report equals the last one), `guide_filtered == 2`.
  - `guide_passes_when_allowed`: `allow_guide = true`, `{ buttons: GUIDE }` → `Pad { buttons: 0x0400, .. }`.
  - `reserved_bit_cleared`: `{ buttons: 0x0800 | B }` → `buttons == B`.
  - `release_all_goes_neutral_and_latches_buttons_not_axes` (**Review Focus 2**): `{ buttons: A, lx: 30000, rt: 255 }`; `release_all` → `[Pad(NEUTRAL)]`; same state again → `Pad { buttons: 0, lx: 30000, rt: 255, .. }`; `{ buttons: 0, lx: 30000, rt: 255 }` → `[]`; `{ buttons: A, .. }` → `Pad { buttons: A, .. }`.
  - `release_all_when_neutral_emits_nothing`: fresh tracker, `release_all` → `[]`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-input pad` — expected: compile failure.
- [ ] **Step 3: Implement** `pad.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(input): gamepad report filtering with Guide blocked by default`.

### Task 6: `InputGate` (order, stale, grant, foreground, dead-man, session) with property and allocation tests

**Files:**
- Create: `crates/input/src/gate.rs`, `crates/input/tests/{gate_props.rs,alloc.rs}`
- Modify: `crates/input/src/lib.rs` (re-export gate items), `crates/input/Cargo.toml` (dev: `allocation-counter = "0.8.1"` with a comment like `crates/dsp`'s)

**Interfaces:**
- Consumes: Tasks 1–5 everything.
- Produces (public, used by the Windows app later):
  - `pub const STALE_AFTER_US: u64 = 200_000;` `pub const DEADMAN_AFTER_US: u64 = 300_000;`
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub struct GateConfig { pub allow_guide: bool }`.
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub struct GateStats { pub dropped_out_of_order: u32, pub dropped_stale: u32, pub dropped_not_granted: u32, pub dropped_not_in_front: u32, pub dropped_outside: u32, pub dropped_other_controller: u32, pub blocked_combos: u32, pub blocked_win: u32, pub guide_filtered: u32, pub deadman_releases: u32, pub focus_releases: u32, pub grant_releases: u32, pub actions_overflow: u32 }` (counts only, never contents).
  - `pub struct InputGate { /* cfg, grant, three SeqTrackers, three trackers, last_accepted_us: Option<u64>, in_front: bool, stats */ }`:
    - `pub fn new(cfg: GateConfig, grant: InputMask) -> Self`
    - `pub fn on_keys<F: Foreground>(&mut self, s: &KeyState, now_us: u64, fg: &mut F, out: &mut Actions)`
    - `pub fn on_mouse<F: Foreground>(&mut self, s: &MouseState, now_us: u64, fg: &mut F, out: &mut Actions)`
    - `pub fn on_gamepad<F: Foreground>(&mut self, s: &GamepadState, now_us: u64, fg: &mut F, out: &mut Actions)`
    - `pub fn tick<F: Foreground>(&mut self, now_us: u64, fg: &mut F, out: &mut Actions)`
    - `pub fn set_grant(&mut self, grant: InputMask, out: &mut Actions)`
    - `pub fn focus_lost(&mut self, out: &mut Actions)`
    - `pub fn end_session(&mut self, out: &mut Actions)`
    - `pub fn grant(&self) -> InputMask`; `pub fn in_front(&self) -> bool` (last observed, for the app's `PlayState`); `pub fn anything_held(&self) -> bool`; `pub fn stats(&self) -> GateStats`.
  - Every method **appends** to `out` (the caller clears it); a refused push adds 1 to `actions_overflow`.
  - Each `on_*` runs, in this order: (1) **dead-man**: if `anything_held()` and `now_us.saturating_sub(last_accepted_us) > DEADMAN_AFTER_US` → release all three trackers, `deadman_releases += 1`; (2) **grant**: keys need `KEYBOARD_MOUSE`, mouse needs `MouseRights::from_mask(grant)` to be `Some`, gamepad needs `GAMEPAD`; otherwise `dropped_not_granted += 1` and return; gamepad with `controller != 0` → `dropped_other_controller += 1`, return (one controller in the first release); (3) **order**: the stream's `SeqTracker::accept`, else `dropped_out_of_order += 1`, return; (4) **stale**: `now_us.saturating_sub(s.time_us) > STALE_AFTER_US` → `dropped_stale += 1`, mouse also `rebase(s)`, return (a timestamp in the future counts as age 0); (5) `last_accepted_us = now_us`; (6) **foreground**: `fg.query()`; `NotInFront` or an empty client rect → in the order keys, mouse, pad: the tracker being fed does `hold_off(s)`, the others `release_all`, `focus_releases += 1` if anything was released, `dropped_not_in_front += 1`, `in_front = false`, return; (7) `in_front = true` and the tracker's `apply`; counters from the trackers are added into `GateStats`.
  - `tick`: the dead-man check of step (1), then, if still `anything_held()`, `fg.query()` and the same release as step (6) for all three trackers with `release_all`.
  - `set_grant`: kinds in `grant.removed_from(old)`: `KEYBOARD_MOUSE` removed → keys `release_all` and mouse `release_all`; `TOUCH` removed → mouse `release_all`; `GAMEPAD` removed → pad `release_all`; `grant_releases += 1` if anything was emitted. Widening emits nothing.
  - `focus_lost`: all three `release_all`, `focus_releases += 1` if anything was emitted.
  - `end_session`: all three `release_all`, then every tracker and `SeqTracker` `reset`, `last_accepted_us = None`, grant = `NONE` (the next session calls `set_grant`). Stats are kept.

- [ ] **Step 1: Write failing unit tests** in `gate.rs` (a `FakeFg { now: TargetWindow, calls: u32 }` implementing `Foreground`; `FRONT = InFront { client: RECT, cursor_inside: true }`; `KM = InputMask::KEYBOARD_MOUSE`; times in µs):
  - `stale_boundary_is_200_ms`: `time_us = 1_000_000`, `now_us = 1_200_000` → `KeyDown(W)`; next state (seq+1, `[]`) with `time_us = 1_000_000`, `now_us = 1_200_001` → `[]`, `dropped_stale == 1`, W still held.
  - `future_timestamp_is_fresh`: `time_us = now_us + 5_000_000` → applied.
  - `duplicate_and_old_seq_dropped`: seq 5 `[W]` → down; seq 5 `[]` → `[]`; seq 4 `[]` → `[]`; `dropped_out_of_order == 2`; seq 6 `[]` → `[KeyUp(W)]`.
  - `streams_have_their_own_seq`: `KeyState` seq 9 then `MouseState` seq 1 → both applied.
  - `deadman_boundary_is_300_ms`: `[W]` accepted at `now = 0`; `tick(300_000)` → `[]`; `tick(300_001)` → `[KeyUp(W)]`, `deadman_releases == 1`; a fresh `[W]` at `300_002` → `[]` (latched).
  - `deadman_checked_on_event_without_tick` (**Review Focus 4**): mouse `LEFT` held at `now = 0`; next `MouseState` (seq+1, still `LEFT`, fresh `time_us`) at `now = 400_000` with no `tick` → `out` starts with `MouseButtonUp(Left)` and contains no `MouseButtonDown`.
  - `deadman_ignores_idle_gate`: nothing held, `tick(10_000_000)` → `[]`, `deadman_releases == 0`, `fg.calls == 0`.
  - `not_in_front_releases_everything_and_injects_nothing`: hold `W`, mouse `LEFT`, pad `A`; then `on_keys([W, R])` with `NotInFront` → contains `KeyUp(W)`, `MouseButtonUp(Left)`, `Pad(NEUTRAL)` and no `KeyDown`; `dropped_not_in_front == 1`, `focus_releases == 1`, `!in_front()`.
  - `held_key_is_not_replayed_after_focus_returns` (**Review Focus 2**): `[W]` in front; `[W]` not in front → `[KeyUp(W)]`; `[W]` in front → `[]`; `[]`, then `[W]` → `[KeyDown(W)]`.
  - `zero_size_client_rect_counts_as_not_in_front` (**Review Focus 3**): `InFront { client: { width: 0, height: 0, .. }, cursor_inside: true }` with `[W]` → `[]`, `dropped_not_in_front == 1`.
  - `tick_polls_foreground_only_while_holding`: hold `W`; `fg = NotInFront`; `tick(now + 10_000)` → `[KeyUp(W)]`, `fg.calls` increased by 1.
  - `focus_lost_releases_all`: hold `W` and pad `A` → `focus_lost` → `[KeyUp(W), Pad(NEUTRAL)]` (keys, mouse, pad order), `focus_releases == 1`.
  - `ungranted_kinds_never_pass`: grant `GAMEPAD`: `[W]` → `[]`, mouse with `LEFT` → `[]`, `dropped_not_granted == 2`; grant `NONE`: gamepad `A` → `[]`; grant `TOUCH`: `[W]` → `[]`, mouse abs + `LEFT` → `MouseMoveTo` and `MouseButtonDown(Left)`.
  - `narrowing_grant_releases_that_kind_only`: grant `ALL`, hold `W`, mouse `LEFT`, pad `A`; `set_grant(GAMEPAD | TOUCH)` → `[KeyUp(W), MouseButtonUp(Left)]`, `grant_releases == 1`; `set_grant(TOUCH)` → `[Pad(NEUTRAL)]`; `set_grant(ALL)` → `[]`.
  - `local_override_is_grant_none`: hold `W`; `set_grant(NONE)` → `[KeyUp(W)]`; `[W]` (seq+1) → `[]`, `dropped_not_granted == 1`.
  - `other_controller_dropped`: `controller = 1`, `A` → `[]`, `dropped_other_controller == 1`.
  - `end_session_releases_and_resets`: hold `W`, `end_session` → `[KeyUp(W)]`; `grant() == NONE`; `anything_held() == false`; after `set_grant(KM)`, `KeyState` seq 0 (lower than before) → accepted.
  - `skewed_clock_drops_everything` (**Review Focus 1**): 50 `KeyState`s `[W]` with `time_us = now_us − 250_000`, seq increasing, plus `tick`s → no `KeyDown` ever, `dropped_stale == 50`, `anything_held() == false`.
  - `stale_mouse_motion_is_not_replayed` (**Review Focus 5**): baseline totals `(0,0,0)` fresh; 10 stale states with totals rising to `(1000, 0, 0)`; fresh state `(1004, 0, 0)` → `[MouseMoveBy { dx: 4, dy: 0 }]`.
  - `worst_case_fits_in_one_batch`: in one cleared `Actions`: hold 16 keys, mouse `0x1F`, pad `A`; at `now + 400_000` an `on_keys` with 16 other keys → dead-man release (16 key ups, 5 button ups, 1 pad) then 16 downs → `len() == 38`, `actions_overflow == 0`.
- [ ] **Step 2: Write failing `tests/gate_props.rs`** (`proptest!`, 256 cases, sequences of up to 200 random operations: `on_keys` with random sets drawn from 24 scan codes including `LWIN`, `RWIN`, `LALT`, `RALT`, `LCTRL`, `RCTRL`, `LSHIFT`, `ESC`, `TAB`, `F4`, `ENTER`; `on_mouse`; `on_gamepad`; `tick`; `set_grant` random mask; `focus_lost`; random seq (sometimes repeated or older), random `time_us` ages 0–400 ms, `now_us` advancing 0–400 ms; foreground toggling and random rects; `Actions` cleared before each operation). A model of what is down on the OS is folded from the emitted actions. Invariants after every operation:
  - `never_injects_win`: no `KeyDown(LWIN | RWIN)`.
  - `never_injects_blocked_chord`: no `KeyDown(F4 | TAB | ESC)` while the model has an Alt down; no `KeyDown(ESC)` while it has a Ctrl down.
  - `ups_match_downs`: every `KeyUp`/`MouseButtonUp` is for something down in the model; no `KeyDown` for a key already down; pad reports never carry `0x0800`, and carry `GUIDE` never (default config).
  - `nothing_while_not_in_front_or_ungranted`: an operation whose `fg` answered `NotInFront` emits no `KeyDown`, `MouseButtonDown`, `MouseMove*` or non-neutral `Pad`; no `KeyDown` while the grant lacks `KEYBOARD_MOUSE`; no `MouseMoveBy` while it lacks it; no non-neutral `Pad` while it lacks `GAMEPAD`.
  - `moves_stay_inside`: every `MouseMoveTo` lies inside the rect the fake returned for that operation.
  - `end_session_leaves_nothing_down`: after a final `end_session`, the model is empty and `actions_overflow == 0`.
- [ ] **Step 3: Write failing `tests/alloc.rs`:** `no_allocation_per_event` — build the gate, a fake `Foreground` and `Actions` outside the measurement; `allocation_counter::measure(|| …)` around 10 000 mixed calls (`on_keys`, `on_mouse`, `on_gamepad`, `tick`, `set_grant`, `focus_lost`, `end_session`, foreground toggling, stale and duplicate events) → `count_total == 0`.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-input` — expected: compile failure.
- [ ] **Step 5: Implement** `gate.rs`; add the dev-dependency.
- [ ] **Step 6: Run** `cargo nextest run -p pcphonic-input`, then `cargo deny check` — expected: pass; no `deny.toml` change (allocation-counter is MIT OR Apache-2.0 and already in the lock file).
- [ ] **Step 7: `/review-realtime`, `/tests`, commit** `feat(input): input gate with stale, dead-man, focus and grant enforcement`.
- [ ] **Step 8:** open the PR `feat(input): input safety gate for game streaming (WS2)` to `main`; the body lists the integration requirements section of this plan for WS6 and the phone. Merge after review and green CI.
