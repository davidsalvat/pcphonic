//! Netsim-lite (spec §10.3): a UDP relay between a phone endpoint and the PC's server with
//! scripted, seeded impairments: loss, delay + jitter, clumps (hold everything, then release it
//! at once: the phase-1 wifi pattern), blackholes, and a change of the source port towards the
//! server (NAT rebinding, or the phone moving to another network).
//!
//! The phone sends to [`Relay::addr`]; the relay forwards to `upstream` from its own socket and
//! sends the answers back to the last address the phone used. One event loop owns both sockets
//! and both delivery queues, so the order of release is deterministic for equal times.

#![allow(dead_code, clippy::unwrap_used)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Hold every packet for `hold` at the start of each `every` period, then release them together.
#[derive(Clone, Copy, Debug)]
pub struct Clumps {
    pub every: Duration,
    pub hold: Duration,
}

/// What the relay does to packets, in both directions. Times are from [`Relay::start`].
#[derive(Clone, Debug, Default)]
pub struct Script {
    /// Probability of dropping each packet.
    pub loss: f64,
    pub delay: Duration,
    /// Uniform extra delay in [-jitter, +jitter] (never before arrival).
    pub jitter: Duration,
    pub clumps: Option<Clumps>,
    /// `(start, length)`: drop everything in these intervals.
    pub blackholes: Vec<(Duration, Duration)>,
    /// From this time on, forward to the server from a fresh socket (a new source port).
    pub rebind_source_at: Option<Duration>,
    /// A deterministic loss pattern on top of `loss`: drops these phone → server packets.
    pub drop_sized: Option<DropSized>,
}

/// Drops the phone → server packets whose length is within `len` (inclusive) and whose index
/// among such packets (0-based) is in `indices`. With `len` set to the size of one Mic frame
/// datagram, index `n` is frame `n` on loopback (no reordering, one frame per packet), so the
/// same frames are lost in every run whatever else is on the wire.
#[derive(Clone, Debug, Default)]
pub struct DropSized {
    pub len: (usize, usize),
    pub indices: std::collections::BTreeSet<u64>,
}

/// Per-direction counters.
#[derive(Default, Debug)]
pub struct Counters {
    pub delivered: AtomicU64,
    pub dropped_by_script: AtomicU64,
}

impl Counters {
    pub fn delivered(&self) -> u64 {
        self.delivered.load(Ordering::Relaxed)
    }

    pub fn dropped_by_script(&self) -> u64 {
        self.dropped_by_script.load(Ordering::Relaxed)
    }
}

/// What happened to one phone → server packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Dropped by the script (loss or blackhole).
    Dropped,
    /// Sent on to the server `scripted` after it reached the relay (the script's delay, jitter
    /// or clump hold), and `late` after its scheduled release when the relay started sending it
    /// (the relay's own timer error: tokio's timer is coarse on Windows).
    Delivered { scripted: Duration, late: Duration },
}

/// One phone → server packet. Drops are logged when they happen and deliveries in release
/// order, which is the order the server reads them on loopback.
#[derive(Clone, Copy, Debug)]
pub struct Logged {
    pub len: usize,
    pub fate: Fate,
}

pub struct Relay {
    addr: SocketAddr,
    /// Every phone → server packet (spec §10.5: the scripted delay of each frame).
    pub log: Arc<Mutex<Vec<Logged>>>,
    /// Phone → server.
    pub to_server: Arc<Counters>,
    /// Server → phone.
    pub to_phone: Arc<Counters>,
    rebinds: Arc<AtomicU64>,
    started: Instant,
    task: JoinHandle<()>,
}

impl Relay {
    /// Starts relaying to `upstream` (inside a tokio runtime).
    pub fn start(upstream: SocketAddr, script: Script, seed: u64) -> Relay {
        let listen = udp();
        let addr = listen.local_addr().unwrap();
        let to_server = Arc::new(Counters::default());
        let to_phone = Arc::new(Counters::default());
        let rebinds = Arc::new(AtomicU64::new(0));
        let log = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let core = Core {
            script,
            rng: seed,
            started,
            upstream,
            listen,
            up: udp(),
            phone: None,
            queue: BinaryHeap::new(),
            seq: 0,
            sized_seen: 0,
            to_server: Arc::clone(&to_server),
            to_phone: Arc::clone(&to_phone),
            rebinds: Arc::clone(&rebinds),
            log: Arc::clone(&log),
        };
        Relay {
            addr,
            log,
            to_server,
            to_phone,
            rebinds,
            started,
            task: tokio::spawn(core.run()),
        }
    }

    /// Where the phone should send.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// How many times the source port towards the server changed.
    pub fn rebinds(&self) -> u64 {
        self.rebinds.load(Ordering::Relaxed)
    }

    /// When the relay started: time zero of the script.
    pub fn started(&self) -> std::time::Instant {
        self.started.into_std()
    }

