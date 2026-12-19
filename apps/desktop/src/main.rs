//! `pcphonic-desktop`: phase-1 headless PC side of PCphonic.
//!
//! Receives the phone's microphone over UDP, plays it into VB-CABLE ("CABLE Input") so Discord
//! can use "CABLE Output" as its microphone, and measures the delay of every stage.
//! See `docs/superpowers/specs/2026-12-18-phase1-latency-prototype-design.md` §5.4 and §6.

mod cli;
mod clock;
mod devices;
mod health;
mod measure;
mod report;
mod run;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::Parser as _;
use tracing::warn;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command};
use crate::devices::SetupError;

/// Exit code for a problem the developer fixes in Windows settings (e.g. VB-CABLE missing).
const EXIT_SETUP: u8 = 2;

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
        Command::Run(args) => run::run(args, &stop),
        Command::Measure { kind } => measure::measure(kind, &stop),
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
