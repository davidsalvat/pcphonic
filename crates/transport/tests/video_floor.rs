//! The video congestion floor through wifi-like clumps (transport video readiness design §2):
//! the Mic alone, and the Mic beside video at 10 Mbit/s (spec §5 start value) with the voice-only
//! floor (as before the video floor existed) and with the video floor, all through a relay that
//! holds every packet for 100 ms once a second (the D7 pattern).

// A test crate: its helpers (outside `#[test]` functions) may unwrap too.
#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::eventually;
use common::relay::{Clumps, Relay, Script};
use pcphonic_proto::ModuleId;
use pcphonic_proto::game_datagram::VIDEO_FRAGMENT_HEADER_LEN;
use pcphonic_transport::congestion::{FloorHandle, floor_handle};
use pcphonic_transport::{
    BASE_MAX_DATAGRAM, Congestion, Identity, SERVER_NAME, Scheduler, TrustList, TrustState,
    TrustedPhone, bind_udp, client_config, make_endpoint, monotonic_clock, server_config,
    video_floor,
};
use pcphonic_video::MAX_FRAGMENT_PAYLOAD;
use quinn::Connection;

const MIC_LEN: usize = 985;
const MIC_FRAMES: u32 = 600;
const VIDEO_RATE: u64 = 10_000_000;
/// The relay's clumps: everything held for 100 ms once a second (D7: ~100 ms service periods).
const CLUMPS: Clumps = Clumps {
    every: Duration::from_secs(1),
    hold: Duration::from_millis(100),
};

/// Every datagram received, with its arrival time on `monotonic_clock`.
type Log = Arc<Mutex<Vec<(Bytes, u64)>>>;

/// A phone → PC connection through a clumping relay, production settings.
struct Link {
    tx: Connection,
    log: Log,
    rx: Connection,
    _relay: Relay,
    _endpoints: (quinn::Endpoint, quinn::Endpoint),
}

async fn link(seed: u64, script: Script) -> Link {
    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let mut list = TrustList::default();
    list.add(TrustedPhone {
        fp: phone.fingerprint(),
        name: "phone".into(),
        paired_at: 1,
        last_seen: 1,
    });
    let sc = server_config(&pc, Arc::new(TrustState::new(list)), Congestion::Floor).unwrap();
    let server = make_endpoint(bind_udp(0).unwrap(), Some(sc)).unwrap();
    let port = server.local_addr().unwrap().port();
    let relay = Relay::start(SocketAddr::from(([127, 0, 0, 1], port)), script, seed);
    let client = make_endpoint(bind_udp(0).unwrap(), None).unwrap();
    let (cc, _) = client_config(&phone, pc.fingerprint(), Congestion::Floor).unwrap();
    let connecting = client.connect_with(cc, relay.addr(), SERVER_NAME).unwrap();
    let (tx, rx) = tokio::join!(connecting, async {
        server.accept().await.unwrap().await.unwrap()
    });
    let log = Log::default();
    let (l, r, clock) = (Arc::clone(&log), rx.clone(), monotonic_clock());
    tokio::spawn(async move {
        while let Ok(dg) = r.read_datagram().await {
            l.lock().unwrap().push((dg, clock()));
        }
    });
    Link {
        tx: tx.unwrap(),
        log,
        rx,
        _relay: relay,
        _endpoints: (server, client),
    }
}

fn mic(seq: u32, sent_us: u64) -> Bytes {
    let mut v = vec![0u8; MIC_LEN];
    v[0] = ModuleId::Mic as u8;
    v[1..5].copy_from_slice(&seq.to_le_bytes());
    v[5..13].copy_from_slice(&sent_us.to_le_bytes());
    Bytes::from(v)
}

fn frag(frame: u32, i: u16) -> Bytes {
    let mut v = vec![0u8; VIDEO_FRAGMENT_HEADER_LEN + MAX_FRAGMENT_PAYLOAD];
    v[0] = ModuleId::Video as u8;
    v[1..5].copy_from_slice(&frame.to_le_bytes());
    v[5..7].copy_from_slice(&i.to_le_bytes());
    Bytes::from(v)
}

