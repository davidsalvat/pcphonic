//! The phone's motion sensors through the NDK sensor API (spec §5.2): the only `unsafe` of the
//! Pose module, isolated here, every block commented.
//!
//! [`NdkSensors`] is made on the pose thread (`sendloop::spawn_pose`): `ALooper_prepare` gives
//! that thread a looper, and the sensor event queue belongs to it. It registers
//! `TYPE_GAME_ROTATION_VECTOR` (gyroscope + accelerometer: no magnetometer, no location),
//! `TYPE_LINEAR_ACCELERATION`, and the raw accelerometer only when one of those two is missing
//! (gravity-only orientation, or motion from the accelerometer). Motion sensors need no
//! permission. Readings never cross into Kotlin; nothing here allocates after `open` or logs a
//! reading.

use std::ffi::{CStr, c_int};
use std::ptr;
use std::time::Duration;

use ndk_sys as ffi;
use tracing::debug;

use crate::clock;
use crate::pose::{Reading, SensorCaps, SensorSource, sensor_time_us};

/// The app's package, for `ASensorManager_getInstanceForPackage`.
const PACKAGE: &CStr = c"app.pcphonic";
/// The queue's looper identifier (any positive value; no callback).
const LOOPER_IDENT: c_int = 1;
/// Requested time between readings: 100 Hz, thinned to 30 Hz by the tracker.
const SAMPLING_PERIOD_US: i32 = 10_000;
/// Events read from the queue at a time.
const BATCH: usize = 16;

/// The sensor manager, the queue on the pose thread's looper, and the sensors this phone has
/// (null when missing). Lives on the pose thread only (raw pointers: not `Send`).
pub struct NdkSensors {
    manager: *mut ffi::ASensorManager,
    queue: *mut ffi::ASensorEventQueue,
    rotation: *const ffi::ASensor,
    linear: *const ffi::ASensor,
    accel: *const ffi::ASensor,
    /// The sensors registered now (null slots unused).
    registered: [*const ffi::ASensor; 3],
    events: [ffi::ASensorEvent; BATCH],
}

impl NdkSensors {
    /// Looks the sensors up and creates the event queue on this thread's looper. A phone (or a
    /// failure) without any gives a source whose `caps` say so.
    pub fn open() -> Self {
        let mut s = Self {
            manager: ptr::null_mut(),
            queue: ptr::null_mut(),
            rotation: ptr::null(),
            linear: ptr::null(),
            accel: ptr::null(),
            registered: [ptr::null(); 3],
            // SAFETY: `ASensorEvent` is a plain C struct (integers, floats and unions of them):
            // all zero bytes is a valid value.
            #[allow(unsafe_code)]
            events: unsafe { std::mem::zeroed() },
        };
        // SAFETY: `PACKAGE` is a valid NUL-terminated string that outlives the call. The
        // manager is a process-wide singleton owned by Android; we never free it.
        #[allow(unsafe_code)]
        let manager = unsafe { ffi::ASensorManager_getInstanceForPackage(PACKAGE.as_ptr()) };
        if manager.is_null() {
            debug!("no sensor manager");
            return s;
        }
        // SAFETY: plain call; the looper returned is this thread's (created if needed) and
        // stays valid for the thread's life, which outlives this source.
        #[allow(unsafe_code)]
        let looper =
            unsafe { ffi::ALooper_prepare(ffi::ALOOPER_PREPARE_ALLOW_NON_CALLBACKS as c_int) };
        if looper.is_null() {
            debug!("no looper for the sensor queue");
            return s;
        }
        // SAFETY: `manager` and `looper` are valid (checked above); no callback, so `data` may
        // be null. The queue is destroyed in `Drop` with the same manager.
        #[allow(unsafe_code)]
        let queue = unsafe {
            ffi::ASensorManager_createEventQueue(
                manager,
                looper,
                LOOPER_IDENT,
                None,
                ptr::null_mut(),
            )
        };
        if queue.is_null() {
            debug!("cannot create the sensor queue");
            return s;
        }
        let default = |kind: c_int| {
            // SAFETY: `manager` is valid; the sensor returned (or null) is owned by Android and
            // valid for the process's life.
            #[allow(unsafe_code)]
            unsafe {
                ffi::ASensorManager_getDefaultSensor(manager, kind)
            }
        };
        s.manager = manager;
        s.queue = queue;
        s.rotation = default(ffi::ASENSOR_TYPE_GAME_ROTATION_VECTOR);
        s.linear = default(ffi::ASENSOR_TYPE_LINEAR_ACCELERATION);
        s.accel = default(ffi::ASENSOR_TYPE_ACCELEROMETER);
        debug!(caps = ?s.caps(), "motion sensors");
        s
    }

    fn is_on(&self) -> bool {
        self.registered.iter().any(|p| !p.is_null())
    }

