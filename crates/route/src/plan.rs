//! Turning "play this on that screen" into flows, and updating a running session's flows when the home changes
//! (§18.1: a session is a set of flows, each routed on its own; §17: the sound goes with the image).

use crate::flow::{Device, DeviceKey, Flow, FlowId, FlowKind, FlowSpec, Role, RouteError};

/// Play the PC's shared app on `screen`, with the gamepads of the home and, optionally, a microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayRequest {
    pub pc: DeviceKey,
    pub screen: DeviceKey,
    pub mic_from: Option<DeviceKey>,
}

/// The flows of a play session, in this order: video and sound from the PC to the screen, one controller flow from
/// every other device with a gamepad (by key; a gamepad on the PC itself is local and needs no flow), then the
/// microphone if asked.
pub fn play_flows(devices: &[Device], req: &PlayRequest) -> Result<Vec<FlowSpec>, RouteError> {
    let pc = devices
        .iter()
        .find(|d| d.key == req.pc)
        .ok_or(RouteError::UnknownDevice)?;
    if pc.role != Role::Pc {
        return Err(RouteError::SinkNotPc);
    }
    if req.screen == req.pc {
        return Err(RouteError::SameDevice);
    }
    let mut specs = vec![
        FlowSpec {
            kind: FlowKind::Video,
            source: req.pc,
            sink: req.screen,
        },
        FlowSpec {
            kind: FlowKind::Audio,
            source: req.pc,
            sink: req.screen,
        },
    ];
    let mut pads: Vec<DeviceKey> = devices
        .iter()
        .filter(|d| d.gamepad && d.key != req.pc)
        .map(|d| d.key)
        .collect();
    pads.sort_unstable();
    pads.dedup();
    specs.extend(pads.into_iter().map(|d| FlowSpec {
        kind: FlowKind::Controller,
        source: d,
        sink: req.pc,
    }));
    if let Some(m) = req.mic_from {
        specs.push(FlowSpec {
            kind: FlowKind::Mic,
            source: m,
            sink: req.pc,
        });
    }
    for s in &specs {
        s.validate(devices)?;
    }
    Ok(specs)
}

/// What to change so the open flows become the wanted ones.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FlowDiff {
    pub to_close: Vec<FlowId>,
    pub to_open: Vec<FlowSpec>,
}

/// Matches open flows to wanted specs on `(kind, source, sink)`, one to one: open flows left unmatched are closed,
/// wanted specs left unmatched are opened. Both lists keep input order.
pub fn diff_flows(open: &[Flow], wanted: &[FlowSpec]) -> FlowDiff {
    let mut matched = vec![false; open.len()];
    let mut to_open = Vec::new();
    for w in wanted {
        match open
            .iter()
            .enumerate()
            .find(|(i, f)| !matched[*i] && f.spec == *w)
        {
            Some((i, _)) => matched[i] = true,
            None => to_open.push(*w),
        }
    }
    let to_close = open
        .iter()
        .zip(&matched)
        .filter(|(_, m)| !**m)
        .map(|(f, _)| f.id)
        .collect();
    FlowDiff { to_close, to_open }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PC: DeviceKey = DeviceKey([1; 32]);
    const PHONE: DeviceKey = DeviceKey([2; 32]);
    const TV: DeviceKey = DeviceKey([3; 32]);

    fn home(phone_pad: bool, tv_pad: bool) -> Vec<Device> {
        vec![
            Device {
                key: PC,
                role: Role::Pc,
                gamepad: true,
            },
            Device {
                key: TV,
                role: Role::Tv,
                gamepad: tv_pad,
            },
            Device {
                key: PHONE,
                role: Role::Phone,
                gamepad: phone_pad,
            },
        ]
    }

    fn spec(kind: FlowKind, source: DeviceKey, sink: DeviceKey) -> FlowSpec {
        FlowSpec { kind, source, sink }
    }

    #[test]
    fn play_on_tv_with_phone_gamepad() {
        let req = PlayRequest {
            pc: PC,
            screen: TV,
            mic_from: None,
        };
        assert_eq!(
            play_flows(&home(true, false), &req),
            Ok(vec![
                spec(FlowKind::Video, PC, TV),
                spec(FlowKind::Audio, PC, TV),
                spec(FlowKind::Controller, PHONE, PC),
            ])
        );
    }

    #[test]
    fn play_with_two_gamepads_and_mic() {
        let req = PlayRequest {
            pc: PC,
            screen: TV,
            mic_from: Some(PHONE),
        };
        assert_eq!(
            play_flows(&home(true, true), &req),
            Ok(vec![
                spec(FlowKind::Video, PC, TV),
                spec(FlowKind::Audio, PC, TV),
                spec(FlowKind::Controller, PHONE, PC),
                spec(FlowKind::Controller, TV, PC),
                spec(FlowKind::Mic, PHONE, PC),
            ])
        );
    }

    #[test]
    fn play_on_pc_is_refused() {
        let d = home(false, false);
        assert_eq!(
            play_flows(
                &d,
                &PlayRequest {
                    pc: PC,
                    screen: PC,
                    mic_from: None
                }
            ),
            Err(RouteError::SameDevice)
        );
        assert_eq!(
            play_flows(
                &d,
                &PlayRequest {
                    pc: PHONE,
                    screen: TV,
                    mic_from: None
                }
            ),
            Err(RouteError::SinkNotPc)
        );
        assert_eq!(
            play_flows(
                &d,
                &PlayRequest {
                    pc: PC,
                    screen: DeviceKey([9; 32]),
                    mic_from: None
                }
            ),
            Err(RouteError::UnknownDevice)
        );
        assert_eq!(
            play_flows(
                &d,
                &PlayRequest {
                    pc: PC,
                    screen: TV,
                    mic_from: Some(PC)
                }
            ),
            Err(RouteError::SameDevice)
        );
    }

    #[test]
    fn diff_moves_controller_with_the_gamepad() {
        let open: Vec<Flow> = [
            spec(FlowKind::Video, PC, TV),
            spec(FlowKind::Audio, PC, TV),
            spec(FlowKind::Controller, PHONE, PC),
        ]
        .into_iter()
        .zip(0..)
        .map(|(spec, i)| Flow {
            id: FlowId(i),
            spec,
        })
        .collect();
        let wanted = play_flows(
            &home(false, true),
            &PlayRequest {
                pc: PC,
                screen: TV,
                mic_from: None,
            },
        )
        .unwrap();
        assert_eq!(
            diff_flows(&open, &wanted),
            FlowDiff {
                to_close: vec![FlowId(2)],
                to_open: vec![spec(FlowKind::Controller, TV, PC)]
            }
        );
        assert_eq!(
            diff_flows(&open, &open.iter().map(|f| f.spec).collect::<Vec<_>>()),
            FlowDiff::default()
        );
    }
}
