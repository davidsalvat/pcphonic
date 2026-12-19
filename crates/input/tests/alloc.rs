//! `InputGate` allocates nothing after `new`, whatever it is fed.
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it. Its counts are per thread, so everything runs on the test's own thread.

use pcphonic_input::{
    Actions, ClientRect, Foreground, GamepadState, GateConfig, InputGate, InputMask, KeyState,
    MouseState, PadReport, ScanCode, TargetWindow, sc,
};

struct Fg {
    now: TargetWindow,
}

impl Foreground for Fg {
    fn query(&mut self) -> TargetWindow {
        self.now
    }
}

const FRONT: TargetWindow = TargetWindow::InFront {
    client: ClientRect {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    },
    cursor_inside: true,
};

#[test]
fn no_allocation_per_event() {
    let w = ScanCode::from_raw(0x0011).expect("W");
    let key_sets: [&[ScanCode]; 4] = [&[w], &[sc::LALT, sc::F4], &[sc::LWIN, w], &[]];
    let keys: Vec<KeyState> = (0..4)
        .map(|i| KeyState::new(0, 0, key_sets[i]).expect("keys"))
        .collect();
    let mut gate = InputGate::new(GateConfig::default(), InputMask::ALL);
    let mut fg = Fg { now: FRONT };
    let mut out = Actions::new();

    let info = allocation_counter::measure(|| {
        let mut now: u64 = 1_000_000;
        for i in 0u32..10_000 {
            out.clear();
            now += 7_000;
            // Every 13th event is stale, every 17th repeats its sequence number.
            let time_us = if i % 13 == 0 { now - 250_000 } else { now };
            let seq = if i % 17 == 0 { i.saturating_sub(1) } else { i };
            match i % 10 {
                0..=2 => {
                    let mut s = keys[(i % 4) as usize];
                    s.seq = seq;
                    s.time_us = time_us;
                    gate.on_keys(&s, now, &mut fg, &mut out);
                }
                3..=5 => {
                    let s = MouseState {
                        seq,
                        time_us,
                        buttons: (i % 4) as u8,
                        rel_x_total: i as i32,
                        rel_y_total: -(i as i32),
                        wheel_total: (i % 3) as i32 * 120,
                        abs_x: (i * 7) as u16,
                        abs_y: (i * 3) as u16,
                    };
                    gate.on_mouse(&s, now, &mut fg, &mut out);
                }
                6 | 7 => {
                    let s = GamepadState {
                        seq,
                        time_us,
                        controller: 0,
                        pad: PadReport {
                            buttons: (i % 2) as u16 * 0x1400,
                            lx: i as i16,
                            ..PadReport::NEUTRAL
                        },
                    };
                    gate.on_gamepad(&s, now, &mut fg, &mut out);
                }
                8 => gate.tick(now + 400_000, &mut fg, &mut out),
                _ => match i % 7 {
                    0 => gate.set_grant(InputMask::GAMEPAD, &mut out),
                    1 => gate.set_grant(InputMask::ALL, &mut out),
                    2 => gate.focus_lost(&mut out),
                    3 => {
                        gate.end_session(&mut out);
                        gate.set_grant(InputMask::ALL, &mut out);
                    }
                    4 => fg.now = TargetWindow::NotInFront,
                    _ => fg.now = FRONT,
                },
            }
        }
    });
    assert_eq!(info.count_total, 0, "{info:?}");
    assert_eq!(gate.stats().actions_overflow, 0);
}
