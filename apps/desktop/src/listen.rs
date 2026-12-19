//! Hidden `pcphonic-desktop listen`: the listening-test tools (spec phase 3 §8 3b.5).
//!
//! - `listen record --seconds <s> --label <text>` records "CABLE Output" (whatever `run` plays
//!   into VB-CABLE) into `<folder>/<label>.wav`, 16-bit mono 48 kHz. The label is only a file
//!   name: any other folder is refused. A take stopped early with Ctrl+C is kept as
//!   `<label>-partial.wav`.
//! - `listen prepare` trims every take to the shortest one, brings them all to the same
//!   integrated loudness (−18 LUFS, or lower if one take's peaks would pass −1 dBFS), and writes
//!   shuffled copies `blind/A.wav`, `blind/B.wav`… plus `key/key.json` saying which letter is
//!   which take.
//!
//! The folder is `<repository>/target/measurements/listening`, found from the workspace root
//! (never from the current folder alone, so it is always under the git-ignored `target/`), or
//! the hidden `--dir`.
//!
//! Nothing is ever played (spec ruling "no physical speakers"): the only device opened is the
//! VB-CABLE recording endpoint, and the user opens the letter files on their own device.
//! The recordings are the user's voice, which is personal data (spec ruling "personal data"):
//! only file names and the folder relative to the repository are printed (never full paths,
//! which hold the Windows user name), and nothing about them is logged. Every file is written
//! to a temporary file first and then linked to a name that does not exist yet, so a take is
//! never overwritten and a crash never leaves a half-written one.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use cpal::traits::StreamTrait as _;
use pcphonic_proto::wire::SAMPLE_RATE;
use rtrb::RingBuffer;

use crate::cli::{ListenCommand, ListenPrepareArgs, ListenRecordArgs};
use crate::devices::{self, Direction};
use crate::health::StreamHealth;
use crate::measure::{self, Block, Recorder};
use crate::paths;
use crate::voice_file;

/// The listening folder, relative to the workspace root (under the git-ignored `target/`).
pub const LISTENING_DIR: &str = "target/measurements/listening";
/// The letter copies, inside the listening folder.
const BLIND_DIR: &str = "blind";
/// The key, inside the listening folder.
const KEY_DIR: &str = "key";
/// Which letter is which take.
const KEY_FILE: &str = "key.json";
/// Marks a take stopped early with Ctrl+C.
const PARTIAL_SUFFIX: &str = "-partial";
/// The level every take is matched to (spec §8 3b.5), unless peaks force a lower common level.
pub const TARGET_LUFS: f64 = -18.0;
/// No sample of a prepared copy goes above this.
pub const CEILING_DBFS: f64 = -1.0;
/// One letter per take, A to Z.
const MAX_TAKES: usize = 26;
/// The longest take `record` makes, and the longest `prepare` reads.
const MAX_TAKE_SECONDS: u32 = 600;
/// The largest take file `prepare` reads: 600 s of 16-bit mono 48 kHz is 57.6 MB.
const MAX_TAKE_BYTES: u64 = 60 * 1024 * 1024;
/// Fade-out at the end of a trimmed copy (10 ms), so the cut does not click.
const FADE_SAMPLES: usize = SAMPLE_RATE as usize / 100;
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

/// Where the takes are, and how to name that folder in messages (never a full path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub shown: String,
}

/// Runs `listen record` or `listen prepare` in `dir` (or the repository's listening folder).
pub fn run(
    dir: Option<&Path>,
    action: &ListenCommand,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir().context("cannot read the current folder")?;
    let exe = std::env::current_exe().ok();
    let folder = folder(dir, &cwd, exe.as_deref())?;
    match action {
        ListenCommand::Record(args) => record(args, &folder, stop),
        ListenCommand::Prepare(args) => {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64)
                ^ u64::from(std::process::id()).rotate_left(32);
            let prepared = prepare(&folder.path, seed, args)?;
            print_prepared(&prepared, &folder);
            Ok(())
        }
    }
}

