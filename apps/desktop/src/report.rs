//! Per-second report: console line, CSV row and the end-of-session summary.

use pcphonic_dsp::voice::{AutoReason, ProfileId, VoiceConfig};
use pcphonic_engine::{AutoSwitch, Percentiles};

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
    /// What the voice stage measured; `None` without it (`--voice off`, `udp-legacy`).
    pub voice: Option<VoiceSnapshot>,
}

/// The voice stage over one interval (spec §3): levels and gains of the last frame, timings of
/// the interval, counters for the interval only (except `delay_us`, the chain's fixed delay).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct VoiceSnapshot {
    /// Largest input sample of the interval, dBFS.
    pub in_peak_dbfs: f32,
    pub in_rms_dbfs: f32,
    pub in_clips: u64,
    pub vad: f32,
    pub gain_db: f32,
    pub deess_gr_db: f32,
    pub comp_gr_db: f32,
    pub lim_gr_db: f32,
    pub out_lufs_s: f32,
    pub proc_p99_us: u64,
    pub proc_max_us: u64,
    /// Frame arrival -> picked up by the voice thread, p99.
    pub wake_p99_us: u64,
    pub bypassed: u64,
    pub short: u64,
    pub late: u64,
    pub concealed: u64,
    pub gap_resets: u64,
    pub restarts: u64,
    pub ring_full: u64,
    pub saturated: u64,
    pub delay_us: u64,
    /// The active profile at the end of the interval (`None`: not published yet).
    pub profile: Option<ProfileId>,
    /// Phone sensor events that reached the stage, repeats removed.
    pub events: u64,
    /// Non-finite input samples replaced by 0 at the chain's entry.
    pub non_finite: u64,
    /// RMS of the speech frames of the last second, dBFS (the close-voice and quiet-voice meter);
    /// NaN without speech.
    pub speech_rms_dbfs: f32,
}

pub const CSV_HEADER: &str = "elapsed_s,connected,\
capture_to_send_count,capture_to_send_p50_us,capture_to_send_p95_us,capture_to_send_p99_us,capture_to_send_max_us,\
network_count,network_p50_us,network_p95_us,network_p99_us,network_max_us,\
jitter_wait_count,jitter_wait_p50_us,jitter_wait_p95_us,jitter_wait_p99_us,jitter_wait_max_us,\
output_count,output_p50_us,output_p95_us,output_p99_us,output_max_us,\
total_count,total_p50_us,total_p95_us,total_p99_us,total_max_us,\
received,lost,late,duplicate,silence_frames,frames_shed,resyncs,samples_dropped,samples_duplicated,\
ignored,ring_full,depth_frames,drift_clock_ppm,drift_audio_ppm,drift_buffer_ppm,clock_rtt_us,\
target_frames,frames_skipped_quiet,quic_rtt_us,\
voice_in_peak_dbfs,voice_in_rms_dbfs,voice_in_clips,voice_vad,voice_gain_db,voice_deess_gr_db,\
voice_comp_gr_db,voice_lim_gr_db,voice_out_lufs_s,voice_proc_p99_us,voice_proc_max_us,\
voice_wake_p99_us,voice_bypassed,voice_short,voice_late,voice_concealed,voice_gap_resets,\
voice_restarts,voice_ring_full,voice_saturated,voice_delay_us,voice_profile,voice_events,voice_non_finite,\
voice_speech_rms_dbfs";

/// The `voice_*` columns at the end of [`CSV_HEADER`] (empty without the voice stage).
const VOICE_COLUMN_COUNT: usize = 25;

/// The `voice_*` cells of one row, in [`CSV_HEADER`] order. A non-finite level is empty.
fn voice_cells(v: &VoiceSnapshot) -> [String; VOICE_COLUMN_COUNT] {
    let f = |x: f32, decimals: usize| {
        if x.is_finite() {
            format!("{x:.decimals$}")
        } else {
            String::new()
        }
    };
    [
        f(v.in_peak_dbfs, 2),
        f(v.in_rms_dbfs, 2),
        v.in_clips.to_string(),
        f(v.vad, 3),
        f(v.gain_db, 2),
        f(v.deess_gr_db, 2),
        f(v.comp_gr_db, 2),
        f(v.lim_gr_db, 2),
        f(v.out_lufs_s, 2),
        v.proc_p99_us.to_string(),
        v.proc_max_us.to_string(),
        v.wake_p99_us.to_string(),
        v.bypassed.to_string(),
        v.short.to_string(),
        v.late.to_string(),
        v.concealed.to_string(),
        v.gap_resets.to_string(),
        v.restarts.to_string(),
        v.ring_full.to_string(),
        v.saturated.to_string(),
        v.delay_us.to_string(),
        v.profile
            .map_or_else(String::new, |p| profile_name(p).to_owned()),
        v.events.to_string(),
        v.non_finite.to_string(),
        f(v.speech_rms_dbfs, 2),
    ]
}

