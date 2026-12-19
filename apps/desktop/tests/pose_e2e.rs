//! A fake phone (a real `pcphonic-transport` client, protocol minor 2) sends its shape and Pose
//! samples to a running receiver; the handle shows them (desktop app plan, Task 4). No audio
//! device is opened (`OutputChoice::Null`), each test has its own scratch data folder with the
//! test phone already trusted.

#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use pcphonic_desktop::view::{Hint, PairingView};
use pcphonic_desktop::{
    DataDir, OutputChoice, ReceiverConfig, ReceiverHandle, RunArgs, identity_store, phones, start,
};
use pcphonic_proto::datagram::{POSE_SAMPLE_LEN, PoseSample, pose_flags};
use pcphonic_proto::{
    CODEC_PCM_I16LE, Majors, ModState, ModuleId, ModuleOpen, PROTO_MINOR, SUPPORTED_MAJORS,
};
use pcphonic_transport::{
    ClientOptions, Congestion, Identity, PcTarget, PhoneEndpoint, PhoneEvent, PhoneSession,
    TrustedPhone, monotonic_clock,
};

const SHORT: Duration = Duration::from_secs(5);

struct NoView;

impl PairingView for NoView {
    fn show(&self, _uri: &str) {}
    fn hide(&self) {}
    fn say(&self, _hint: Hint) {}
}

/// A receiver whose data folder trusts `phone`, and the PC's fingerprint.
fn receiver(dir: &tempfile::TempDir, phone: &Identity) -> (ReceiverHandle, [u8; 32]) {
    let data = DataDir::at(dir.path().join("PCphonic"));
    data.ensure().unwrap();
    let pc = identity_store::load_or_create(&data).unwrap();
    phones::record_paired(
        &data,
        TrustedPhone {
            fp: phone.fingerprint(),
            name: "Test phone".into(),
            paired_at: 1,
            last_seen: 1,
        },
    )
    .unwrap();
    let cfg = ReceiverConfig {
        data_dir: data,
        run: RunArgs {
            // Discovery on any free port: tests run in parallel.
            port: 0,
            ..RunArgs::default()
        },
        pairing: false,
        output: OutputChoice::Null,
        console: false,
    };
    (start(cfg, Arc::new(NoView)).unwrap(), pc.fingerprint())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// The phone connects over loopback, says what it looks like, and takes the Mic.
async fn phone_streams(
    phone: &Identity,
    pc_fp: [u8; 32],
    port: u16,
) -> (PhoneEndpoint, PhoneSession) {
    let ep = PhoneEndpoint::bind(ClientOptions {
        identity: phone.clone(),
        device_name: "Test phone".into(),
        app_version: "0.2.0".into(),
        congestion: Congestion::Floor,
        clock: monotonic_clock(),
        majors: Majors::new(SUPPORTED_MAJORS).unwrap(),
    })
    .unwrap();
    let target = PcTarget {
        fp: pc_fp,
        majors: None,
    };
    let mut s = ep
        .connect_addr(&target, SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .unwrap();
    assert_eq!(s.pc_minor(), PROTO_MINOR);
    assert!(s.send_shape("Xiaomi 2407FPN8EG", 700, 1_550).await.unwrap());
    s.open_mic(ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: 48_000,
        samples_per_frame: 480,
        codec: CODEC_PCM_I16LE,
    })
    .await
    .unwrap();
    loop {
        match tokio::time::timeout(SHORT, s.next_event()).await.unwrap() {
            PhoneEvent::MicState(ModState::Open) => break,
            PhoneEvent::Addresses { .. } => {}
            other => panic!("expected the Mic, got {other:?}"),
        }
    }
    (ep, s)
}

fn sample(seq: u16) -> PoseSample {
    PoseSample {
        seq,
        capture_time_us: u64::from(seq) * 33_333,
        quat: [16_384, 0, -8_192, i16::try_from(seq).unwrap()],
        motion: 255,
        flags: pose_flags::NEAR,
    }
}

/// Polls `cond` every 10 ms for at most `within`.
fn eventually(within: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < within {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    cond()
}

#[test]
fn fake_phone_pose_reaches_latest_pose() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Identity::generate().unwrap();
    let (handle, pc_fp) = receiver(&dir, &phone);
    let rt = runtime();
    let (_ep, s) = rt.block_on(phone_streams(&phone, pc_fp, handle.port()));

    assert!(
        eventually(SHORT, || handle.phone_shape().is_some()),
        "the Mic owner's shape"
    );
    let shape = handle.phone_shape().unwrap();
    assert_eq!(shape.label, "Xiaomi 14T Pro");
    assert_eq!(
        (shape.width_mm, shape.height_mm, shape.depth_mm),
        (75.1, 160.4, 8.39)
    );
    assert!(handle.pose_supported());
    assert_eq!(handle.latest_pose(), None, "nothing asked for yet");

    handle.set_pose_wanted(true);
    assert!(
        eventually(SHORT, || s.pose_wanted()),
        "PoseWanted reached the phone"
    );
    for seq in 1..=10 {
        assert!(
            s.send_pose(&sample(seq), BytesMut::zeroed(POSE_SAMPLE_LEN))
                .unwrap()
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        eventually(SHORT, || handle.latest_pose().is_some_and(|p| p.seq == 10)),
        "got {:?}",
        handle.latest_pose()
    );
    let p = handle.latest_pose().unwrap();
    assert_eq!(p.quat, [1.0, 0.0, -0.5, 10.0 / 16_384.0]);
    assert_eq!(p.motion, 1.0);
    assert!(p.near && !p.no_yaw);
    assert!(p.age_us < 5_000_000, "{}", p.age_us);

    drop(s);
    handle.shutdown().unwrap();
}

#[test]
fn pose_stops_when_not_wanted() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Identity::generate().unwrap();
    let (handle, pc_fp) = receiver(&dir, &phone);
    let rt = runtime();
    let (_ep, s) = rt.block_on(phone_streams(&phone, pc_fp, handle.port()));

    handle.set_pose_wanted(true);
    assert!(eventually(SHORT, || s.pose_wanted()));
    for seq in 1..=3 {
        s.send_pose(&sample(seq), BytesMut::zeroed(POSE_SAMPLE_LEN))
            .unwrap();
    }
    assert!(eventually(SHORT, || handle
        .latest_pose()
        .is_some_and(|p| p.seq == 3)));

    handle.set_pose_wanted(false);
    assert!(
        eventually(SHORT, || !s.pose_wanted()),
        "PoseWanted off reached the phone"
    );
    // The phone stops by itself; even if it did not, nothing new may show.
    for seq in 4..=10 {
        let _ = s.send_pose(&sample(seq), BytesMut::zeroed(POSE_SAMPLE_LEN));
    }
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        handle.latest_pose(),
        None,
        "the window is hidden: no pose kept"
    );

    drop(s);
    handle.shutdown().unwrap();
}
