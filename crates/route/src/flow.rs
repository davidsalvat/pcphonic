//! Identities, flows and the rules on which device may send what (§18.1, §18.3).

use std::fmt;

/// A device of the home: SHA-256 of its pinned certificate (phase-2 fingerprint).
///
/// `Debug` shows the first two bytes only, enough to tell devices apart in a test failure, never the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceKey(pub [u8; 32]);

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceKey({:02x}{:02x}…)", self.0[0], self.0[1])
    }
}

/// An unordered pair of two different devices: the unit that owns path candidates and their measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PairKey {
    lo: DeviceKey,
    hi: DeviceKey,
}

impl PairKey {
    /// The pair of `a` and `b`, in either order.
    pub fn new(a: DeviceKey, b: DeviceKey) -> Result<Self, RouteError> {
        match a.cmp(&b) {
            std::cmp::Ordering::Less => Ok(Self { lo: a, hi: b }),
            std::cmp::Ordering::Greater => Ok(Self { lo: b, hi: a }),
            std::cmp::Ordering::Equal => Err(RouteError::SameDevice),
        }
    }

    /// The lower key of the pair.
    pub fn lo(&self) -> DeviceKey {
        self.lo
    }

    /// The higher key of the pair.
    pub fn hi(&self) -> DeviceKey {
        self.hi
    }

    /// Whether `k` is one of the two devices.
    pub fn contains(&self, k: DeviceKey) -> bool {
        self.lo == k || self.hi == k
    }
}

/// Identity of one flow inside a `Router`; never reused there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FlowId(pub u32);

/// Throughput a video path must show in a burst before it is viable: the §16 #10 floor (720p30) needs about 5 Mbps.
pub const VIDEO_MIN_KBPS: u32 = 5_000;

/// What a flow carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FlowKind {
    Video,
    Audio,
    Mic,
    Controller,
}

impl FlowKind {
    /// Burst throughput a path needs for this kind (0: no burst needed).
    pub fn min_kbps(self) -> u32 {
        match self {
            Self::Video => VIDEO_MIN_KBPS,
            Self::Audio | Self::Mic | Self::Controller => 0,
        }
    }
}

/// A candidate path between two devices (§18.3). Declaration order is the final tie-break order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathKind {
    UsbCable,
    SameLan,
    PcHotspot,
    WifiDirect,
    InternetRelay,
    /// Two radio hops through a third device of the home, which receives and resends every packet.
    ViaDevice(DeviceKey),
}

impl PathKind {
    /// Whether the path goes through another device of the home.
    pub fn is_relay_through_device(self) -> bool {
        matches!(self, Self::ViaDevice(_))
    }
}

/// What a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Pc,
    Phone,
    Tv,
}

/// A device of the home as the router sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub key: DeviceKey,
    pub role: Role,
    /// A gamepad is attached to this device now.
    pub gamepad: bool,
}

/// One flow: what, from which device, to which device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FlowSpec {
    pub kind: FlowKind,
    pub source: DeviceKey,
    pub sink: DeviceKey,
}

impl FlowSpec {
    /// Checks the flow against the home's devices.
    ///
    /// Source and sink must be present and different; microphone and controller flows end on the PC (its virtual
    /// microphone and gamepad); a controller flow starts on the device the gamepad is attached to (§18.3). Video and
    /// sound go between any two devices (§18.4).
    pub fn validate(&self, devices: &[Device]) -> Result<(), RouteError> {
        let find = |k: DeviceKey| {
            devices
                .iter()
                .find(|d| d.key == k)
                .ok_or(RouteError::UnknownDevice)
        };
        let source = find(self.source)?;
        let sink = find(self.sink)?;
        if source.key == sink.key {
            return Err(RouteError::SameDevice);
        }
        if matches!(self.kind, FlowKind::Mic | FlowKind::Controller) && sink.role != Role::Pc {
            return Err(RouteError::SinkNotPc);
        }
        if self.kind == FlowKind::Controller && !source.gamepad {
            return Err(RouteError::ControllerNotFromGamepadHost);
        }
        Ok(())
    }
}

/// An open flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flow {
    pub id: FlowId,
    pub spec: FlowSpec,
}

impl Flow {
    /// The device pair whose paths carry this flow.
    pub fn pair(&self) -> PairKey {
        // A validated flow has different endpoints; the fallback keeps this total without a panic.
        PairKey::new(self.spec.source, self.spec.sink).unwrap_or(PairKey {
            lo: self.spec.source,
            hi: self.spec.sink,
        })
    }
}

/// Whether `path` may carry a flow of `kind` described by `spec`.
///
/// Controller input never goes through another device (§18.3: straight from the device the gamepad is attached to),
/// and a relay can never be one of the flow's own endpoints.
pub fn path_allowed(kind: FlowKind, spec: &FlowSpec, path: PathKind) -> bool {
    match path {
        PathKind::ViaDevice(r) => {
            kind != FlowKind::Controller && r != spec.source && r != spec.sink
        }
        _ => true,
    }
}

