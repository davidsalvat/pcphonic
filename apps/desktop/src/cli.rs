//! Command line (developer tool: English, numbers allowed).

use std::path::PathBuf;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use pcphonic_dsp::voice::{ProfileId, VoiceConfig};
use pcphonic_proto::wire::DEFAULT_PORT;

use crate::wasapi_lowlat::RenderMode;

#[derive(Debug, Parser)]
#[command(
    name = "pcphonic-desktop",
    version,
    about = "PCphonic: plays the phone's microphone into VB-CABLE and measures the delay"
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
    /// Run a WAV file through the voice processing into another WAV (16-bit mono 48 kHz). Never
    /// plays anything.
    VoiceFile(VoiceFileArgs),
    /// Experiment E1: a test tone from an in-process fake phone through the real output into
    /// "CABLE Input", recorded on "CABLE Output" and checked for dropouts. Only VB-CABLE is
    /// opened (never the speakers). Stop `run`/`pair` first.
    #[command(hide = true)]
    Soak(SoakArgs),
    /// Listening test: record takes from "CABLE Output" and prepare them for blind listening.
    /// Never plays anything: it writes WAV files under the repository's
    /// target/measurements/listening, which you open on your own device.
    #[command(hide = true)]
    Listen {
        /// Folder for the takes instead of <repository>/target/measurements/listening. Keep it
        /// out of any git repository: the takes are your voice.
        #[arg(long, global = true)]
        dir: Option<PathBuf>,
        #[command(subcommand)]
        action: ListenCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ListenCommand {
    /// Record "CABLE Output" into <folder>/<label>.wav (16-bit mono 48 kHz). Start `run` in
    /// another terminal first. Ctrl+C keeps what was recorded as <label>-partial.wav.
    Record(ListenRecordArgs),
    /// Match every take to the same loudness (-18 LUFS unless peaks forbid it; peaks at most
    /// -1 dBFS) and length, and write shuffled copies blind/A.wav, blind/B.wav... and
    /// key/key.json saying which is which.
    Prepare(ListenPrepareArgs),
}

#[derive(Debug, Args)]
pub struct ListenRecordArgs {
    /// How long to record.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=600))]
    pub seconds: u32,
    /// Name of the take (2 to 40 letters, digits, `-` or `_`), e.g. `quiet-unp-on`.
    #[arg(long)]
    pub label: String,
}

#[derive(Debug, Args)]
pub struct ListenPrepareArgs {
    /// Also use takes cut short with Ctrl+C (<label>-partial.wav).
    #[arg(long)]
    pub include_partial: bool,
}

#[derive(Debug, Args)]
pub struct SoakArgs {
    /// How long to play and record.
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=600))]
    pub minutes: u32,
    /// Frames requested for the output stream instead of the default (experiment E1).
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub output_frames: Option<u32>,
    /// Render path into "CABLE Input": cpal (default), iac3 (IAudioClient3 at the smallest
    /// shared period) or exclusive (own-driver plan stage 1, Task 1.2).
    #[arg(long, value_enum, default_value_t = RenderMode::Cpal, hide = true)]
    pub render_mode: RenderMode,
    /// Period of the low-latency render stream in frames instead of the shortest the device
    /// offers (`iac3` rounds it to the engine's steps). Not with the cpal render mode.
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub render_period_frames: Option<u32>,
    /// Where the result JSON is written.
    #[arg(long, default_value = "target/measurements")]
    pub out_dir: PathBuf,
}

/// `--output-frames`: 16 to 4 800 frames (0.3 to 100 ms at 48 kHz).
fn parse_output_frames(s: &str) -> Result<u32, String> {
    match s.trim().parse::<u32>() {
        Ok(n) if (16..=4_800).contains(&n) => Ok(n),
        Ok(n) => Err(format!("{n} frames: use 16 to 4800")),
        Err(_) => Err(format!("`{s}` is not a number of frames")),
    }
}

/// The voice processing of `run`/`pair`: automatic, a way of holding the phone, or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum VoiceArg {
    /// Chosen from the phone's sensors as you hold it (the default); starts as `hand`.
    Auto,
    /// Phone held to the ear.
    Ear,
    /// Phone in the hand.
    Hand,
    /// Phone lying on a table.
    Table,
    /// Speaker far from the phone.
    Far,
    /// No voice processing: the phone's audio as it arrives (delay comparisons).
    Off,
}

impl VoiceArg {
    /// The profile to start with (`Auto` starts as Hand), or `None` for `Off`.
    pub fn profile(self) -> Option<ProfileId> {
        match self {
            Self::Ear => Some(ProfileId::Ear),
            Self::Auto | Self::Hand => Some(ProfileId::Hand),
            Self::Table => Some(ProfileId::Table),
            Self::Far => Some(ProfileId::Far),
            Self::Off => None,
        }
    }