/// The automatic profile switches of a session, for its JSON ([`auto_timeline`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoTimeline {
    /// The logged switches (the last [`pcphonic_engine::AUTO_LOG`]), oldest first.
    pub switches: Vec<TimedSwitch>,
    /// All the switches of the session, also those past the log.
    pub total: u64,
}

/// One automatic switch, `t_s` seconds after the session's start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedSwitch {
    pub t_s: f64,
    pub from: ProfileId,
    pub to: ProfileId,
    pub reason: AutoReason,
}

/// The stage's switch log as times from the session's start (`start_us`, PC clock); a switch
/// before it counts as 0.
pub fn auto_timeline(log: &[AutoSwitch], total: u64, start_us: u64) -> AutoTimeline {
    let switches = log
        .iter()
        .map(|s| TimedSwitch {
            t_s: s.at_ms.saturating_mul(1_000).saturating_sub(start_us) as f64 / 1e6,
            from: s.from,
            to: s.to,
            reason: s.reason,
        })
        .collect();
    AutoTimeline { switches, total }
}

/// The console line for one automatic switch: time from the session's start, from -> to, why.
pub fn auto_switch_line(s: &TimedSwitch) -> String {
    format!(
        "[{:>6.1}s] voice profile: {} -> {} ({})",
        s.t_s,
        profile_name(s.from),
        profile_name(s.to),
        s.reason.name()
    )
}

/// The session JSON's `voice` object: the chain's configuration (`profile` is the starting
/// profile), its worst per-second timings, its counters over the session, and under the
/// automatic profile (`auto`, `None` when off) its switches. `null` without the voice stage
/// (`--voice off`).
pub fn voice_summary(
    rows: &[Snapshot],
    cfg: Option<VoiceConfig>,
    auto: Option<&AutoTimeline>,
) -> serde_json::Value {
    let Some(cfg) = cfg else {
        return serde_json::Value::Null;
    };
    let voice: Vec<&VoiceSnapshot> = rows.iter().filter_map(|r| r.voice.as_ref()).collect();
    let max = |get: fn(&VoiceSnapshot) -> u64| voice.iter().map(|v| get(v)).max().unwrap_or(0);
    let sum = |get: fn(&VoiceSnapshot) -> u64| voice.iter().map(|v| get(v)).sum::<u64>();
    serde_json::json!({
        "profile": profile_name(cfg.profile),
        "less_delay": cfg.less_delay,
        "delay_us": voice.last().map_or(0, |v| v.delay_us),
        "proc_p99_worst_us": max(|v| v.proc_p99_us),
        "proc_max_us": max(|v| v.proc_max_us),
        "wake_p99_worst_us": max(|v| v.wake_p99_us),
        "concealed": sum(|v| v.concealed),
        "late": sum(|v| v.late),
        "gap_resets": sum(|v| v.gap_resets),
        "restarts": sum(|v| v.restarts),
        "ring_full": sum(|v| v.ring_full),
        "saturated": sum(|v| v.saturated),
        "events": sum(|v| v.events),
        "non_finite": sum(|v| v.non_finite),
        "auto": auto.is_some(),
        "auto_switches": auto.map_or_else(Vec::new, |a| a.switches.iter().map(|s| serde_json::json!({
            "t_s": s.t_s,
            "from": profile_name(s.from),
            "to": profile_name(s.to),
            "reason": s.reason.name(),
        })).collect()),
        "auto_switches_total": auto.map_or(0, |a| a.total),
    })
}

