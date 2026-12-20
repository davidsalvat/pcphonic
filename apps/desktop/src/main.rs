//! `pcphonic-desktop`: the developer console of PCphonic, a thin client of the
//! `pcphonic_desktop` library.
//!
//! Receives the phone's microphone, plays it into VB-CABLE ("CABLE Input") so Discord can use
//! "CABLE Output" as its microphone, and measures the delay of every stage. Phase 2 adds the
//! secure connection: identity, trusted phones, QR pairing, discovery and cable mode (spec phase 2
//! §3–§8). `run` and `pair` start the receiver ([`pcphonic_desktop::start`]) with a
//! [`ConsoleView`] and wait for Ctrl+C.
//! See `docs/superpowers/specs/2026-12-18-phase1-latency-prototype-design.md` §5.4 and §6.

use std::io::{BufRead as _, Write as _};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Parser as _;
use pcphonic_desktop::cli::{
    CableCommand, Cli, Command, ForgetArgs, PhonesCommand, RunArgs, Transport,
};
use pcphonic_desktop::devices::SetupError;
use pcphonic_desktop::instance::InstanceLock;
use pcphonic_desktop::paths::DataDir;
use pcphonic_desktop::phones::{self, Forget};
use pcphonic_desktop::{
    ConsoleView, OutputChoice, ReceiverConfig, cable, identity_store, listen, measure, qr, run,
    soak, voice_file,
};
use tracing::warn;
use tracing_subscriber::EnvFilter;

/// Exit code for a problem the developer fixes in Windows settings (e.g. VB-CABLE missing).
const EXIT_SETUP: u8 = 2;

/// Printed before the phase-1 path runs (spec §8.1: hidden, measurement only, removed in 8b).
const LEGACY_WARNING: &str =
    "WARNING: unencrypted phase-1 transport, for measurement only (no voice processing)";

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    let cli = Cli::parse();

    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = Arc::clone(&stop);
        if let Err(e) = ctrlc::set_handler(move || stop.store(true, Ordering::Relaxed)) {
            warn!("Ctrl+C handler not installed ({e}); close the window to stop");
        }
    }

    let result = match &cli.command {
        Command::Run(args) => data_dir(&cli).and_then(|d| match args.transport {
            Transport::Quic => run_receiver(args, d, false, &stop),
            Transport::UdpLegacy => {
                println!("{LEGACY_WARNING}");
                run::run_legacy(args, &d, &stop)
            }
        }),
        Command::Measure { kind } => measure::measure(kind, &stop),
        Command::Pair(args) => match args.transport {
            Transport::Quic => data_dir(&cli).and_then(|d| run_receiver(args, d, true, &stop)),
            Transport::UdpLegacy => Err(anyhow::anyhow!(
                "pairing needs the secure connection: leave out --transport udp-legacy"
            )),
        },
        Command::Cable {
            action:
                CableCommand::Protect {
                    elevated,
                    interface,
                },
        } => cable::protect(*elevated, *interface),
        Command::Phones { action } => data_dir(&cli).and_then(|d| phones_command(&d, action)),
        Command::Reset => data_dir(&cli).and_then(|d| reset(&d)),
        Command::VoiceFile(args) => voice_file::run(args),
        Command::Soak(args) => data_dir(&cli).and_then(|d| soak::soak(args, &d, &stop)),
        Command::Listen { dir, action } => listen::run(dir.as_deref(), action, &stop),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if let Some(setup) = e.downcast_ref::<SetupError>() {
                eprintln!("Setup problem: {setup}");
                ExitCode::from(EXIT_SETUP)
            } else {
                eprintln!("Error: {e:#}");
                ExitCode::FAILURE
            }
        }
    }
}

fn data_dir(cli: &Cli) -> anyhow::Result<DataDir> {
    match &cli.data_dir {
        Some(p) => Ok(DataDir::at(p.clone())),
        None => DataDir::default_dir(),
    }
}

/// `run` (`pairing` false) and `pair` (`pairing` true) over the secure connection: the receiver
/// with the console's view and record, until Ctrl+C or until it stops by itself (the output
/// died).
fn run_receiver(
    args: &RunArgs,
    dir: DataDir,
    pairing: bool,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let view = Arc::new(ConsoleView::new(dir.clone(), args.print_uri));
    let handle = pcphonic_desktop::start(
        ReceiverConfig {
            data_dir: dir,
            run: args.clone(),
            pairing,
            output: OutputChoice::Cable,
            console: true,
        },
        view,
    )?;
    while !stop.load(Ordering::Relaxed) && !handle.is_stopped() {
        thread::sleep(Duration::from_millis(20));
    }
    handle.shutdown()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn phones_command(dir: &DataDir, action: &PhonesCommand) -> anyhow::Result<()> {
    match action {
        PhonesCommand::List { show_ids } => {
            let list = phones::load(dir)?;
            for line in phones::list_lines(&list, *show_ids, unix_now()) {
                println!("{line}");
            }
        }
        PhonesCommand::Forget(ForgetArgs { index, all }) => {
            let which = match (index, all) {
                (_, true) => Forget::All,
                // The parser only accepts 1.., and u32 always fits in usize on Windows.
                (Some(i), false) => Forget::Index(usize::try_from(*i)?),
                (None, false) => anyhow::bail!("say which phone to forget, or --all"),
            };
            let n = phones::forget(dir, which)?;
            println!(
                "Forgot {n} phone{}. A running PCphonic disconnects {} within a second.",
                if n == 1 { "" } else { "s" },
                if n == 1 { "it" } else { "them" },
            );
        }
    }
    Ok(())
}

fn reset(dir: &DataDir) -> anyhow::Result<()> {
    // Deleting the identity under a running server would leave it serving a removed key.
    let _instance = InstanceLock::acquire(dir)?;
    println!(
        "This deletes this PC's identity and every paired phone. Each phone will have to scan \
         the code again."
    );
    print!("Type yes to continue: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    if !phones::confirm_reset(&answer) {
        println!("Nothing was deleted.");
        return Ok(());
    }
    phones::delete(dir)?;
    identity_store::delete(dir)?;
    qr::remove_stale_png(dir);
    println!("Done. Run `pcphonic-desktop pair` to connect a phone again.");
    Ok(())
}
