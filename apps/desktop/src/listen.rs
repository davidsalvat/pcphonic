//! Hidden `pcphonic-desktop listen`: the listening-test tools (spec phase 3 §8 3b.5).
//!
//! - `listen record --seconds <s> --label <text>` records "CABLE Output" (whatever `run` plays
//!   into VB-CABLE) into `target/measurements/listening/<label>.wav`, 16-bit mono 48 kHz. The
//!   label is only a file name: any other folder is refused.
//! - `listen prepare` matches every recording in that folder to −18 LUFS integrated (peaks never
//!   above −1 dBFS), and writes shuffled copies `A.wav`, `B.wav`… plus `key.json` saying which
//!   letter is which take, in the same folder.
//!
//! Nothing is ever played (spec ruling "no physical speakers"): the only device opened is the
//! VB-CABLE recording endpoint, and the user opens the letter files on their own device.
//! The recordings are the user's voice, which is personal data (spec ruling "personal data"):
//! they stay in the git-ignored `target/measurements/listening`, and only file names (never full
//! paths, which hold the Windows user name) are printed. Nothing about them is logged.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use cpal::traits::StreamTrait as _;
use pcphonic_proto::wire::SAMPLE_RATE;
use rtrb::RingBuffer;

use crate::cli::{ListenCommand, ListenRecordArgs};
use crate::devices::{self, Direction};
use crate::health::StreamHealth;
use crate::measure::{self, Block, Recorder};
use crate::paths;
use crate::voice_file;

/// Where takes and blind copies live: under the git-ignored `target/`, relative to the folder
/// the command runs in (the repository root).
pub const LISTENING_DIR: &str = "target/measurements/listening";
/// The level every take is matched to (spec §8 3b.5).
pub const TARGET_LUFS: f64 = -18.0;
/// No sample of a prepared copy goes above this.
pub const CEILING_DBFS: f64 = -1.0;
/// One letter per take, A to Z.
const MAX_TAKES: usize = 26;
/// Which letter is which take.
const KEY_FILE: &str = "key.json";
/// Label length: two characters at least, so a take never looks like a letter copy.
const LABEL_LEN: std::ops::RangeInclusive<usize> = 2..=40;
/// File names Windows reserves for devices (`nul.wav` is the null device, not a file).
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];
/// Recording ring: 10 s.
const RING_SAMPLES: usize = SAMPLE_RATE as usize * 10;
const RING_BLOCKS: usize = 4_096;
const POLL: Duration = Duration::from_millis(20);
const NO_INPUT_TIMEOUT: Duration = Duration::from_secs(3);
/// A take whose peak stays below this (−80 dBFS) is reported as silent.
const SILENT_PEAK: f32 = 1e-4;

/// Runs `listen record` or `listen prepare`.
pub fn run(action: &ListenCommand, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    let dir = Path::new(LISTENING_DIR);
    match action {
        ListenCommand::Record(args) => record(args, dir, stop),
        ListenCommand::Prepare => {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64)
                ^ u64::from(std::process::id()).rotate_left(32);
            let prepared = prepare(dir, seed)?;
            print_prepared(&prepared);
            Ok(())
        }
    }
}

