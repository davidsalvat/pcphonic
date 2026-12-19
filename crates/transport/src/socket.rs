//! The UDP socket under a QUIC endpoint (spec §4.1).
//!
//! Created with `socket2` so it can be dual-stack and carry DSCP 46 (expedited forwarding, as
//! phase 1), then handed to quinn, which owns it from then on.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use quinn::{Endpoint, EndpointConfig, ServerConfig};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

/// DSCP 46 (EF) in the upper six bits of the IPv4 TOS / IPv6 traffic class byte.
const DSCP_EF: u32 = 46 << 2;

/// The receive buffer each socket asks for: one 150 ms wifi clump of video at the highest pace
/// (`scheduler::video_floor` of the 60 Mbit/s clamp, ~1.4 MB) arrives at once, and must not overflow
/// the kernel's queue before quinn reads it. Best effort: Linux and Android cap it at `rmem_max`.
pub const UDP_RECV_BUFFER: usize = 2 * 1024 * 1024;

/// Binds a UDP socket on `port` (0 = any free port) on every local address: dual-stack `[::]`
/// when the system allows it, else `0.0.0.0`. DSCP 46 is requested best-effort; failures are
/// ignored (Windows applies it only under a QoS policy; quinn may also rewrite the byte when
/// it sets ECN per packet). A receive buffer of [`UDP_RECV_BUFFER`] is requested the same way.
pub fn bind_udp(port: u16) -> io::Result<UdpSocket> {
    let socket = match bind_v6_dual(port) {
        Ok(s) => s,
        // A taken port is reported, not dodged: a v4-only socket could share the port with
        // another program's v6 socket on some systems and split the traffic.
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => bind_v4(port)?,
    };
    let _ = socket.set_recv_buffer_size(UDP_RECV_BUFFER);
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

fn bind_v6_dual(port: u16) -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(false)?;
    let _ = socket.set_tos_v4(DSCP_EF);
    set_tclass(&socket);
    let addr = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    socket.bind(&SockAddr::from(addr))?;
    Ok(socket)
}

fn bind_v4(port: u16) -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = socket.set_tos_v4(DSCP_EF);
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    socket.bind(&SockAddr::from(addr))?;
    Ok(socket)
}

/// IPv6 traffic class; socket2 offers it only on Unix-like systems (the phone).
#[cfg(any(target_os = "android", target_os = "linux", target_os = "macos"))]
fn set_tclass(socket: &Socket) {
    let _ = socket.set_tclass_v6(DSCP_EF);
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos")))]
fn set_tclass(_socket: &Socket) {}

/// A quinn endpoint on `socket`, serving `server` when given (the PC) or client-only (the
/// phone). Must be called inside a tokio runtime.
pub fn make_endpoint(socket: UdpSocket, server: Option<ServerConfig>) -> io::Result<Endpoint> {
    let runtime =
        quinn::default_runtime().ok_or_else(|| io::Error::other("no async runtime is running"))?;
    Endpoint::new(EndpointConfig::default(), server, socket, runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_an_ephemeral_dual_stack_or_v4_port() {
        let s = bind_udp(0).unwrap();
        let addr = s.local_addr().unwrap();
        assert_ne!(addr.port(), 0);
        assert!(addr.ip().is_unspecified());
    }

    #[test]
    fn a_taken_port_is_an_error() {
        let a = bind_udp(0).unwrap();
        let port = a.local_addr().unwrap().port();
        assert!(bind_udp(port).is_err());
    }

    #[test]
    fn dual_stack_socket_receives_ipv4() {
        let s = bind_udp(0).unwrap();
        s.set_nonblocking(false).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let port = s.local_addr().unwrap().port();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.send_to(b"ping", ("127.0.0.1", port)).unwrap();
        let mut buf = [0u8; 8];
        let (n, _) = s.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"ping");
    }

    #[test]
    fn asks_for_a_receive_buffer_that_holds_a_video_clump() {
        let s = bind_udp(0).unwrap();
        let got = socket2::SockRef::from(&s).recv_buffer_size().unwrap();
        // Windows grants what is asked; Linux and Android cap it at `rmem_max` (and double it),
        // so there it must at least not be below a default socket's.
        if cfg!(windows) {
            assert!(got >= UDP_RECV_BUFFER, "{got}");
        } else {
            let plain = UdpSocket::bind("127.0.0.1:0").unwrap();
            let default = socket2::SockRef::from(&plain).recv_buffer_size().unwrap();
            assert!(got >= default, "{got} < {default}");
        }
    }

    #[test]
    fn endpoint_needs_a_runtime() {
        let err = make_endpoint(bind_udp(0).unwrap(), None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
    }

    #[tokio::test]
    async fn endpoint_on_a_bound_socket() {
        let s = bind_udp(0).unwrap();
        let port = s.local_addr().unwrap().port();
        let ep = make_endpoint(s, None).unwrap();
        assert_eq!(ep.local_addr().unwrap().port(), port);
    }
}
