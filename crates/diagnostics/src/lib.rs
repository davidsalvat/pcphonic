//! Troubleshooting assistants.
//!
//! Each check is pure: it takes a [`Context`] with what was observed (filled in by each app)
//! and returns an [`Outcome`] with an i18n text key, never literal text.

pub mod checks;

use std::net::Ipv4Addr;

/// What each app has observed. `None` fields mean "could not be determined".
#[derive(Debug, Clone, Default)]
pub struct Context {
    /// Local address and mask of the phone on the current network (if on wifi).
    pub phone_net: Option<(Ipv4Addr, Ipv4Addr)>,
    /// Local addresses and masks of the PC.
    pub pc_nets: Vec<(Ipv4Addr, Ipv4Addr)>,
    pub phone_on_wifi: Option<bool>,
    pub phone_vpn_active: Option<bool>,
    pub pc_vpn_active: Option<bool>,
    pub virtual_mic_installed: Option<bool>,
    /// Whether the PC answered at all during this search: any probe reply or TLS response.
    pub pc_answered: Option<bool>,
    /// How long USB tethering has been on without any answer from the PC on that link
    /// (`None` when tethering is off).
    pub tether_silent_secs: Option<u32>,
    /// Seconds of speech in a row that reached the PC very quietly (`None` when no voice stream).
    /// Seconds without speech neither add nor reset.
    pub voice_quiet_secs: Option<u32>,
    /// Seconds of speech in a row with the phone's microphone clipping (`None` when no voice
    /// stream). Seconds without speech neither add nor reset.
    pub voice_clipping_secs: Option<u32>,
}

/// Action the app can offer with a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    OpenPhoneWifiSettings,
    UseCable,
    CreateDirectConnection,
    InstallVirtualMic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// Not enough data to decide.
    Unknown,
    Problem {
        /// Key in `ui/src/i18n/*.json`, under `diagnostics.`
        message_key: &'static str,
        fix: Option<Fix>,
    },
}

pub trait Check {
    /// Stable identifier in snake_case.
    fn id(&self) -> &'static str;
    fn run(&self, ctx: &Context) -> Outcome;
}

/// Runs every check and returns only the problems, in order of importance.
pub fn run_all(ctx: &Context) -> Vec<(&'static str, Outcome)> {
    checks::all()
        .iter()
        .map(|c| (c.id(), c.run(ctx)))
        .filter(|(_, o)| matches!(o, Outcome::Problem { .. }))
        .collect()
}
