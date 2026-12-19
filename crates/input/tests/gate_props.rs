//! Random sequences of operations against `InputGate`, checking the safety invariants on the
//! actions it emits, folded into a model of what is down on the OS.

use pcphonic_input::{
    Actions, ClientRect, Foreground, GamepadState, GateConfig, InjectAction, InputGate, InputMask,
    KeyState, MouseState, PadReport, ScanCode, TargetWindow, is_alt, is_ctrl, is_win, pad_button,
    sc,
};
use proptest::prelude::*;

/// 24 keys: the ones the rules name plus ordinary ones.
fn codes() -> Vec<ScanCode> {
    let mut v = vec![
        sc::LWIN,
        sc::RWIN,
        sc::LALT,
        sc::RALT,
        sc::LCTRL,
        sc::RCTRL,
        sc::LSHIFT,
        sc::ESC,
        sc::TAB,
        sc::F4,
        sc::ENTER,
        sc::RSHIFT,
    ];
    for raw in [
        0x0011u16, 0x001E, 0x001F, 0x0020, 0x0013, 0x0039, 0x0002, 0x0003, 0xE048, 0xE050, 0xE04B,
        0xE04D,
    ] {
        v.push(ScanCode::from_raw(raw).expect("valid scan code"));
    }
    v
}

#[derive(Clone, Debug)]
enum Op {
    Keys {
        keys: Vec<ScanCode>,
        dseq: i8,
        age: u32,
        adv: u32,
    },
    Mouse {
        buttons: u8,
        dx: i16,
        dy: i16,
        wheel: i16,
        ax: u16,
        ay: u16,
        dseq: i8,
        age: u32,
        adv: u32,
    },
    Pad {
        buttons: u16,
        lx: i16,
        rt: u8,
        controller: u8,
        dseq: i8,
        age: u32,
        adv: u32,
    },
    Tick {
        adv: u32,
    },
    Grant(u8),
    FocusLost,
    Window(TargetWindow),
}

