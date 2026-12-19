//! Connection versioning (§4.5) and the phase-2 ports.
//!
//! The connection **major** is the QUIC ALPN (`pcphonic/<major>`): each side offers every major it
//! supports and a mismatch fails the handshake. The **minor** travels in `Hello` and only ever
//! adds ignorable things (message types, tags, modules, datagram kinds).

use crate::wire;

/// Connection majors this build speaks, in order of preference.
pub const SUPPORTED_MAJORS: &[u8] = &[2];
/// Minor version of the connection protocol (`Hello` tag 1).
///
/// - 0: phase 2.
/// - 1: Mic datagram kind 1, [`crate::datagram::MicEvent`] (phone → PC).
/// - 2: the Pose module ([`crate::ModuleId::Pose`], `Hello.modules` bit 5): datagram module 5 kind 0
///   [`crate::datagram::PoseSample`] (phone → PC), and the control messages `PoseWanted`
///   (PC → phone) and `PhoneShape` (phone → PC).
pub const PROTO_MINOR: u8 = 2;
/// The phone sends [`crate::datagram::MicEvent`]s only to a PC whose `Hello.minor` is at least
/// this: an older PC would count them as unknown datagrams.
pub const MIC_EVENT_MIN_MINOR: u8 = 1;

/// Whether a PC that said `Hello { minor: pc_minor }` decodes [`crate::datagram::MicEvent`]s.
pub const fn pc_takes_mic_events(pc_minor: u8) -> bool {
    pc_minor >= MIC_EVENT_MIN_MINOR
}

/// Pose ([`crate::ModuleId::Pose`], `PoseWanted`, `PhoneShape`) is used only when both sides said
/// at least this `Hello.minor`: an older peer never sees any of it.
pub const POSE_MIN_MINOR: u8 = 2;

/// Whether a PC and a phone that said these `Hello.minor`s may use Pose (each side also needs
/// the other's `Hello.modules` bit 5).
pub const fn pose_allowed(pc_minor: u8, phone_minor: u8) -> bool {
    pc_minor >= POSE_MIN_MINOR && phone_minor >= POSE_MIN_MINOR
}

/// Preferred QUIC port on the PC. If it is taken the PC binds any port and advertises the real one.
pub const QUIC_PORT: u16 = 47801;
/// UDP port of the PC's discovery responder (same as phase 1).
pub const DISCOVERY_PORT: u16 = wire::DEFAULT_PORT;

/// ALPN protocol id for a connection major: `pcphonic/<major>`.
pub fn alpn(major: u8) -> Vec<u8> {
    format!("pcphonic/{major}").into_bytes()
}

/// A list of 1 to 4 connection majors, as carried by the QR (TLV type 1) and the probe reply.
/// Fixed capacity, so it never allocates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Majors {
    buf: [u8; 4],
    len: u8,
}

impl Majors {
    /// Largest number of majors a list can carry.
    pub const MAX: usize = 4;

    /// `None` if `majors` is empty or longer than [`Majors::MAX`].
    pub fn new(majors: &[u8]) -> Option<Self> {
        if majors.is_empty() || majors.len() > Self::MAX {
            return None;
        }
        let mut buf = [0u8; 4];
        buf[..majors.len()].copy_from_slice(majors);
        Some(Self {
            buf,
            // At most 4, fits in a byte.
            len: majors.len() as u8,
        })
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }

    /// Lowest major in the list.
    pub fn min(&self) -> u8 {
        self.as_slice().iter().copied().min().unwrap_or(0)
    }

    /// Highest major in the list.
    pub fn max(&self) -> u8 {
        self.as_slice().iter().copied().max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn majors_accepts_one_to_four() {
        assert_eq!(Majors::new(&[]), None);
        assert_eq!(Majors::new(&[1, 2, 3, 4, 5]), None);
        let m = Majors::new(&[3, 2, 5]).unwrap();
        assert_eq!(m.as_slice(), &[3, 2, 5]);
        assert_eq!(m.min(), 2);
        assert_eq!(m.max(), 5);
    }

    #[test]
    fn alpn_is_pcphonic_slash_major() {
        assert_eq!(alpn(2), b"pcphonic/2".to_vec());
        assert_eq!(alpn(SUPPORTED_MAJORS[0]), b"pcphonic/2".to_vec());
    }

    #[test]
    fn minor_is_2() {
        assert_eq!(PROTO_MINOR, 2);
        assert_eq!(POSE_MIN_MINOR, 2);
    }

    #[test]
    fn pose_allowed_needs_both_minor_2() {
        assert!(!pose_allowed(1, 2));
        assert!(!pose_allowed(2, 1));
        assert!(!pose_allowed(0, 0));
        assert!(pose_allowed(2, 2));
        assert!(pose_allowed(3, 2));
        assert!(pose_allowed(PROTO_MINOR, PROTO_MINOR));
    }

    #[test]
    fn mic_events_go_only_to_minor_1_and_later() {
        assert!(!pc_takes_mic_events(0));
        assert!(pc_takes_mic_events(1));
        assert!(pc_takes_mic_events(7));
        assert!(pc_takes_mic_events(PROTO_MINOR));
    }

    #[test]
    fn ports_are_distinct() {
        assert_eq!(DISCOVERY_PORT, 47800);
        assert_eq!(QUIC_PORT, 47801);
    }
}
