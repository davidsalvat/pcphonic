//! UDP socket wrapper used by both ends of the phase-1 link.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::TransportError;

/// DSCP 46 (expedited forwarding) shifted into the IP TOS byte.
const TOS_EXPEDITED_FORWARDING: u32 = 0xB8;

/// A bound UDP socket. Cloning with [`UdpLink::try_clone`] shares the same socket, so one thread
/// can receive while another sends.
#[derive(Debug)]
pub struct UdpLink {
    socket: UdpSocket,
}

impl UdpLink {
    /// Binds to `0.0.0.0:port` (port 0 picks an ephemeral port) with broadcast enabled and, on a
    /// best-effort basis, DSCP 46 so routers that honour it prioritise voice.
    pub fn bind(port: u16) -> Result<Self, TransportError> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_broadcast(true)?;
        // Not every OS or network stack supports TOS; the link works without it.
        let _ = socket.set_tos_v4(TOS_EXPEDITED_FORWARDING);
        let any: SocketAddr = ([0, 0, 0, 0], port).into();
        socket.bind(&SockAddr::from(any))?;
        Ok(Self {
            socket: socket.into(),
        })
    }

    /// Local port this link is bound to.
    pub fn local_port(&self) -> Result<u16, TransportError> {
        Ok(self.socket.local_addr()?.port())
    }

    /// Sends one datagram.
    pub fn send_to(&self, buf: &[u8], to: SocketAddr) -> Result<(), TransportError> {
        self.socket.send_to(buf, to)?;
        Ok(())
    }

    /// Waits up to `timeout` for a datagram. Returns `Ok(None)` when none arrived.
    ///
    /// On Windows a UDP socket reports `WSAECONNRESET` (10054) after an ICMP port-unreachable
    /// answer to an earlier send; that is not a real failure, so it is skipped and the wait
    /// continues until the deadline.
    pub fn recv(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> Result<Option<(usize, SocketAddr)>, TransportError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            // A zero read timeout is an error for std sockets; poll for at least 1 ms.
            self.socket
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            match self.socket.recv_from(buf) {
                Ok((n, from)) => return Ok(Some((n, from))),
                Err(e) => match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut => return Ok(None),
                    ErrorKind::ConnectionReset => {
                        if Instant::now() >= deadline {
                            return Ok(None);
                        }
                    }
                    ErrorKind::Interrupted => {}
                    _ => return Err(e.into()),
                },
            }
        }
    }

    /// A second handle to the same socket.
    pub fn try_clone(&self) -> Result<Self, TransportError> {
        Ok(Self {
            socket: self.socket.try_clone()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loopback(link: &UdpLink) -> SocketAddr {
        ([127, 0, 0, 1], link.local_port().unwrap()).into()
    }

    #[test]
    fn send_and_receive_on_loopback() {
        let a = UdpLink::bind(0).unwrap();
        let b = UdpLink::bind(0).unwrap();
        a.send_to(b"hello", loopback(&b)).unwrap();
        let mut buf = [0u8; 64];
        let (n, from) = b.recv(&mut buf, Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(&buf[..n], b"hello");
        assert_eq!(from.port(), a.local_port().unwrap());
    }

    #[test]
    fn recv_times_out_with_none() {
        let a = UdpLink::bind(0).unwrap();
        let mut buf = [0u8; 64];
        let start = Instant::now();
        assert!(
            a.recv(&mut buf, Duration::from_millis(50))
                .unwrap()
                .is_none()
        );
        assert!(start.elapsed() >= Duration::from_millis(40));
    }

    #[test]
    fn recv_with_zero_timeout_does_not_error() {
        let a = UdpLink::bind(0).unwrap();
        let mut buf = [0u8; 64];
        assert!(a.recv(&mut buf, Duration::ZERO).unwrap().is_none());
    }

    #[test]
    fn clone_shares_the_socket() {
        let a = UdpLink::bind(0).unwrap();
        let a2 = a.try_clone().unwrap();
        let b = UdpLink::bind(0).unwrap();
        b.send_to(b"x", loopback(&a)).unwrap();
        let mut buf = [0u8; 8];
        assert!(a2.recv(&mut buf, Duration::from_secs(2)).unwrap().is_some());
        assert_eq!(a.local_port().unwrap(), a2.local_port().unwrap());
    }

    /// On Windows, sending to a closed port makes the next `recv_from` fail with 10054; on other
    /// systems nothing happens. Either way `recv` must report "no datagram", not an error.
    #[test]
    fn icmp_port_unreachable_is_not_an_error() {
        let closed = UdpLink::bind(0).unwrap();
        let dead = loopback(&closed);
        drop(closed);
        let a = UdpLink::bind(0).unwrap();
        a.send_to(b"ping", dead).unwrap();
        let mut buf = [0u8; 64];
        assert!(
            a.recv(&mut buf, Duration::from_millis(200))
                .unwrap()
                .is_none()
        );
        // The link still works afterwards.
        let b = UdpLink::bind(0).unwrap();
        b.send_to(b"ok", loopback(&a)).unwrap();
        assert!(a.recv(&mut buf, Duration::from_secs(2)).unwrap().is_some());
    }
}