/// Why a routing request was refused. Messages name the rule, never a key.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RouteError {
    #[error("source and sink are the same device")]
    SameDevice,
    #[error("the device is not in the home")]
    UnknownDevice,
    #[error("microphone and controller flows must end on the PC")]
    SinkNotPc,
    #[error("a controller flow must start on the device the gamepad is attached to")]
    ControllerNotFromGamepadHost,
    #[error("a relay must be a third device of the home")]
    BadRelay,
    #[error("too many devices")]
    TooManyDevices,
    #[error("too many paths for one device pair")]
    TooManyPaths,
    #[error("too many open flows")]
    TooManyFlows,
    #[error("no such flow")]
    UnknownFlow,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> DeviceKey {
        DeviceKey([b; 32])
    }

    const PC: u8 = 1;
    const PHONE: u8 = 2;
    const TV: u8 = 3;

    fn devices(phone_gamepad: bool, tv_gamepad: bool) -> Vec<Device> {
        vec![
            Device {
                key: key(PC),
                role: Role::Pc,
                gamepad: false,
            },
            Device {
                key: key(PHONE),
                role: Role::Phone,
                gamepad: phone_gamepad,
            },
            Device {
                key: key(TV),
                role: Role::Tv,
                gamepad: tv_gamepad,
            },
        ]
    }

    fn spec(kind: FlowKind, source: u8, sink: u8) -> FlowSpec {
        FlowSpec {
            kind,
            source: key(source),
            sink: key(sink),
        }
    }

    #[test]
    fn device_key_debug_shows_two_bytes_only() {
        assert_eq!(format!("{:?}", DeviceKey([0xab; 32])), "DeviceKey(abab…)");
    }

    #[test]
    fn pair_key_is_unordered() {
        let (a, b) = (key(1), key(2));
        assert_eq!(PairKey::new(a, b), PairKey::new(b, a));
        let p = PairKey::new(b, a).unwrap();
        assert_eq!((p.lo(), p.hi()), (a, b));
        assert!(p.contains(a) && p.contains(b) && !p.contains(key(3)));
        assert_eq!(PairKey::new(a, a), Err(RouteError::SameDevice));
    }

    #[test]
    fn path_kind_order_is_tie_break_order() {
        use PathKind::*;
        assert!(UsbCable < SameLan);
        assert!(SameLan < PcHotspot);
        assert!(PcHotspot < WifiDirect);
        assert!(WifiDirect < InternetRelay);
        assert!(InternetRelay < ViaDevice(key(0)));
        assert!(ViaDevice(key(0)).is_relay_through_device());
        assert!(!InternetRelay.is_relay_through_device());
    }

    #[test]
    fn controller_must_come_from_gamepad_host() {
        let c = spec(FlowKind::Controller, PHONE, PC);
        assert_eq!(
            c.validate(&devices(false, false)),
            Err(RouteError::ControllerNotFromGamepadHost)
        );
        assert_eq!(c.validate(&devices(true, false)), Ok(()));
        assert_eq!(
            spec(FlowKind::Controller, TV, PC).validate(&devices(false, true)),
            Ok(())
        );
    }

    #[test]
    fn mic_and_controller_sink_must_be_pc() {
        let d = devices(true, true);
        assert_eq!(
            spec(FlowKind::Mic, PHONE, TV).validate(&d),
            Err(RouteError::SinkNotPc)
        );
        assert_eq!(
            spec(FlowKind::Controller, PHONE, TV).validate(&d),
            Err(RouteError::SinkNotPc)
        );
        assert_eq!(spec(FlowKind::Mic, PHONE, PC).validate(&d), Ok(()));
    }

    #[test]
    fn video_any_to_any() {
        let d = devices(false, false);
        for (s, k) in [(PHONE, TV), (TV, PHONE), (TV, PC), (PC, TV)] {
            assert_eq!(spec(FlowKind::Video, s, k).validate(&d), Ok(()));
        }
        assert_eq!(
            spec(FlowKind::Video, PC, PC).validate(&d),
            Err(RouteError::SameDevice)
        );
        assert_eq!(
            spec(FlowKind::Video, PC, 9).validate(&d),
            Err(RouteError::UnknownDevice)
        );
    }

    #[test]
    fn controller_never_via_device() {
        let c = spec(FlowKind::Controller, PHONE, PC);
        assert!(!path_allowed(
            FlowKind::Controller,
            &c,
            PathKind::ViaDevice(key(TV))
        ));
        assert!(path_allowed(FlowKind::Controller, &c, PathKind::SameLan));
    }

    #[test]
    fn relay_cannot_be_an_endpoint() {
        let v = spec(FlowKind::Video, PC, TV);
        assert!(!path_allowed(
            FlowKind::Video,
            &v,
            PathKind::ViaDevice(key(TV))
        ));
        assert!(!path_allowed(
            FlowKind::Video,
            &v,
            PathKind::ViaDevice(key(PC))
        ));
        assert!(path_allowed(
            FlowKind::Video,
            &v,
            PathKind::ViaDevice(key(PHONE))
        ));
    }
}
