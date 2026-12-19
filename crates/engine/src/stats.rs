//! Lock-free latency histograms and counters, written from real-time callbacks and read elsewhere.

use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use pcphonic_dsp::voice::{AutoReason, ProfileId};

const BUCKETS: usize = 5_000;
const BUCKET_US: u64 = 100;

/// Summary of a histogram. Percentiles have 100 us resolution; the overflow bucket reports `max_us`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Percentiles {
    pub count: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    /// Sum of all recorded values (the mean is `sum_us / count`).
    pub sum_us: u64,
}

/// Fixed 5 000 buckets of 100 us (0..500 ms); the last bucket also holds everything above.
#[derive(Debug)]
pub struct Histogram {
    buckets: Box<[AtomicU64]>,
    count: AtomicU64,
    sum: AtomicU64,
    max: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self::new()
    }
}

impl Histogram {
    pub fn new() -> Self {
        Self {
            buckets: (0..BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            count: AtomicU64::new(0),
            sum: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }

    /// Records one value. Wait-free, no allocation.
    pub fn record(&self, us: u64) {
        let idx = ((us / BUCKET_US) as usize).min(BUCKETS - 1);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(us, Ordering::Relaxed);
        self.max.fetch_max(us, Ordering::Relaxed);
    }

    /// Summarizes everything recorded since the last `take` and starts over (per-interval reports).
    pub fn take(&self) -> Percentiles {
        self.summarize(true)
    }

    /// Summarizes everything recorded so far without clearing it (whole-session report).
    pub fn snapshot(&self) -> Percentiles {
        self.summarize(false)
    }

    fn summarize(&self, reset: bool) -> Percentiles {
        let read = |a: &AtomicU64| read(a, reset);
        let counts: Vec<u64> = self.buckets.iter().map(read).collect();
        let sum = read(&self.sum);
        let max = read(&self.max);
        read(&self.count);
        percentiles(&counts, BUCKET_US, sum, max)
    }
}

fn read(a: &AtomicU64, reset: bool) -> u64 {
    if reset {
        a.swap(0, Ordering::Relaxed)
    } else {
        a.load(Ordering::Relaxed)
    }
}

/// Percentiles of bucket `counts` of `bucket_us` each; the last bucket is the overflow and
/// reports `max`.
fn percentiles(counts: &[u64], bucket_us: u64, sum: u64, max: u64) -> Percentiles {
    let total: u64 = counts.iter().sum();
    if total == 0 {
        return Percentiles::default();
    }
    let last = counts.len() - 1;
    let at = |q: f64| {
        let rank = ((q * total as f64).ceil() as u64).clamp(1, total);
        let mut seen = 0;
        for (i, c) in counts.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return if i == last {
                    max
                } else {
                    (i as u64 * bucket_us).min(max)
                };
            }
        }
        max
    };
    Percentiles {
        count: total,
        p50_us: at(0.50),
        p95_us: at(0.95),
        p99_us: at(0.99),
        max_us: max,
        sum_us: sum,
    }
}

const SMALL_BUCKETS: usize = 128;
const SMALL_BUCKET_US: u64 = 25;

/// Fixed 128 buckets of 25 us (0..3.2 ms); the last bucket also holds everything above, and
/// the exact maximum is kept. For per-frame processing times, read once a second with
/// [`SmallHistogram::take`]. Small enough to live inline (no heap).
#[derive(Debug)]
pub struct SmallHistogram {
    buckets: [AtomicU64; SMALL_BUCKETS],
    sum: AtomicU64,
    max: AtomicU64,
}

impl Default for SmallHistogram {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            sum: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }
}

impl SmallHistogram {
    /// Records one value. Wait-free, no allocation.
    pub fn record(&self, us: u64) {
        let idx = ((us / SMALL_BUCKET_US) as usize).min(SMALL_BUCKETS - 1);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(us, Ordering::Relaxed);
        self.max.fetch_max(us, Ordering::Relaxed);
    }

    /// Summarizes everything recorded since the last `take` and starts over. Percentiles have
    /// 25 us resolution; the overflow bucket reports `max_us`.
    pub fn take(&self) -> Percentiles {
        let counts: [u64; SMALL_BUCKETS] = std::array::from_fn(|i| read(&self.buckets[i], true));
        let sum = read(&self.sum, true);
        let max = read(&self.max, true);
        percentiles(&counts, SMALL_BUCKET_US, sum, max)
    }
}

