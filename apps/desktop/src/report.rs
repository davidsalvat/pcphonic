//! Per-second report: console line, CSV row and the end-of-session summary.

use pcphonic_engine::Percentiles;

/// One reporting interval (normally one second).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Snapshot {
    /// Seconds since the binary started.
    pub elapsed_s: f64,
    /// A phone session is active.
    pub connected: bool,
    pub capture_to_send: Percentiles,
    pub network: Percentiles,
    pub jitter_wait: Percentiles,
    pub output: Percentiles,
    pub total: Percentiles,
    /// Counters for this interval only.
    pub received: u64,
    pub lost: u64,
    pub late: u64,
    pub duplicate: u64,
    pub silence_frames: u64,
    pub frames_shed: u64,
    pub resyncs: u64,
    pub samples_dropped: u64,
    pub samples_duplicated: u64,
    pub ignored: u64,
    pub ring_full: u64,
    /// Jitter-buffer depth at the end of the interval.
    pub depth_frames: u64,
    /// Phone system clock vs PC clock.
    pub drift_clock_ppm: Option<f64>,
    /// Phone audio clock (received samples) vs PC clock.
    pub drift_audio_ppm: Option<f64>,
    /// Phone audio clock vs the VB-CABLE clock (buffer depth and corrections).
    pub drift_buffer_ppm: Option<f64>,
    /// Round trip of the clock-sync sample in use (its error bound).
    pub clock_rtt_us: Option<i64>,
    /// Adaptive jitter-buffer target at the end of the interval, in frames.
    pub target_frames: u64,
    /// Whole frames skipped inside pauses to drain excess delay (not dropouts).
    pub frames_skipped_quiet: u64,
    /// QUIC's own round-trip estimate on the streaming connection (comparison only; the clock
    /// sync uses its own pings). Unknown over the phase-1 transport.
    pub quic_rtt_us: Option<i64>,
}

pub const CSV_HEADER: &str = "elapsed_s,connected,\
capture_to_send_count,capture_to_send_p50_us,capture_to_send_p95_us,capture_to_send_p99_us,capture_to_send_max_us,\
network_count,network_p50_us,network_p95_us,network_p99_us,network_max_us,\
jitter_wait_count,jitter_wait_p50_us,jitter_wait_p95_us,jitter_wait_p99_us,jitter_wait_max_us,\
output_count,output_p50_us,output_p95_us,output_p99_us,output_max_us,\
total_count,total_p50_us,total_p95_us,total_p99_us,total_max_us,\
received,lost,late,duplicate,silence_frames,frames_shed,resyncs,samples_dropped,samples_duplicated,\
ignored,ring_full,depth_frames,drift_clock_ppm,drift_audio_ppm,drift_buffer_ppm,clock_rtt_us,\
target_frames,frames_skipped_quiet,quic_rtt_us";

fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

fn ppm(v: Option<f64>) -> String {
    v.map_or_else(|| "--".to_owned(), |v| format!("{v:+.1}"))
}

fn loss_pct(received: u64, lost: u64) -> f64 {
    let produced = received + lost;
    if produced == 0 {
        0.0
    } else {
        lost as f64 * 100.0 / produced as f64
    }
}

/// One console line per interval.
pub fn line(p: &Snapshot) -> String {
    let t = p.elapsed_s;
    if !p.connected && p.received == 0 {
        return format!("[{t:>6.0}s] waiting for phone (Ctrl+C to stop)");
    }
    let rtt = p
        .clock_rtt_us
        .map_or_else(|| "--".to_owned(), |r| format!("{:.1}", r as f64 / 1000.0));
    format!(
        "[{t:>6.0}s] total p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms | p50 cap {:.1} net {:.1} \
         jit {:.1} out {:.1} ms | recv {} lost {} ({:.2}%) late {} silence {} shed {} resync {} \
         | corr -{}/+{} skip {} | depth {} target {} | drift clk {} audio {} buf {} ppm | sync rtt {rtt} ms",
        ms(p.total.p50_us),
        ms(p.total.p95_us),
        ms(p.total.p99_us),
        ms(p.total.max_us),
        ms(p.capture_to_send.p50_us),
        ms(p.network.p50_us),
        ms(p.jitter_wait.p50_us),
        ms(p.output.p50_us),
        p.received,
        p.lost,
        loss_pct(p.received, p.lost),
        p.late,
        p.silence_frames,
        p.frames_shed,
        p.resyncs,
        p.samples_dropped,
        p.samples_duplicated,
        p.frames_skipped_quiet,
        p.depth_frames,
        p.target_frames,
        ppm(p.drift_clock_ppm),
        ppm(p.drift_audio_ppm),
        ppm(p.drift_buffer_ppm),
    )
}

