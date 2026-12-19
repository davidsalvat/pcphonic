//! Command line (developer tool: English, numbers allowed).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use pcphonic_proto::wire::DEFAULT_PORT;

#[derive(Debug, Parser)]
#[command(
    name = "pcphonic-desktop",
    version,
    about = "PCphonic phase 1: plays the phone's microphone into VB-CABLE and measures the delay"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Receive the phone's microphone and play it into "CABLE Input" (Discord uses "CABLE Output").
    Run(RunArgs),
    /// Measure the delay with a chirp (method B) or VB-CABLE's own delay.
    Measure {
        #[command(subcommand)]
        kind: MeasureKind,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Frames held in the jitter buffer before playing (latency vs robustness).
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u16).range(1..=16))]
    pub target_frames: u16,
    /// Frame length in ms. Phase 1 supports only 10 (20 ms arrives with Opus in phase 3).
    #[arg(long, default_value_t = 10, value_parser = parse_frame_ms)]
    pub frame_ms: u32,
    /// Where the per-second CSV and the session JSON are written.
    #[arg(long, default_value = "target/measurements")]
    pub out_dir: PathBuf,
    /// UDP port for discovery and audio. For tests; the phone only finds the default port.
    #[arg(long, default_value_t = DEFAULT_PORT, hide = true)]
    pub port: u16,
}

#[derive(Debug, Subcommand)]
pub enum MeasureKind {
    /// Phone next to the PC speaker, `run` active in another terminal: speaker → air → phone →
    /// PC → VB-CABLE, end to end.
    Acoustic(MeasureArgs),
    /// Chirp into "CABLE Input", recorded from "CABLE Output": VB-CABLE's own delay.
    Cable(MeasureArgs),
}

#[derive(Debug, Args)]
pub struct MeasureArgs {
    /// Number of chirps (one every 1.5 s; at most 200, the recording is kept in memory).
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=200))]
    pub runs: u32,
    /// Where the result JSON is written.
    #[arg(long, default_value = "target/measurements")]
    pub out_dir: PathBuf,
}

/// Accepts only 10 ms frames (480 samples at 48 kHz) in phase 1.
pub fn parse_frame_ms(s: &str) -> Result<u32, String> {
    match s.trim().parse::<u32>() {
        Ok(10) => Ok(10),
        Ok(other) => Err(format!(
            "{other} ms frames are not supported in phase 1: only 10 ms (480 samples) is. \
             20 ms frames arrive with Opus in phase 3"
        )),
        Err(_) => Err(format!("`{s}` is not a number of milliseconds")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_ms_accepts_only_10() {
        assert_eq!(parse_frame_ms("10"), Ok(10));
        let err = parse_frame_ms("20").expect_err("20 rejected");
        assert!(err.contains("only 10 ms"), "{err}");
        assert!(parse_frame_ms("abc").is_err());
    }

    #[test]
    fn port_is_hidden_but_accepted() {
        use clap::CommandFactory as _;
        let mut cmd = Cli::command();
        let help = cmd
            .find_subcommand_mut("run")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!help.contains("--port"), "{help}");
        let cli = Cli::try_parse_from(["pcphonic-desktop", "run", "--port", "50000"]).unwrap();
        let Command::Run(a) = cli.command else {
            panic!("run expected")
        };
        assert_eq!(a.port, 50_000);
    }

    #[test]
    fn defaults_parse() {
        let cli = Cli::try_parse_from(["pcphonic-desktop", "run"]).unwrap();
        let Command::Run(a) = cli.command else {
            panic!("run expected")
        };
        assert_eq!(a.target_frames, 2);
        assert_eq!(a.frame_ms, 10);
        assert_eq!(a.port, DEFAULT_PORT);
        assert_eq!(a.out_dir, PathBuf::from("target/measurements"));

        let cli =
            Cli::try_parse_from(["pcphonic-desktop", "measure", "cable", "--runs", "5"]).unwrap();
        let Command::Measure {
            kind: MeasureKind::Cable(m),
        } = cli.command
        else {
            panic!("measure cable expected")
        };
        assert_eq!(m.runs, 5);
        assert!(Cli::try_parse_from(["pcphonic-desktop", "run", "--frame-ms", "20"]).is_err());
    }
}
