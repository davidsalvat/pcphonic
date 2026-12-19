//! Splitting the cable test's delay (own-driver plan, stage 1, Task 1.1).
//!
//! The cable test writes a chirp into "CABLE Input" and finds it on "CABLE Output". For one chirp
//! it knows four PC times (all on the WASAPI QPC clock):
//!
//! - `written_us`: the chirp's first sample was handed to the render stream;
//! - `render_latency_us`: what the render stream reports it adds after that (cpal's
//!   `playback − callback`: the queued frames plus `GetStreamLatency`);
//! - `captured_us`: the capture stream's timestamp for that sample (`GetBuffer`'s QPC position,
//!   "when it was recorded" by the cable's capture side);
//! - `delivered_us`: when the capture callback that carried it ran.
//!
//! So `captured − written` (the "raw" figure of every earlier report) already stops at the
//! capture timestamp: it is our render stream plus VB-CABLE's own buffer, and the reading app's
//! buffer comes on top of it (`delivered − captured`).

/// One chirp's delay, split by stage (microseconds; negative only if timestamps disagree).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CableSplit {
    /// Our render stream, as it reports itself.
    pub render_us: i64,
    /// From the render stream's estimated play time to the capture timestamp: VB-CABLE.
    pub cable_us: i64,
    /// From the capture timestamp to the reading app's callback: the reader's own buffer.
    pub reader_us: i64,
    /// Written → capture timestamp (`render_us + cable_us`): the "raw" figure.
    pub to_capture_us: i64,
    /// Written → the reading app has it (`to_capture_us + reader_us`).
    pub to_reader_us: i64,
}

/// Splits one chirp's delay from its four times (see the module docs).
pub fn split(
    written_us: u64,
    render_latency_us: u64,
    captured_us: u64,
    delivered_us: u64,
) -> CableSplit {
    let signed = |a: u64, b: u64| i64::try_from(i128::from(a) - i128::from(b)).unwrap_or(0);
    let to_capture_us = signed(captured_us, written_us);
    let render_us = i64::try_from(render_latency_us).unwrap_or(i64::MAX);
    let reader_us = signed(delivered_us, captured_us);
    CableSplit {
        render_us,
        cable_us: to_capture_us.saturating_sub(render_us),
        reader_us,
        to_capture_us,
        to_reader_us: to_capture_us.saturating_add(reader_us),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_render_cable_and_reader() {
        // Written at 1.000 s, render reports 45 ms, captured at 1.100 s, delivered at 1.108 s.
        let s = split(1_000_000, 45_000, 1_100_000, 1_108_000);
        assert_eq!(
            s,
            CableSplit {
                render_us: 45_000,
                cable_us: 55_000,
                reader_us: 8_000,
                to_capture_us: 100_000,
                to_reader_us: 108_000,
            }
        );
    }

    #[test]
    fn disagreeing_timestamps_go_negative_instead_of_wrapping() {
        let s = split(1_000_000, 45_000, 1_030_000, 1_029_000);
        assert_eq!(s.cable_us, -15_000);
        assert_eq!(s.reader_us, -1_000);
        assert_eq!(s.to_reader_us, 29_000);
    }
}
