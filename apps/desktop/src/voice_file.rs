//! `pcphonic-desktop voice-file <in.wav> <out.wav>`: the voice chain on a file, for listening
//! and debugging (spec §8 3a.5). It runs the same `VoiceChain` the voice stage runs, frame by
//! frame, and never plays anything: the output is a file the user plays when and where they
//! choose.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context as _, bail};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use pcphonic_dsp::voice::{ChainReport, FRAME, VoiceChain, VoiceConfig, to_i16};

use crate::cli::VoiceFileArgs;
use crate::report::profile_name;

/// The only rate the chain runs at.
const RATE: u32 = 48_000;

/// What one file took.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileSummary {
    /// Frames of 480 samples through the chain (input plus the delay flush).
    pub frames: u64,
    /// The slowest frame, us.
    pub max_proc_us: u64,
    /// Mean leveler gain over the frames, dB.
    pub mean_gain_db: f32,
    /// Output samples that saturated in the 16-bit conversion (0 expected: the limiter is
    /// before it).
    pub saturations: u64,
}

/// Reads `args.input`, runs the chain and writes `args.output`, then prints a summary.
pub fn run(args: &VoiceFileArgs) -> anyhow::Result<()> {
    let cfg = args.config();
    let input = read_mono_48k(&args.input)?;
    let (out, summary) = process(&input, cfg);
    write_mono_48k(&args.output, &out)?;
    let delay = out.len() - input.len();
    println!(
        "Processed {:.2} s ({} frames), profile {}, {}{}.",
        input.len() as f64 / f64::from(RATE),
        summary.frames,
        profile_name(cfg.profile),
        if cfg.less_delay {
            "less delay"
        } else {
            "clean"
        },
        if cfg.denoise || cfg.less_delay {
            ""
        } else {
            ", noise kept"
        },
    );
    println!(
        "The output starts {delay} samples ({:.1} ms) late. Mean gain {:+.1} dB, slowest frame \
         {} us, saturated samples {}.",
        delay as f64 * 1_000.0 / f64::from(RATE),
        summary.mean_gain_db,
        summary.max_proc_us,
        summary.saturations,
    );
    println!("Wrote {}", file_name(&args.output));
    Ok(())
}

/// The file's audio at 48 kHz, mixed down to mono, on [-1, 1]. Integer WAVs of 8 to 32 bits and
/// 32-bit float WAVs are read; any other rate is refused, never resampled (a wrong-speed output
/// would be worse than an error). An empty file is refused too.
pub fn read_mono_48k(path: &Path) -> anyhow::Result<Vec<f32>> {
    let name = file_name(path);
    let mut reader = WavReader::open(path).with_context(|| format!("cannot read {name}"))?;
    let spec = reader.spec();
    if spec.sample_rate != RATE {
        bail!(
            "{name} is {} Hz; convert it to 48 000 Hz first",
            grouped(spec.sample_rate)
        );
    }
    let channels = usize::from(spec.channels);
    if channels == 0 {
        bail!("{name} has no channels");
    }
    let interleaved: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .with_context(|| format!("cannot read the audio of {name}"))?,
        (SampleFormat::Int, bits @ (8 | 16 | 24 | 32)) => {
            let scale = 1.0 / f64::from(1u32 << (bits - 1));
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| (f64::from(v) * scale) as f32))
                .collect::<Result<_, _>>()
                .with_context(|| format!("cannot read the audio of {name}"))?
        }
        (format, bits) => bail!(
            "{name} is {bits}-bit {}; use 16, 24 or 32-bit integer or 32-bit float",
            match format {
                SampleFormat::Float => "float",
                SampleFormat::Int => "integer",
            }
        ),
    };
    let mono: Vec<f32> = interleaved
        .chunks_exact(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect();
    if mono.is_empty() {
        bail!("{name} has no audio");
    }
    Ok(mono)
}

