//! Where the receiver shows the pairing code and its hints ([`PairingView`]).
//!
//! The receiver never prints the code or a hint itself: the console tool draws them in the
//! terminal ([`ConsoleView`]); the desktop app shows them in its window (its own view maps each
//! [`Hint`] to an i18n key).

use crate::paths::DataDir;
use crate::{phones, qr};

const FIREWALL_HINT: &str = "Windows may be blocking the connection: no phone has reached this PC \
yet. Check that this network is set to Private (Settings > Network & internet) and that the \
firewall allows pcphonic-desktop.";
const NO_NETWORK_FOR_CODE: &str = "Waiting for a network connection to show the code (wifi, \
Ethernet or the phone's USB cable)…";
const PAIR_HEADER: &str = "Scan this code with the PCphonic app on your phone. It changes every 2 \
minutes; the same code is saved as pair.png in the PCphonic data folder.";

/// Something the user should know while the receiver waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// No network to put in the code yet: it is shown as soon as there is one.
    NoNetwork,
    /// A phone was expected for a while and none reached this PC: the firewall may block it.
    FirewallMaybe,
    /// Phones are paired; none is connected yet.
    NoPhoneYet,
}

/// Shows the pairing code and the hints. Called from the receiver's control thread: every call
/// returns quickly (no waiting on a user).
pub trait PairingView: Send + Sync {
    /// Show this pairing link as a QR code (a new one replaces the one on screen). The link
    /// holds a single-use secret: never log it.
    fn show(&self, uri: &str);
    /// The pairing window closed: take the code away.
    fn hide(&self);
    /// Say a hint.
    fn say(&self, hint: Hint);
    /// Take a hint back (it no longer applies). Nothing if another one replaced it. A console
    /// line cannot be taken back: nothing by default.
    fn unsay(&self, _hint: Hint) {}
}

/// The console tool's view: the code in the terminal and as `pair.png`, the hints as today's
/// English lines.
pub struct ConsoleView {
    dir: DataDir,
    /// `--print-uri`: print the pairing link under the code (development clients).
    print_uri: bool,
}

impl ConsoleView {
    pub fn new(dir: DataDir, print_uri: bool) -> Self {
        Self { dir, print_uri }
    }
}

impl PairingView for ConsoleView {
    /// Clears the console, draws the code and writes `pair.png`.
    fn show(&self, uri: &str) {
        match qr::terminal(uri) {
            // Clear the screen and go home (Windows Terminal and Windows 10+ consoles).
            Ok(art) => println!("\x1b[2J\x1b[H{PAIR_HEADER}\n{art}"),
            Err(e) => tracing::warn!("the pairing code could not be drawn: {e:#}"),
        }
        if self.print_uri {
            // Console only (stdout), like the code itself; never through `tracing`.
            println!("Pairing link: {uri}");
        }
        if let Err(e) = qr::write_png(uri, &self.dir.pair_png()) {
            tracing::warn!("{e:#}");
        }
    }

    fn hide(&self) {
        qr::remove_stale_png(&self.dir);
    }

    fn say(&self, hint: Hint) {
        match hint {
            Hint::NoNetwork => println!("{NO_NETWORK_FOR_CODE}"),
            Hint::FirewallMaybe => println!("{FIREWALL_HINT}"),
            Hint::NoPhoneYet => {
                let n = phones::load(&self.dir).map_or(0, |l| l.phones().len());
                println!(
                    "Waiting for your phone ({n} paired). Run `pcphonic-desktop pair` to add \
                     another one."
                );
            }
        }
    }
}
