//! The Pose module on the phone, the pure part (spec §5.2): readings from the motion sensors
//! become [`PoseSample`]s at 30 Hz.
//!
//! - Orientation from the game rotation vector (gyroscope + accelerometer: no magnetometer, no
//!   location). A phone without one derives it from gravity alone (the accelerometer, low-passed)
//!   and sets [`pose_flags::NO_YAW`].
//! - `motion`: the RMS of the linear acceleration over the last 100 ms, 0 (still) to 255
//!   (4 m/s² or more). Without a linear-acceleration sensor, the accelerometer minus gravity.
//! - [`Decimator`] thins the sensor rate down to 30 samples a second.
//!
//! No I/O, no allocation, no lock: the sensor thread (`sendloop::run_pose`) drives a
//! [`PoseTracker`] with the readings of a [`SensorSource`] (the NDK on Android, a fake in tests).

use std::time::Duration;

use pcphonic_proto::datagram::{PoseSample, pose_flags};

/// Samples sent per second.
pub const POSE_HZ: u32 = 30;
/// Quaternion components go on the wire multiplied by this.
pub const QUAT_SCALE: f32 = 16_384.0;
/// The motion value looks this far back, µs.
pub const MOTION_WINDOW_US: u64 = 100_000;
/// Linear-acceleration RMS (m/s²) at which `motion` reaches 255.
pub const MOTION_FULL_MS2: f32 = 4.0;
/// Readings kept for the motion value (100 ms at up to 640 Hz).
const MOTION_SLOTS: usize = 64;
/// Share of each new accelerometer reading in the gravity estimate (a low-pass of about 0.1 s
/// at 100 Hz).
const GRAVITY_ALPHA: f32 = 0.1;

/// A quaternion `[w, x, y, z]` as the wire carries it: each component clamped to ±1 (a
/// component a hair over 1 saturates, never wraps), times 16384, rounded. NaN becomes 0.
pub fn to_wire_quat(q: [f32; 4]) -> [i16; 4] {
    // In range after the clamp (±16384), so the cast never saturates; NaN casts to 0.
    q.map(|c| (c.clamp(-1.0, 1.0) * QUAT_SCALE).round() as i16)
}

/// Thins timestamps down to `out_hz`: [`Decimator::take`] says which ones to keep. Keeps the
/// average rate exact (the next slot is one period after the previous slot, not after the
/// kept reading), and after a gap starts again from the reading that ends it.
#[derive(Debug, Clone)]
pub struct Decimator {
    period_us: u64,
    next_us: Option<u64>,
}

impl Decimator {
    pub fn new(out_hz: u32) -> Self {
        Self {
            period_us: 1_000_000 / u64::from(out_hz.max(1)),
            next_us: None,
        }
    }

    /// Whether the reading at `t_us` is kept.
    pub fn take(&mut self, t_us: u64) -> bool {
        let next = match self.next_us {
            Some(n) if t_us < n => return false,
            // Less than a period late: keep the schedule.
            Some(n) if t_us - n < self.period_us => n + self.period_us,
            // The first reading, or a gap: start again from this one.
            _ => t_us + self.period_us,
        };
        self.next_us = Some(next);
        true
    }

    /// Forgets the schedule (the sensors were registered again).
    pub fn reset(&mut self) {
        self.next_us = None;
    }
}

/// The rotation that brings the measured "up" (`g`, the accelerometer at rest, m/s²) onto the
/// world's up axis, as `[w, x, y, z]`: the device-to-world orientation with no yaw (the
/// shortest arc). Flat face up is the identity; flat face down a half turn about x; a zero or
/// non-finite `g` the identity.
pub fn quat_from_gravity(g: [f32; 3]) -> [f32; 4] {
    let n = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
    if !n.is_finite() || n < 1e-3 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let [x, y, z] = g.map(|c| c / n);
    if z < -0.999_999 {
        // Opposite vectors: a half turn about a horizontal axis (x).
        return [0.0, 1.0, 0.0, 0.0];
    }
    // Shortest arc from u = (x, y, z) to v = (0, 0, 1): [1 + u·v, u × v].
    normalize([1.0 + z, y, -x, 0.0])
}

/// Android's rotation vector (`x, y, z, w` in `values[0..4]`) as a unit `[w, x, y, z]`. A
/// missing or unusable `w` (older devices leave it 0) is rebuilt from the other three.
pub fn quat_from_rotation_vector(v: [f32; 4]) -> [f32; 4] {
    let [x, y, z, w] = v;
    let xyz = x * x + y * y + z * z;
    let w = if w.is_finite() && (xyz + w * w - 1.0).abs() < 0.1 {
        w
    } else {
        (1.0 - xyz).max(0.0).sqrt()
    };
    normalize([w, x, y, z])
}