    /// The profile follows the phone's sensors.
    pub fn is_auto(self) -> bool {
        self == Self::Auto
    }
}

/// The voice chain for `run`/`pair`; `None` with `--voice off`.
pub fn voice_config(args: &RunArgs) -> Option<VoiceConfig> {
    args.voice.profile().map(|profile| VoiceConfig {
        profile,
        less_delay: args.less_delay,
        denoise: true,
    })
}

#[derive(Debug, Args)]
pub struct VoiceFileArgs {
    /// WAV file to read: 48 kHz, mono or stereo, 16/24/32-bit or 32-bit float.
    pub input: PathBuf,
    /// WAV file to write (16-bit mono 48 kHz). Its first 11 ms (1 ms with --less-delay) are the
    /// processing delay.
    pub output: PathBuf,
    /// Profile: ear, hand, table or far (`off` makes no sense here).
    #[arg(long, default_value = "hand", value_parser = parse_file_voice)]
    pub voice: VoiceArg,
    /// Less delay: the noise removal only listens, it does not change the audio.
    #[arg(long)]
    pub less_delay: bool,
    /// Keep the background noise (same delay as with it removed).
    #[arg(long)]
    pub no_denoise: bool,
}

impl VoiceFileArgs {
    /// The chain configuration (the parser refuses `off`, so there always is one).
    pub fn config(&self) -> VoiceConfig {
        VoiceConfig {
            profile: self.voice.profile().unwrap_or(ProfileId::Hand),
            less_delay: self.less_delay,
            denoise: !self.no_denoise,
        }
    }
}

/// `--voice` of `voice-file`: a profile, never `off`.
fn parse_file_voice(s: &str) -> Result<VoiceArg, String> {
    match VoiceArg::from_str(s, true) {
        Ok(VoiceArg::Off) => Err("`off` processes nothing; use ear, hand, table or far".to_owned()),
        Ok(VoiceArg::Auto) => Err(
            "`auto` needs the phone's sensors, which a file does not have; use ear, hand, table or far"
                .to_owned(),
        ),
        Ok(v) => Ok(v),
        Err(_) => Err(format!(
            "`{s}` is not a profile: use ear, hand, table or far"
        )),
    }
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
    Protect {
        /// Set by the relaunch that Windows elevated (never by hand).
        #[arg(long, hide = true)]
        elevated: bool,
        /// The connection to protect, as PCphonic's cable warning names it (needed when the
        /// phone's cable could also be a dock's).
        #[arg(long)]
        interface: Option<u32>,
    },
}

/// How the phone's audio arrives (hidden until the phase-2 measurements end, task 8b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Transport {
    /// Encrypted QUIC with QR pairing (the product).
    Quic,
    /// The unencrypted phase-1 UDP path, for latency comparisons only.
    UdpLegacy,
}

/// Congestion controller for what the PC sends (clock pings, control). The Mic's own controller
/// is chosen on the phone (spec §8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Cc {
    /// Cubic with a window floor, so voice is never throttled (the product).
    Floor,
    /// quinn's default Cubic (comparison runs only).
    Default,
}

#[derive(Debug, Clone, Args)]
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
    /// UDP port for discovery (and the phase-1 audio). For tests; the phone only finds the
    /// default port.
    #[arg(long, default_value_t = DEFAULT_PORT, hide = true)]
    pub port: u16,
    /// `quic` (default) or `udp-legacy` (unencrypted phase-1 path, for measurement only).
    #[arg(long, value_enum, default_value_t = Transport::Quic, hide = true)]
    pub transport: Transport,
    /// `floor` (default) or `default`: congestion control of what the PC sends.
    #[arg(long, value_enum, default_value_t = Cc::Floor, hide = true)]
    pub cc: Cc,
    /// Also print the pairing link as text, under the code: the same secret the code shows,
    /// for development clients (the `pair_with` example). Never logged.
    #[arg(long, hide = true)]
    pub print_uri: bool,
    /// Voice processing: auto (from the phone's sensors), ear, hand, table or far (how the
    /// phone is held), or off.
    #[arg(long, value_enum, default_value_t = VoiceArg::Auto)]
    pub voice: VoiceArg,
    /// Less delay (about 10 ms less): the noise removal only listens, it does not change the
    /// audio.
    #[arg(long)]
    pub less_delay: bool,
    /// Frames requested for the VB-CABLE output stream instead of the default (experiment E1).
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub output_frames: Option<u32>,
    /// Render path into "CABLE Input": cpal (default), iac3 (IAudioClient3 at the smallest
    /// shared period) or exclusive (own-driver plan stage 1, Task 1.2).
    #[arg(long, value_enum, default_value_t = RenderMode::Cpal, hide = true)]
    pub render_mode: RenderMode,
    /// Period of the low-latency render stream in frames instead of the shortest the device
    /// offers (`iac3` rounds it to the engine's steps). Not with the cpal render mode.
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub render_period_frames: Option<u32>,
}