/// Integrated loudness (BS.1770, gated) of 48 kHz mono `x`, LUFS; `None` for silence or audio
/// too short to measure.
fn integrated_lufs(x: &[f32]) -> Option<f64> {
    let mut m = ebur128::EbuR128::new(1, SAMPLE_RATE, ebur128::Mode::I).ok()?;
    m.add_frames_f32(x).ok()?;
    m.loudness_global().ok().filter(|l| l.is_finite())
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

/// Scales `x` to `target_lufs` integrated and returns the gain applied, dB. The gain is lowered
/// so that no sample ends above [`CEILING_DBFS`] (peak-limited by scaling down, never by
/// clipping or compression): a take with loud clicks ends below the target. Silence is left as
/// it is (gain 0 dB).
pub fn normalise(x: &mut [f32], target_lufs: f64) -> f64 {
    let p = peak(x);
    let Some(lufs) = integrated_lufs(x).filter(|_| p > 0.0) else {
        return 0.0;
    };
    let headroom_db = CEILING_DBFS - 20.0 * f64::from(p).log10();
    let gain_db = (target_lufs - lufs).min(headroom_db);
    let gain = 10f64.powf(gain_db / 20.0) as f32;
    let ceiling = 10f64.powf(CEILING_DBFS / 20.0) as f32;
    for v in x.iter_mut() {
        // The clamp only catches the last bit of float rounding at the peak.
        *v = (*v * gain).clamp(-ceiling, ceiling);
    }
    gain_db
}

/// A reproducible random order of `labels`, lettered `A`, `B`, … in that order. At most 26
/// labels are lettered (the callers refuse more).
pub fn shuffle(labels: &[String], seed: u64) -> Vec<(char, String)> {
    let mut state = seed;
    let mut order: Vec<String> = labels.to_vec();
    for i in (1..order.len()).rev() {
        let j = (splitmix64(&mut state) % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    ('A'..='Z').zip(order).collect()
}

/// SplitMix64: a small, well-mixed generator; good enough to hide the order from a listener.
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Whether `label` names a take: 2 to 40 ASCII letters, digits, `-` or `_`, starting with a
/// letter or digit, and not a name Windows reserves. No dots, slashes, drive letters or spaces,
/// so the take can only be a file directly in the listening folder.
fn valid_label(label: &str) -> bool {
    LABEL_LEN.contains(&label.len())
        && label.starts_with(|c: char| c.is_ascii_alphanumeric())
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !RESERVED.contains(&label.to_ascii_lowercase().as_str())
}

/// `<dir>/<label>.wav`, or an error for any label that is not a plain take name (so nothing is
/// ever written outside `dir`).
pub fn recording_path(dir: &Path, label: &str) -> anyhow::Result<PathBuf> {
    if !valid_label(label) {
        bail!(
            "the label must be 2 to 40 letters, digits, `-` or `_` (for example quiet-unp-on); \
             recordings always go in {LISTENING_DIR}"
        );
    }
    Ok(dir.join(format!("{label}.wav")))
}

/// `listen record`: "CABLE Output" for `args.seconds` (or until Ctrl+C) into
/// `<dir>/<label>.wav`. An existing take is never overwritten.
fn record(args: &ListenRecordArgs, dir: &Path, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    let path = recording_path(dir, &args.label)?;
    let name = paths::file_name(&path);
    if path.exists() {
        bail!("{name} already exists: choose another label, or delete it first");
    }
    // Only the VB-CABLE recording endpoint is opened: nothing is played anywhere.
    let host = cpal::default_host();
    let inputs = devices::list(&host, Direction::Input)?;
    let cap_name = devices::cable_capture(&devices::names(&inputs))?.to_owned();
    let dev =
        devices::take(inputs, &cap_name).context("the VB-CABLE recording device disappeared")?;
    let mix = devices::mix_config(&dev, Direction::Input)?;
    devices::check_rate(&cap_name, mix.sample_rate())?;

    let (samples_tx, mut samples_rx) = RingBuffer::<f32>::new(RING_SAMPLES);
    let (blocks_tx, mut blocks_rx) = RingBuffer::<Block>::new(RING_BLOCKS);
    let overflow = Arc::new(AtomicU64::new(0));
    let health = Arc::new(StreamHealth::default());
    let cfg = devices::low_latency_config(&mix);
    let recorder = Recorder::new(
        usize::from(cfg.channels),
        samples_tx,
        blocks_tx,
        Arc::clone(&overflow),
    );
    let stream = measure::build_input(&dev, &cfg, mix.sample_format(), recorder, &health)?;
    stream.play().context("cannot start recording")?;
    println!(
        "listen: recording \"{cap_name}\" for {} s into {name}. Read the text now; Ctrl+C stops early.",
        args.seconds
    );

    let target = args.seconds as usize * SAMPLE_RATE as usize;
    let mut take: Vec<f32> = Vec::with_capacity(target);
    let mut last_input = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) || take.len() >= target {
            break Ok(());
        }
        thread::sleep(POLL);
        // Only the samples are kept; the block timestamps are drained so their ring never fills.
        while blocks_rx.pop().is_ok() {}
        let before = take.len();
        while let Ok(s) = samples_rx.pop() {
            take.push(s);
        }
        if take.len() > before {
            last_input = Instant::now();
        } else if last_input.elapsed() > NO_INPUT_TIMEOUT {
            break Err(anyhow::anyhow!("no audio arrives from \"{cap_name}\""));
        }
        if let Some(kind) = health.fatal() {
            break Err(anyhow::anyhow!("the recording stream stopped ({kind})"));
        }
        if overflow.load(Ordering::Relaxed) > 0 {
            break Err(anyhow::anyhow!(
                "the recording fell behind (ring overflow); try again"
            ));
        }
    };
    drop(stream);
    result?;
    take.truncate(target);
    if take.is_empty() {
        bail!("nothing was recorded");
    }
    voice_file::write_mono_48k(&path, &take)?;
    let p = peak(&take);
    println!(
        "listen: wrote {name}: {:.1} s, peak {:.1} dBFS.",
        take.len() as f64 / f64::from(SAMPLE_RATE),
        20.0 * f64::from(p.max(1e-10)).log10()
    );
    if p < SILENT_PEAK {
        println!(
            "listen: the take is silent. Is `run` playing the phone into \"CABLE Input\", with \
             the phone's microphone on?"
        );
    }
    Ok(())
}

/// What `prepare` did to one take.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Prepared {
    /// The blind copy, `A.wav`…
    pub file: String,
    /// The take it comes from.
    pub label: String,
    /// The take's integrated loudness before, LUFS (`None`: silent).
    pub loudness_before_lufs: Option<f64>,
    /// Gain applied, dB.
    pub gain_db: f64,
    /// Lowered so the peak stays at −1 dBFS: the copy is quieter than −18 LUFS.
    pub peak_limited: bool,
}