/// The nearest folder at or above `start` whose `Cargo.toml` has a `[workspace]` section.
pub fn workspace_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|d| {
            std::fs::read_to_string(d.join("Cargo.toml"))
                .is_ok_and(|s| s.lines().any(|l| l.trim() == "[workspace]"))
        })
        .map(Path::to_path_buf)
}

/// The listening folder: `dir` when given, otherwise `<workspace root>/target/measurements/
/// listening`, the root found from `cwd` or else from the executable (which `cargo` builds under
/// the root's `target/`). Never a folder relative to `cwd` alone, which could fall outside the
/// git-ignored `target/`.
pub fn folder(dir: Option<&Path>, cwd: &Path, exe: Option<&Path>) -> anyhow::Result<Folder> {
    if let Some(d) = dir {
        return Ok(Folder {
            path: d.to_path_buf(),
            shown: "the folder given with --dir".to_owned(),
        });
    }
    let root = workspace_root(cwd)
        .or_else(|| exe.and_then(workspace_root))
        .context("cannot find the PCphonic repository: run this from inside it, or give --dir")?;
    Ok(Folder {
        path: root.join(LISTENING_DIR),
        shown: LISTENING_DIR.to_owned(),
    })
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

/// The loudest `x` can be brought to, at most `target_lufs`, with no sample above
/// [`CEILING_DBFS`]; `None` for silence.
fn reachable_lufs(x: &[f32], target_lufs: f64) -> Option<f64> {
    let p = peak(x);
    let lufs = integrated_lufs(x).filter(|_| p > 0.0)?;
    let headroom_db = CEILING_DBFS - 20.0 * f64::from(p).log10();
    Some(target_lufs.min(lufs + headroom_db))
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

fn is_partial(stem: &str) -> bool {
    stem.to_ascii_lowercase().ends_with(PARTIAL_SUFFIX)
}

/// `<dir>/<label>.wav`, or an error for any label that is not a plain take name (so nothing is
/// ever written outside `dir`). Labels ending in `-partial` are kept for takes cut short.
pub fn recording_path(dir: &Path, label: &str) -> anyhow::Result<PathBuf> {
    if !valid_label(label) {
        bail!(
            "the label must be 2 to 40 letters, digits, `-` or `_` (for example quiet-unp-on); \
             recordings always go in the listening folder"
        );
    }
    if is_partial(label) {
        bail!("labels ending in {PARTIAL_SUFFIX} are kept for takes stopped early");
    }
    Ok(dir.join(format!("{label}.wav")))
}

/// Writes `bytes` to `path`, which must not exist yet: first to a temporary file in the same
/// folder (created new, flushed to disk), then hard-linked to `path`, which fails rather than
/// replace an existing file. A crash leaves at most the temporary file, never a half-written
/// `path`. `rename` is not used because on Windows it replaces an existing file.
pub fn write_new(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let name = paths::file_name(path);
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create the folder for {name}"))?;
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        match std::fs::hard_link(&tmp, path) {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported && !path.exists() => {
                // A drive without hard links (FAT, exFAT): rename after a last check.
                std::fs::rename(&tmp, path)
            }
            other => other,
        }
    })();
    let _ = std::fs::remove_file(&tmp);
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("{name} already exists: nothing was overwritten")
        }
        Err(e) => Err(e).with_context(|| format!("cannot write {name}")),
    }
}