/// One CSV row matching [`CSV_HEADER`]; unknown values are empty.
pub fn csv_row(p: &Snapshot) -> String {
    let opt_f = |v: Option<f64>| v.map_or_else(String::new, |v| format!("{v:.3}"));
    let mut cols: Vec<String> = vec![
        format!("{:.3}", p.elapsed_s),
        u8::from(p.connected).to_string(),
    ];
    for s in [
        &p.capture_to_send,
        &p.network,
        &p.jitter_wait,
        &p.output,
        &p.total,
    ] {
        cols.extend(
            [s.count, s.p50_us, s.p95_us, s.p99_us, s.max_us]
                .iter()
                .map(u64::to_string),
        );
    }
    cols.extend(
        [
            p.received,
            p.lost,
            p.late,
            p.duplicate,
            p.silence_frames,
            p.frames_shed,
            p.resyncs,
            p.samples_dropped,
            p.samples_duplicated,
            p.ignored,
            p.ring_full,
            p.depth_frames,
        ]
        .iter()
        .map(u64::to_string),
    );
    cols.push(opt_f(p.drift_clock_ppm));
    cols.push(opt_f(p.drift_audio_ppm));
    cols.push(opt_f(p.drift_buffer_ppm));
    cols.push(p.clock_rtt_us.map_or_else(String::new, |v| v.to_string()));
    cols.push(p.target_frames.to_string());
    cols.push(p.frames_skipped_quiet.to_string());
    cols.push(p.quic_rtt_us.map_or_else(String::new, |v| v.to_string()));
    cols.join(",")
}

/// Whole-session view of one stage, built from the per-second rows.
///
/// The engine's histograms are reset every second, so session percentiles are aggregates of
/// per-second percentiles: the median of the per-second p50s and the worst per-second p95/p99.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct StageSummary {
    pub frames: u64,
    pub mean_ms: f64,
    pub median_of_p50_ms: f64,
    pub worst_p95_ms: f64,
    pub worst_p99_ms: f64,
    pub max_ms: f64,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Summary {
    /// Seconds the binary ran.
    pub process_seconds: f64,
    /// Seconds with a phone session active (one per connected row): the base for the per-minute
    /// rates of the pass rule.
    pub connected_seconds: f64,
    pub capture_to_send: StageSummary,
    pub network: StageSummary,
    pub jitter_wait: StageSummary,
    pub output: StageSummary,
    pub total: StageSummary,
    /// Median of the per-second total p95s in the first and in the last minute with audio (the
    /// "no growing delay" check of the 30-minute run, spec §6.4).
    pub total_p95_first_minute_ms: Option<f64>,
    pub total_p95_last_minute_ms: Option<f64>,
    /// Worst per-second total p95 in the same minutes.
    pub total_p95_first_minute_worst_ms: Option<f64>,
    pub total_p95_last_minute_worst_ms: Option<f64>,
    pub received: u64,
    pub lost: u64,
    pub loss_pct: f64,
    pub late: u64,
    pub duplicate: u64,
    pub silence_frames: u64,
    pub silence_frames_per_minute: f64,
    pub frames_shed: u64,
    pub resyncs: u64,
    pub samples_dropped: u64,
    pub samples_duplicated: u64,
    pub ignored: u64,
    pub ring_full: u64,
    pub drift_clock_ppm: Option<f64>,
    pub drift_audio_ppm: Option<f64>,
    pub drift_buffer_ppm: Option<f64>,
    pub clock_rtt_us: Option<i64>,
    /// Mean adaptive target over the seconds with a phone (one row per second), in frames.
    pub target_frames_mean: f64,
    pub target_frames_max: u64,
    /// Seconds with a phone during which the target was above the configured base (the
    /// network was delivering audio in clumps).
    pub target_raised_seconds: f64,
    /// Whole frames skipped inside pauses to drain excess delay.
    pub frames_skipped_quiet: u64,
}

