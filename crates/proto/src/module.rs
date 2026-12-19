//! PCphonic modules: each feature (mic, speaker, video, gamepad…) is a module
//! that travels over the same encrypted connection with its own channel and priority.
//!
//! Adding a new feature = adding a variant here and its implementation on each side,
//! without touching transport, pairing or the other modules.

/// Stable module identifier. The numeric value goes on the wire: never reuse one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum ModuleId {
    /// Settings, state, clock synchronization, diagnostics.
    ///
    /// Documented exception to [`ModuleId::delivery`]: Control is reliable (one QUIC stream), but its
    /// clock-sync samples (ClockPing/ClockPong) travel as datagrams, because a sample that waited
    /// behind a retransmission would be useless (see [`crate::datagram`]).
    Control = 0,
    /// Voice from the phone to the PC's virtual microphone.
    Mic = 1,
    /// Audio from the PC to the phone.
    Speaker = 2,
    /// Video (screen or camera) in either direction.
    Video = 3,
    /// Gamepad connected to the phone, presented to the PC as a real gamepad.
    Gamepad = 4,
    /// The phone's orientation and motion, phone → PC, only while the PC window shows it
    /// (`Hello.minor` ≥ [`crate::version::POSE_MIN_MINOR`] on both sides). Lowest priority: under
    /// congestion it is the first thing shed.
    Pose = 5,
}

/// How a module is transported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Reliable and ordered (QUIC streams): state, settings.
    Reliable,
    /// No retransmissions (QUIC datagrams): anything that arrives late is useless.
    RealTime,
}

impl ModuleId {
    pub const ALL: [ModuleId; 6] = [
        ModuleId::Control,
        ModuleId::Mic,
        ModuleId::Speaker,
        ModuleId::Video,
        ModuleId::Gamepad,
        ModuleId::Pose,
    ];

    pub fn from_wire(b: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|m| *m as u8 == b)
    }

    pub fn delivery(self) -> Delivery {
        match self {
            ModuleId::Control => Delivery::Reliable,
            _ => Delivery::RealTime,
        }
    }

    /// Send priority when the network is saturated (lower = sooner).
    /// The gamepad goes first: few bytes and every millisecond counts.
    pub fn priority(self) -> u8 {
        match self {
            ModuleId::Gamepad => 0,
            ModuleId::Control => 1,
            ModuleId::Mic => 2,
            ModuleId::Speaker => 3,
            ModuleId::Video => 4,
            ModuleId::Pose => 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_over_the_wire() {
        for m in ModuleId::ALL {
            assert_eq!(ModuleId::from_wire(m as u8), Some(m));
        }
        assert_eq!(ModuleId::from_wire(200), None);
    }

    #[test]
    fn priorities_are_unique() {
        let mut p: Vec<_> = ModuleId::ALL.iter().map(|m| m.priority()).collect();
        p.sort_unstable();
        p.dedup();
        assert_eq!(p.len(), ModuleId::ALL.len());
    }

    #[test]
    fn pose_module_value_is_5() {
        assert_eq!(ModuleId::Pose as u8, 5);
        assert_eq!(ModuleId::from_wire(5), Some(ModuleId::Pose));
        assert_eq!(ModuleId::Pose.delivery(), Delivery::RealTime);
        let last = ModuleId::ALL.iter().max_by_key(|m| m.priority());
        assert_eq!(last, Some(&ModuleId::Pose));
    }
}