/// A sensor timestamp this close to a clock is taken to be on that clock, µs.
const SAME_CLOCK_US: u64 = 2_000_000;

/// A sensor event's timestamp (ns) on the engine clock (`CLOCK_MONOTONIC`, µs), given both
/// clocks now. Android stamps sensor events on `CLOCK_BOOTTIME` (which also counts time asleep);
/// a device that stamps them on the monotonic clock is recognised too. Anything else (a bad
/// timestamp) is stamped "now".
// Used by `sensors_ndk` (Android only) and the tests.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn sensor_time_us(event_ns: i64, mono_now_us: u64, boot_now_us: u64) -> u64 {
    let ev = u64::try_from(event_ns).unwrap_or(0) / 1_000;
    if ev.abs_diff(boot_now_us) < SAME_CLOCK_US {
        mono_now_us.saturating_sub(boot_now_us.saturating_sub(ev))
    } else if ev.abs_diff(mono_now_us) < SAME_CLOCK_US {
        ev.min(mono_now_us)
    } else {
        mono_now_us
    }
}

fn normalize(q: [f32; 4]) -> [f32; 4] {
    let n = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    if n.is_finite() && n > 1e-6 {
        q.map(|c| c / n)
    } else {
        [1.0, 0.0, 0.0, 0.0]
    }
}

/// RMS of the linear acceleration over the last [`MOTION_WINDOW_US`], as a `u8`: 0 → 0,
/// [`MOTION_FULL_MS2`] or more → 255. A fixed ring: no allocation.
#[derive(Debug, Clone)]
pub struct MotionMeter {
    t_us: [u64; MOTION_SLOTS],
    sq: [f32; MOTION_SLOTS],
    /// Next slot to write.
    head: usize,
    len: usize,
}

impl Default for MotionMeter {
    fn default() -> Self {
        Self {
            t_us: [0; MOTION_SLOTS],
            sq: [0.0; MOTION_SLOTS],
            head: 0,
            len: 0,
        }
    }
}

impl MotionMeter {
    /// One linear-acceleration reading (m/s², gravity removed) taken at `t_us`.
    pub fn push(&mut self, lin_acc: [f32; 3], t_us: u64) {
        // Drop the readings that left the window (oldest first).
        while self.len > 0 {
            let oldest = (self.head + MOTION_SLOTS - self.len) % MOTION_SLOTS;
            if self.t_us[oldest].saturating_add(MOTION_WINDOW_US) > t_us {
                break;
            }
            self.len -= 1;
        }
        let sq = lin_acc.iter().map(|c| c * c).sum::<f32>();
        self.t_us[self.head] = t_us;
        self.sq[self.head] = if sq.is_finite() { sq } else { 0.0 };
        self.head = (self.head + 1) % MOTION_SLOTS;
        // A full ring overwrites its oldest reading.
        self.len = (self.len + 1).min(MOTION_SLOTS);
    }

    /// The motion value of the readings in the window.
    pub fn value(&self) -> u8 {
        if self.len == 0 {
            return 0;
        }
        let sum: f32 = (1..=self.len)
            .map(|k| self.sq[(self.head + MOTION_SLOTS - k) % MOTION_SLOTS])
            .sum();
        let rms = (sum / self.len as f32).sqrt();
        // In 0..=255 after the clamp.
        (rms / MOTION_FULL_MS2 * 255.0).round().clamp(0.0, 255.0) as u8
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

/// Which motion sensors the phone has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SensorCaps {
    /// `TYPE_GAME_ROTATION_VECTOR`.
    pub rotation: bool,
    /// `TYPE_LINEAR_ACCELERATION`.
    pub linear: bool,
    /// `TYPE_ACCELEROMETER`.
    pub accel: bool,
}

impl SensorCaps {
    /// Pose can be measured: the rotation vector, or at least the accelerometer (no yaw).
    pub fn supported(self) -> bool {
        self.rotation || self.accel
    }
}

/// One sensor reading. Made by `sensors_ndk` (Android only) and the tests.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading {
    /// Game rotation vector, Android's `x, y, z, w`.
    Rotation([f32; 4]),
    /// Linear acceleration, m/s².
    Linear([f32; 3]),
    /// Raw accelerometer (gravity included), m/s².
    Accel([f32; 3]),
}

/// Where the sensor thread's readings come from: the NDK on Android (`sensors_ndk`), a fake in
/// tests. Created on, and used only by, the sensor thread.
pub trait SensorSource {
    /// The sensors this phone has.
    fn caps(&self) -> SensorCaps;
    /// Registers the sensors this phone has (does nothing if registered). `false` if none
    /// could be.
    fn enable(&mut self) -> bool;
    /// Unregisters them (does nothing if not registered).
    fn disable(&mut self);
    /// Waits at most `timeout` for readings and passes each, with its time on the engine clock
    /// (µs), to `out`. Returns at once with nothing when not registered.
    fn wait(&mut self, timeout: Duration, out: &mut dyn FnMut(Reading, u64));
}

