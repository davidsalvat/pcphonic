//! The phone's monotonic clock in microseconds.
//!
//! Capture timestamps (from AAudio, `CLOCK_MONOTONIC`), the send time stamped on every audio
//! frame and the `t1`/`t2` of clock-sync pongs must all come from this one clock, otherwise the
//! PC's per-stage latency breakdown is meaningless.

/// Microseconds of `CLOCK_MONOTONIC`, the clock AAudio timestamps use.
///
/// Real-time safe: `clock_gettime(CLOCK_MONOTONIC)` is served from the vDSO on Android (no
/// kernel entry, no lock, no allocation).
#[cfg(target_os = "android")]
pub fn now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `clock_gettime` only writes into the `timespec` we own and pass by exclusive
    // reference; `CLOCK_MONOTONIC` is always available on Linux/Android. This is the only way to
    // read the absolute monotonic clock that AAudio timestamps use (`std::time::Instant` hides
    // its value).
    #[allow(unsafe_code)]
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return 0;
    }
    let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nanos = u64::try_from(ts.tv_nsec).unwrap_or(0);
    secs * 1_000_000 + nanos / 1_000
}

/// Host builds (tests): microseconds since the first call in this process.
#[cfg(not(target_os = "android"))]
pub fn now_us() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed();
    u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_monotonic() {
        let a = now_us();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = now_us();
        assert!(b >= a + 1_000, "{a} {b}");
    }
}