fn stage(rows: &[Snapshot], get: impl Fn(&Snapshot) -> Percentiles) -> StageSummary {
    let with_data: Vec<Percentiles> = rows.iter().map(&get).filter(|p| p.count > 0).collect();
    if with_data.is_empty() {
        return StageSummary::default();
    }
    let frames: u64 = with_data.iter().map(|p| p.count).sum();
    let sum: u64 = with_data.iter().map(|p| p.sum_us).sum();
    let mut p50s: Vec<u64> = with_data.iter().map(|p| p.p50_us).collect();
    p50s.sort_unstable();
    StageSummary {
        frames,
        mean_ms: ms(sum) / frames as f64,
        median_of_p50_ms: ms(p50s[p50s.len() / 2]),
        worst_p95_ms: ms(with_data.iter().map(|p| p.p95_us).max().unwrap_or(0)),
        worst_p99_ms: ms(with_data.iter().map(|p| p.p99_us).max().unwrap_or(0)),
        max_ms: ms(with_data.iter().map(|p| p.max_us).max().unwrap_or(0)),
    }
}

/// Aggregates the per-second rows of a session. `base_target` is the configured target.
pub fn summarize(rows: &[Snapshot], process_seconds: f64, base_target: u64) -> Summary {
    let sum = |get: fn(&Snapshot) -> u64| rows.iter().map(get).sum::<u64>();
    let audio: Vec<&Snapshot> = rows.iter().filter(|r| r.total.count > 0).collect();
    // (median, worst) of the per-second p95s.
    let minute_p95 = |part: &[&Snapshot]| {
        let mut v: Vec<u64> = part.iter().map(|r| r.total.p95_us).collect();
        v.sort_unstable();
        let worst = v.last().copied()?;
        Some((ms(v[v.len() / 2]), ms(worst)))
    };
    let (first, last) = match (audio.first(), audio.last()) {
        (Some(a), Some(b)) => {
            let first: Vec<&Snapshot> = audio
                .iter()
                .copied()
                .filter(|r| r.elapsed_s < a.elapsed_s + 60.0)
                .collect();
            let last: Vec<&Snapshot> = audio
                .iter()
                .copied()
                .filter(|r| r.elapsed_s > b.elapsed_s - 60.0)
                .collect();
            (minute_p95(&first), minute_p95(&last))
        }
        _ => (None, None),
    };
    let (first, first_worst) = (first.map(|m| m.0), first.map(|m| m.1));
    let (last, last_worst) = (last.map(|m| m.0), last.map(|m| m.1));
    let last_known = |get: fn(&Snapshot) -> Option<f64>| rows.iter().rev().find_map(get);
    // Losses and dropouts only count while a phone is connected: once it stops or goes silent
    // nothing is due, and idle time must not dilute the per-minute rate either.
    let connected_sum =
        |get: fn(&Snapshot) -> u64| rows.iter().filter(|r| r.connected).map(get).sum::<u64>();
    let connected_seconds = rows.iter().filter(|r| r.connected).count() as f64;
    let received = connected_sum(|r| r.received);
    let lost = connected_sum(|r| r.lost);
    let silence = connected_sum(|r| r.silence_frames);
    let connected_rows = || rows.iter().filter(|r| r.connected);
    let target_frames_mean = if connected_seconds > 0.0 {
        connected_sum(|r| r.target_frames) as f64 / connected_seconds
    } else {
        0.0
    };
    Summary {
        process_seconds,
        connected_seconds,
        capture_to_send: stage(rows, |r| r.capture_to_send),
        network: stage(rows, |r| r.network),
        jitter_wait: stage(rows, |r| r.jitter_wait),
        output: stage(rows, |r| r.output),
        total: stage(rows, |r| r.total),
        total_p95_first_minute_ms: first,
        total_p95_last_minute_ms: last,
        total_p95_first_minute_worst_ms: first_worst,
        total_p95_last_minute_worst_ms: last_worst,
        received,
        lost,
        loss_pct: loss_pct(received, lost),
        late: sum(|r| r.late),
        duplicate: sum(|r| r.duplicate),
        silence_frames: silence,
        silence_frames_per_minute: if connected_seconds > 0.0 {
            silence as f64 * 60.0 / connected_seconds
        } else {
            0.0
        },
        frames_shed: sum(|r| r.frames_shed),
        resyncs: sum(|r| r.resyncs),
        samples_dropped: sum(|r| r.samples_dropped),
        samples_duplicated: sum(|r| r.samples_duplicated),
        frames_skipped_quiet: sum(|r| r.frames_skipped_quiet),
        ignored: sum(|r| r.ignored),
        ring_full: sum(|r| r.ring_full),
        drift_clock_ppm: last_known(|r| r.drift_clock_ppm),
        drift_audio_ppm: last_known(|r| r.drift_audio_ppm),
        drift_buffer_ppm: last_known(|r| r.drift_buffer_ppm),
        clock_rtt_us: rows.iter().rev().find_map(|r| r.clock_rtt_us),
        target_frames_mean,
        target_frames_max: connected_rows().map(|r| r.target_frames).max().unwrap_or(0),
        target_raised_seconds: connected_rows()
            .filter(|r| r.target_frames > base_target)
            .count() as f64,
    }
}