/// Makes the sensor source, on the sensor thread (the NDK queue belongs to that thread's
/// looper).
pub type SensorFactory = Box<dyn FnOnce() -> Box<dyn SensorSource> + Send>;

/// A phone with no motion sensor (host builds).
#[cfg(not(target_os = "android"))]
pub struct NoSensors;

#[cfg(not(target_os = "android"))]
impl SensorSource for NoSensors {
    fn caps(&self) -> SensorCaps {
        SensorCaps::default()
    }
    fn enable(&mut self) -> bool {
        false
    }
    fn disable(&mut self) {}
    fn wait(&mut self, timeout: Duration, _out: &mut dyn FnMut(Reading, u64)) {
        std::thread::sleep(timeout);
    }
}

/// Turns readings into samples: keeps the latest orientation and the motion window, and emits a
/// [`PoseSample`] when an orientation reading falls on a 30 Hz slot.
#[derive(Debug, Clone)]
pub struct PoseTracker {
    caps: SensorCaps,
    decimator: Decimator,
    motion: MotionMeter,
    gravity: Option<[f32; 3]>,
    seq: u16,
}

impl PoseTracker {
    pub fn new(caps: SensorCaps) -> Self {
        Self {
            caps,
            decimator: Decimator::new(POSE_HZ),
            motion: MotionMeter::default(),
            gravity: None,
            seq: 0,
        }
    }

    /// The sensors were registered again: start afresh (the sequence carries on).
    pub fn reset(&mut self) {
        self.decimator.reset();
        self.motion.clear();
        self.gravity = None;
    }

