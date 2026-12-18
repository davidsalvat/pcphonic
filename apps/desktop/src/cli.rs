//! Command line (developer tool: English, numbers allowed).

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand};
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
    /// Folder for the identity and trusted phones instead of %APPDATA%\PCphonic. For tests.
    #[arg(long, global = true, hide = true)]
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Receive the phone's microphone and play it into "CABLE Input" (Discord uses "CABLE Output").
    Run(RunArgs),
    /// Like `run`, and show a code to scan so a new phone can connect.
    Pair(RunArgs),
    /// The phones this PC trusts.
    Phones {
        #[command(subcommand)]
        action: PhonesCommand,
    },
    /// Forget this PC's identity and every phone (each phone will have to scan the code again).
    Reset,
    /// The phone's USB connection.
    Cable {
        #[command(subcommand)]
        action: CableCommand,
    },
    /// Measure the delay with a chirp (method B) or VB-CABLE's own delay.
    Measure {
        #[command(subcommand)]
        kind: MeasureKind,
    },
}

#[derive(Debug, Subcommand)]
pub enum PhonesCommand {
    /// Number, name, pairing date and when each phone was last seen.
    List {
        /// Also print the first 8 characters of each phone's id.
        #[arg(long)]
        show_ids: bool,
    },
    /// Stop trusting one phone (by its number in `phones list`) or all of them.
    Forget(ForgetArgs),
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("which").required(true).args(["index", "all"])))]
pub struct ForgetArgs {
    /// The phone's number in `phones list`.
    #[arg(value_parser = clap::value_parser!(u32).range(1..))]
    pub index: Option<u32>,
    /// Forget every phone.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Subcommand)]
pub enum CableCommand {
    /// Keep Windows from using the phone's mobile data when it is plugged in (asks for admin once).
    Protect,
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

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("pcphonic-desktop").chain(args.iter().copied()))
    }

    #[test]
    fn phones_commands_parse() {
        let cli = parse(&["phones", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Phones {
                action: PhonesCommand::List { show_ids: false }
            }
        ));
        let cli = parse(&["phones", "list", "--show-ids"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Phones {
                action: PhonesCommand::List { show_ids: true }
            }
        ));
        let cli = parse(&["phones", "forget", "2"]).unwrap();
        let Command::Phones {
            action: PhonesCommand::Forget(f),
        } = cli.command
        else {
            panic!("phones forget expected")
        };
        assert_eq!((f.index, f.all), (Some(2), false));
        let cli = parse(&["phones", "forget", "--all"]).unwrap();
        let Command::Phones {
            action: PhonesCommand::Forget(f),
        } = cli.command
        else {
            panic!("phones forget expected")
        };
        assert_eq!((f.index, f.all), (None, true));
    }

    #[test]
    fn forget_needs_exactly_one_target() {
        assert!(parse(&["phones", "forget"]).is_err());
        assert!(parse(&["phones", "forget", "1", "--all"]).is_err());
        assert!(parse(&["phones", "forget", "0"]).is_err());
        assert!(parse(&["phones", "forget", "-1"]).is_err());
    }

    #[test]
    fn other_new_commands_parse() {
        assert!(matches!(parse(&["reset"]).unwrap().command, Command::Reset));
        assert!(matches!(
            parse(&["cable", "protect"]).unwrap().command,
            Command::Cable {
                action: CableCommand::Protect
            }
        ));
        let Command::Pair(a) = parse(&["pair"]).unwrap().command else {
            panic!("pair expected")
        };
        assert_eq!(a.target_frames, 2);
    }

    #[test]
    fn data_dir_is_global_and_hidden() {
        use clap::CommandFactory as _;
        let help = Cli::command().render_long_help().to_string();
        assert!(!help.contains("--data-dir"), "{help}");
        let cli = parse(&["phones", "list", "--data-dir", "somewhere"]).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("somewhere")));
        assert_eq!(parse(&["reset"]).unwrap().data_dir, None);
    }
}