/// The one-way delay (µs) of each Mic frame, by sequence number (`None`: not received).
fn mic_delays(log: &Log) -> Vec<Option<u64>> {
    let mut out = vec![None; MIC_FRAMES as usize];
    for (d, at) in log.lock().unwrap().iter() {
        if d[0] == ModuleId::Mic as u8 {
            let seq = u32::from_le_bytes(d[1..5].try_into().unwrap());
            let sent = u64::from_le_bytes(d[5..13].try_into().unwrap());
            out[seq as usize] = Some(at.saturating_sub(sent));
        }
    }
    out
}

fn video_bytes(log: &Log) -> usize {
    let log = log.lock().unwrap();
    let v = log.iter().filter(|(d, _)| d[0] == ModuleId::Video as u8);
    v.map(|(d, _)| d.len()).sum()
}

/// How video runs beside the Mic on a link.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Video {
    /// The scheduler as shipped: the floor rises while video is open.
    VideoFloor,
    /// The floor forced back to the voice-only 64 KiB after video opens: transport before the
    /// video floor existed.
    VoiceFloorOnly,
}

/// What one link measured.
#[derive(Debug)]
struct Run {
    mode: Option<Video>,
    delays: Vec<Option<u64>>,
    /// Datagrams handed to quinn that it never transmitted (dropped from its send queue).
    sender_drops: u64,
    /// Datagrams lost between the two quinn connections (UDP socket overflow on loopback).
    network_losses: u64,
    /// Datagrams the receiving connection got but dropped from its full receive buffer.
    receive_buffer_drops: u64,
    min_headroom: u64,
    video_mbps: f64,
}

impl Run {
    fn received(&self) -> Vec<u64> {
        self.delays.iter().flatten().copied().collect()
    }
}

fn p50_p99(mut v: Vec<u64>) -> (u64, u64) {
    v.sort_unstable();
    (v[v.len() / 2], v[v.len() * 99 / 100])
}

