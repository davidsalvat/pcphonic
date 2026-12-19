//! The broadcast probe (spec §5.2): the phone asks "is the PC with this id here?" on every
//! IPv4 interface's directed broadcast address, UDP port 47800; only that PC answers, by
//! unicast, with its QUIC port and connection majors.
//!
//! A reply authenticates nothing (the pinned QUIC handshake does): it only adds a candidate
//! address. Replies are never larger than probes (no amplification), and both sides ignore
//! sources outside home networks. Nothing here logs addresses or ids.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use pcphonic_proto::{Discovery, Majors, PcId, decode_discovery, encode_discovery};
use tokio::net::UdpSocket;

use crate::addr::is_private_source;

/// Probe period while the search is young.
const FAST: Duration = Duration::from_secs(1);
/// Probe period after [`SLOW_AFTER`] of searching.
const SLOW: Duration = Duration::from_secs(10);
const SLOW_AFTER: Duration = Duration::from_secs(60);
/// Larger than any discovery datagram (a probe is 20 bytes).
const BUF: usize = 64;
/// Receive buffer: the largest UDP payload.
const RECV_BUF: usize = 65_536;
/// Pause after an unexpected socket error, so a broken socket cannot spin a core.
const ERROR_PAUSE: Duration = Duration::from_millis(100);
/// Cap on sending one probe.
const SEND_TIMEOUT: Duration = Duration::from_millis(100);

/// How long to wait between probes, `searching_for` into the search: 1 s, then 10 s after a
/// minute.
pub fn probe_interval(searching_for: Duration) -> Duration {
    if searching_for < SLOW_AFTER {
        FAST
    } else {
        SLOW
    }
}

/// The directed broadcast address of `ip`'s `/prefix_len` subnet; `None` for /31 and /32
/// (point-to-point and host routes have no broadcast address) and for prefixes over 32.
pub fn directed_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Option<Ipv4Addr> {
    if prefix_len >= 31 {
        return None;
    }
    let host_bits = u32::MAX.checked_shr(u32::from(prefix_len)).unwrap_or(0);
    Some(Ipv4Addr::from(u32::from(ip) | host_bits))
}

/// Errors a UDP socket reports for an earlier datagram (Windows turns an ICMP "port
/// unreachable" into `ConnectionReset` on the next receive): not fatal.
fn transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::Interrupted
    )
}

/// The PC's side: answers every `Probe` carrying our `pc_id`, by unicast to its source, with the
/// current QUIC port (read on each reply, so a port change needs no restart) and our majors.
/// Everything else (other ids, replies, malformed datagrams, sources outside home networks) is
/// ignored without a word. Runs until the task is dropped.
pub async fn run_responder(
    socket: UdpSocket,
    pc_id: PcId,
    quic_port: Arc<AtomicU16>,
    majors: Majors,
) {
    run_responder_noting(
        socket,
        pc_id,
        quic_port,
        majors,
        Arc::new(AtomicBool::new(false)),
    )
    .await;
}

/// [`run_responder`], and sets `probed` on every `Probe` it answers: a phone reached this PC
/// (the PC's hints need to know; nothing about the phone is kept).
pub async fn run_responder_noting(
    socket: UdpSocket,
    pc_id: PcId,
    quic_port: Arc<AtomicU16>,
    majors: Majors,
    probed: Arc<AtomicBool>,
) {
    // Large enough for any UDP datagram: an oversized one must be a decode failure, not a
    // receive error (Windows reports a truncated datagram as an error).
    let mut buf = vec![0u8; RECV_BUF];
    let mut out = [0u8; BUF];
    loop {
        let (n, src) = match socket.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) if transient(&e) => continue,
            Err(_) => {
                tracing::debug!("discovery responder: receive error");
                tokio::time::sleep(ERROR_PAUSE).await;
                continue;
            }
        };
        if !is_private_source(src.ip()) {
            continue;
        }
        let Ok(Discovery::Probe { pc_id: id, nonce }) = decode_discovery(&buf[..n]) else {
            continue;
        };
        if id != pc_id {
            continue;
        }
        probed.store(true, Ordering::Relaxed);
        let reply = Discovery::ProbeReply {
            nonce,
            quic_port: quic_port.load(Ordering::Relaxed),
            majors,
        };
        if let Ok(len) = encode_discovery(&reply, &mut out) {
            let _ = socket.send_to(&out[..len], src).await;
        }
    }
}