fn window() -> impl Strategy<Value = TargetWindow> {
    prop_oneof![
        Just(TargetWindow::NotInFront),
        (
            -3000i32..3000,
            -3000i32..3000,
            0u32..4000,
            0u32..3000,
            any::<bool>()
        )
            .prop_map(|(left, top, width, height, cursor_inside)| {
                TargetWindow::InFront {
                    client: ClientRect {
                        left,
                        top,
                        width,
                        height,
                    },
                    cursor_inside,
                }
            }),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    let dseq = -2i8..=3;
    let age = 0u32..=400_000;
    let adv = 0u32..=400_000;
    prop_oneof![
        4 => (
            proptest::sample::subsequence(codes(), 0..=16),
            dseq.clone(),
            age.clone(),
            adv.clone()
        )
            .prop_map(|(keys, dseq, age, adv)| Op::Keys { keys, dseq, age, adv }),
        3 => (
            any::<u8>(),
            any::<i16>(),
            any::<i16>(),
            any::<i16>(),
            any::<u16>(),
            any::<u16>(),
            dseq.clone(),
            age.clone(),
            adv.clone()
        )
            .prop_map(|(buttons, dx, dy, wheel, ax, ay, dseq, age, adv)| Op::Mouse {
                buttons,
                dx,
                dy,
                wheel,
                ax,
                ay,
                dseq,
                age,
                adv
            }),
        3 => (
            any::<u16>(),
            any::<i16>(),
            any::<u8>(),
            prop_oneof![9 => Just(0u8), 1 => Just(1u8)],
            dseq,
            age,
            adv.clone()
        )
            .prop_map(|(buttons, lx, rt, controller, dseq, age, adv)| Op::Pad {
                buttons,
                lx,
                rt,
                controller,
                dseq,
                age,
                adv
            }),
        2 => adv.prop_map(|adv| Op::Tick { adv }),
        1 => (0u8..8).prop_map(Op::Grant),
        1 => Just(Op::FocusLost),
        2 => window().prop_map(Op::Window),
    ]
}

/// Records what it answered during the current operation.
struct Fg {
    now: TargetWindow,
    answered: Option<TargetWindow>,
}

impl Foreground for Fg {
    fn query(&mut self) -> TargetWindow {
        self.answered = Some(self.now);
        self.now
    }
}

/// What is down on the OS, folded from the emitted actions.
#[derive(Default)]
struct Model {
    keys: Vec<ScanCode>,
    buttons: u8,
    pad: PadReport,
}

fn not_front(w: Option<TargetWindow>) -> bool {
    match w {
        Some(TargetWindow::NotInFront) => true,
        Some(TargetWindow::InFront { client, .. }) => client.is_empty(),
        None => false,
    }
}

fn check_and_fold(
    m: &mut Model,
    out: &Actions,
    grant: InputMask,
    answered: Option<TargetWindow>,
) -> Result<(), TestCaseError> {
    let blocked_front = not_front(answered);
    for &a in out.as_slice() {
        match a {
            InjectAction::KeyDown(k) => {
                prop_assert!(!is_win(k), "never_injects_win");
                if k == sc::F4 || k == sc::TAB || k == sc::ESC {
                    prop_assert!(!m.keys.iter().any(|&x| is_alt(x)), "blocked alt chord");
                }
                if k == sc::ESC {
                    prop_assert!(!m.keys.iter().any(|&x| is_ctrl(x)), "blocked ctrl chord");
                }
                prop_assert!(!m.keys.contains(&k), "double KeyDown {k:?}");
                prop_assert!(!blocked_front, "KeyDown while not in front");
                prop_assert!(
                    grant.contains(InputMask::KEYBOARD_MOUSE),
                    "KeyDown ungranted"
                );
                m.keys.push(k);
            }
            InjectAction::KeyUp(k) => {
                let i = m.keys.iter().position(|&x| x == k);
                prop_assert!(i.is_some(), "KeyUp for a key not down");
                if let Some(i) = i {
                    m.keys.remove(i);
                }
            }
            InjectAction::MouseButtonDown(b) => {
                prop_assert!(m.buttons & b.bit() == 0, "double button down");
                prop_assert!(!blocked_front, "button down while not in front");
                m.buttons |= b.bit();
            }
            InjectAction::MouseButtonUp(b) => {
                prop_assert!(m.buttons & b.bit() != 0, "button up for a button not down");
                m.buttons &= !b.bit();
            }
            InjectAction::MouseMoveTo { x, y } => {
                prop_assert!(!blocked_front, "move while not in front");
                match answered {
                    Some(TargetWindow::InFront { client, .. }) => {
                        prop_assert!(client.left <= x && x < client.left + client.width as i32);
                        prop_assert!(client.top <= y && y < client.top + client.height as i32);
                    }
                    _ => prop_assert!(false, "MouseMoveTo without a window"),
                }
            }
            InjectAction::MouseMoveBy { .. } => {
                prop_assert!(!blocked_front, "move while not in front");
                prop_assert!(
                    grant.contains(InputMask::KEYBOARD_MOUSE),
                    "relative ungranted"
                );
            }
            InjectAction::MouseWheel { .. } => {}
            InjectAction::Pad(p) => {
                prop_assert!(p.buttons & 0x0800 == 0, "reserved bit");
                prop_assert!(p.buttons & pad_button::GUIDE == 0, "Guide");
                if p != PadReport::NEUTRAL {
                    prop_assert!(!blocked_front, "pad while not in front");
                    prop_assert!(grant.contains(InputMask::GAMEPAD), "pad ungranted");
                }
                m.pad = p;
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn gate_invariants(ops in proptest::collection::vec(op(), 0..200), grant0 in 0u8..8) {
        let mut g = InputGate::new(GateConfig::default(), InputMask::from_bits(grant0));
        let mut fg = Fg {
            now: TargetWindow::InFront {
                client: ClientRect { left: 0, top: 0, width: 1920, height: 1080 },
                cursor_inside: true,
            },
            answered: None,
        };
        let mut m = Model::default();
        let mut out = Actions::new();
        let mut now: u64 = 1_000_000;
        let (mut kseq, mut mseq, mut pseq) = (0u32, 0u32, 0u32);
        let (mut tx, mut ty, mut tw) = (0i32, 0i32, 0i32);

        for op in ops {
            out.clear();
            fg.answered = None;
            match op {
                Op::Keys { keys, dseq, age, adv } => {
                    now += u64::from(adv);
                    kseq = kseq.wrapping_add_signed(i32::from(dseq));
                    let s = KeyState::new(kseq, now.saturating_sub(u64::from(age)), &keys)
                        .expect("at most 16 keys");
                    g.on_keys(&s, now, &mut fg, &mut out);
                }
                Op::Mouse { buttons, dx, dy, wheel, ax, ay, dseq, age, adv } => {
                    now += u64::from(adv);
                    mseq = mseq.wrapping_add_signed(i32::from(dseq));
                    tx = tx.wrapping_add(i32::from(dx));
                    ty = ty.wrapping_add(i32::from(dy));
                    tw = tw.wrapping_add(i32::from(wheel));
                    let s = MouseState {
                        seq: mseq,
                        time_us: now.saturating_sub(u64::from(age)),
                        buttons,
                        rel_x_total: tx,
                        rel_y_total: ty,
                        wheel_total: tw,
                        abs_x: ax,
                        abs_y: ay,
                    };
                    g.on_mouse(&s, now, &mut fg, &mut out);
                }
                Op::Pad { buttons, lx, rt, controller, dseq, age, adv } => {
                    now += u64::from(adv);
                    pseq = pseq.wrapping_add_signed(i32::from(dseq));
                    let s = GamepadState {
                        seq: pseq,
                        time_us: now.saturating_sub(u64::from(age)),
                        controller,
                        pad: PadReport { buttons, lx, rt, ..PadReport::NEUTRAL },
                    };
                    g.on_gamepad(&s, now, &mut fg, &mut out);
                }
                Op::Tick { adv } => {
                    now += u64::from(adv);
                    g.tick(now, &mut fg, &mut out);
                }
                Op::Grant(bits) => g.set_grant(InputMask::from_bits(bits), &mut out),
                Op::FocusLost => g.focus_lost(&mut out),
                Op::Window(w) => fg.now = w,
            }
            check_and_fold(&mut m, &out, g.grant(), fg.answered)?;
        }

        out.clear();
        g.end_session(&mut out);
        check_and_fold(&mut m, &out, g.grant(), None)?;
        prop_assert!(m.keys.is_empty(), "keys left down: {:?}", m.keys);
        prop_assert_eq!(m.buttons, 0);
        prop_assert_eq!(m.pad, PadReport::NEUTRAL);
        prop_assert_eq!(g.stats().actions_overflow, 0);
        prop_assert!(!g.anything_held());
    }
}
