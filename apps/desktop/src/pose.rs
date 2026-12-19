//! The phone's latest pose and its body size, for the window's drawing (desktop app spec §5.3).
//!
//! [`PoseSlot`] keeps only the newest [`PoseSample`] of the Mic owner: a seqlock built from
//! atomics (no `unsafe`, no allocation, no lock). The control thread is its only writer; the
//! window's bridge reads it at the display rate and never waits for the writer. No audio or
//! voice thread touches it.
//!
//! [`shape_for`] turns the phone's `PhoneShape` into the size of the phone to draw: the real
//! body from [`crate::phones_table`], else the screen plus typical bezels. The model is
//! personal data: never logged (`PhoneShapeInfo`'s `Debug` hides the label).

use std::collections::{HashMap, HashSet};
use std::hint::spin_loop;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use pcphonic_proto::datagram::{PoseSample, pose_flags};
use serde::Serialize;

use crate::phones_table;

/// Quaternion scale on the wire (spec §5.1).
const QUAT_SCALE: f32 = 16_384.0;
/// `meta` bit set while the slot holds a sample.
const HAS_SAMPLE: u64 = 1 << 63;

/// The latest pose, as the window uses it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoseReading {
    pub seq: u16,
    /// Unit quaternion `w, x, y, z` (game rotation vector frame).
    pub quat: [f32; 4],
    /// How much the phone moves, 0 (still) to 1.
    pub motion: f32,
    /// Something is near the screen (an ear, a pocket).
    pub near: bool,
    /// The rotation comes from gravity alone: its yaw means nothing.
    pub no_yaw: bool,
    /// Since the PC received it, microseconds.
    pub age_us: u64,
}

/// A single-slot "latest pose": a seqlock over atomics. Readers retry while a write is under
/// way (a few stores), and never block the writer. Meant for one writer (the control thread);
/// concurrent writers are serialised by a short spin and stay correct.
pub struct PoseSlot {
    /// Even: stable; odd: a write is under way.
    version: AtomicU64,
    /// `w, x, y, z` as four `u16` lanes.
    quat: AtomicU64,
    /// [`HAS_SAMPLE`] | `seq << 16` | `motion << 8` | `flags`.
    meta: AtomicU64,
    /// When the PC received it, on [`PoseSlot::now_us`]'s clock.
    received_us: AtomicU64,
    origin: Instant,
}