/// Stores `v` in an `f32`-as-bits atomic.
pub fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

/// Reads an `f32`-as-bits atomic.
pub fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// Automatic profile switches kept in [`VoiceStats::auto_log`].
pub const AUTO_LOG: usize = 16;

/// One automatic profile switch: when (PC clock, ms), from which profile to which, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSwitch {
    /// PC clock at the switch, ms (kept to 40 bits).
    pub at_ms: u64,
    pub from: ProfileId,
    pub to: ProfileId,
    pub reason: AutoReason,
}

impl AutoSwitch {
    /// `at_ms` (40 bits) << 24 | from << 16 | to << 8 | reason.
    fn pack(self) -> u64 {
        ((self.at_ms & ((1 << 40) - 1)) << 24)
            | (u64::from(self.from as u8) << 16)
            | (u64::from(self.to as u8) << 8)
            | u64::from(self.reason as u8)
    }

    fn unpack(v: u64) -> Option<Self> {
        let byte = |shift: u32| u8::try_from((v >> shift) & 0xFF).unwrap_or(u8::MAX);
        Some(Self {
            at_ms: v >> 24,
            from: ProfileId::from_u8(byte(16))?,
            to: ProfileId::from_u8(byte(8))?,
            reason: AutoReason::from_u8(byte(0))?,
        })
    }
}
/// What the voice stage measures (spec §3). Written only by the voice thread, read by the
/// stats loop; all relaxed atomics. `f32` values are stored as bits ([`store_f32`],
/// [`load_f32`]); every level is finite (floored at -120) except the two `*_1s` speech
/// figures, which are NaN when there was no speech in the last second.
#[derive(Debug)]
pub struct VoiceStats {
    /// Largest input sample magnitude (linear) since the last [`VoiceStats::take_in_peak`].
    /// Non-negative floats order like their bits, so it is kept with `fetch_max`.
    pub in_peak: AtomicU32,
    /// Input RMS of the last frame, dBFS.
    pub in_rms_dbfs: AtomicU32,
    /// RNNoise voice probability of the last frame (0 to 1).
    pub vad: AtomicU32,
    /// Leveler gain, dB.
    pub gain_db: AtomicU32,
    /// Largest gain reductions of the last frame, dB.
    pub deesser_gr_db: AtomicU32,
    pub comp_gr_db: AtomicU32,
    pub limiter_gr_db: AtomicU32,
    /// Short-term (3 s) output loudness, LUFS.
    pub out_lufs_s: AtomicU32,
    /// Input RMS (dBFS) over the frames with VAD >= 0.6 among the last 100 (1 s); NaN when
    /// none.
    pub speech_rms_dbfs_1s: AtomicU32,
    /// Share of clipped input samples in those same speech frames; NaN when none.
    pub speech_clip_ratio_1s: AtomicU32,
    /// Input samples at or above 32 700.
    pub in_clips: AtomicU64,
    /// Non-finite input samples replaced by 0 at the chain's entry.
    pub non_finite: AtomicU64,
    /// Frames processed with Original selected.
    pub bypassed: AtomicU64,
    /// Frames of another length than the chain's, passed through unprocessed.
    pub short: AtomicU64,
    /// Late or duplicate frames dropped by the stage.
    pub late: AtomicU64,
    /// Concealment frames the stage made for lost frames.
    pub concealed: AtomicU64,
    /// Gaps too long to conceal: the chain was reset.
    pub gap_resets: AtomicU64,
    /// Sequence restarts (the phone's counter jumped): the chain was reset.
    pub restarts: AtomicU64,
    /// Frames or sensor events dropped because the ring into the stage (ring A) was full.
    pub ring_full: AtomicU64,
    /// Phone sensor events (`MicEvent`) that reached the stage, repeats removed.
    pub events: AtomicU64,
    /// Output samples that saturated in the `i16` conversion.
    pub saturated: AtomicU64,
    /// The chain's fixed algorithmic delay, us (0 without the stage). Always > 0 with the stage
    /// (48 or 528 samples): the desktop stats loop uses it to tell the stage is there.
    pub delay_us: AtomicU64,
    /// Time to process one frame through the chain, us.
    pub process: SmallHistogram,
    /// Frame arrival on the PC -> the stage picked it up, us.
    pub wake: Histogram,
    /// The active voice profile: the `ProfileId` value + 1; 0 before the stage sets it.
    pub profile: AtomicU32,
    /// The last [`AUTO_LOG`] automatic profile switches, a ring packed as [`AutoSwitch`]: switch
    /// `k` is in slot `k % AUTO_LOG`, written before `auto_switches` passes `k`.
    pub auto_log: [AtomicU64; AUTO_LOG],
    /// Automatic profile switches so far (also those past the log).
    pub auto_switches: AtomicU64,
}

