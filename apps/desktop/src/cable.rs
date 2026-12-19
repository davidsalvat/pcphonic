//! `cable protect` (spec §6): keeps Windows from sending the PC's internet traffic through a
//! phone plugged in with USB tethering (which would spend its mobile data), by giving the
//! tethered interface a high metric (9000, IPv4 and IPv6). Windows keeps the setting for that
//! adapter.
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

/// Arguments of the elevated relaunch.
pub const ELEVATED_ARGS: &str = "cable protect --elevated";

const NO_CABLE: &str = "No phone cable connection found. Plug the phone in with a USB cable, turn \
on USB tethering on the phone, and try again.";

/// The tethered phone's interface (the first one, if several phones are plugged in).
pub fn pick_tether(ifs: &[NetIf]) -> Option<&NetIf> {
    ifs.iter().find(|i| netif::is_tether(i))
}

/// `s` as a NUL-terminated UTF-16 string for Win32.
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `cable protect` (with `elevated` set by the relaunched copy).
pub fn protect(elevated: bool) -> anyhow::Result<()> {
    if elevated {
        // The elevated copy runs in its own console window, which closes when it exits: show
        // the outcome, success or not, and wait before closing. (`apply` checks the cable.)
        let result = apply();
        if let Err(e) = &result {
            println!("{e:#}");
        }
        win::pause_before_closing();
        return result;
    }
    if pick_tether(&netif::list()).is_none() {
        anyhow::bail!(NO_CABLE);
    }
    if win::is_elevated() {
        return apply();
    }
    println!("Windows will ask for permission to change a network setting.");
    let code = win::relaunch_elevated(ELEVATED_ARGS)?;
    if code == 0 {
        println!("Done: Windows will not use the phone's cable for this PC's internet.");
        Ok(())
    } else {
        anyhow::bail!("the setting could not be changed (see the window that opened)")
    }
}

/// The elevated part: the metric on both IP versions of the tethered interface.
fn apply() -> anyhow::Result<()> {
    let ifs = netif::list();
    let Some(tether) = pick_tether(&ifs) else {
        anyhow::bail!(NO_CABLE);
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

    #[test]
    fn picks_the_tethered_interface_only() {
        let wifi = netif("Intel(R) Wi-Fi 6", true);
        let tether = netif("Remote NDIS based Internet Sharing Device", true);
        assert_eq!(pick_tether(&[wifi.clone(), tether.clone()]), Some(&tether));
        assert_eq!(pick_tether(&[wifi]), None);
        assert_eq!(
            pick_tether(&[netif("Remote NDIS based Internet Sharing Device", false)]),
            None
        );
    }

    #[test]
    fn relaunch_arguments_are_the_hidden_elevated_command() {
        use clap::Parser as _;
        let args = std::iter::once("pcphonic-desktop").chain(ELEVATED_ARGS.split(' '));
        let cli = crate::cli::Cli::try_parse_from(args).unwrap();
        assert!(matches!(
            cli.command,
            crate::cli::Command::Cable {
                action: crate::cli::CableCommand::Protect { elevated: true }
            }
        ));
    }

    #[cfg(windows)]
    #[test]
    fn wide_strings_end_in_nul() {
        assert_eq!(wide("ab"), [u16::from(b'a'), u16::from(b'b'), 0]);
        assert_eq!(wide(""), [0]);
    }
}