impl Default for PoseSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// `a` is newer than `b` on a wrapping `u16` counter (half the range ahead at most).
fn seq_newer(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

fn pack_quat(q: [i16; 4]) -> u64 {
    q.iter()
        .enumerate()
        .fold(0, |acc, (i, c)| acc | (u64::from(*c as u16) << (16 * i)))
}

fn unpack_quat(v: u64) -> [i16; 4] {
    std::array::from_fn(|i| (v >> (16 * i)) as u16 as i16)
}

impl PoseSlot {
    pub fn new() -> Self {
        Self {
            version: AtomicU64::new(0),
            quat: AtomicU64::new(0),
            meta: AtomicU64::new(0),
            received_us: AtomicU64::new(0),
            origin: Instant::now(),
        }
    }

    /// The slot's clock, microseconds since it was made (monotonic).
    pub fn now_us(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    /// Takes the write side: the version becomes odd. Returns the even version it was.
    fn begin_write(&self) -> u64 {
        let mut v = self.version.load(Ordering::Relaxed);
        loop {
            if v & 1 == 1 {
                spin_loop();
                v = self.version.load(Ordering::Relaxed);
                continue;
            }
            match self.version.compare_exchange_weak(
                v,
                v.wrapping_add(1),
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(now) => v = now,
            }
        }
        // The data stores below must not become visible before the odd version.
        fence(Ordering::Release);
        v
    }

    /// Keeps `s` (received at `now_us`, on [`now_us`](Self::now_us)'s clock) unless the slot
    /// holds the same or a newer `seq` (wrapping compare): a late, reordered sample never
    /// replaces a newer one. `true` if kept.
    pub fn publish(&self, s: &PoseSample, now_us: u64) -> bool {
        let v = self.begin_write();
        let meta = self.meta.load(Ordering::Relaxed);
        if meta & HAS_SAMPLE != 0 && !seq_newer(s.seq, (meta >> 16) as u16) {
            // Nothing changed: back to the same even version.
            self.version.store(v, Ordering::Release);
            return false;
        }
        self.quat.store(pack_quat(s.quat), Ordering::Relaxed);
        self.meta.store(
            HAS_SAMPLE | (u64::from(s.seq) << 16) | (u64::from(s.motion) << 8) | u64::from(s.flags),
            Ordering::Relaxed,
        );
        self.received_us.store(now_us, Ordering::Relaxed);
        self.version.store(v.wrapping_add(2), Ordering::Release);
        true
    }

    /// Empties the slot (a new phone session, or Pose turned on or off): the next sample is
    /// kept whatever its `seq`.
    pub fn clear(&self) {
        let v = self.begin_write();
        self.meta.store(0, Ordering::Relaxed);
        self.version.store(v.wrapping_add(2), Ordering::Release);
    }

    /// The latest pose, its age measured now.
    pub fn latest(&self) -> Option<PoseReading> {
        self.latest_at(self.now_us())
    }

    /// The latest pose, its age measured at `now_us`.
    pub fn latest_at(&self, now_us: u64) -> Option<PoseReading> {
        let (quat, meta, received) = loop {
            let v1 = self.version.load(Ordering::Acquire);
            if v1 & 1 == 1 {
                spin_loop();
                continue;
            }
            let quat = self.quat.load(Ordering::Relaxed);
            let meta = self.meta.load(Ordering::Relaxed);
            let received = self.received_us.load(Ordering::Relaxed);
            // The loads above complete before the version is read again.
            fence(Ordering::Acquire);
            if self.version.load(Ordering::Relaxed) == v1 {
                break (quat, meta, received);
            }
            spin_loop();
        };
        if meta & HAS_SAMPLE == 0 {
            return None;
        }
        let flags = meta as u8;
        Some(PoseReading {
            seq: (meta >> 16) as u16,
            quat: unpack_quat(quat).map(|c| f32::from(c) / QUAT_SCALE),
            motion: f32::from((meta >> 8) as u8) / 255.0,
            near: flags & pose_flags::NEAR != 0,
            no_yaw: flags & pose_flags::NO_YAW != 0,
            age_us: now_us.saturating_sub(received),
        })
    }
}

/// The phone to draw.
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneShapeInfo {
    /// The marketing name ("Xiaomi 14T Pro"), or the Android model when the table does not
    /// know it. Never logged.
    pub label: String,
    pub width_mm: f32,
    pub height_mm: f32,
    pub depth_mm: f32,
}

/// `Debug` hides the label (it names the user's phone).
impl std::fmt::Debug for PhoneShapeInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhoneShapeInfo")
            .field("width_mm", &self.width_mm)
            .field("height_mm", &self.height_mm)
            .field("depth_mm", &self.depth_mm)
            .finish_non_exhaustive()
    }
}

/// What the handle reads about the Mic owner's phone: its latest pose, its size, and whether it
/// can send a pose at all. Written by the control thread only ([`PhoneTracker`]).
pub struct PoseState {
    pub slot: PoseSlot,
    /// The Mic owner's size (`None`: no phone streams, or it did not say). Locked briefly by
    /// the control thread and the handle; never by an audio or voice thread.
    shape: Mutex<Option<PhoneShapeInfo>>,
    /// `false` once the Mic owner said it has no usable motion sensor.
    supported: AtomicBool,
}

impl Default for PoseState {
    fn default() -> Self {
        Self::new()
    }
}

impl PoseState {
    pub fn new() -> Self {
        Self {
            slot: PoseSlot::new(),
            shape: Mutex::new(None),
            supported: AtomicBool::new(true),
        }
    }