    /// Reads and forgets whatever is queued (after unregistering: a later registration starts
    /// clean).
    fn drain(&mut self) {
        while self.read_batch() > 0 {}
    }

    /// Reads up to [`BATCH`] queued events into `self.events`; how many.
    fn read_batch(&mut self) -> usize {
        if self.queue.is_null() {
            return 0;
        }
        // SAFETY: `queue` is valid (created in `open`, destroyed only in `Drop`); `events` is
        // an owned array of `BATCH` events that the call fills at most.
        #[allow(unsafe_code)]
        let n = unsafe {
            ffi::ASensorEventQueue_getEvents(self.queue, self.events.as_mut_ptr(), BATCH)
        };
        usize::try_from(n).unwrap_or(0).min(BATCH)
    }
}

/// `CLOCK_BOOTTIME` in µs (the base Android's sensor timestamps use on current devices).
fn boottime_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `clock_gettime` only writes into the `timespec` we own and pass by exclusive
    // reference; `CLOCK_BOOTTIME` exists on every Android kernel.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) };
    if rc != 0 {
        return 0;
    }
    let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nanos = u64::try_from(ts.tv_nsec).unwrap_or(0);
    secs * 1_000_000 + nanos / 1_000
}

impl SensorSource for NdkSensors {
    fn caps(&self) -> SensorCaps {
        SensorCaps {
            rotation: !self.rotation.is_null(),
            linear: !self.linear.is_null(),
            accel: !self.accel.is_null(),
        }
    }

    fn enable(&mut self) -> bool {
        if self.is_on() {
            return true;
        }
        let caps = self.caps();
        // The accelerometer only when the rotation vector or the linear acceleration is missing.
        let wanted = [
            self.rotation,
            self.linear,
            if caps.rotation && caps.linear {
                ptr::null()
            } else {
                self.accel
            },
        ];
        for (slot, sensor) in self.registered.iter_mut().zip(wanted) {
            if sensor.is_null() {
                continue;
            }
            // SAFETY: `queue` is valid (non-null sensors imply `open` created it) and `sensor`
            // is a sensor Android returned. No batching: readings arrive as they are taken.
            #[allow(unsafe_code)]
            let rc = unsafe {
                ffi::ASensorEventQueue_registerSensor(self.queue, sensor, SAMPLING_PERIOD_US, 0)
            };
            if rc >= 0 {
                *slot = sensor;
            }
        }
        // Pose needs an orientation: the rotation vector or the accelerometer.
        if self.registered[0].is_null() && self.registered[2].is_null() {
            self.disable();
            return false;
        }
        true
    }

    fn disable(&mut self) {
        for slot in &mut self.registered {
            if slot.is_null() {
                continue;
            }
            // SAFETY: `queue` is valid and `*slot` was registered on it.
            #[allow(unsafe_code)]
            unsafe {
                ffi::ASensorEventQueue_disableSensor(self.queue, *slot);
            }
            *slot = ptr::null();
        }
        self.drain();
    }

    fn wait(&mut self, timeout: Duration, out: &mut dyn FnMut(Reading, u64)) {
        if !self.is_on() {
            std::thread::sleep(timeout);
            return;
        }
        let ms = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        // SAFETY: this thread's looper exists (`open`); null out-pointers are allowed.
        #[allow(unsafe_code)]
        let ident =
            unsafe { ffi::ALooper_pollOnce(ms, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
        if ident != LOOPER_IDENT {
            // Timeout, wake or error: nothing to read.
            return;
        }
        let (mono_now, boot_now) = (clock::now_us(), boottime_us());
        loop {
            let n = self.read_batch();
            for e in &self.events[..n] {
                // SAFETY: every motion event fills `data[0..4]` with floats (rotation vector:
                // x, y, z, w; accelerations: x, y, z), and reading any `f32` bit pattern is
                // sound.
                #[allow(unsafe_code)]
                let d = unsafe { e.__bindgen_anon_1.__bindgen_anon_1.data };
                let reading = match e.type_ {
                    ffi::ASENSOR_TYPE_GAME_ROTATION_VECTOR => {
                        Reading::Rotation([d[0], d[1], d[2], d[3]])
                    }
                    ffi::ASENSOR_TYPE_LINEAR_ACCELERATION => Reading::Linear([d[0], d[1], d[2]]),
                    ffi::ASENSOR_TYPE_ACCELEROMETER => Reading::Accel([d[0], d[1], d[2]]),
                    _ => continue,
                };
                out(reading, sensor_time_us(e.timestamp, mono_now, boot_now));
            }
            if n < BATCH {
                break;
            }
        }
    }
}

impl Drop for NdkSensors {
    fn drop(&mut self) {
        self.disable();
        if !self.queue.is_null() {
            // SAFETY: `queue` was created on `manager` in `open` and is not used after this.
            #[allow(unsafe_code)]
            unsafe {
                ffi::ASensorManager_destroyEventQueue(self.manager, self.queue);
            }
        }
    }
}