/// The profile's name on the command line.
pub fn profile_name(id: ProfileId) -> &'static str {
    match id {
        ProfileId::Ear => "ear",
        ProfileId::Hand => "hand",
        ProfileId::Table => "table",
        ProfileId::Far => "far",
    }
}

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
    // The voice stage adds its gain and the speech level; the rest of its figures are in the CSV.
    let voice = p.voice.map_or_else(String::new, |v| {
        let gain = if v.gain_db.is_finite() {
            format!("{:+.1}", v.gain_db)
        } else {
            "--".to_owned()
        };
        let speech = if v.speech_rms_dbfs.is_finite() {
            format!("{:.1}", v.speech_rms_dbfs)
        } else {
            "--".to_owned()
        };
        format!(" | voice gain {gain} dB speech {speech} dBFS")
    });
    format!(
        "[{t:>6.0}s] total p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms | p50 cap {:.1} net {:.1} \
         jit {:.1} out {:.1} ms | recv {} lost {} ({:.2}%) late {} silence {} shed {} resync {} \
         | corr -{}/+{} skip {} | depth {} target {} | drift clk {} audio {} buf {} ppm | sync rtt {rtt} ms{voice}",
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
    match &p.voice {
        Some(v) => cols.extend(voice_cells(v)),
        None => cols.extend(std::iter::repeat_n(String::new(), VOICE_COLUMN_COUNT)),
    }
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
    use pcphonic_engine::AUTO_LOG;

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

    /// The cell of column `name` in `row`.
    fn cell(row: &str, name: &str) -> String {
        let i = CSV_HEADER
            .split(',')
            .position(|h| h == name)
            .unwrap_or_else(|| panic!("no column {name}"));
        row.split(',').nth(i).unwrap().to_owned()
    }

    /// The phase-3 voice columns, in order (brief Task 6).
    const VOICE_COLUMNS: &str = "voice_in_peak_dbfs,voice_in_rms_dbfs,voice_in_clips,voice_vad,\
voice_gain_db,voice_deess_gr_db,voice_comp_gr_db,voice_lim_gr_db,voice_out_lufs_s,\
voice_proc_p99_us,voice_proc_max_us,voice_wake_p99_us,voice_bypassed,voice_short,voice_late,\
voice_concealed,voice_gap_resets,voice_restarts,voice_ring_full,voice_saturated,voice_delay_us,\
voice_profile,voice_events,voice_non_finite,voice_speech_rms_dbfs";

    fn voice_sample() -> VoiceSnapshot {
        VoiceSnapshot {
            in_peak_dbfs: -6.5,
            in_rms_dbfs: -38.25,
            in_clips: 3,
            vad: 0.875,
            gain_db: 14.5,
            deess_gr_db: 1.25,
            comp_gr_db: 2.5,
            lim_gr_db: 0.5,
            out_lufs_s: -18.5,
            proc_p99_us: 150,
            proc_max_us: 410,
            wake_p99_us: 300,
            bypassed: 4,
            short: 5,
            late: 6,
            concealed: 7,
            gap_resets: 8,
            restarts: 9,
            ring_full: 10,
            saturated: 0,
            delay_us: 11_000,
            profile: Some(ProfileId::Ear),
            events: 12,
            non_finite: 13,
            speech_rms_dbfs: -27.25,
        }
    }

    #[test]
    fn target_and_skips_are_csv_columns_and_in_the_line() {
        let mut s = sample();
        s.target_frames = 11;
        assert!(
            CSV_HEADER.contains(
                ",clock_rtt_us,target_frames,frames_skipped_quiet,quic_rtt_us,voice_in_peak_dbfs,"
            ),
            "{CSV_HEADER}"
        );
        s.frames_skipped_quiet = 7;
        assert_eq!(cell(&csv_row(&s), "target_frames"), "11");
        assert_eq!(cell(&csv_row(&s), "frames_skipped_quiet"), "7");
        assert!(line(&s).contains("skip 7"), "{}", line(&s));
        assert!(line(&s).contains("target 11"), "{}", line(&s));
    }

    #[test]
    fn quic_rtt_is_a_csv_column_and_empty_when_unknown() {
        let mut s = sample();
        s.quic_rtt_us = None;
        assert_eq!(cell(&csv_row(&s), "quic_rtt_us"), "");
        s.quic_rtt_us = Some(4_200);
        assert_eq!(cell(&csv_row(&s), "quic_rtt_us"), "4200");
        assert_eq!(
            csv_row(&s).split(',').count(),
            CSV_HEADER.split(',').count()
        );
    }

    #[test]
    fn voice_columns_are_appended_in_order() {
        assert!(
            CSV_HEADER.ends_with(&format!(",quic_rtt_us,{VOICE_COLUMNS}")),
            "{CSV_HEADER}"
        );
        let mut s = sample();
        s.voice = Some(voice_sample());
        let row = csv_row(&s);
        assert_eq!(row.split(',').count(), CSV_HEADER.split(',').count());
        let tail: Vec<&str> = row.rsplit(',').take(25).collect::<Vec<_>>();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        assert_eq!(
            tail,
            [
                "-6.50", "-38.25", "3", "0.875", "14.50", "1.25", "2.50", "0.50", "-18.50", "150",
                "410", "300", "4", "5", "6", "7", "8", "9", "10", "0", "11000", "ear", "12", "13",
                "-27.25"
            ]
        );
        // A profile not published yet is an empty cell.
        s.voice = Some(VoiceSnapshot {
            profile: None,
            ..voice_sample()
        });
        assert_eq!(cell(&csv_row(&s), "voice_profile"), "");
    }

    #[test]
    fn voice_columns_empty_without_voice() {
        let row = csv_row(&sample());
        assert_eq!(row.split(',').count(), CSV_HEADER.split(',').count());
        assert!(row.rsplit(',').take(25).all(str::is_empty), "{row}");
        assert_eq!(
            cell(&row, "quic_rtt_us"),
            "",
            "the column before is untouched"
        );
        assert!(!line(&sample()).contains("voice"), "{}", line(&sample()));
    }

    #[test]
    fn line_adds_the_voice_gain_and_speech_level() {
        let mut s = sample();
        s.voice = Some(voice_sample());
        let l = line(&s);
        assert!(
            l.ends_with(" | voice gain +14.5 dB speech -27.2 dBFS"),
            "{l}"
        );
        assert_eq!(l.matches("voice").count(), 1, "{l}");
        // Non-finite figures (no speech in the last second) never print NaN.
        s.voice = Some(VoiceSnapshot {
            gain_db: f32::NAN,
            speech_rms_dbfs: f32::NAN,
            ..voice_sample()
        });
        assert!(
            line(&s).ends_with(" | voice gain -- dB speech -- dBFS"),
            "{}",
            line(&s)
        );
    }

    #[test]
    fn voice_summary_aggregates_rows() {
        let cfg = VoiceConfig {
            profile: ProfileId::Table,
            less_delay: true,
            denoise: true,
        };
        let mut rows = Vec::new();
        for k in 0..10u64 {
            let mut r = sample();
            r.voice = Some(VoiceSnapshot {
                proc_p99_us: 100 + k,
                proc_max_us: 400 - k,
                wake_p99_us: 200 + 2 * k,
                delay_us: 1_000,
                ..voice_sample()
            });
            rows.push(r);
        }
        // A row without the stage (before it started) is ignored.
        rows.push(sample());
        let v = voice_summary(&rows, Some(cfg), None);
        assert_eq!(v["profile"], "table");
        assert_eq!(v["less_delay"], true);
        assert_eq!(v["delay_us"], 1_000);
        assert_eq!(v["proc_p99_worst_us"], 109);
        assert_eq!(v["proc_max_us"], 400);
        assert_eq!(v["wake_p99_worst_us"], 218);
        assert_eq!(v["concealed"], 70);
        assert_eq!(v["late"], 60);
        assert_eq!(v["gap_resets"], 80);
        assert_eq!(v["restarts"], 90);
        assert_eq!(v["ring_full"], 100);
        assert_eq!(v["saturated"], 0);
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(v["events"], 120);
        assert_eq!(v["non_finite"], 130);
        assert_eq!(keys.len(), 17, "{keys:?}");
        assert_eq!(v["auto"], false);
        assert_eq!(v["auto_switches"], serde_json::json!([]));
        assert_eq!(v["auto_switches_total"], 0);
        assert!(voice_summary(&rows, None, None).is_null(), "--voice off");
    }

    /// Under auto the JSON keeps the starting profile and the switches: time from the session's
    /// start, from, to and why, the last `AUTO_LOG` of them, plus how many there were in all.
    #[test]
    fn voice_summary_records_the_auto_switches() {
        let cfg = VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        };
        let start_us = 5_000_000;
        let log: Vec<AutoSwitch> = (0..AUTO_LOG as u64)
            .map(|k| AutoSwitch {
                at_ms: 5_000 + 2_500 * (k + 1),
                from: if k == 0 {
                    ProfileId::Hand
                } else {
                    ProfileId::Table
                },
                to: ProfileId::Table,
                reason: AutoReason::FaceDown,
            })
            .collect();
        let t = auto_timeline(&log, AUTO_LOG as u64 + 4, start_us);
        let v = voice_summary(&[sample()], Some(cfg), Some(&t));
        assert_eq!(v["profile"], "hand", "the starting profile");
        assert_eq!(v["auto"], true);
        assert_eq!(v["auto_switches_total"], AUTO_LOG + 4);
        let sw = v["auto_switches"].as_array().unwrap();
        assert_eq!(sw.len(), AUTO_LOG, "capped");
        assert_eq!(
            sw[0],
            serde_json::json!({"t_s": 2.5, "from": "hand", "to": "table", "reason": "face_down"})
        );
        assert_eq!(sw[AUTO_LOG - 1]["t_s"], 2.5 * AUTO_LOG as f64);
        // A switch logged before the session's start (another clock) never goes negative.
        let early = auto_timeline(&log[..1], 1, 60_000_000);
        assert_eq!(early.switches[0].t_s, 0.0);
    }

    /// Final review I2: each automatic switch gets one console line (Task 14 watches them).
    #[test]
    fn auto_switch_line_says_when_from_to_and_why() {
        let s = TimedSwitch {
            t_s: 12.34,
            from: ProfileId::Table,
            to: ProfileId::Far,
            reason: AutoReason::QuietOnTable,
        };
        assert_eq!(
            auto_switch_line(&s),
            "[  12.3s] voice profile: table -> far (quiet_on_table)"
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