/// Runs `input` through a fresh chain, as the voice stage does: [`VoiceChain::new`],
/// [`VoiceChain::warm_up`], then [`VoiceChain::process`] on frames of 480 (the last one padded
/// with zeros). The chain's fixed delay is flushed with zeros so the end is kept: the output is
/// `input.len()` plus that delay (528 samples clean, 48 with less delay), and starts with it.
pub fn process(input: &[f32], cfg: VoiceConfig) -> (Vec<f32>, FileSummary) {
    let mut chain = VoiceChain::new(cfg);
    chain.warm_up();
    let len = input.len() + chain.latency_samples();
    let frames = len.div_ceil(FRAME);
    let mut out = Vec::with_capacity(frames * FRAME);
    let mut report = ChainReport::default();
    let mut buf = [0.0f32; FRAME];
    let mut pcm = [0i16; FRAME];
    let (mut max_proc_us, mut gain_sum, mut saturations) = (0u64, 0.0f64, 0u64);
    // Frames that hold input (the delay flush is left out of the mean gain).
    let mut input_frames = 0u64;
    for k in 0..frames {
        buf.fill(0.0);
        let start = (k * FRAME).min(input.len());
        let end = (start + FRAME).min(input.len());
        buf[..end - start].copy_from_slice(&input[start..end]);
        let t0 = Instant::now();
        chain.process(&mut buf, &mut report);
        max_proc_us = max_proc_us.max(u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX));
        if start < input.len() {
            gain_sum += f64::from(report.gain_db);
            input_frames += 1;
        }
        saturations += u64::from(to_i16(&buf, &mut pcm));
        out.extend_from_slice(&buf);
    }
    out.truncate(len);
    let summary = FileSummary {
        frames: frames as u64,
        max_proc_us,
        mean_gain_db: if input_frames == 0 {
            0.0
        } else {
            (gain_sum / input_frames as f64) as f32
        },
        saturations,
    };
    (out, summary)
}

/// Writes 16-bit mono 48 kHz (rounded and saturated like the live output).
pub fn write_mono_48k(path: &Path, samples: &[f32]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| "cannot create the output folder")?;
    }
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let name = file_name(path);
    let mut w = WavWriter::create(path, spec).with_context(|| format!("cannot create {name}"))?;
    let mut pcm = [0i16; FRAME];
    for chunk in samples.chunks(FRAME) {
        to_i16(chunk, &mut pcm);
        for &s in &pcm[..chunk.len()] {
            w.write_sample(s)
                .with_context(|| format!("cannot write {name}"))?;
        }
    }
    w.finalize().with_context(|| format!("cannot write {name}"))
}

/// The bytes of a 16-bit mono 48 kHz WAV of `samples` (rounded and saturated like
/// [`write_mono_48k`]), for callers that write the file themselves (atomically).
pub fn encode_mono_48k(samples: &[f32]) -> anyhow::Result<Vec<u8>> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut bytes = std::io::Cursor::new(Vec::with_capacity(44 + samples.len() * 2));
    let mut w = WavWriter::new(&mut bytes, spec).context("cannot encode the audio")?;
    let mut pcm = [0i16; FRAME];
    for chunk in samples.chunks(FRAME) {
        to_i16(chunk, &mut pcm);
        for &s in &pcm[..chunk.len()] {
            w.write_sample(s).context("cannot encode the audio")?;
        }
    }
    w.finalize().context("cannot encode the audio")?;
    Ok(bytes.into_inner())
}

