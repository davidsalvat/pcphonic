//! LAN discovery: the phone broadcasts a hello, the PC answers with a reply.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use pcphonic_proto::Packet;
use pcphonic_proto::wire::{MAX_DATAGRAM, decode, encode};

use super::UdpLink;
use crate::TransportError;

/// Broadcasts hellos on the local network every `every` until a PC answers with a reply for
/// `session_id` or `give_up` elapses. Returns the address the reply came from.
pub fn find_pc(
    link: &UdpLink,
    session_id: u64,
    device_name: &str,
    port: u16,
    every: Duration,
    give_up: Duration,
) -> Result<Option<SocketAddr>, TransportError> {
    let target = SocketAddr::from((Ipv4Addr::BROADCAST, port));
    find_pc_at(link, target, session_id, device_name, every, give_up)
}

/// Like [`find_pc`] but sends hellos to an explicit `target` instead of the broadcast address.
///
/// Public for tests and diagnostics only (broadcast is not testable portably on loopback).
#[doc(hidden)]
pub fn find_pc_at(
    link: &UdpLink,
    target: SocketAddr,
    session_id: u64,
    device_name: &str,
    every: Duration,
    give_up: Duration,
) -> Result<Option<SocketAddr>, TransportError> {
    let mut out = [0u8; MAX_DATAGRAM];
    let hello = Packet::Hello {
        session_id,
        device_name,
    };
    let len = encode(&hello, &mut out)?;
    let mut buf = [0u8; MAX_DATAGRAM];
    let deadline = Instant::now() + give_up;
    loop {
        link.send_to(&out[..len], target)?;
        let round_end = (Instant::now() + every).min(deadline);
        loop {
            let left = round_end.saturating_duration_since(Instant::now());
            match link.recv(&mut buf, left)? {
                Some((n, from)) => {
                    // Anything that is not a reply to this session is ignored.
                    if let Ok(Packet::Reply { session_id: id }) = decode(&buf[..n])
                        && id == session_id
                    {
                        return Ok(Some(from));
                    }
                }
                None => break,
            }
            if Instant::now() >= round_end {
                break;
            }
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
    }
}

/// Answers a hello received from `from` so the sender learns this PC's address.
pub fn reply_to_hello(
    link: &UdpLink,
    from: SocketAddr,
    session_id: u64,
) -> Result<(), TransportError> {
    let mut out = [0u8; MAX_DATAGRAM];
    let len = encode(&Packet::Reply { session_id }, &mut out)?;
    link.send_to(&out[..len], from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::wire::DEFAULT_PORT;
    use std::thread;

    /// Spawns a responder answering hellos with `reply_id` (or the hello's own id when `None`).
    fn responder(reply_id: Option<u64>) -> (SocketAddr, thread::JoinHandle<()>) {
        let link = UdpLink::bind(0).unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], link.local_port().unwrap()).into();
        let handle = thread::spawn(move || {
            let mut buf = [0u8; MAX_DATAGRAM];
            // Serve for a bounded time so a failing test cannot hang.
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                if let Some((n, from)) = link.recv(&mut buf, Duration::from_millis(50)).unwrap() {
                    // Garbage first: discovery must tolerate it.
                    link.send_to(b"junk", from).unwrap();
                    if let Ok(Packet::Hello { session_id, .. }) = decode(&buf[..n]) {
                        reply_to_hello(&link, from, reply_id.unwrap_or(session_id)).unwrap();
                    }
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn find_pc_gets_reply() {
        let (addr, h) = responder(None);
        let phone = UdpLink::bind(0).unwrap();
        let found = find_pc_at(
            &phone,
            addr,
            7,
            "Test phone",
            Duration::from_millis(100),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(found.map(|a| a.port()), Some(addr.port()));
        drop(h);
    }

    #[test]
    fn ignores_reply_with_other_session() {
        let (addr, h) = responder(Some(999));
        let phone = UdpLink::bind(0).unwrap();
        let found = find_pc_at(
            &phone,
            addr,
            7,
            "Test phone",
            Duration::from_millis(50),
            Duration::from_millis(400),
        )
        .unwrap();
        assert_eq!(found, None);
        drop(h);
    }

    #[test]
    fn gives_up_when_nobody_answers() {
        let dead = UdpLink::bind(0).unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], dead.local_port().unwrap()).into();
        let phone = UdpLink::bind(0).unwrap();
        let start = Instant::now();
        let found = find_pc_at(
            &phone,
            addr,
            1,
            "x",
            Duration::from_millis(50),
            Duration::from_millis(200),
        )
        .unwrap();
        assert_eq!(found, None);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn overlong_name_is_a_wire_error() {
        let phone = UdpLink::bind(0).unwrap();
        let name = "x".repeat(100);
        let r = find_pc(
            &phone,
            1,
            &name,
            DEFAULT_PORT,
            Duration::from_millis(10),
            Duration::from_millis(20),
        );
        assert!(matches!(r, Err(TransportError::Wire(_))));
    }
}