    pub fn shape(&self) -> Option<PhoneShapeInfo> {
        self.shape
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn supported(&self) -> bool {
        self.supported.load(Ordering::Relaxed)
    }

    fn set_shape(&self, s: Option<PhoneShapeInfo>) {
        *self.shape.lock().unwrap_or_else(PoisonError::into_inner) = s;
    }
}

/// The control thread's view of the phones' Pose events (ruling R4: only the Mic owner's pose
/// and shape count; other phones' are kept per phone until they own the Mic or leave).
/// Every handler is quick (a map update or a slot write), so 30 samples a second never let
/// the event channel grow.
pub struct PhoneTracker {
    state: Arc<PoseState>,
    owner: Option<[u8; 32]>,
    /// Each connected phone's size, from its `PhoneShape`.
    shapes: HashMap<[u8; 32], PhoneShapeInfo>,
    /// Connected phones that said they have no usable motion sensor.
    unsupported: HashSet<[u8; 32]>,
}

impl PhoneTracker {
    pub fn new(state: Arc<PoseState>) -> Self {
        Self {
            state,
            owner: None,
            shapes: HashMap::new(),
            unsupported: HashSet::new(),
        }
    }

    fn is_owner(&self, fp: &[u8; 32]) -> bool {
        self.owner.as_ref() == Some(fp)
    }

    /// A Pose sample: kept only if it is the Mic owner's (and newer than the one kept).
    pub fn on_sample(&self, fp: &[u8; 32], s: &PoseSample) {
        if self.is_owner(fp) {
            self.state.slot.publish(s, self.state.slot.now_us());
        }
    }

    pub fn on_shape(&mut self, fp: [u8; 32], model: &str, screen_w: u16, screen_h: u16) {
        let shape = shape_for(model, screen_w, screen_h);
        if self.is_owner(&fp) {
            self.state.set_shape(Some(shape.clone()));
        }
        self.shapes.insert(fp, shape);
    }

    pub fn on_unsupported(&mut self, fp: [u8; 32]) {
        if self.is_owner(&fp) {
            self.state.supported.store(false, Ordering::Relaxed);
        }
        self.unsupported.insert(fp);
    }

    /// A new Mic session: its phone's size and support, and an empty slot (its `seq` starts
    /// anew).
    pub fn on_mic_started(&mut self, fp: [u8; 32]) {
        self.owner = Some(fp);
        self.state.slot.clear();
        self.state.set_shape(self.shapes.get(&fp).cloned());
        self.state
            .supported
            .store(!self.unsupported.contains(&fp), Ordering::Relaxed);
    }

    pub fn on_mic_stopped(&mut self, fp: [u8; 32]) {
        if self.is_owner(&fp) {
            self.owner = None;
            self.state.slot.clear();
            self.state.set_shape(None);
            self.state.supported.store(true, Ordering::Relaxed);
        }
    }

    /// The phone's last connection ended: forget what it said.
    pub fn on_disconnected(&mut self, fp: &[u8; 32]) {
        self.shapes.remove(fp);
        self.unsupported.remove(fp);
    }

