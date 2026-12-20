//! `cable protect` (spec §6): keeps Windows from sending the PC's internet traffic through a
//! phone plugged in with USB tethering (which would spend its mobile data), by giving the
//! tethered interface a high metric (9000, IPv4 and IPv6). Windows keeps the setting for that
//! adapter.
//!
//! Which adapter is the phone's follows the route rule (`netif::is_phone_tether`): an RNDIS
//! adapter always is; an NCM one (the driver also runs USB-C docks' network ports) only when the
//! phone is its gateway. This command runs on its own, with no phone streaming to it, so it
//! cannot see the phone's address: the running app's cable warning names the adapter it saw
//! (`--interface`), and without one an NCM adapter is never guessed.
//!
//! Changing an interface metric needs admin rights, so a normal process relaunches itself
//! through `ShellExecuteExW` with the `runas` verb (one UAC prompt) as `cable protect
//! --elevated` and waits for it. The elevated copy changes the metric and prints what it did.
//!
//! This is one of the two places in the desktop app with `unsafe` (the other is
//! `secure_store.rs`): the Win32 calls below. Each block says why it is sound.

#![allow(unsafe_code)]

use crate::netif::{self, NetIf};

/// The metric given to the tethered interface: far above any automatic metric (Windows picks
/// 5–100 for real links), so a wifi or Ethernet default route always wins.
pub const TETHER_METRIC: u32 = 9000;

/// The elevated relaunch's arguments for `interface` (the one the user named, if any).
pub fn elevated_args(interface: Option<u32>) -> String {
    match interface {
        Some(i) => format!("cable protect --elevated --interface {i}"),
        None => "cable protect --elevated".to_owned(),
    }
}

/// The command that protects tethering adapter `interface` (an OS interface number, not
/// personal data), as the running app's cable warning prints it.
pub fn protect_command(interface: u32) -> String {
    format!("pcphonic-desktop cable protect --interface {interface}")
}

const NO_CABLE: &str = "No phone cable connection found. Plug the phone in with a USB cable, turn \
on USB tethering on the phone, and try again.";

const UNSURE: &str = "A USB network connection was found, but it may be a dock or adapter rather \
than the phone. Plug the phone in with USB tethering on, start PCphonic (`pcphonic-desktop run`) and \
wait until the phone connects over the cable: if the phone's cable is carrying this PC's internet, \
PCphonic then prints the exact `cable protect` command for it.";

/// Why no adapter was picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoTether {
    /// No USB tethering adapter (or not the one named).
    NotFound,
    /// Only NCM adapters, which may be a dock's: the phone's address is needed to tell.
    Unsure,
}

impl NoTether {
    fn message(self) -> &'static str {
        match self {
            Self::NotFound => NO_CABLE,
            Self::Unsure => UNSURE,
        }
    }
}

/// The tethered phone's interface: the one numbered `interface` if it is a USB tethering
/// adapter with a home-network gateway (the running app saw the phone as its gateway);
/// otherwise the first adapter that is a phone without knowing its address (RNDIS).
pub fn pick_tether(ifs: &[NetIf], interface: Option<u32>) -> Result<&NetIf, NoTether> {
    if let Some(index) = interface {
        return ifs
            .iter()
            .find(|i| i.index == index && netif::is_tether(i))
            .ok_or(NoTether::NotFound);
    }
    if let Some(i) = ifs.iter().find(|i| netif::is_phone_tether(i, None)) {
        return Ok(i);
    }
    if ifs.iter().any(netif::is_tether) {
        Err(NoTether::Unsure)
    } else {
        Err(NoTether::NotFound)
    }
}

/// `s` as a NUL-terminated UTF-16 string for Win32.
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `cable protect` (with `elevated` set by the relaunched copy) on `interface`, if named.
pub fn protect(elevated: bool, interface: Option<u32>) -> anyhow::Result<()> {
    if elevated {
        // The elevated copy runs in its own console window, which closes when it exits: show
        // the outcome, success or not, and wait before closing. (`apply` checks the cable.)
        let result = apply(interface);
        if let Err(e) = &result {
            println!("{e:#}");
        }
        win::pause_before_closing();
        return result;
    }
    if let Err(why) = pick_tether(&netif::list(), interface) {
        anyhow::bail!(why.message());
    }
    if win::is_elevated() {
        return apply(interface);
    }
    println!("Windows will ask for permission to change a network setting.");
    let code = win::relaunch_elevated(&elevated_args(interface))?;
    if code == 0 {
        println!("Done: Windows will not use the phone's cable for this PC's internet.");
        Ok(())
    } else {
        anyhow::bail!("the setting could not be changed (see the window that opened)")
    }
}