    /// Time since the relay started (the script's clock).
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn udp() -> UdpSocket {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_nonblocking(true).unwrap();
    UdpSocket::from_std(s).unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dir {
    ToServer,
    ToPhone,
}

/// A packet waiting for release: `(release, seq, direction, bytes, arrival)`.
type Queued = (Instant, u64, Dir, Vec<u8>, Instant);

struct Core {
    script: Script,
    rng: u64,
    started: Instant,
    upstream: SocketAddr,
    listen: UdpSocket,
    up: UdpSocket,
    /// The phone's address, from its latest packet.
    phone: Option<SocketAddr>,
    /// `(release, seq, direction, bytes, arrival)`, earliest first.
    queue: BinaryHeap<Reverse<Queued>>,
    seq: u64,
    /// Phone → server packets seen within `drop_sized.len`.
    sized_seen: u64,
    to_server: Arc<Counters>,
    to_phone: Arc<Counters>,
    rebinds: Arc<AtomicU64>,
    log: Arc<Mutex<Vec<Logged>>>,
}

impl Core {
    async fn run(mut self) {
        let mut a = vec![0u8; 65_536];
        let mut b = vec![0u8; 65_536];
        let far = self.started + Duration::from_secs(86_400);
        loop {
            let next_release = self.queue.peek().map_or(far, |Reverse(e)| e.0);
            let rebind_at = self
                .script
                .rebind_source_at
                .map_or(far, |t| self.started + t);
            tokio::select! {
                r = self.listen.recv_from(&mut a) => {
                    let Ok((n, from)) = r else { continue };
                    self.phone = Some(from);
                    self.admit(Dir::ToServer, &a[..n]);
                    // A packet with no scripted delay leaves now, not at the next timer tick
                    // (the timer is coarse on Windows).
                    self.release().await;
                }
                r = self.up.recv_from(&mut b) => {
                    let Ok((n, _)) = r else { continue };
                    self.admit(Dir::ToPhone, &b[..n]);
                    self.release().await;
                }
                () = tokio::time::sleep_until(next_release) => self.release().await,
                () = tokio::time::sleep_until(rebind_at) => {
                    // Packets the server sends to the old port are lost, as behind a real NAT.
                    self.up = udp();
                    self.script.rebind_source_at = None;
                    self.rebinds.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    fn counters(&self, dir: Dir) -> &Counters {
        match dir {
            Dir::ToServer => &self.to_server,
            Dir::ToPhone => &self.to_phone,
        }
    }

    /// Applies the script to one packet: drops it or queues it for its release time.
    fn admit(&mut self, dir: Dir, bytes: &[u8]) {
        let now = Instant::now();
        let t = now - self.started;
        let blackholed = self
            .script
            .blackholes
            .iter()
            .any(|&(start, len)| t >= start && t < start + len);
        // Always draw, so the loss pattern depends only on the seed and the packet count.
        let lost = self.uniform() < self.script.loss;
        let jitter_draw = self.uniform();
        let scheduled = dir == Dir::ToServer && self.drop_scheduled(bytes.len());
        if blackholed || lost || scheduled {
            if dir == Dir::ToServer {
                self.log.lock().unwrap().push(Logged {
                    len: bytes.len(),
                    fate: Fate::Dropped,
                });
            }
            self.counters(dir)
                .dropped_by_script
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        let jitter = self.script.jitter.mul_f64(2.0 * jitter_draw);
        let mut release = (now + self.script.delay + jitter)
            .checked_sub(self.script.jitter)
            .unwrap_or(now)
            .max(now);
        if let Some(c) = self.script.clumps {
            let phase = Duration::from_nanos((t.as_nanos() % c.every.as_nanos()) as u64);
            if phase < c.hold {
                release = release.max(now - phase + c.hold);
            }
        }
        self.seq += 1;
        self.queue
            .push(Reverse((release, self.seq, dir, bytes.to_vec(), now)));
    }

    /// Whether this phone → server packet of `len` bytes is one `drop_sized` drops.
    fn drop_scheduled(&mut self, len: usize) -> bool {
        let Some(d) = &self.script.drop_sized else {
            return false;
        };
        if len < d.len.0 || len > d.len.1 {
            return false;
        }
        let n = self.sized_seen;
        self.sized_seen += 1;
        d.indices.contains(&n)
    }

    /// Sends every packet whose time has come.
    async fn release(&mut self) {
        let now = Instant::now();
        while self.queue.peek().is_some_and(|Reverse(e)| e.0 <= now) {
            let Some(Reverse((release, _, dir, bytes, arrival))) = self.queue.pop() else {
                break;
            };
            let late = Instant::now().saturating_duration_since(release);
            let sent = match dir {
                Dir::ToServer => self.up.send_to(&bytes, self.upstream).await.is_ok(),
                Dir::ToPhone => match self.phone {
                    Some(p) => self.listen.send_to(&bytes, p).await.is_ok(),
                    None => false,
                },
            };
            if sent {
                self.counters(dir).delivered.fetch_add(1, Ordering::Relaxed);
                if dir == Dir::ToServer {
                    self.log.lock().unwrap().push(Logged {
                        len: bytes.len(),
                        fate: Fate::Delivered {
                            scripted: release - arrival,
                            late,
                        },
                    });
                }
            }
        }
    }

    /// Uniform in [0, 1) from a seeded 64-bit LCG.
    fn uniform(&mut self) -> f64 {
        self.rng = self
            .rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }
}