/// Multi-line human summary printed on Ctrl+C.
pub fn summary_text(s: &Summary) -> String {
    let st = |name: &str, x: &StageSummary| {
        format!(
            "  {name:<16} frames {:>7}  mean {:>6.1}  median p50 {:>6.1}  worst p95 {:>6.1}  \
             worst p99 {:>6.1}  max {:>6.1} ms\n",
            x.frames, x.mean_ms, x.median_of_p50_ms, x.worst_p95_ms, x.worst_p99_ms, x.max_ms
        )
    };
    let opt_ms = |v: Option<f64>| v.map_or_else(|| "--".to_owned(), |v| format!("{v:.1} ms"));
    let mut out = format!(
        "Session summary ({:.0} s, {:.0} s with a phone)\n",
        s.process_seconds, s.connected_seconds
    );
    out += &st("capture->send", &s.capture_to_send);
    out += &st("network", &s.network);
    out += &st("jitter wait", &s.jitter_wait);
    out += &st("output", &s.output);
    out += &st("TOTAL", &s.total);
    out += &format!(
        "  total p95 (median of the per-second p95s) first minute {} / last minute {} | worst \
         {} / {}\n",
        opt_ms(s.total_p95_first_minute_ms),
        opt_ms(s.total_p95_last_minute_ms),
        opt_ms(s.total_p95_first_minute_worst_ms),
        opt_ms(s.total_p95_last_minute_worst_ms)
    );
    out += &format!(
        "  received {} lost {} ({:.2}%) late {} duplicate {} silence {} ({:.2}/min) shed {} \
         resyncs {} ignored {} ring full {}\n",
        s.received,
        s.lost,
        s.loss_pct,
        s.late,
        s.duplicate,
        s.silence_frames,
        s.silence_frames_per_minute,
        s.frames_shed,
        s.resyncs,
        s.ignored,
        s.ring_full
    );
    out += &format!(
        "  drift corrections: {} samples dropped, {} duplicated | drift clk {} audio {} buf {} ppm\n  \
         buffer target: mean {:.1} frames, max {}, raised for {:.0} s, pauses shortened {} frames",
        s.samples_dropped,
        s.samples_duplicated,
        ppm(s.drift_clock_ppm),
        ppm(s.drift_audio_ppm),
        ppm(s.drift_buffer_ppm),
        s.target_frames_mean,
        s.target_frames_max,
        s.target_raised_seconds,
        s.frames_skipped_quiet
    );
    out
}