/// `listen record`: "CABLE Output" for `args.seconds` (or until Ctrl+C) into
/// `<folder>/<label>.wav`, or `<label>-partial.wav` when stopped early. An existing take is
/// never overwritten.
fn record(args: &ListenRecordArgs, folder: &Folder, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    let path = recording_path(&folder.path, &args.label)?;
    let partial = folder
        .path
        .join(format!("{}{PARTIAL_SUFFIX}.wav", args.label));
    for p in [&path, &partial] {
        if p.exists() {
            bail!(
                "{} already exists: choose another label, or delete it first",
                paths::file_name(p)
            );
        }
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
        "listen: recording \"{cap_name}\" for {} s into {} in {}. Read the text now; Ctrl+C \
         stops early.",
        args.seconds,
        paths::file_name(&path),
        folder.shown
    );

    let target = args.seconds.min(MAX_TAKE_SECONDS) as usize * SAMPLE_RATE as usize;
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
    let cut_short = take.len() < target;
    take.truncate(target);
    if take.is_empty() {
        bail!("nothing was recorded");
    }
    let out = if cut_short { &partial } else { &path };
    write_new(out, &voice_file::encode_mono_48k(&take)?)?;
    let p = peak(&take);
    println!(
        "listen: wrote {}: {:.1} s, peak {:.1} dBFS.",
        paths::file_name(out),
        take.len() as f64 / f64::from(SAMPLE_RATE),
        20.0 * f64::from(p.max(1e-10)).log10()
    );
    if cut_short {
        println!(
            "listen: stopped early, so the take is marked partial; `listen prepare` skips it \
             unless you add --include-partial."
        );
    }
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
pub struct PreparedFile {
    /// The blind copy, `A.wav`… in the `blind` folder.
    pub file: String,
    /// The take it comes from (its file name without `.wav`).
    pub label: String,
    /// The trimmed take's integrated loudness before, LUFS (`None`: silent).
    pub loudness_before_lufs: Option<f64>,
    /// Gain applied, dB.
    pub gain_db: f64,
    /// Its peaks set the common level (below −18 LUFS) for every copy.
    pub sets_level: bool,
}

/// What `prepare` wrote; also `key.json`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Prepared {
    /// The common integrated loudness of every copy, LUFS.
    pub level_lufs: f64,
    pub target_lufs: f64,
    pub ceiling_dbfs: f64,
    /// The common length of every copy (the shortest take), samples at 48 kHz.
    pub length_samples: usize,
    pub seed: u64,
    pub files: Vec<PreparedFile>,
}

/// Refuses a take file over [`MAX_TAKE_BYTES`] or [`MAX_TAKE_SECONDS`] (checked before it is
/// decoded).
fn check_take_size(name: &str, bytes: u64, frames: u64) -> anyhow::Result<()> {
    if bytes > MAX_TAKE_BYTES {
        bail!(
            "{name} is {} MB; takes are at most {} MB",
            bytes / 1_000_000,
            MAX_TAKE_BYTES / 1_000_000
        );
    }
    if frames > u64::from(MAX_TAKE_SECONDS) * u64::from(SAMPLE_RATE) {
        bail!(
            "{name} is {} s long; takes are at most {MAX_TAKE_SECONDS} s",
            frames / u64::from(SAMPLE_RATE)
        );
    }
    Ok(())
}

/// The take's length in samples, after the size, rate and length checks (header only).
fn take_frames(path: &Path) -> anyhow::Result<usize> {
    let name = paths::file_name(path);
    let bytes = std::fs::metadata(path)
        .with_context(|| format!("cannot read {name}"))?
        .len();
    check_take_size(&name, bytes, 0)?;
    let reader = hound::WavReader::open(path).with_context(|| format!("cannot read {name}"))?;
    if reader.spec().sample_rate != SAMPLE_RATE {
        bail!("{name} is not 48 kHz");
    }
    let frames = reader.duration();
    check_take_size(&name, bytes, u64::from(frames))?;
    Ok(frames as usize)
}

/// The take, trimmed to `len` samples with a 10 ms fade-out at the cut.
fn read_trimmed(path: &Path, len: usize) -> anyhow::Result<Vec<f32>> {
    let mut x = voice_file::read_mono_48k(path)?;
    x.truncate(len);
    let fade = FADE_SAMPLES.min(x.len());
    let start = x.len() - fade;
    for (i, v) in x[start..].iter_mut().enumerate() {
        *v *= (fade - i) as f32 / fade as f32;
    }
    Ok(x)
}

/// The takes in `dir`, sorted: every `<label>.wav` whose label is valid (the letter copies live
/// in `blind/` and are one letter anyway), and `<label>-partial.wav` with `include_partial`.
fn takes(dir: &Path, include_partial: bool) -> anyhow::Result<Vec<String>> {
    let entries = std::fs::read_dir(dir).context(
        "the listening folder does not exist yet: record takes with `listen record` first",
    )?;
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
            && (include_partial || !is_partial(stem))
        {
            labels.push(stem.to_owned());
        }
    }
    labels.sort();
    Ok(labels)
}