/// The defaults of `run` with no flag (the desktop app uses them): parsed from an empty command
/// line, so they never drift from the flags' own defaults.
impl Default for RunArgs {
    fn default() -> Self {
        #[derive(Parser)]
        struct Defaults {
            #[command(flatten)]
            run: RunArgs,
        }
        Defaults::parse_from(["pcphonic"]).run
    }
}

#[derive(Debug, Subcommand)]
pub enum MeasureKind {
    /// Phone next to the PC speaker, `run` active in another terminal: speaker → air → phone →
    /// PC → VB-CABLE, end to end.
    Acoustic(MeasureArgs),
    /// Chirp into "CABLE Input", recorded from "CABLE Output": VB-CABLE's own delay.
    Cable(MeasureArgs),
    /// VB-CABLE's shared and exclusive periods and formats, and how many apps use each end.
    /// Opens no stream (own-driver plan stage 1).
    #[command(hide = true)]
    CableInfo,
}

#[derive(Debug, Args)]
pub struct MeasureArgs {
    /// Number of chirps (one every 1.5 s; at most 200, the recording is kept in memory).
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=200))]
    pub runs: u32,
    /// Where the result JSON is written.
    #[arg(long, default_value = "target/measurements")]
    pub out_dir: PathBuf,
    /// Frames requested for the output stream instead of the default (experiment E1). `cable` only:
    /// `acoustic` refuses it, so the speakers' stream is never resized.
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub output_frames: Option<u32>,
    /// Render path into "CABLE Input": cpal (default), iac3 (IAudioClient3 at the smallest
    /// shared period) or exclusive (own-driver plan stage 1, Task 1.2).
    #[arg(long, value_enum, default_value_t = RenderMode::Cpal, hide = true)]
    pub render_mode: RenderMode,
    /// Period of the low-latency render stream in frames instead of the shortest the device
    /// offers (`iac3` rounds it to the engine's steps). Not with the cpal render mode.
    #[arg(long, hide = true, value_parser = parse_output_frames)]
    pub render_period_frames: Option<u32>,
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

    fn parse_run_default() -> RunArgs {
        let Command::Run(a) = parse(&["run"]).unwrap().command else {
            panic!("run expected")
        };
        a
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
                action: CableCommand::Protect {
                    elevated: false,
                    interface: None
                }
            }
        ));
        let Command::Pair(a) = parse(&["pair"]).unwrap().command else {
            panic!("pair expected")
        };
        assert_eq!(a.target_frames, 2);
    }

    #[test]
    fn cli_hidden_flags_parse() {
        use clap::CommandFactory as _;
        let Command::Run(a) = parse(&["run"]).unwrap().command else {
            panic!("run expected")
        };
        assert_eq!((a.transport, a.cc), (Transport::Quic, Cc::Floor));
        let Command::Run(a) = parse(&["run", "--transport", "udp-legacy", "--cc", "default"])
            .unwrap()
            .command
        else {
            panic!("run expected")
        };
        assert_eq!((a.transport, a.cc), (Transport::UdpLegacy, Cc::Default));
        let Command::Pair(a) = parse(&["pair", "--cc", "floor", "--print-uri"])
            .unwrap()
            .command
        else {
            panic!("pair expected")
        };
        assert_eq!(a.cc, Cc::Floor);
        assert!(a.print_uri);
        assert!(!parse_run_default().print_uri);
        assert!(parse(&["run", "--transport", "tcp"]).is_err());
        assert!(parse(&["run", "--cc", "bbr"]).is_err());
        let mut cmd = Cli::command();
        let help = cmd
            .find_subcommand_mut("run")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!help.contains("--transport"), "{help}");
        assert!(!help.contains("--cc"), "{help}");
        assert!(!help.contains("--print-uri"), "{help}");

        // The elevated relaunch of `cable protect` is hidden too.
        assert!(matches!(
            parse(&["cable", "protect", "--elevated"]).unwrap().command,
            Command::Cable {
                action: CableCommand::Protect {
                    elevated: true,
                    interface: None
                }
            }
        ));
        let help = cmd
            .find_subcommand_mut("cable")
            .unwrap()
            .find_subcommand_mut("protect")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!help.contains("--elevated"), "{help}");
    }

    #[test]
    fn voice_defaults_to_auto() {
        let a = parse_run_default();
        assert_eq!(a.voice, VoiceArg::Auto);
        assert!(a.voice.is_auto());
        assert!(!a.less_delay);
        // Automatic starts from Hand and changes with the phone's sensors.
        assert_eq!(
            voice_config(&a),
            Some(VoiceConfig {
                profile: ProfileId::Hand,
                less_delay: false,
                denoise: true,
            })
        );
        for (name, id) in [
            ("auto", ProfileId::Hand),
            ("ear", ProfileId::Ear),
            ("hand", ProfileId::Hand),
            ("table", ProfileId::Table),
            ("far", ProfileId::Far),
        ] {
            let Command::Pair(a) = parse(&["pair", "--voice", name]).unwrap().command else {
                panic!("pair expected")
            };
            assert_eq!(voice_config(&a).map(|c| c.profile), Some(id), "{name}");
            assert_eq!(a.voice.is_auto(), name == "auto", "{name}");
        }
        assert!(parse(&["run", "--voice", "loud"]).is_err());
    }

    #[test]
    fn voice_off_gives_none() {
        let Command::Run(a) = parse(&["run", "--voice", "off"]).unwrap().command else {
            panic!("run expected")
        };
        assert_eq!(a.voice, VoiceArg::Off);
        assert_eq!(voice_config(&a), None);
        let Command::Run(a) = parse(&["run", "--voice", "off", "--less-delay"])
            .unwrap()
            .command
        else {
            panic!("run expected")
        };
        assert_eq!(voice_config(&a), None, "off wins over --less-delay");
    }

    #[test]
    fn less_delay_parses() {
        let Command::Run(a) = parse(&["run", "--less-delay", "--voice", "table"])
            .unwrap()
            .command
        else {
            panic!("run expected")
        };
        assert_eq!(
            voice_config(&a),
            Some(VoiceConfig {
                profile: ProfileId::Table,
                less_delay: true,
                denoise: true,
            })
        );
    }

    #[test]
    fn voice_file_refuses_off() {
        let cli = parse(&["voice-file", "in.wav", "out.wav"]).unwrap();
        let Command::VoiceFile(f) = cli.command else {
            panic!("voice-file expected")
        };
        assert_eq!(f.input, PathBuf::from("in.wav"));
        assert_eq!(f.output, PathBuf::from("out.wav"));
        assert_eq!(f.voice, VoiceArg::Hand);
        assert!(!f.less_delay && !f.no_denoise);
        assert_eq!(
            f.config(),
            VoiceConfig {
                profile: ProfileId::Hand,
                less_delay: false,
                denoise: true,
            }
        );
        let cli = parse(&[
            "voice-file",
            "in.wav",
            "out.wav",
            "--voice",
            "far",
            "--less-delay",
            "--no-denoise",
        ])
        .unwrap();
        let Command::VoiceFile(f) = cli.command else {
            panic!("voice-file expected")
        };
        assert_eq!(
            f.config(),
            VoiceConfig {
                profile: ProfileId::Far,
                less_delay: true,
                denoise: false,
            }
        );
        let err =
            parse(&["voice-file", "in.wav", "out.wav", "--voice", "off"]).expect_err("off refused");
        assert!(err.to_string().contains("off"), "{err}");
        let err = parse(&["voice-file", "in.wav", "out.wav", "--voice", "auto"])
            .expect_err("auto refused: a file has no sensors");
        assert!(err.to_string().contains("auto"), "{err}");
        assert!(parse(&["voice-file", "in.wav"]).is_err(), "output needed");
    }

    #[test]
    fn output_frames_flag_is_hidden_and_parses() {
        use clap::CommandFactory as _;
        assert_eq!(parse_run_default().output_frames, None);
        let Command::Run(a) = parse(&["run", "--output-frames", "240"]).unwrap().command else {
            panic!("run expected")
        };
        assert_eq!(a.output_frames, Some(240));
        let Command::Measure {
            kind: MeasureKind::Cable(m),
        } = parse(&["measure", "cable", "--output-frames", "240"])
            .unwrap()
            .command
        else {
            panic!("measure cable expected")
        };
        assert_eq!(m.output_frames, Some(240));
        let Command::Soak(s) = parse(&["soak", "--minutes", "30", "--output-frames", "240"])
            .unwrap()
            .command
        else {
            panic!("soak expected")
        };
        assert_eq!((s.minutes, s.output_frames), (30, Some(240)));
        let Command::Soak(s) = parse(&["soak"]).unwrap().command else {
            panic!("soak expected")
        };
        assert_eq!((s.minutes, s.output_frames), (30, None));
        assert!(parse(&["run", "--output-frames", "0"]).is_err());
        assert!(parse(&["soak", "--minutes", "0"]).is_err());

        let mut cmd = Cli::command();
        let top = cmd.render_long_help().to_string();
        assert!(!top.contains("soak"), "{top}");
        for path in [&["run"][..], &["measure", "cable"], &["soak"]] {
            let mut sub = &mut cmd;
            for name in path {
                sub = sub.find_subcommand_mut(name).unwrap();
            }
            let help = sub.render_long_help().to_string();
            assert!(!help.contains("--output-frames"), "{path:?}: {help}");
        }
    }

    #[test]
    fn render_mode_flag_is_hidden_and_parses() {
        use crate::wasapi_lowlat::RenderMode;
        use clap::CommandFactory as _;
        assert_eq!(parse_run_default().render_mode, RenderMode::Cpal);
        let Command::Run(a) = parse(&["run", "--render-mode", "iac3"]).unwrap().command else {
            panic!("run expected")
        };
        assert_eq!(a.render_mode, RenderMode::Iac3);
        let Command::Measure {
            kind: MeasureKind::Cable(m),
        } = parse(&["measure", "cable", "--render-mode", "exclusive"])
            .unwrap()
            .command
        else {
            panic!("measure cable expected")
        };
        assert_eq!(m.render_mode, RenderMode::Exclusive);
        let Command::Soak(s) = parse(&["soak", "--render-mode", "iac3"]).unwrap().command else {
            panic!("soak expected")
        };
        assert_eq!(
            (s.render_mode, s.render_period_frames),
            (RenderMode::Iac3, None)
        );
        let Command::Soak(s) = parse(&[
            "soak",
            "--render-mode",
            "exclusive",
            "--render-period-frames",
            "240",
        ])
        .unwrap()
        .command
        else {
            panic!("soak expected")
        };
        assert_eq!(s.render_period_frames, Some(240));
        assert!(parse(&["run", "--render-mode", "asio"]).is_err());
        assert!(matches!(
            parse(&["measure", "cable-info"]).unwrap().command,
            Command::Measure {
                kind: MeasureKind::CableInfo
            }
        ));

        let mut cmd = Cli::command();
        let measure = cmd.find_subcommand_mut("measure").unwrap();
        let help = measure.render_long_help().to_string();
        assert!(!help.contains("cable-info"), "{help}");
        for path in [&["run"][..], &["measure", "cable"], &["soak"]] {
            let mut sub = &mut cmd;
            for name in path {
                sub = sub.find_subcommand_mut(name).unwrap();
            }
            let help = sub.render_long_help().to_string();
            assert!(!help.contains("--render-mode"), "{path:?}: {help}");
            assert!(!help.contains("--render-period-frames"), "{path:?}: {help}");
        }
    }

    #[test]
    fn listen_commands_parse_and_are_hidden() {
        use clap::CommandFactory as _;
        let Command::Listen {
            dir: None,
            action: ListenCommand::Record(r),
        } = parse(&[
            "listen",
            "record",
            "--seconds",
            "35",
            "--label",
            "quiet-unp-on",
        ])
        .unwrap()
        .command
        else {
            panic!("listen record expected")
        };
        assert_eq!((r.seconds, r.label.as_str()), (35, "quiet-unp-on"));
        let Command::Listen {
            dir: None,
            action: ListenCommand::Prepare(p),
        } = parse(&["listen", "prepare"]).unwrap().command
        else {
            panic!("listen prepare expected")
        };
        assert!(!p.include_partial);
        let Command::Listen {
            dir: Some(d),
            action: ListenCommand::Prepare(p),
        } = parse(&[
            "listen",
            "prepare",
            "--include-partial",
            "--dir",
            "elsewhere",
        ])
        .unwrap()
        .command
        else {
            panic!("listen prepare expected")
        };
        assert!(p.include_partial);
        assert_eq!(d, PathBuf::from("elsewhere"));
        assert!(parse(&["listen", "record", "--label", "x1"]).is_err());
        assert!(parse(&["listen", "record", "--seconds", "30"]).is_err());
        assert!(parse(&["listen", "record", "--seconds", "0", "--label", "x1"]).is_err());
        assert!(parse(&["listen", "record", "--seconds", "601", "--label", "x1"]).is_err());
        let top = Cli::command().render_long_help().to_string();
        assert!(!top.contains("listen"), "{top}");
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
