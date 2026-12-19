//! Input safety for game streaming: the in-memory key, mouse and gamepad state model and the
//! PC-side input gate.
//!
//! The phone sends whole states (held keys, running mouse totals, a gamepad report); the gate
//! diffs them against what the PC already injected and appends a short list of actions. It
//! drops states older than 200 ms or out of order, releases everything held when nothing fresh
//! arrives for 300 ms, injects only into the shared window while it is in front, never injects
//! the Windows key nor Alt+F4, Alt+Tab, Alt+Esc, Ctrl+Esc or Ctrl+Shift+Esc, never injects a
//! kind of input the PC did not grant, and filters the gamepad Guide button unless allowed.
//! Times are microseconds on the shared clock, always passed in. The crate never reads a clock,
//! never performs I/O, never allocates after construction and never logs: it only counts.

// Crate-private pieces are wired together by `InputGate` (gate.rs); until then they are
// only exercised by their unit tests.
#![cfg_attr(not(test), allow(dead_code))]

pub mod action;
mod keys;
pub mod mask;
mod mouse;
mod pad;
pub mod scancode;
mod seq;
pub mod state;
pub mod target;

pub use action::{ACTIONS_CAP, Actions, InjectAction, MouseButton};
pub use mask::InputMask;
pub use scancode::{ScanCode, is_alt, is_ctrl, is_win, sc};
pub use state::{
    GamepadState, InputError, KeyState, MAX_HELD_KEYS, MouseState, PadReport, mouse_button,
    pad_button,
};
pub use target::{ClientRect, Foreground, TargetWindow, map_abs};