/// Removes `path` if it is there.
fn remove_if_present(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            Err(e).with_context(|| format!("cannot remove the old {}", paths::file_name(path)))
        }
    }
}

/// `listen prepare` on `dir`. Every take is trimmed to the shortest one (so file sizes say
/// nothing), brought to one common loudness (−18 LUFS, or the lowest level a take's peaks
/// allow, so no copy is louder than another), and written as a shuffled letter copy in
/// `blind/`, with `key/key.json`. The old key and copies are removed first, so a failed run
/// never leaves an old key beside new copies. The takes themselves are only read.
pub fn prepare(dir: &Path, seed: u64, args: &ListenPrepareArgs) -> anyhow::Result<Prepared> {
    let labels = takes(dir, args.include_partial)?;
    if labels.len() < 2 {
        bail!(
            "the listening folder has {} take(s); a blind comparison needs at least 2",
            labels.len()
        );
    }
    if labels.len() > MAX_TAKES {
        bail!(
            "the listening folder has {} takes; at most {MAX_TAKES} fit the letters A to Z",
            labels.len()
        );
    }
    let take_path = |label: &str| dir.join(format!("{label}.wav"));
    let mut len = usize::MAX;
    for label in &labels {
        len = len.min(take_frames(&take_path(label))?);
    }
    if len == 0 {
        bail!("a take has no audio");
    }

    remove_if_present(&dir.join(KEY_DIR).join(KEY_FILE))?;
    let blind = dir.join(BLIND_DIR);
    for c in 'A'..='Z' {
        remove_if_present(&blind.join(format!("{c}.wav")))?;
    }

    // Pass 1: the common level (one take in memory at a time).
    let mut before = std::collections::HashMap::new();
    let mut level = TARGET_LUFS;
    let mut limiting = None;
    for label in &labels {
        let x = read_trimmed(&take_path(label), len)?;
        let reach = reachable_lufs(&x, TARGET_LUFS);
        if let Some(r) = reach
            && r < level - 1e-9
        {
            level = r;
            limiting = Some(label.clone());
        }
        before.insert(label.clone(), integrated_lufs(&x));
    }
    if before.values().all(Option::is_none) {
        bail!("every take is silent");
    }

    // Pass 2: the copies, in letter order.
    let mut files = Vec::with_capacity(labels.len());
    for (letter, label) in shuffle(&labels, seed) {
        let mut x = read_trimmed(&take_path(&label), len)?;
        let gain_db = normalise(&mut x, level);
        let file = format!("{letter}.wav");
        write_new(&blind.join(&file), &voice_file::encode_mono_48k(&x)?)?;
        files.push(PreparedFile {
            file,
            loudness_before_lufs: before.get(&label).copied().flatten(),
            gain_db,
            sets_level: limiting.as_deref() == Some(label.as_str()),
            label,
        });
    }
    let prepared = Prepared {
        level_lufs: level,
        target_lufs: TARGET_LUFS,
        ceiling_dbfs: CEILING_DBFS,
        length_samples: len,
        seed,
        files,
    };
    let json = serde_json::to_vec_pretty(&prepared).context("cannot encode key.json")?;
    write_new(&dir.join(KEY_DIR).join(KEY_FILE), &json)?;
    Ok(prepared)
}