/// `YYYYMMDDTHHMMSSZ` for a Unix time, safe in file names.
pub fn utc_stamp(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    // Civil-from-days (H. Hinnant), valid for every date after 1970.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pct(p50: u64) -> Percentiles {
        Percentiles {
            count: 100,
            p50_us: p50,
            p95_us: p50 + 2_000,
            p99_us: p50 + 3_000,
            max_us: p50 + 4_000,
            sum_us: p50 * 100,
        }
    }

    fn sample() -> Snapshot {
        Snapshot {
            elapsed_s: 12.0,
            connected: true,
            capture_to_send: pct(2_000),
            network: pct(4_000),
            jitter_wait: pct(18_000),
            output: pct(15_000),
            total: pct(41_000),
            received: 100,
            lost: 1,
            depth_frames: 2,
            drift_clock_ppm: Some(3.25),
            drift_audio_ppm: None,
            drift_buffer_ppm: Some(-12.0),
            clock_rtt_us: Some(3_200),
            ..Snapshot::default()
        }
    }

    #[test]
    fn csv_row_has_header_column_count() {
        let cols = CSV_HEADER.split(',').count();
        assert!(cols > 20, "{CSV_HEADER}");
        assert_eq!(csv_row(&sample()).split(',').count(), cols);
        assert_eq!(csv_row(&Snapshot::default()).split(',').count(), cols);
        assert!(!csv_row(&sample()).contains('\n'));
    }

    #[test]
    fn line_shows_total_in_ms_and_loss() {
        let l = line(&sample());
        assert!(l.contains("41.0"), "{l}");
        assert!(l.contains("lost 1"), "{l}");
    }

    #[test]
    fn utc_stamp_known_dates() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(951_868_800), "20000301T000000Z");
        assert_eq!(utc_stamp(1_700_000_000), "20231114T221320Z");
    }

    #[test]
    fn summary_aggregates_rows() {
        let mut rows = Vec::new();
        for k in 0..120u64 {
            let mut r = sample();
            r.elapsed_s = k as f64;
            r.total = pct(40_000 + k * 10);
            r.silence_frames = u64::from(k == 5);
            rows.push(r);
        }
        let s = summarize(&rows, 120.0, 2);
        assert_eq!(s.received, 12_000);
        assert_eq!(s.lost, 120);
        assert!((s.loss_pct - 120.0 * 100.0 / 12_120.0).abs() < 1e-9);
        assert_eq!(s.total.frames, 12_000);
        assert!((s.total.worst_p95_ms - (40.0 + 1.19 + 2.0)).abs() < 1e-9);
        // First minute: k = 0..60, median k = 30, worst k = 59; last: k = 60..120.
        assert!((s.total_p95_first_minute_ms.unwrap() - (42.0 + 0.30)).abs() < 1e-9);
        assert!((s.total_p95_first_minute_worst_ms.unwrap() - (42.0 + 0.59)).abs() < 1e-9);
        assert!((s.total_p95_last_minute_ms.unwrap() - (42.0 + 0.90)).abs() < 1e-9);
        assert!((s.total_p95_last_minute_worst_ms.unwrap() - (42.0 + 1.19)).abs() < 1e-9);
        assert!((s.silence_frames_per_minute - 0.5).abs() < 1e-9);
        assert_eq!(s.drift_clock_ppm, Some(3.25));
        assert_eq!(s.drift_audio_ppm, None);
        assert!(summary_text(&s).contains("TOTAL"));
    }

    #[test]
    fn idle_rows_do_not_count_as_losses_or_time() {
        let mut rows = Vec::new();
        // 60 s connected with 2 silence frames, then 240 s after the phone left that still
        // counted losses before the engine fix: they must not weigh in either way.
        for k in 0..300u64 {
            let mut r = sample();
            r.elapsed_s = k as f64;
            r.silence_frames = u64::from(k == 10 || k == 20);
            if k >= 60 {
                r = Snapshot {
                    elapsed_s: k as f64,
                    connected: false,
                    lost: 100,
                    silence_frames: 100,
                    ..Snapshot::default()
                };
            }
            rows.push(r);
        }
        let s = summarize(&rows, 300.0, 2);
        assert!((s.process_seconds - 300.0).abs() < 1e-9);
        assert!((s.connected_seconds - 60.0).abs() < 1e-9);
        assert_eq!(s.lost, 60);
        assert_eq!(s.silence_frames, 2);
        assert!((s.silence_frames_per_minute - 2.0).abs() < 1e-9);
        assert!((s.loss_pct - 60.0 * 100.0 / 6_060.0).abs() < 1e-9);
        let json = serde_json::to_value(&s).unwrap();
        assert!(json.get("process_seconds").is_some());
        assert!(json.get("connected_seconds").is_some());
    }

    #[test]
    fn empty_session_summary_is_zero() {
        let s = summarize(&[], 0.0, 2);
        assert_eq!(s.total, StageSummary::default());
        assert_eq!(s.total_p95_first_minute_ms, None);
    }

    #[test]
    fn line_without_a_phone_says_waiting() {
        let l = line(&Snapshot::default());
        assert!(l.contains("waiting for phone"), "{l}");
    }

    #[test]
    fn target_and_skips_are_the_last_csv_columns_and_in_the_line() {
        let mut s = sample();
        s.target_frames = 11;
        assert!(
            CSV_HEADER.ends_with(",clock_rtt_us,target_frames,frames_skipped_quiet,quic_rtt_us"),
            "{CSV_HEADER}"
        );
        s.frames_skipped_quiet = 7;
        assert_eq!(csv_row(&s).rsplit(',').nth(2), Some("11"));
        assert_eq!(csv_row(&s).rsplit(',').nth(1), Some("7"));
        assert!(line(&s).contains("skip 7"), "{}", line(&s));
        assert!(line(&s).contains("target 11"), "{}", line(&s));
    }

    #[test]
    fn quic_rtt_is_the_last_csv_column_and_empty_when_unknown() {
        assert!(
            CSV_HEADER.ends_with(",frames_skipped_quiet,quic_rtt_us"),
            "{CSV_HEADER}"
        );
        let mut s = sample();
        s.quic_rtt_us = None;
        assert_eq!(csv_row(&s).rsplit(',').next(), Some(""));
        s.quic_rtt_us = Some(4_200);
        assert_eq!(csv_row(&s).rsplit(',').next(), Some("4200"));
        assert_eq!(
            csv_row(&s).split(',').count(),
            CSV_HEADER.split(',').count()
        );
    }
    #[test]
    fn summary_reports_the_adaptive_target() {
        let mut rows = Vec::new();
        for k in 0..120u64 {
            let mut r = sample();
            r.elapsed_s = k as f64;
            // 60 s at the base, 30 s raised to 12, then 30 s without a phone (not counted).
            r.target_frames = if k < 60 { 2 } else { 12 };
            r.connected = k < 90;
            rows.push(r);
        }
        let s = summarize(&rows, 120.0, 2);
        assert!(
            (s.target_frames_mean - 16.0 / 3.0).abs() < 1e-9,
            "{}",
            s.target_frames_mean
        );
        assert!((s.target_raised_seconds - 30.0).abs() < 1e-9);
        assert_eq!(s.target_frames_max, 12);
        assert!(summary_text(&s).contains("target"), "{}", summary_text(&s));
        let json = serde_json::to_value(&s).unwrap();
        assert!(json.get("target_frames_mean").is_some());
        assert!(json.get("target_raised_seconds").is_some());
    }

    #[test]
    fn summary_counts_quiet_frames_skipped() {
        let mut rows = Vec::new();
        for k in 0..10u64 {
            let mut r = sample();
            r.elapsed_s = k as f64;
            r.frames_skipped_quiet = 3;
            rows.push(r);
        }
        let s = summarize(&rows, 10.0, 2);
        assert_eq!(s.frames_skipped_quiet, 30);
        assert!(
            summary_text(&s).contains("pauses shortened 30"),
            "{}",
            summary_text(&s)
        );
    }
}