impl Default for VoiceStats {
    fn default() -> Self {
        let f = |v: f32| AtomicU32::new(v.to_bits());
        Self {
            in_peak: f(0.0),
            in_rms_dbfs: f(-120.0),
            vad: f(0.0),
            gain_db: f(0.0),
            deesser_gr_db: f(0.0),
            comp_gr_db: f(0.0),
            limiter_gr_db: f(0.0),
            out_lufs_s: f(-120.0),
            speech_rms_dbfs_1s: f(f32::NAN),
            speech_clip_ratio_1s: f(f32::NAN),
            in_clips: AtomicU64::new(0),
            non_finite: AtomicU64::new(0),
            bypassed: AtomicU64::new(0),
            short: AtomicU64::new(0),
            late: AtomicU64::new(0),
            concealed: AtomicU64::new(0),
            gap_resets: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
            ring_full: AtomicU64::new(0),
            events: AtomicU64::new(0),
            saturated: AtomicU64::new(0),
            delay_us: AtomicU64::new(0),
            process: SmallHistogram::default(),
            wake: Histogram::new(),
            profile: AtomicU32::new(0),
            auto_log: std::array::from_fn(|_| AtomicU64::new(0)),
            auto_switches: AtomicU64::new(0),
        }
    }
}

impl VoiceStats {
    /// The input peak since the last call (linear), and starts over.
    pub fn take_in_peak(&self) -> f32 {
        f32::from_bits(self.in_peak.swap(0, Ordering::Relaxed))
    }

    /// Raises the input peak to `peak` (linear) if it is larger. Ignores anything that is not
    /// a finite positive value, so the bit order stays the float order.
    pub fn raise_in_peak(&self, peak: f32) {
        if peak.is_finite() && peak > 0.0 {
            self.in_peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
    }

    /// Publishes the active profile (voice thread).
    pub fn set_profile(&self, id: ProfileId) {
        self.profile
            .store(u32::from(id as u8) + 1, Ordering::Relaxed);
    }

    /// The active profile; `None` before the stage set it.
    pub fn profile(&self) -> Option<ProfileId> {
        let v = self.profile.load(Ordering::Relaxed);
        v.checked_sub(1)
            .and_then(|p| u8::try_from(p).ok())
            .and_then(ProfileId::from_u8)
    }

    /// Records an automatic switch (voice thread only: one writer) in the ring of the last
    /// [`AUTO_LOG`], and counts it. No allocation, no lock.
    pub fn record_auto_switch(&self, s: AutoSwitch) {
        let n = self.auto_switches.load(Ordering::Relaxed);
        self.auto_log[ring_slot(n)].store(s.pack(), Ordering::Relaxed);
        // Release: a reader that sees the new count sees the slot.
        self.auto_switches.store(n + 1, Ordering::Release);
    }

    /// The last switches (at most [`AUTO_LOG`], oldest first) and how many there were in all.
    /// For the stats thread (allocates). A switch recorded during the read may replace the
    /// oldest entry, so a live read (the console lines) trusts only the newest ones.
    pub fn auto_switch_log(&self) -> (Vec<AutoSwitch>, u64) {
        let n = self.auto_switches.load(Ordering::Acquire);
        let kept = n.min(AUTO_LOG as u64);
        let log = (n - kept..n)
            .filter_map(|k| AutoSwitch::unpack(self.auto_log[ring_slot(k)].load(Ordering::Relaxed)))
            .collect();
        (log, n)
    }
}

/// The ring slot of switch number `k`.
fn ring_slot(k: u64) -> usize {
    // The remainder is below AUTO_LOG, so it fits a usize.
    (k % AUTO_LOG as u64) as usize
}

/// Clock offset (add to PC time to get phone time) in one atomic, so readers never see a torn
/// value/valid pair. `i64::MIN` means unknown.
#[derive(Debug)]
pub struct SharedOffset(AtomicI64);

impl Default for SharedOffset {
    fn default() -> Self {
        Self(AtomicI64::new(i64::MIN))
    }
}

impl SharedOffset {
    pub fn set(&self, offset_us: i64) {
        self.0.store(offset_us.max(i64::MIN + 1), Ordering::Relaxed);
    }