    /// One reading taken at `t_us`; `near` the proximity sensor's latest answer. A sample when
    /// this reading is the orientation of a 30 Hz slot.
    pub fn on_reading(&mut self, r: Reading, t_us: u64, near: bool) -> Option<PoseSample> {
        let (q, no_yaw) = match r {
            Reading::Linear(v) => {
                self.motion.push(v, t_us);
                return None;
            }
            Reading::Accel(a) => {
                let g = match self.gravity {
                    Some(g) => [0, 1, 2].map(|i| g[i] + GRAVITY_ALPHA * (a[i] - g[i])),
                    None => a,
                };
                self.gravity = Some(g);
                if !self.caps.linear {
                    self.motion.push([0, 1, 2].map(|i| a[i] - g[i]), t_us);
                }
                if self.caps.rotation {
                    return None;
                }
                (quat_from_gravity(g), true)
            }
            Reading::Rotation(v) => (quat_from_rotation_vector(v), false),
        };
        if !self.decimator.take(t_us) {
            return None;
        }
        let mut flags = 0;
        if near {
            flags |= pose_flags::NEAR;
        }
        if no_yaw {
            flags |= pose_flags::NO_YAW;
        }
        let sample = PoseSample {
            seq: self.seq,
            capture_time_us: t_us,
            quat: to_wire_quat(q),
            motion: self.motion.value(),
            flags,
        };
        self.seq = self.seq.wrapping_add(1);
        Some(sample)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A deterministic spread of unit quaternions.
    fn quats() -> impl Iterator<Item = [f32; 4]> {
        let mut s: u32 = 12_345;
        let mut next = move || {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        (0..2_000).map(move |_| normalize([next(), next(), next(), next()]))
    }

    #[test]
    fn quat_scaling_round_trips_within_1e_4() {
        for q in quats().chain([[1.0, 0.0, 0.0, 0.0], [0.0, -1.0, 0.0, 0.0]]) {
            let w = to_wire_quat(q);
            for i in 0..4 {
                let back = f32::from(w[i]) / QUAT_SCALE;
                assert!((back - q[i]).abs() < 1e-4, "{q:?} -> {w:?}");
            }
        }
    }

    #[test]
    fn quat_scaling_saturates_not_wraps() {
        assert_eq!(
            to_wire_quat([1.0001, -1.0001, 2.0, -7.5]),
            [16_384, -16_384, 16_384, -16_384]
        );
        assert_eq!(to_wire_quat([f32::NAN, 0.5, 0.0, 0.0]), [0, 8_192, 0, 0]);
    }

    #[test]
    fn decimator_gives_30_hz_from_200() {
        let mut d = Decimator::new(30);
        // 1 s of 200 Hz timestamps, starting at an arbitrary clock value.
        let t0 = 7_000_000_u64;
        let kept = (0..200).filter(|i| d.take(t0 + i * 5_000)).count();
        assert!((29..=31).contains(&kept), "{kept}");
        // And it keeps going at that rate.
        let kept = (200..400).filter(|i| d.take(t0 + i * 5_000)).count();
        assert!((29..=31).contains(&kept), "{kept}");
        // After a 1 s gap, the reading that ends it is kept, then 30 Hz again.
        assert!(d.take(t0 + 3_000_000));
        assert!(!d.take(t0 + 3_005_000));
    }

    #[test]
    fn gravity_fallback_flat_is_identity_and_sets_no_yaw() {
        assert_eq!(quat_from_gravity([0.0, 0.0, 9.81]), [1.0, 0.0, 0.0, 0.0]);
        // Upright (portrait, screen to the user): a quarter turn about x brings y up.
        let q = quat_from_gravity([0.0, 9.81, 0.0]);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((q[0] - h).abs() < 1e-5 && (q[1] - h).abs() < 1e-5, "{q:?}");
        // Face down, nothing, garbage: well defined.
        assert_eq!(quat_from_gravity([0.0, 0.0, -9.81]), [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(quat_from_gravity([0.0; 3]), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(
            quat_from_gravity([f32::NAN, 0.0, 1.0]),
            [1.0, 0.0, 0.0, 0.0]
        );
        // A phone with only an accelerometer, flat: identity, no yaw.
        let mut t = PoseTracker::new(SensorCaps {
            rotation: false,
            linear: false,
            accel: true,
        });
        let s = t.on_reading(Reading::Accel([0.0, 0.0, 9.81]), 1_000, false);
        let s = s.unwrap();
        assert_eq!(s.quat, [16_384, 0, 0, 0]);
        assert_eq!(s.flags, pose_flags::NO_YAW);
        // With a rotation vector there is yaw, and `near` sets its flag.
        let mut t = PoseTracker::new(SensorCaps {
            rotation: true,
            linear: true,
            accel: true,
        });
        assert!(
            t.on_reading(Reading::Accel([0.0, 0.0, 9.81]), 0, true)
                .is_none()
        );
        let s = t
            .on_reading(Reading::Rotation([0.0, 0.0, 0.0, 1.0]), 0, true)
            .unwrap();
        assert_eq!((s.quat, s.flags), ([16_384, 0, 0, 0], pose_flags::NEAR));
    }

    #[test]
    fn motion_zero_when_still_and_255_when_shaking() {
        let mut m = MotionMeter::default();
        assert_eq!(m.value(), 0);
        for i in 0..50 {
            m.push([0.0; 3], i * 5_000);
        }
        assert_eq!(m.value(), 0);
        // Shaking: ±6 m/s² on x.
        for i in 50..100 {
            let a = if i % 2 == 0 { 6.0 } else { -6.0 };
            m.push([a, 0.0, 0.0], i * 5_000);
        }
        assert_eq!(m.value(), 255);
        // Still again: after 100 ms the shaking has left the window.
        for i in 100..125 {
            m.push([0.0; 3], i * 5_000);
        }
        assert_eq!(m.value(), 0);
        // 2 m/s² RMS is half way.
        for i in 125..150 {
            m.push([0.0, 2.0, 0.0], i * 5_000);
        }
        assert!((126..=129).contains(&m.value()), "{}", m.value());
        // Far more readings than slots: still bounded and correct.
        let mut m = MotionMeter::default();
        for i in 0..1_000 {
            m.push([4.0, 0.0, 0.0], i * 100);
        }
        assert_eq!(m.value(), 255);
    }

    #[test]
    fn sensor_timestamps_land_on_the_engine_clock() {
        // The phone slept 1 h: boot time is 3 600 s ahead of the monotonic clock.
        let (mono, boot) = (5_000_000_u64, 3_605_000_000_u64);
        // A reading 4 ms old, stamped on CLOCK_BOOTTIME.
        assert_eq!(sensor_time_us(3_604_996_000_000, mono, boot), 4_996_000);
        // The same reading stamped on CLOCK_MONOTONIC.
        assert_eq!(sensor_time_us(4_996_000_000, mono, boot), 4_996_000);
        // Garbage, or a reading from the future: now.
        assert_eq!(sensor_time_us(-1, mono, boot), mono);
        assert_eq!(sensor_time_us(99_000_000_000_000, mono, boot), mono);
        assert_eq!(sensor_time_us(3_605_001_000_000, mono, boot), mono);
    }

    #[test]
    fn rotation_vector_rebuilds_a_missing_w() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let q = quat_from_rotation_vector([h, 0.0, 0.0, 0.0]);
        assert!((q[0] - h).abs() < 1e-5 && (q[1] - h).abs() < 1e-5, "{q:?}");
        assert_eq!(
            quat_from_rotation_vector([0.0, 0.0, 0.0, 1.0]),
            [1.0, 0.0, 0.0, 0.0]
        );
    }
}