/// The file name alone: a full path under `C:\Users\<name>` would print the Windows user name.
fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// `44100` as `44 100` (the way the error message names a rate).
fn grouped(v: u32) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pcphonic_dsp::voice::ProfileId;

    use super::*;

    fn hand() -> VoiceConfig {
        VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        }
    }

    fn sine(len: usize, amp: f32) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    /// Writes `frames` (one inner slice per sample frame) with `spec` and returns the path.
    fn wav<S: hound::Sample + Copy>(
        dir: &Path,
        name: &str,
        spec: WavSpec,
        frames: &[Vec<S>],
    ) -> PathBuf {
        let path = dir.join(name);
        let mut w = WavWriter::create(&path, spec).unwrap();
        for f in frames {
            for &s in f {
                w.write_sample(s).unwrap();
            }
        }
        w.finalize().unwrap();
        path
    }

    fn spec(channels: u16, rate: u32, bits: u16, format: SampleFormat) -> WavSpec {
        WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: bits,
            sample_format: format,
        }
    }

    #[test]
    fn grouped_rates() {
        assert_eq!(grouped(44_100), "44 100");
        assert_eq!(grouped(48_000), "48 000");
        assert_eq!(grouped(8_000), "8 000");
        assert_eq!(grouped(192_000), "192 000");
        assert_eq!(grouped(500), "500");
    }

    #[test]
    fn round_trip_keeps_length_and_tail() {
        // 1.37 s: not a whole number of frames.
        let input = sine(65_760, 0.9);
        let (out, summary) = process(&input, hand());
        assert_eq!(out.len(), input.len() + 528);
        assert_eq!(summary.frames, (input.len() + 528).div_ceil(480) as u64);
        let ceiling = 10f32.powf((-1.0 + 0.05) / 20.0);
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= ceiling, "peak {peak}");
        assert!(out.iter().all(|s| s.is_finite()));
        assert_eq!(summary.saturations, 0);
        assert!(summary.mean_gain_db.is_finite());
        // The tail is kept: the last 10 ms of the input come out (delayed), not cut.
        let tail = &out[out.len() - 480..];
        let rms = (tail.iter().map(|s| s * s).sum::<f32>() / 480.0).sqrt();
        assert!(rms > 0.01, "tail rms {rms}");

        // Less delay: 48 samples.
        let cfg = VoiceConfig {
            less_delay: true,
            ..hand()
        };
        let (out, _) = process(&input, cfg);
        assert_eq!(out.len(), input.len() + 48);

        // Through the files: the written WAV has the same length.
        let dir = tempfile::tempdir().unwrap();
        let path = wav(
            dir.path(),
            "in.wav",
            spec(1, 48_000, 16, SampleFormat::Int),
            &input
                .iter()
                .map(|&s| vec![(s * 32_767.0) as i16])
                .collect::<Vec<_>>(),
        );
        let args = VoiceFileArgs {
            input: path,
            output: dir.path().join("sub").join("out.wav"),
            voice: crate::cli::VoiceArg::Hand,
            less_delay: false,
            no_denoise: false,
        };
        run(&args).unwrap();
        let r = WavReader::open(&args.output).unwrap();
        assert_eq!(r.spec(), spec(1, 48_000, 16, SampleFormat::Int));
        assert_eq!(r.len() as usize, input.len() + 528);
    }

    /// Review Focus 4: stereo, 24-bit and float are converted.
    #[test]
    fn stereo_float_and_24_bit_are_converted() {
        let dir = tempfile::tempdir().unwrap();
        // Stereo 16-bit: left 8192, right -4096 → mono 2048 / 32768.
        let p = wav(
            dir.path(),
            "stereo16.wav",
            spec(2, 48_000, 16, SampleFormat::Int),
            &vec![vec![8_192i16, -4_096]; 1_000],
        );
        let m = read_mono_48k(&p).unwrap();
        assert_eq!(m.len(), 1_000);
        assert!(
            m.iter().all(|&s| (s - 2_048.0 / 32_768.0).abs() < 1e-6),
            "{}",
            m[0]
        );

        // Mono 24-bit: half scale.
        let p = wav(
            dir.path(),
            "mono24.wav",
            spec(1, 48_000, 24, SampleFormat::Int),
            &vec![vec![1i32 << 22]; 700],
        );
        let m = read_mono_48k(&p).unwrap();
        assert_eq!(m.len(), 700);
        assert!(m.iter().all(|&s| (s - 0.5).abs() < 1e-6), "{}", m[0]);

        // Mono 32-bit float: as is.
        let p = wav(
            dir.path(),
            "monof32.wav",
            spec(1, 48_000, 32, SampleFormat::Float),
            &vec![vec![-0.25f32]; 300],
        );
        let m = read_mono_48k(&p).unwrap();
        assert_eq!(m.len(), 300);
        assert!(m.iter().all(|&s| (s + 0.25).abs() < 1e-7));

        // Stereo float with opposite channels cancels (a plain mean, no gain trick).
        let p = wav(
            dir.path(),
            "stereof32.wav",
            spec(2, 48_000, 32, SampleFormat::Float),
            &vec![vec![0.5f32, -0.5]; 10],
        );
        assert!(read_mono_48k(&p).unwrap().iter().all(|&s| s == 0.0));

        // Mono 32-bit integer: full scale is ±1.
        let p = wav(
            dir.path(),
            "mono32.wav",
            spec(1, 48_000, 32, SampleFormat::Int),
            &vec![vec![i32::MIN]; 5],
        );
        assert!(read_mono_48k(&p).unwrap().iter().all(|&s| s == -1.0));
    }

    /// Review Focus 4: a wrong rate or an empty file is refused with a message naming it.
    #[test]
    fn wrong_rate_and_empty_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = wav(
            dir.path(),
            "cd.wav",
            spec(1, 44_100, 16, SampleFormat::Int),
            &vec![vec![100i16]; 4_410],
        );
        let err = format!("{:#}", read_mono_48k(&p).unwrap_err());
        assert!(err.contains("44 100 Hz"), "{err}");
        assert!(err.contains("convert it to 48 000 Hz first"), "{err}");

        let p = wav::<i16>(
            dir.path(),
            "empty.wav",
            spec(1, 48_000, 16, SampleFormat::Int),
            &[],
        );
        let err = format!("{:#}", read_mono_48k(&p).unwrap_err());
        assert!(err.contains("no audio"), "{err}");

        // Not a WAV at all.
        let p = dir.path().join("text.wav");
        std::fs::write(&p, "hello").unwrap();
        let err = format!("{:#}", read_mono_48k(&p).unwrap_err());
        assert!(err.contains("cannot read"), "{err}");

        // Nothing is written when the input is refused.
        let args = VoiceFileArgs {
            input: dir.path().join("cd.wav"),
            output: dir.path().join("out.wav"),
            voice: crate::cli::VoiceArg::Far,
            less_delay: false,
            no_denoise: false,
        };
        assert!(run(&args).is_err());
        assert!(!args.output.exists());
    }
}