    /// Back to unknown (the phone changed or left).
    pub fn clear(&self) {
        self.0.store(i64::MIN, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<i64> {
        match self.0.load(Ordering::Relaxed) {
            i64::MIN => None,
            v => Some(v),
        }
    }
}

/// Everything the receiver measures. Shared as `Arc<Stats>`; all access is relaxed atomics.
#[derive(Debug, Default)]
pub struct Stats {
    /// Phone capture -> send (phone clock only).
    pub capture_to_send: Histogram,
    /// One-way network time, using the clock offset.
    pub network: Histogram,
    /// Arrival -> start of playout.
    pub jitter_wait: Histogram,
    /// Output latency reported by the audio device.
    pub output: Histogram,
    /// Sum of the four stages: capture -> sound leaves the device.
    pub total: Histogram,

    /// Valid audio datagrams received.
    pub received: AtomicU64,
    /// Frames given up on: a newer frame had already arrived, or the stream stalled for longer
    /// than the buffer can wait. A frame that is merely late (underrun) is not counted here.
    pub lost: AtomicU64,
    /// Frames that arrived after their turn.
    pub late: AtomicU64,
    pub duplicate: AtomicU64,
    /// Dropouts: frames played as silence (lost or waiting for a late stream) plus frames
    /// shed to recover from a burst.
    pub silence_frames: AtomicU64,
    /// Single samples removed by drift correction.
    pub samples_dropped: AtomicU64,
    /// Single samples repeated by drift correction.
    pub samples_duplicated: AtomicU64,
    /// Datagrams that were not usable (bad format, wrong frame size, too far ahead).
    pub ignored: AtomicU64,
    /// Jitter-buffer depth in frames, observed at the last audio callback.
    pub depth_frames: AtomicU64,
    /// Adaptive jitter-buffer target in frames, observed at the last audio callback: the base
    /// target on a regular stream, higher while the network delivers audio in clumps.
    pub target_frames: AtomicU64,
    /// Whole frames discarded to recover from a burst.
    pub frames_shed: AtomicU64,
    /// Whole frames skipped inside a pause to drain excess delay (not dropouts). Their samples
    /// are also counted in `samples_dropped`.
    pub frames_skipped_quiet: AtomicU64,
    /// Valid datagrams dropped because the ring to the audio thread was full.
    pub ring_full: AtomicU64,
    /// Clock offset between phone and PC, published by the network side for the audio side.
    pub offset: SharedOffset,
    /// Times a playing stream jumped and the jitter buffer had to re-anchor.
    pub resyncs: AtomicU64,
    /// Frames the phone has produced in the current stream, from its sequence numbers (highest
    /// seen minus first, plus one), so loss, lateness and underruns do not change it. 0 before
    /// the first frame; it falls back when the stream restarts (new session or counter jump).
    pub stream_frames: AtomicU64,
    /// The voice stage (all zero, `delay_us` 0, without it).
    pub voice: VoiceStats,
}

impl Stats {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_percentiles() {
        // The brief's 1..=1000 ms exceeds the 500 ms range, so values are k * 100 us here
        // (0.1..100 ms): p50 = 50 ms, p99 = 99 ms.
        let h = Histogram::new();
        for k in 1..=1000u64 {
            h.record(k * 100);
        }
        let p = h.snapshot();
        assert_eq!(p.count, 1000);
        assert!(p.p50_us.abs_diff(50_000) <= 100, "{p:?}");
        assert!(p.p95_us.abs_diff(95_000) <= 100, "{p:?}");
        assert!(p.p99_us.abs_diff(99_000) <= 100, "{p:?}");
        assert_eq!(p.max_us, 100_000);
        assert_eq!(p.sum_us, 100 * 1000 * 1001 / 2);
    }

    #[test]
    fn overflow_values_report_the_exact_max() {
        let h = Histogram::new();
        h.record(10_000);
        h.record(900_000);
        h.record(1_200_000);
        let p = h.take();
        assert_eq!(p.count, 3);
        assert_eq!(p.max_us, 1_200_000);
        assert_eq!(p.p99_us, 1_200_000);
        assert_eq!(h.take().count, 0, "take resets");
    }

    #[test]
    fn small_histogram_percentiles_and_overflow() {
        let h = SmallHistogram::default();
        for k in 1..=100u64 {
            h.record(k * 25);
        }
        h.record(10_000);
        let p = h.take();
        assert_eq!(p.count, 101);
        assert!(p.p50_us.abs_diff(1_250) <= 25, "{p:?}");
        assert!(p.p95_us.abs_diff(2_400) <= 25, "{p:?}");
        assert_eq!(p.max_us, 10_000, "overflow reports the exact max");
        assert_eq!(p.sum_us, 25 * 100 * 101 / 2 + 10_000);
        assert_eq!(h.take(), Percentiles::default(), "take resets");
    }

    #[test]
    fn voice_floats_and_peak() {
        let v = VoiceStats::default();
        assert!(load_f32(&v.speech_rms_dbfs_1s).is_nan());
        assert_eq!(v.delay_us.load(Ordering::Relaxed), 0);
        v.raise_in_peak(0.25);
        v.raise_in_peak(0.5);
        v.raise_in_peak(0.125);
        v.raise_in_peak(f32::NAN);
        assert_eq!(v.take_in_peak(), 0.5);
        assert_eq!(v.take_in_peak(), 0.0, "max since the last read");
        store_f32(&v.gain_db, -3.5);
        assert_eq!(load_f32(&v.gain_db), -3.5);
    }

    #[test]
    fn empty_histogram_is_all_zero() {
        assert_eq!(Histogram::new().take(), Percentiles::default());
    }

    #[test]
    fn active_profile_is_none_until_set() {
        let v = VoiceStats::default();
        assert_eq!(v.profile(), None);
        v.set_profile(ProfileId::Far);
        assert_eq!(v.profile(), Some(ProfileId::Far));
        v.set_profile(ProfileId::Ear);
        assert_eq!(v.profile(), Some(ProfileId::Ear));
    }

    #[test]
    fn auto_switch_log_keeps_the_last_entries_and_counts_all() {
        let v = VoiceStats::default();
        assert_eq!(v.auto_switch_log(), (Vec::new(), 0));
        let sw = |k: u64| AutoSwitch {
            at_ms: k * 1_000 + (1 << 39),
            from: ProfileId::Far,
            to: if k.is_multiple_of(2) {
                ProfileId::Ear
            } else {
                ProfileId::Table
            },
            reason: AutoReason::FaceDown,
        };
        for k in 0..AUTO_LOG as u64 + 5 {
            v.record_auto_switch(sw(k));
        }
        let (log, total) = v.auto_switch_log();
        assert_eq!(total, AUTO_LOG as u64 + 5);
        assert_eq!(log.len(), AUTO_LOG);
        for (k, e) in log.iter().enumerate() {
            assert_eq!(
                *e,
                sw(k as u64 + 5),
                "entry {k}: the last ones, oldest first"
            );
        }
        // Times beyond 40 bits of ms (35 years) wrap, never corrupt the other fields.
        let v = VoiceStats::default();
        let big = AutoSwitch {
            at_ms: u64::MAX,
            ..sw(0)
        };
        v.record_auto_switch(big);
        let (log, _) = v.auto_switch_log();
        assert_eq!(log[0].at_ms, (1 << 40) - 1);
        assert_eq!(
            (log[0].from, log[0].to, log[0].reason),
            (big.from, big.to, big.reason)
        );
    }
}