/// Runs the Mic on every link at the same instants (one frame every 10 ms, the way `MicSender`
/// sends: `send_datagram` on the caller's thread) for [`MIC_FRAMES`] frames, with video beside it
/// as each link's mode says.
async fn run(script: &Script, modes: &[Option<Video>]) -> Vec<Run> {
    let mut links = Vec::new();
    for (i, _) in modes.iter().enumerate() {
        links.push(link(i as u64 + 1, script.clone()).await);
    }
    let handles: Vec<FloorHandle> = links.iter().map(|l| floor_handle(&l.tx).unwrap()).collect();
    let mut schedulers = Vec::new();
    let mut producers = Vec::new();
    for (l, mode) in links.iter().zip(modes) {
        let Some(mode) = *mode else {
            schedulers.push(None);
            continue;
        };
        let s = Arc::new(Scheduler::start(l.tx.clone(), monotonic_clock()));
        s.set_video_rate(VIDEO_RATE);
        s.send_video(0, frag(0, 0)).unwrap();
        let h = floor_handle(&l.tx).unwrap();
        assert_eq!(h.video_floor(), video_floor(VIDEO_RATE));
        if mode == Video::VoiceFloorOnly {
            // Stays at 0: this test never changes the rate again.
            h.set_video_floor(0);
        }
        // About 34 Mbit/s offered, far above the 12.5 Mbit/s pace.
        let p = Arc::clone(&s);
        producers.push(tokio::spawn(async move {
            let mut f = 1u32;
            loop {
                for i in 0..36 {
                    let _ = p.send_video(f, frag(f, i));
                }
                f = f.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }));
        schedulers.push(Some(s));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let clock = monotonic_clock();
    let started = std::time::Instant::now();
    for seq in 0..MIC_FRAMES {
        // Rotate which link goes first, so none is always last.
        for k in 0..links.len() {
            let l = &links[(k + seq as usize) % links.len()];
            l.tx.send_datagram(mic(seq, clock())).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let secs = started.elapsed().as_secs_f64();
    for p in &producers {
        p.abort();
    }
    let mut out = Vec::new();
    for ((l, mode), (s, h)) in links.iter().zip(modes).zip(schedulers.iter().zip(&handles)) {
        let video_sent = || s.as_ref().map_or(0, |s| s.stats().video_sent);
        let given = || u64::from(MIC_FRAMES) + video_sent();
        // Once everything left, quinn sent all it was given unless it dropped some; a drop
        // never balances, so this ends at the timeout.
        let drained = || {
            s.as_ref().is_none_or(|s| s.stats().video_queued == 0)
                && l.tx.stats().frame_tx.datagram == given()
        };
        eventually(Duration::from_secs(2), drained).await;
        let mic_count = || mic_delays(&l.log).iter().flatten().count();
        eventually(Duration::from_secs(1), || {
            mic_count() == MIC_FRAMES as usize
        })
        .await;
        // quinn counts a datagram when it arrives and the reader logs it later, so wait until the
        // reader caught up. Reading the log first and quinn second gives logged <= received, and an
        // equal pair means nothing quinn had counted was lost. A datagram the receive buffer dropped
        // is never logged, so a real drop never balances and still shows below.
        let mut counts = (0, 0);
        eventually(Duration::from_secs(2), || {
            let logged = l.log.lock().unwrap().len() as u64;
            counts = (l.rx.stats().frame_rx.datagram, logged);
            counts.0 == counts.1
        })
        .await;
        let ((received, logged), sent) = (counts, l.tx.stats().frame_tx.datagram);
        out.push(Run {
            mode: *mode,
            delays: mic_delays(&l.log),
            sender_drops: given().saturating_sub(sent),
            network_losses: sent.saturating_sub(received),
            receive_buffer_drops: received.saturating_sub(logged),
            min_headroom: h.min_headroom(),
            video_mbps: video_bytes(&l.log) as f64 * 8.0 / secs / 1e6,
        });
    }
    out
}

fn report(r: &Run) -> String {
    let got = r.received();
    let (p50, p99) = p50_p99(got.clone());
    format!(
        "{:?}: Mic p50/p99 {p50} / {p99} µs, {} of {MIC_FRAMES} received, {} dropped by the \
         sender, {} on the way, {} by the receive buffer, video {:.1} Mbit/s, smallest window headroom \
         {} B",
        r.mode,
        got.len(),
        r.sender_drops,
        r.network_losses,
        r.receive_buffer_drops,
        r.video_mbps,
        r.min_headroom
    )
}

/// Runs the Mic alone, beside video with the video floor, and beside video with the voice-only
/// floor, through `script`, and checks what the video floor guarantees. Returns the runs.
async fn check(name: &str, script: Script) -> Vec<Run> {
    let modes = [None, Some(Video::VideoFloor), Some(Video::VoiceFloorOnly)];
    let runs = run(&script, &modes).await;
    for r in &runs {
        eprintln!("{name}: {}", report(r));
    }
    let (alone, floor, voice_only) = (&runs[0], &runs[1], &runs[2]);

    // With the video floor the window never limits a send.
    assert!(
        floor.min_headroom >= BASE_MAX_DATAGRAM as u64,
        "{}",
        report(floor)
    );
    // Before it (and as the mutation check of the assertion above), video at its start rate
    // filled the voice-only window.
    assert!(
        voice_only.min_headroom < BASE_MAX_DATAGRAM as u64,
        "{}",
        report(voice_only)
    );

    // The Mic beside video loses nothing on the sender or in the receive buffer, even when a
    // clump lands at once; only the loopback socket may drop a packet under load.
    for r in &runs {
        assert_eq!(r.receive_buffer_drops, 0, "{}", report(r));
    }
    assert_eq!(floor.sender_drops, 0, "{}", report(floor));
    let missing = floor.delays.iter().filter(|d| d.is_none()).count() as u64;
    assert!(missing <= floor.network_losses, "{}", report(floor));
    let mut added: Vec<i64> = alone
        .delays
        .iter()
        .zip(&floor.delays)
        .filter_map(|(a, f)| Some((*f)? as i64 - (*a)? as i64))
        .collect();
    assert!(added.len() >= MIC_FRAMES as usize - 6, "{}", report(floor));
    added.sort_unstable();
    let added_p50 = added[added.len() / 2];
    eprintln!("{name}: video floor adds Mic delay p50 {added_p50} µs");
    // Per tick (both sent at the same instant through identical scripts), video adds under 1 ms
    // to the typical Mic frame.
    assert!(added_p50 <= 1_000, "video adds {added_p50} µs (p50)");
    runs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_floor_keeps_the_mic_through_clumps() {
    let script = Script {
        clumps: Some(CLUMPS),
        ..Script::default()
    };
    check("clumps", script).await;
}

/// D7's slow state: ~55 ms network delay for seconds at a time (here 50 ms each way).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_floor_keeps_the_mic_at_a_100ms_rtt() {
    let script = Script {
        delay: Duration::from_millis(50),
        ..Script::default()
    };
    check("slow", script).await;
}