/// `key.json`.
#[derive(Debug, serde::Serialize)]
struct Key<'a> {
    target_lufs: f64,
    ceiling_dbfs: f64,
    seed: u64,
    files: &'a [Prepared],
}

/// The takes in `dir`: every `<label>.wav` whose label is valid (so the one-letter blind copies
/// are not takes), sorted by label.
fn takes(dir: &Path) -> anyhow::Result<Vec<String>> {
    let entries = std::fs::read_dir(dir).with_context(|| {
        format!("{LISTENING_DIR} does not exist yet: record takes with `listen record` first")
    })?;
    let mut labels = Vec::new();
    for entry in entries {
        let path = entry.context("cannot list the listening folder")?.path();
        let is_wav = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && is_wav
            && path.is_file()
            && valid_label(stem)
        {
            labels.push(stem.to_owned());
        }
    }
    labels.sort();
    Ok(labels)
}

/// `listen prepare` on `dir`: every take normalised and written as a shuffled letter copy, plus
/// `key.json`. Old letter copies are removed first, so a smaller set never leaves stale ones.
/// The takes themselves are only read.
pub fn prepare(dir: &Path, seed: u64) -> anyhow::Result<Vec<Prepared>> {
    let labels = takes(dir)?;
    if labels.len() < 2 {
        bail!(
            "{LISTENING_DIR} has {} take(s); a blind comparison needs at least 2",
            labels.len()
        );
    }
    if labels.len() > MAX_TAKES {
        bail!(
            "{LISTENING_DIR} has {} takes; at most {MAX_TAKES} fit the letters A to Z",
            labels.len()
        );
    }
    for c in 'A'..='Z' {
        let old = dir.join(format!("{c}.wav"));
        match std::fs::remove_file(&old) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("cannot remove the old {c}.wav")),
        }
    }
    let mut prepared = Vec::with_capacity(labels.len());
    // One take in memory at a time.
    for (letter, label) in shuffle(&labels, seed) {
        let mut x = voice_file::read_mono_48k(&dir.join(format!("{label}.wav")))?;
        let before = integrated_lufs(&x);
        let gain_db = normalise(&mut x, TARGET_LUFS);
        let file = format!("{letter}.wav");
        voice_file::write_mono_48k(&dir.join(&file), &x)?;
        prepared.push(Prepared {
            file,
            label,
            loudness_before_lufs: before,
            gain_db,
            peak_limited: before.is_some_and(|l| gain_db < TARGET_LUFS - l - 0.05),
        });
    }
    let key = Key {
        target_lufs: TARGET_LUFS,
        ceiling_dbfs: CEILING_DBFS,
        seed,
        files: &prepared,
    };
    let json = serde_json::to_vec_pretty(&key).context("cannot encode key.json")?;
    paths::write_atomic(&dir.join(KEY_FILE), &json)?;
    Ok(prepared)
}