/// The elevated part: the metric on both IP versions of the tethered interface.
fn apply(interface: Option<u32>) -> anyhow::Result<()> {
    let ifs = netif::list();
    let tether = match pick_tether(&ifs, interface) {
        Ok(t) => t,
        Err(why) => anyhow::bail!(why.message()),
    };
    let mut changed = 0;
    for family in [win::Family::V4, win::Family::V6] {
        match win::set_metric(tether.index, family, TETHER_METRIC) {
            Ok(()) => {
                changed += 1;
                println!(
                    "{family:?}: the phone's cable now has metric {TETHER_METRIC} (no longer used \
                     for this PC's internet)."
                );
            }
            Err(win::MetricError::NotInUse) => {
                println!("{family:?}: not used on the phone's cable; nothing to change.");
            }
            Err(win::MetricError::Failed(code)) => {
                println!("{family:?}: Windows refused the change (error {code}).");
            }
        }
    }
    if changed == 0 {
        anyhow::bail!("nothing was changed");
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_FOUND, NO_ERROR, WAIT_OBJECT_0};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetIpInterfaceEntry, InitializeIpInterfaceEntry, MIB_IPINTERFACE_ROW, SetIpInterfaceEntry,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{
        IsUserAnAdmin, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        ShellExecuteExW,
    };
    use windows::core::PCWSTR;

    use super::wide;

    /// `SW_SHOWNORMAL`.
    const SHOW_NORMAL: i32 = 1;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Family {
        V4,
        V6,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MetricError {
        /// The interface has no such IP version.
        NotInUse,
        /// Any other Win32 error code.
        Failed(u32),
    }

    pub fn is_elevated() -> bool {
        // SAFETY: no arguments, no pointers; returns a BOOL.
        unsafe { IsUserAnAdmin() }.as_bool()
    }

    /// The row with a fixed metric: no automatic metric, `metric`, and (IPv4 only)
    /// `SitePrefixLength` zeroed as `SetIpInterfaceEntry` requires.
    pub fn configure(row: &mut MIB_IPINTERFACE_ROW, family: Family, metric: u32) {
        row.UseAutomaticMetric = false;
        row.Metric = metric;
        if family == Family::V4 {
            row.SitePrefixLength = 0;
        }
    }

    pub fn set_metric(if_index: u32, family: Family, metric: u32) -> Result<(), MetricError> {
        let mut row = MIB_IPINTERFACE_ROW::default();
        // SAFETY: `row` is a valid, writable MIB_IPINTERFACE_ROW owned by this frame;
        // InitializeIpInterfaceEntry only writes default values into it.
        unsafe { InitializeIpInterfaceEntry(&mut row) };
        row.Family = match family {
            Family::V4 => AF_INET,
            Family::V6 => AF_INET6,
        };
        row.InterfaceIndex = if_index;
        // SAFETY: `row` is valid and initialized; Family and InterfaceIndex identify the entry
        // the call fills in. No pointer outlives the call.
        let got = unsafe { GetIpInterfaceEntry(&mut row) };
        if got == ERROR_NOT_FOUND {
            return Err(MetricError::NotInUse);
        }
        if got != NO_ERROR {
            return Err(MetricError::Failed(got.0));
        }
        configure(&mut row, family, metric);
        // SAFETY: `row` was filled by GetIpInterfaceEntry and only its metric fields changed.
        let set = unsafe { SetIpInterfaceEntry(&mut row) };
        if set == NO_ERROR {
            Ok(())
        } else {
            Err(MetricError::Failed(set.0))
        }
    }

    /// Runs this executable again with `args` through UAC (`runas`) and waits for it; returns
    /// its exit code.
    pub fn relaunch_elevated(args: &str) -> anyhow::Result<u32> {
        let exe = std::env::current_exe()
            .map_err(|e| anyhow::anyhow!("cannot find this program's file ({})", e.kind()))?;
        let exe = wide(&exe.to_string_lossy());
        let verb = wide("runas");
        let params = wide(args);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SHOW_NORMAL,
            ..Default::default()
        };
        // SAFETY: `info` is a valid SHELLEXECUTEINFOW with its size set; the three strings are
        // NUL-terminated UTF-16 buffers that live until the end of this function.
        if unsafe { ShellExecuteExW(&mut info) }.is_err() {
            anyhow::bail!("Windows did not give permission; nothing was changed");
        }
        if info.hProcess.is_invalid() {
            anyhow::bail!("the elevated copy did not start; nothing was changed");
        }
        let mut code = 1u32;
        // SAFETY: `hProcess` is the process handle ShellExecuteExW returned because of
        // SEE_MASK_NOCLOSEPROCESS; it is waited on, read and closed exactly once here.
        unsafe {
            if WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
                let _ = GetExitCodeProcess(info.hProcess, &mut code);
            }
            let _ = CloseHandle(info.hProcess);
        }
        Ok(code)
    }

    pub fn pause_before_closing() {
        println!("Press Enter to close this window.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn configure_turns_off_automatic_metric() {
            for family in [Family::V4, Family::V6] {
                let mut row = MIB_IPINTERFACE_ROW {
                    UseAutomaticMetric: true,
                    Metric: 25,
                    SitePrefixLength: 64,
                    ..Default::default()
                };
                configure(&mut row, family, super::super::TETHER_METRIC);
                assert!(!row.UseAutomaticMetric);
                assert_eq!(row.Metric, 9000);
                let site = if family == Family::V4 { 0 } else { 64 };
                assert_eq!(row.SitePrefixLength, site, "{family:?}");
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    //! Stand-ins so the crate builds on the Linux CI leg; `cable protect` is Windows-only.
    #![allow(dead_code)]

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Family {
        V4,
        V6,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MetricError {
        NotInUse,
        Failed(u32),
    }

    pub fn is_elevated() -> bool {
        false
    }

    pub fn set_metric(_: u32, _: Family, _: u32) -> Result<(), MetricError> {
        Err(MetricError::Failed(0))
    }

    pub fn relaunch_elevated(_: &str) -> anyhow::Result<u32> {
        anyhow::bail!("`cable protect` is only available on Windows")
    }

    pub fn pause_before_closing() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn netif(description: &str, gateway_private: bool) -> NetIf {
        NetIf {
            name: "Ethernet 3".to_owned(),
            description: description.to_owned(),
            index: 12,
            addrs: vec!["10.42.0.5".parse().unwrap()],
            has_gateway: true,
            gateway_private,
            gateways: Vec::new(),
            is_default: false,
        }
    }

    const RNDIS: &str = "Remote NDIS based Internet Sharing Device";
    const NCM: &str = "UsbNcm Host Device";

    fn ncm(index: u32) -> NetIf {
        NetIf {
            index,
            gateways: vec!["192.168.1.1".parse().unwrap()],
            ..netif(NCM, true)
        }
    }

    #[test]
    fn picks_the_tethered_interface_only() {
        let wifi = netif("Intel(R) Wi-Fi 6", true);
        let tether = netif(RNDIS, true);
        assert_eq!(
            pick_tether(&[wifi.clone(), tether.clone()], None),
            Ok(&tether)
        );
        assert_eq!(pick_tether(&[wifi], None), Err(NoTether::NotFound));
        assert_eq!(
            pick_tether(&[netif(RNDIS, false)], None),
            Err(NoTether::NotFound)
        );
    }

    /// Review follow-up: Windows' NCM driver also runs USB-C docks' network ports, and with no
    /// phone streaming nothing tells a phone's NCM tethering from a dock (the route rule needs
    /// the phone's address as the link's gateway). So an NCM adapter is never picked on its
    /// description alone: an RNDIS one still is (only phones present it).
    #[test]
    fn an_ncm_adapter_alone_is_not_picked_without_the_running_app() {
        assert_eq!(pick_tether(&[ncm(12)], None), Err(NoTether::Unsure));
        let rndis = NetIf {
            index: 14,
            ..netif(RNDIS, true)
        };
        assert_eq!(pick_tether(&[ncm(12), rndis.clone()], None), Ok(&rndis));
    }

    /// The running app names the adapter it saw carrying the PC's internet from the phone (the
    /// phone was its gateway): `--interface` picks exactly that one, if it is still a USB
    /// tethering adapter with a home-network gateway.
    #[test]
    fn the_named_interface_is_picked_only_if_it_is_a_usb_tether() {
        let wifi = NetIf {
            index: 3,
            ..netif("Intel(R) Wi-Fi 6", true)
        };
        let ifs = [wifi, ncm(12), ncm(15)];
        assert_eq!(pick_tether(&ifs, Some(15)), Ok(&ifs[2]));
        assert_eq!(pick_tether(&ifs, Some(12)), Ok(&ifs[1]));
        assert_eq!(pick_tether(&ifs, Some(3)), Err(NoTether::NotFound), "wifi");
        assert_eq!(pick_tether(&ifs, Some(99)), Err(NoTether::NotFound), "gone");
        let public = NetIf {
            index: 20,
            ..netif(NCM, false)
        };
        assert_eq!(pick_tether(&[public], Some(20)), Err(NoTether::NotFound));
    }

    fn parse_protect(line: &str) -> (bool, Option<u32>) {
        use clap::Parser as _;
        let mut words = line.split(' ');
        assert_eq!(words.next(), Some("pcphonic-desktop"));
        let args = std::iter::once("pcphonic-desktop").chain(words);
        let cli = crate::cli::Cli::try_parse_from(args).unwrap();
        let crate::cli::Command::Cable {
            action:
                crate::cli::CableCommand::Protect {
                    elevated,
                    interface,
                },
        } = cli.command
        else {
            panic!("cable protect expected")
        };
        (elevated, interface)
    }

    #[test]
    fn relaunch_arguments_are_the_hidden_elevated_command() {
        for interface in [None, Some(15)] {
            let line = format!("pcphonic-desktop {}", elevated_args(interface));
            assert_eq!(parse_protect(&line), (true, interface), "{line}");
        }
    }

    /// The cable warning's command names the adapter, so `cable protect` needs no guess.
    #[test]
    fn the_warning_command_names_the_interface() {
        assert_eq!(parse_protect(&protect_command(15)), (false, Some(15)));
    }

    #[cfg(windows)]
    #[test]
    fn wide_strings_end_in_nul() {
        assert_eq!(wide("ab"), [u16::from(b'a'), u16::from(b'b'), 0]);
        assert_eq!(wide(""), [0]);
    }
}