    /// The window asked for Pose (or stopped): a stale pose is never shown, and the phone's
    /// `seq` may start anew.
    pub fn on_pose_wanted(&self) {
        self.state.slot.clear();
    }
}

/// Bezels around an unknown phone's screen, mm (spec §5.1).
const BEZEL_W_MM: f32 = 4.0;
const BEZEL_H_MM: f32 = 12.0;
/// An unknown phone's depth, mm.
const DEFAULT_DEPTH_MM: f32 = 8.5;
/// A phone whose screen is not known either.
const DEFAULT_W_MM: f32 = 75.0;
const DEFAULT_H_MM: f32 = 160.0;
/// A screen side above this (tenths of a millimetre, 40 cm) is not a phone's: ignored.
const MAX_SCREEN_TENTHS: u16 = 4_000;

/// The size of the phone `model` (`MANUFACTURER MODEL`, as `PhoneShape` sends it) with a
/// screen of `screen_w` × `screen_h` tenths of a millimetre (0: unknown).
pub fn shape_for(model: &str, screen_w: u16, screen_h: u16) -> PhoneShapeInfo {
    if let Some(p) = phones_table::find(model) {
        return PhoneShapeInfo {
            label: p.name.to_owned(),
            width_mm: p.width_mm,
            height_mm: p.height_mm,
            depth_mm: p.depth_mm,
        };
    }
    let known = |t: u16| t > 0 && t <= MAX_SCREEN_TENTHS;
    let (width_mm, height_mm) = if known(screen_w) && known(screen_h) {
        (
            f32::from(screen_w) / 10.0 + BEZEL_W_MM,
            f32::from(screen_h) / 10.0 + BEZEL_H_MM,
        )
    } else {
        (DEFAULT_W_MM, DEFAULT_H_MM)
    };
    PhoneShapeInfo {
        label: model.trim().to_owned(),
        width_mm,
        height_mm,
        depth_mm: DEFAULT_DEPTH_MM,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn sample(seq: u16, c: i16) -> PoseSample {
        PoseSample {
            seq,
            capture_time_us: 0,
            quat: [c; 4],
            motion: 51,
            flags: pose_flags::NEAR,
        }
    }

    #[test]
    fn slot_starts_empty() {
        assert_eq!(PoseSlot::new().latest(), None);
    }

    #[test]
    fn slot_latest_wins() {
        let slot = PoseSlot::new();
        assert!(slot.publish(&sample(1, 100), 1_000));
        assert!(slot.publish(&sample(2, 16_384), 2_000));
        let r = slot.latest_at(2_500).unwrap();
        assert_eq!(r.seq, 2);
        assert_eq!(r.quat, [1.0; 4]);
        assert!((r.motion - 0.2).abs() < 1e-6);
        assert!(r.near);
        assert!(!r.no_yaw);
        assert_eq!(r.age_us, 500);
    }

    #[test]
    fn slot_ignores_older_seq_across_wrap() {
        let slot = PoseSlot::new();
        assert!(slot.publish(&sample(65_535, 1), 0));
        assert!(slot.publish(&sample(2, 2), 0), "2 follows 65535");
        assert!(!slot.publish(&sample(1, 3), 0), "1 is older than 2");
        assert!(!slot.publish(&sample(2, 4), 0), "a repeat changes nothing");
        let r = slot.latest_at(0).unwrap();
        assert_eq!(r.seq, 2);
        assert_eq!(r.quat, [2.0 / 16_384.0; 4]);
    }

    #[test]
    fn slot_clear_takes_any_next_seq() {
        let slot = PoseSlot::new();
        slot.publish(&sample(500, 1), 0);
        slot.clear();
        assert_eq!(slot.latest(), None);
        assert!(slot.publish(&sample(3, 1), 0), "a new stream starts low");
        assert_eq!(slot.latest().map(|r| r.seq), Some(3));
    }

    #[test]
    fn slot_never_tears() {
        let slot = Arc::new(PoseSlot::new());
        let done = Arc::new(AtomicBool::new(false));
        let writer = {
            let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
            std::thread::spawn(move || {
                let mut seq: u16 = 0;
                while !done.load(Ordering::Relaxed) {
                    seq = seq.wrapping_add(1);
                    // All four components equal, a different value each time.
                    slot.publish(&sample(seq, seq as i16), u64::from(seq));
                }
            })
        };
        let t0 = Instant::now();
        let mut reads = 0u64;
        while t0.elapsed() < Duration::from_secs(1) {
            if let Some(r) = slot.latest() {
                assert!(r.quat.iter().all(|c| *c == r.quat[0]), "torn: {:?}", r.quat);
                assert_eq!(r.quat[0], f32::from(r.seq as i16) / 16_384.0, "seq vs quat");
                reads += 1;
            }
        }
        done.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(reads > 1_000, "{reads}");
    }

    #[test]
    fn shape_for_xiaomi_14t_pro() {
        for model in [
            "Xiaomi 2407FPN8EG",
            "Xiaomi 2407FPN8ER",
            "XIAOMI 2407fpn8eg",
        ] {
            let s = shape_for(model, 700, 1_550);
            assert_eq!(s.label, "Xiaomi 14T Pro", "{model}");
            assert_eq!(
                (s.width_mm, s.height_mm, s.depth_mm),
                (75.1, 160.4, 8.39),
                "{model}"
            );
        }
    }

    #[test]
    fn shape_for_unknown_uses_screen() {
        let s = shape_for("Acme Phone 1", 700, 1_550);
        assert_eq!((s.width_mm, s.height_mm, s.depth_mm), (74.0, 167.0, 8.5));
        assert_eq!(s.label, "Acme Phone 1");
    }

    #[test]
    fn size_for_unknown_and_zero() {
        for (w, h) in [(0, 0), (0, 1_550), (700, 0), (60_000, 1_550)] {
            let s = shape_for("Acme Phone 1", w, h);
            assert_eq!(
                (s.width_mm, s.height_mm, s.depth_mm),
                (75.0, 160.0, 8.5),
                "{w}x{h}"
            );
            assert_eq!(s.label, "Acme Phone 1");
        }
    }

    #[test]
    fn shape_debug_hides_the_model() {
        let s = shape_for("Acme Phone 1", 0, 0);
        assert!(!format!("{s:?}").contains("Acme"));
    }

    const A: [u8; 32] = [1; 32];
    const B: [u8; 32] = [2; 32];

    fn tracker() -> (PhoneTracker, Arc<PoseState>) {
        let state = Arc::new(PoseState::new());
        (PhoneTracker::new(Arc::clone(&state)), state)
    }

    #[test]
    fn tracker_keeps_only_the_mic_owners_pose_and_shape() {
        let (mut t, state) = tracker();
        // Shapes may come before the Mic is taken.
        t.on_shape(A, "Xiaomi 2407FPN8EG", 0, 0);
        t.on_shape(B, "Acme Phone 1", 0, 0);
        t.on_sample(&A, &sample(1, 1));
        assert_eq!(state.slot.latest(), None, "nobody owns the Mic");
        assert_eq!(state.shape(), None);

        t.on_mic_started(A);
        assert_eq!(
            state.shape().map(|s| s.label),
            Some("Xiaomi 14T Pro".into())
        );
        t.on_sample(&B, &sample(7, 1));
        assert_eq!(state.slot.latest(), None, "B does not own the Mic");
        t.on_sample(&A, &sample(2, 1));
        assert_eq!(state.slot.latest().map(|r| r.seq), Some(2));

        t.on_mic_stopped(B);
        assert!(state.slot.latest().is_some(), "B never owned it");
        t.on_mic_stopped(A);
        assert_eq!(state.slot.latest(), None);
        assert_eq!(state.shape(), None);

        t.on_mic_started(B);
        assert_eq!(state.shape().map(|s| s.label), Some("Acme Phone 1".into()));
    }

    #[test]
    fn tracker_shape_after_mic_start_shows_at_once() {
        let (mut t, state) = tracker();
        t.on_mic_started(A);
        assert_eq!(state.shape(), None);
        t.on_shape(A, "Acme Phone 1", 700, 1_550);
        assert_eq!(state.shape().map(|s| s.width_mm), Some(74.0));
    }

    #[test]
    fn tracker_unsupported_holds_for_that_phone_only() {
        let (mut t, state) = tracker();
        t.on_unsupported(B);
        t.on_mic_started(A);
        assert!(state.supported());
        t.on_unsupported(A);
        assert!(!state.supported());
        t.on_mic_stopped(A);
        assert!(state.supported(), "a new session starts supported");
        t.on_mic_started(B);
        assert!(!state.supported(), "B said so before taking the Mic");
        t.on_mic_stopped(B);
        t.on_disconnected(&B);
        t.on_mic_started(B);
        assert!(
            state.supported(),
            "a new connection says it again if it must"
        );
    }

    #[test]
    fn tracker_pose_wanted_empties_the_slot() {
        let (mut t, state) = tracker();
        t.on_mic_started(A);
        t.on_sample(&A, &sample(900, 1));
        t.on_pose_wanted();
        assert_eq!(state.slot.latest(), None);
        t.on_sample(&A, &sample(1, 1));
        assert_eq!(state.slot.latest().map(|r| r.seq), Some(1));
    }
}