/// The per-take levels in label order (which says nothing about the letters), then where the
/// files are and how to listen.
fn print_prepared(prepared: &[Prepared]) {
    let mut by_label: Vec<&Prepared> = prepared.iter().collect();
    by_label.sort_by(|a, b| a.label.cmp(&b.label));
    for p in by_label {
        match p.loudness_before_lufs {
            None => println!("listen: {}: silent, left as it is", p.label),
            Some(l) if p.peak_limited => println!(
                "listen: {}: {l:.1} LUFS, {:+.1} dB (held back by its peaks: {:.1} dB under the \
                 target)",
                p.label,
                p.gain_db,
                TARGET_LUFS - l - p.gain_db
            ),
            Some(l) => println!("listen: {}: {l:.1} LUFS, {:+.1} dB", p.label, p.gain_db),
        }
    }
    let last = prepared.last().map_or_else(String::new, |p| p.file.clone());
    println!(
        "listen: wrote A.wav to {last} and {KEY_FILE} in {LISTENING_DIR}. Copy the letter files \
         to your own phone or headphones, listen and rank them, and only then open {KEY_FILE}. \
         Nothing was played here."
    );
}
#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn loudness(x: &[f32]) -> f64 {
        let mut m = ebur128::EbuR128::new(1, 48_000, ebur128::Mode::I).expect("ebur128");
        m.add_frames_f32(x).expect("frames");
        m.loudness_global().expect("loudness")
    }

    /// A 1 kHz tone with a slow tremolo, peak `peak`, `secs` long.
    fn tone(peak: f32, secs: usize) -> Vec<f32> {
        (0..RATE * secs)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let env = 0.6 + 0.4 * (std::f32::consts::TAU * 2.0 * t).sin();
                peak * env * (std::f32::consts::TAU * 1_000.0 * t).sin()
            })
            .collect()
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    #[test]
    fn normalise_hits_minus_18() {
        for level in [0.01f32, 0.05, 0.3] {
            let mut x = tone(level, 5);
            let before = loudness(&x);
            let gain = normalise(&mut x, -18.0);
            let after = loudness(&x);
            assert!((after - -18.0).abs() < 0.1, "{level}: {after} LUFS");
            assert!(
                (gain - (-18.0 - before)).abs() < 0.1,
                "{level}: gain {gain}"
            );
        }
    }

    #[test]
    fn normalise_never_exceeds_ceiling() {
        // Short clicks on a quiet bed: the loudness gain would push them far above full scale.
        let mut x = tone(0.002, 5);
        for i in (0..x.len()).step_by(RATE / 2) {
            x[i] = 0.9;
        }
        let gain = normalise(&mut x, -18.0);
        let ceiling = 10f32.powf(-1.0 / 20.0);
        assert!(peak(&x) <= ceiling + 1e-6, "peak {}", peak(&x));
        assert!((f64::from(peak(&x)) - f64::from(ceiling)).abs() < 1e-4);
        assert!(gain < 1.0, "gain {gain}");
        assert!(loudness(&x) < -18.5);
    }

    #[test]
    fn normalise_leaves_silence_alone() {
        let mut x = vec![0.0f32; RATE];
        assert_eq!(normalise(&mut x, -18.0), 0.0);
        assert!(x.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let labels: Vec<String> = ["quiet-unp-on", "quiet-unp-off", "fan-vc-on", "fan-vc-off"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let mut orders = std::collections::HashSet::new();
        for seed in 0..32 {
            let pairs = shuffle(&labels, seed);
            let letters: Vec<char> = pairs.iter().map(|(c, _)| *c).collect();
            assert_eq!(letters, vec!['A', 'B', 'C', 'D']);
            let mut got: Vec<String> = pairs.iter().map(|(_, l)| l.clone()).collect();
            orders.insert(got.clone());
            got.sort();
            let mut want = labels.clone();
            want.sort();
            assert_eq!(got, want, "seed {seed}");
            assert_eq!(shuffle(&labels, seed), pairs, "same seed, same order");
        }
        assert!(
            orders.len() > 8,
            "only {} orders over 32 seeds",
            orders.len()
        );
        assert!(shuffle(&[], 1).is_empty());
    }

    #[test]
    fn prepare_writes_blind_copies_and_a_key() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (label, level) in [("quiet-on", 0.02f32), ("quiet-off", 0.1), ("fan-on", 0.3)] {
            voice_file::write_mono_48k(&dir.join(format!("{label}.wav")), &tone(level, 4)).unwrap();
        }
        // A stale copy from an earlier, larger set, and files that are not takes.
        voice_file::write_mono_48k(&dir.join("E.wav"), &tone(0.1, 1)).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let originals: std::collections::HashMap<String, Vec<u8>> =
            ["quiet-on", "quiet-off", "fan-on"]
                .iter()
                .map(|l| {
                    (
                        (*l).to_owned(),
                        std::fs::read(dir.join(format!("{l}.wav"))).unwrap(),
                    )
                })
                .collect();
        for seed in [7, 8] {
            let prepared = prepare(dir, seed).unwrap();
            let files: Vec<&str> = prepared.iter().map(|p| p.file.as_str()).collect();
            assert_eq!(files, ["A.wav", "B.wav", "C.wav"]);
            assert!(!dir.join("E.wav").exists());
            for p in &prepared {
                let x = voice_file::read_mono_48k(&dir.join(&p.file)).unwrap();
                let l = loudness(&x);
                assert!((l - TARGET_LUFS).abs() < 0.2, "{}: {l} LUFS", p.label);
                assert!(!p.peak_limited);
                // The take itself is untouched.
                let take = std::fs::read(dir.join(format!("{}.wav", p.label))).unwrap();
                assert_eq!(take, originals[&p.label]);
            }
            let key: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join(KEY_FILE)).unwrap()).unwrap();
            let mut labels: Vec<&str> = key["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["label"].as_str().unwrap())
                .collect();
            labels.sort_unstable();
            assert_eq!(labels, ["fan-on", "quiet-off", "quiet-on"]);
            assert_eq!(key["target_lufs"], -18.0);
            assert_eq!(key["seed"], seed);
        }
    }

    #[test]
    fn prepare_needs_two_to_twenty_six_takes() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(prepare(&tmp.path().join("missing"), 1).is_err());
        voice_file::write_mono_48k(&tmp.path().join("only-one.wav"), &tone(0.1, 1)).unwrap();
        assert!(prepare(tmp.path(), 1).is_err());
        for i in 0..26 {
            voice_file::write_mono_48k(&tmp.path().join(format!("t{i:02}.wav")), &[0.1; 480])
                .unwrap();
        }
        assert!(prepare(tmp.path(), 1).is_err(), "27 takes");
        assert!(!tmp.path().join(KEY_FILE).exists());
    }

    #[test]
    fn record_refuses_paths_outside_listening_folder() {
        let dir = Path::new("target/measurements/listening");
        for bad in [
            "../x",
            "..",
            "a/b",
            "a\\b",
            "C:\\Users\\x\\take",
            "C:take",
            "/etc/take",
            ".hidden",
            "take.wav",
            "",
            "A",
            "con",
            "nul",
            "lpt1",
            "x y",
            &"a".repeat(41),
        ] {
            assert!(recording_path(dir, bad).is_err(), "{bad:?} accepted");
        }
        for good in ["quiet-unp-on", "fan_VC_off", "t2"] {
            let p = recording_path(dir, good).expect(good);
            assert_eq!(p.parent(), Some(dir));
            assert_eq!(
                p.file_name().and_then(|n| n.to_str()),
                Some(&*format!("{good}.wav"))
            );
        }
    }
}
