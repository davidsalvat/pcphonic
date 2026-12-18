//! The local monotonic clock both sides stamp datagrams with (spec §4.4, §4.8).

use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// Monotonic microseconds of the local device. Must never go backwards; cheap enough to call
/// per datagram.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Microseconds since the first use of this clock in the process (from [`Instant`]).
pub fn monotonic_clock() -> Clock {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = *EPOCH.get_or_init(Instant::now);
    Arc::new(move || u64::try_from(epoch.elapsed().as_micros()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_clock_never_goes_back() {
        let c = monotonic_clock();
        let a = c();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = c();
        assert!(b > a);
        // Two clocks share the epoch.
        assert!(monotonic_clock()() >= b);
    }
}