/// The phone's side: one IPv4 UDP socket with broadcast enabled, for one search.
pub struct Prober {
    socket: UdpSocket,
}

impl Prober {
    /// Binds any local IPv4 port with broadcast on. Must be called inside a tokio runtime.
    pub fn bind() -> io::Result<Self> {
        let socket = std::net::UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))?;
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket: UdpSocket::from_std(socket)?,
        })
    }

    /// Sends one `Probe{pc_id, nonce}` to each target (directed broadcast addresses, port
    /// 47800). Returns how many went out; a failing target does not stop the others. Use a
    /// fresh random `nonce` per probe round, so a host that cannot see the probe cannot forge
    /// a reply (one that can still only add a candidate: the pinned handshake decides).
    pub async fn send(&self, targets: &[SocketAddr], pc_id: PcId, nonce: u64) -> usize {
        let mut buf = [0u8; BUF];
        let Ok(n) = encode_discovery(&Discovery::Probe { pc_id, nonce }, &mut buf) else {
            return 0;
        };
        let mut sent = 0;
        for t in targets {
            // A UDP send only waits for socket buffer space; bound it anyway.
            let send = self.socket.send_to(&buf[..n], *t);
            if let Ok(Ok(_)) = tokio::time::timeout(SEND_TIMEOUT, send).await {
                sent += 1;
            }
        }
        sent
    }

    /// Waits up to `until` for a `ProbeReply` echoing `nonce` from a home-network address, and
    /// returns where to reach the PC's QUIC server (the reply's source IP with the port it
    /// announced) and the PC's majors. Other datagrams are skipped.
    pub async fn recv_reply(&self, nonce: u64, until: Duration) -> Option<(SocketAddr, Majors)> {
        tokio::time::timeout(until, self.wait_reply(nonce))
            .await
            .ok()
    }

    async fn wait_reply(&self, nonce: u64) -> (SocketAddr, Majors) {
        let mut buf = vec![0u8; RECV_BUF];
        loop {
            let (n, src) = match self.socket.recv_from(&mut buf).await {
                Ok(r) => r,
                Err(e) if transient(&e) => continue,
                Err(_) => {
                    tokio::time::sleep(ERROR_PAUSE).await;
                    continue;
                }
            };
            if !is_private_source(src.ip()) {
                continue;
            }
            if let Ok(Discovery::ProbeReply {
                nonce: got,
                quic_port,
                majors,
            }) = decode_discovery(&buf[..n])
                && got == nonce
                && quic_port != 0
            {
                return (SocketAddr::new(unmap(src.ip()), quic_port), majors);
            }
        }
    }
}

/// An IPv4-mapped IPv6 address as plain IPv4.
fn unmap(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_interval_slows_after_a_minute() {
        assert_eq!(probe_interval(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(
            probe_interval(Duration::from_secs(59)),
            Duration::from_secs(1)
        );
        assert_eq!(
            probe_interval(Duration::from_secs(60)),
            Duration::from_secs(10)
        );
        assert_eq!(
            probe_interval(Duration::from_secs(3_600)),
            Duration::from_secs(10)
        );
    }

    #[test]
    fn directed_broadcast_of_24_and_31() {
        let ip = Ipv4Addr::new(192, 168, 1, 20);
        assert_eq!(
            directed_broadcast(ip, 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(directed_broadcast(ip, 31), None);
        assert_eq!(directed_broadcast(ip, 32), None);
        assert_eq!(directed_broadcast(ip, 40), None);
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(10, 1, 2, 3), 8),
            Some(Ipv4Addr::new(10, 255, 255, 255))
        );
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(172, 20, 5, 9), 20),
            Some(Ipv4Addr::new(172, 20, 15, 255))
        );
        assert_eq!(
            directed_broadcast(Ipv4Addr::new(10, 0, 0, 1), 30),
            Some(Ipv4Addr::new(10, 0, 0, 3))
        );
        assert_eq!(directed_broadcast(ip, 0), Some(Ipv4Addr::BROADCAST));
    }

    #[test]
    fn mapped_sources_are_unmapped() {
        let v6: IpAddr = "::ffff:192.168.1.2".parse().unwrap();
        assert_eq!(unmap(v6), "192.168.1.2".parse::<IpAddr>().unwrap());
        let ula: IpAddr = "fd00::1".parse().unwrap();
        assert_eq!(unmap(ula), ula);
    }
}