/// The per-take levels in label order (which says nothing about the letters), then where the
/// files are and how to listen.
fn print_prepared(prepared: &Prepared, folder: &Folder) {
    let mut by_label: Vec<&PreparedFile> = prepared.files.iter().collect();
    by_label.sort_by(|a, b| a.label.cmp(&b.label));
    for p in by_label {
        match p.loudness_before_lufs {
            None => println!("listen: {}: silent, left as it is", p.label),
            Some(l) => println!(
                "listen: {}: {l:.1} LUFS, {:+.1} dB{}",
                p.label,
                p.gain_db,
                if p.sets_level {
                    " (its peaks set the common level)"
                } else {
                    ""
                }
            ),
        }
    }
    println!(
        "listen: every copy is {:.1} s long at {:.1} LUFS.",
        prepared.length_samples as f64 / f64::from(SAMPLE_RATE),
        prepared.level_lufs
    );
    let last = prepared
        .files
        .last()
        .map_or_else(String::new, |p| p.file.clone());
    println!(
        "listen: wrote {BLIND_DIR}/A.wav to {BLIND_DIR}/{last} in {}, and the key in \
         {KEY_DIR}/{KEY_FILE}. Copy the {BLIND_DIR} folder to your own phone or headphones, \
         listen and rank the letters, and only then open the key. Nothing was played here.",
        folder.shown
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

    fn prep(include_partial: bool) -> ListenPrepareArgs {
        ListenPrepareArgs { include_partial }
    }

    fn write_take(dir: &Path, label: &str, x: &[f32]) {
        write_new(
            &dir.join(format!("{label}.wav")),
            &voice_file::encode_mono_48k(x).unwrap(),
        )
        .unwrap();
    }

    fn key(dir: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join(KEY_DIR).join(KEY_FILE)).unwrap()).unwrap()
    }

    #[test]
    fn prepare_writes_blind_copies_and_a_key() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // Different lengths: every copy is cut to the shortest (3 s).
        for (label, level, secs) in [
            ("quiet-on", 0.02f32, 4),
            ("quiet-off", 0.1, 3),
            ("fan-on", 0.3, 5),
        ] {
            write_take(dir, label, &tone(level, secs));
        }
        // A stale copy from an earlier, larger set, a stale key, and files that are not takes.
        write_new(&dir.join(BLIND_DIR).join("E.wav"), b"old").unwrap();
        write_new(&dir.join(KEY_DIR).join(KEY_FILE), b"old").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        write_take(dir, "cut-partial", &tone(0.1, 1));
        let originals: std::collections::HashMap<String, Vec<u8>> =
            ["quiet-on", "quiet-off", "fan-on"]
                .iter()
                .map(|l| {
                    let bytes = std::fs::read(dir.join(format!("{l}.wav"))).unwrap();
                    ((*l).to_owned(), bytes)
                })
                .collect();
        for seed in [7, 8] {
            let prepared = prepare(dir, seed, &prep(false)).unwrap();
            let files: Vec<&str> = prepared.files.iter().map(|p| p.file.as_str()).collect();
            assert_eq!(files, ["A.wav", "B.wav", "C.wav"]);
            assert!(!dir.join(BLIND_DIR).join("E.wav").exists());
            assert_eq!(prepared.length_samples, 3 * RATE);
            assert!((prepared.level_lufs - TARGET_LUFS).abs() < 1e-9);
            let mut sizes = std::collections::HashSet::new();
            for p in &prepared.files {
                let path = dir.join(BLIND_DIR).join(&p.file);
                sizes.insert(std::fs::metadata(&path).unwrap().len());
                let x = voice_file::read_mono_48k(&path).unwrap();
                assert_eq!(x.len(), 3 * RATE);
                let l = loudness(&x);
                assert!((l - TARGET_LUFS).abs() < 0.2, "{}: {l} LUFS", p.label);
                assert!(!p.sets_level);
                // The take itself is untouched.
                let take = std::fs::read(dir.join(format!("{}.wav", p.label))).unwrap();
                assert_eq!(take, originals[&p.label]);
            }
            assert_eq!(sizes.len(), 1, "every copy has the same size");
            let key = key(dir);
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
            // Nothing but the copies in blind/, nothing but the key in key/.
            assert_eq!(std::fs::read_dir(dir.join(BLIND_DIR)).unwrap().count(), 3);
            assert_eq!(std::fs::read_dir(dir.join(KEY_DIR)).unwrap().count(), 1);
        }
        let with_partial = prepare(dir, 1, &prep(true)).unwrap();
        assert_eq!(with_partial.files.len(), 4);
        assert_eq!(with_partial.length_samples, RATE);
    }

    #[test]
    fn a_peaky_take_brings_every_copy_down_to_its_level() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut clicks = tone(0.002, 3);
        for i in (0..clicks.len()).step_by(RATE / 2) {
            clicks[i] = 0.9;
        }
        write_take(dir, "clicks", &clicks);
        write_take(dir, "plain", &tone(0.1, 3));
        let prepared = prepare(dir, 3, &prep(false)).unwrap();
        assert!(
            prepared.level_lufs < TARGET_LUFS - 1.0,
            "{}",
            prepared.level_lufs
        );
        let ceiling = 10f32.powf(-1.0 / 20.0);
        for p in &prepared.files {
            let x = voice_file::read_mono_48k(&dir.join(BLIND_DIR).join(&p.file)).unwrap();
            let l = loudness(&x);
            assert!((l - prepared.level_lufs).abs() < 0.2, "{}: {l}", p.label);
            assert!(peak(&x) <= ceiling + 1e-4);
            assert_eq!(p.sets_level, p.label == "clicks");
        }
    }

    #[test]
    fn prepare_needs_two_to_twenty_six_takes() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(prepare(&tmp.path().join("missing"), 1, &prep(false)).is_err());
        write_take(tmp.path(), "only-one", &tone(0.1, 1));
        assert!(prepare(tmp.path(), 1, &prep(false)).is_err());
        for i in 0..26 {
            write_take(tmp.path(), &format!("t{i:02}"), &[0.1; 480]);
        }
        assert!(prepare(tmp.path(), 1, &prep(false)).is_err(), "27 takes");
        assert!(!tmp.path().join(KEY_DIR).join(KEY_FILE).exists());
    }

    #[test]
    fn prepare_refuses_takes_over_ten_minutes_or_sixty_megabytes() {
        let max_frames = 600 * RATE as u64;
        assert!(check_take_size("t.wav", MAX_TAKE_BYTES, max_frames).is_ok());
        assert!(check_take_size("t.wav", MAX_TAKE_BYTES + 1, 1).is_err());
        assert!(check_take_size("t.wav", 1_000, max_frames + 1).is_err());
        // A real file: the header says 601 s (8-bit keeps it small), refused before decoding.
        let tmp = tempfile::tempdir().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        let path = tmp.path().join("long.wav");
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..601 * RATE {
            w.write_sample(0i8).unwrap();
        }
        w.finalize().unwrap();
        let err = take_frames(&path).unwrap_err().to_string();
        assert!(err.contains("601 s"), "{err}");
        write_take(tmp.path(), "short", &tone(0.1, 1));
        assert!(prepare(tmp.path(), 1, &prep(false)).is_err());
    }

    #[test]
    fn write_new_never_overwrites_and_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("take.wav");
        write_new(&path, b"first").unwrap();
        let err = write_new(&path, b"second").unwrap_err().to_string();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        let names: Vec<_> = std::fs::read_dir(tmp.path().join("sub"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["take.wav"]);
    }

    #[test]
    fn listening_folder_is_found_from_a_subdirectory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        let member = root.join("apps").join("desktop");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let f = folder(None, &member.join("src"), None).unwrap();
        assert_eq!(f.path, root.join(LISTENING_DIR));
        assert_eq!(f.shown, LISTENING_DIR);
        // Outside any workspace: from the executable, or else an error.
        let outside = tempfile::tempdir().unwrap();
        let exe = root
            .join("target")
            .join("debug")
            .join("pcphonic-desktop.exe");
        let f = folder(None, outside.path(), Some(&exe)).unwrap();
        assert_eq!(f.path, root.join(LISTENING_DIR));
        assert!(folder(None, outside.path(), None).is_err());
        // An explicit folder is used as given, and never printed.
        let f = folder(Some(outside.path()), &member, None).unwrap();
        assert_eq!(f.path, outside.path());
        assert!(!f.shown.contains(&*outside.path().to_string_lossy()));
        // The real repository, from this crate's folder: the root that ignores target/.
        let real = folder(None, Path::new(env!("CARGO_MANIFEST_DIR")), None).unwrap();
        let repo = real.path.ancestors().nth(3).unwrap();
        let ignore = std::fs::read_to_string(repo.join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == "/target"), "{ignore}");
        assert!(ignore.lines().any(|l| l == "**/target/measurements/"));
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
            "take-partial",
            "Take-PARTIAL",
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
