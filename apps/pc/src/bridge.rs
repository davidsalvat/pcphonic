//! What the window and the tray need from the receiver, without Tauri (desktop app spec §6).
//!
//! [`Bridge`] owns the running receiver; the Tauri commands in `main.rs` are one line each over
//! it. [`AppView`] is the receiver's [`PairingView`] for the window: it keeps the pairing link
//! for [`Bridge::pairing_uri`] and tells the frontend through an [`Emit`] (events `pairing` and
//! `hint`). The pure rules ([`tray_state`], [`parse_position`]) are tested here.

use std::sync::{Arc, Mutex, RwLock};

use pcphonic_desktop::devices::SetupError;
use pcphonic_desktop::{
    Connection, Hint, PairingView, PhoneEntry, PhoneKey, Position, PositionChoice, ReceiverConfig,
    ReceiverHandle, UiSnapshot,
};
use serde::Serialize;
use serde_json::json;

/// Why the receiver could not start, for the window (`{ key }`, an i18n key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StartError {
    pub key: &'static str,
}

/// The i18n key that explains a failed start: VB-CABLE missing or unusable, another PCphonic
/// (the app or the console tool) already open on the same folder, or anything else.
pub fn start_error_key(e: &anyhow::Error) -> &'static str {
    if e.chain().any(|c| c.downcast_ref::<SetupError>().is_some()) {
        "startError.cableMissing"
    } else if e
        .chain()
        .any(|c| c.to_string() == pcphonic_desktop::ALREADY_RUNNING)
    {
        "startError.alreadyOpen"
    } else {
        "startError.other"
    }
}

/// Why the receiver could not start, for the log: every cause in the chain, outermost first,
/// without personal data. An I/O error gives its kind (and Windows code), a setup error its
/// variant (device names left out), and any other message loses each word that looks like a
/// path or a network address (a path carries the user's name).
pub fn start_failure_cause(e: &anyhow::Error) -> String {
    let parts: Vec<String> = e
        .chain()
        .map(|c| {
            if let Some(io) = c.downcast_ref::<std::io::Error>() {
                match io.raw_os_error() {
                    Some(code) => format!("io: {:?} (os {code})", io.kind()),
                    None => format!("io: {:?}", io.kind()),
                }
            } else if let Some(setup) = c.downcast_ref::<SetupError>() {
                let debug = format!("{setup:?}");
                let variant = debug
                    .split(|ch: char| !ch.is_ascii_alphanumeric())
                    .next()
                    .unwrap_or_default();
                format!("setup: {variant}")
            } else if c.to_string() == pcphonic_desktop::ALREADY_RUNNING {
                "already running".to_owned()
            } else {
                redact(&c.to_string())
            }
        })
        .collect();
    parts.join(": ")
}

/// `text` with network addresses and paths replaced by `…`. A path can hold spaces (the user's
/// name in `C:\Users\Ana Pérez`), so from a word that looks like one everything goes up to the
/// end of that run: a word that ends a clause (`,` `;` `:` `.` `)` or a closing quote), or the
/// end of the text.
fn redact(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut in_path = false;
    for word in text.split_whitespace() {
        in_path |= path_like(word);
        if in_path || address_like(word) {
            if out.last() != Some(&"…") {
                out.push("…");
            }
            if in_path && word.ends_with([',', ';', ':', '.', ')', '"', '\'', '`']) {
                in_path = false;
            }
        } else {
            out.push(word);
        }
    }
    out.join(" ")
}

fn path_like(word: &str) -> bool {
    word.contains(['\\', '/', '@'])
}

/// An IPv4 or IPv6 address, with or without a port (`[::1]:80`, `[fe80::1%3]:47001`).
fn address_like(word: &str) -> bool {
    let bare = word.trim_matches(|c: char| "\"'`(){}<>,;".contains(c));
    let bare = bare.trim_end_matches(['.', ':']);
    let unbracketed: String = bare.chars().filter(|c| !matches!(c, '[' | ']')).collect();
    bare.contains("::")
        || bare.parse::<std::net::SocketAddr>().is_ok()
        || unbracketed.parse::<std::net::IpAddr>().is_ok()
        || bare
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok()
}

/// Sends an event to the window (an `AppHandle` in the app, a recorder in tests). Must return
/// quickly: the receiver's control thread calls it.
pub trait Emit: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: serde_json::Value);
}

/// The tray icon's colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    /// Green: a phone streams.
    Ok,
    /// Amber: searching for the phone, or its audio comes and goes.
    Warn,
    /// Red: nothing plays any more.
    Bad,
}

/// The tray colour for what the window shows.
pub fn tray_state(s: &UiSnapshot) -> TrayState {
    match s.connection {
        Connection::Connected => TrayState::Ok,
        Connection::Searching | Connection::Unstable => TrayState::Warn,
        Connection::Problem => TrayState::Bad,
    }
}

/// The frontend's position choice: `"auto"` or one of the four positions (lowercase).
pub fn parse_position(choice: &str) -> Option<PositionChoice> {
    let fixed = match choice {
        "auto" => return Some(PositionChoice::Auto),
        "ear" => Position::Ear,
        "hand" => Position::Hand,
        "table" => Position::Table,
        "far" => Position::Far,
        _ => return None,
    };
    Some(PositionChoice::Fixed(fixed))
}

/// The i18n key of a hint (`ui/src/i18n/*.json`).
pub fn hint_key(hint: Hint) -> &'static str {
    match hint {
        Hint::NoNetwork => "hint.noNetwork",
        Hint::FirewallMaybe => "hint.firewallMaybe",
        Hint::NoPhoneYet => "hint.noPhoneYet",
    }
}

/// The receiver's pairing view for the window.
pub struct AppView {
    /// The pairing link on screen (a single-use secret: never logged).
    uri: Mutex<Option<String>>,
    /// The last hint, for a window that was not listening when it was said.
    hint: Mutex<Option<Hint>>,
    out: Arc<dyn Emit>,
}

/// A hint for the window (`{ key }`, an i18n key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HintKey {
    pub key: &'static str,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl AppView {
    pub fn new(out: Arc<dyn Emit>) -> Self {
        Self {
            uri: Mutex::new(None),
            hint: Mutex::new(None),
            out,
        }
    }

    /// The pairing link to draw as a QR, `None` while no pairing window is open.
    pub fn uri(&self) -> Option<String> {
        lock(&self.uri).clone()
    }

    /// The last hint said, kept until a newer one replaces it or it is taken back (`hint`
    /// event with `null`). `hint.noNetwork` also goes when a code is on screen (there is a
    /// network again). `hint.noPhoneYet` stays
    /// after a phone connects; the window shows hints only while it is searching.
    pub fn hint(&self) -> Option<HintKey> {
        lock(&self.hint).map(|h| HintKey { key: hint_key(h) })
    }

    fn set(&self, uri: Option<&str>) {
        *lock(&self.uri) = uri.map(str::to_owned);
        self.out.emit("pairing", json!({ "uri": uri }));
    }
}

impl PairingView for AppView {
    fn show(&self, uri: &str) {
        {
            let mut hint = lock(&self.hint);
            if *hint == Some(Hint::NoNetwork) {
                *hint = None;
            }
        }
        self.set(Some(uri));
    }

    fn hide(&self) {
        self.set(None);
    }

    fn say(&self, hint: Hint) {
        *lock(&self.hint) = Some(hint);
        self.out.emit("hint", json!(hint_key(hint)));
    }

    fn unsay(&self, hint: Hint) {
        {
            let mut last = lock(&self.hint);
            if *last != Some(hint) {
                return;
            }
            *last = None;
        }
        self.out.emit("hint", serde_json::Value::Null);
    }
}

/// The running receiver and what the window asked of it.
pub struct Bridge {
    /// `None` when it could not start, or once the app has stopped it.
    handle: RwLock<Option<ReceiverHandle>>,
    /// Why it could not start (the window explains it; the app stays open).
    start_error: Option<StartError>,
    view: Arc<AppView>,
}

impl Bridge {
    /// Starts the receiver; its pairing code and hints go to `out`. A failed start is kept in
    /// [`start_error`](Self::start_error) (and logged), never fatal: every command is then
    /// a harmless no-op.
    pub fn start(cfg: ReceiverConfig, out: Arc<dyn Emit>) -> Self {
        let view = Arc::new(AppView::new(out));
        let (handle, start_error) =
            match pcphonic_desktop::start(cfg, Arc::clone(&view) as Arc<dyn PairingView>) {
                Ok(h) => (Some(h), None),
                Err(e) => {
                    let key = start_error_key(&e);
                    // Never the raw chain: its messages can carry paths (the user's name).
                    tracing::error!(
                        "the receiver could not start ({key}): {}",
                        start_failure_cause(&e)
                    );
                    (None, Some(StartError { key }))
                }
            };
        Self {
            handle: RwLock::new(handle),
            start_error,
            view,
        }
    }

    /// Why the receiver could not start; `None` when it runs (or ran).
    pub fn start_error(&self) -> Option<StartError> {
        self.start_error
    }

    /// Runs `f` on the receiver; `None` once it is stopped.
    fn with<T>(&self, f: impl FnOnce(&ReceiverHandle) -> T) -> Option<T> {
        let guard = match self.handle.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.as_ref().map(f)
    }

    pub fn snapshot(&self) -> Option<UiSnapshot> {
        self.with(ReceiverHandle::snapshot)
    }

    pub fn set_mute(&self, on: bool) {
        self.with(|h| h.set_mute(on));
    }

    /// `Err` for a choice the frontend should never send.
    pub fn set_position(&self, choice: &str) -> Result<(), String> {
        let choice = parse_position(choice).ok_or_else(|| "unknown position".to_owned())?;
        self.with(|h| h.set_position(choice));
        Ok(())
    }

    pub fn set_denoise(&self, on: bool) {
        self.with(|h| h.set_denoise(on));
    }

    pub fn compare(&self, down: bool) {
        self.with(|h| h.compare(down));
    }

    pub fn open_pairing(&self) {
        self.with(ReceiverHandle::open_pairing);
    }

    pub fn forget_phone(&self, key: PhoneKey) {
        self.with(|h| h.forget_phone(key));
    }

    pub fn phones(&self) -> Vec<PhoneEntry> {
        self.with(ReceiverHandle::phones).unwrap_or_default()
    }

    pub fn pairing_uri(&self) -> Option<String> {
        self.view.uri()
    }

    /// The last hint (see [`AppView::hint`]).
    pub fn hint(&self) -> Option<HintKey> {
        self.view.hint()
    }

    /// Stops the receiver and waits for it (safe from any thread). Later calls do nothing.
    pub fn shutdown(&self) -> anyhow::Result<()> {
        let handle = match self.handle.write() {
            Ok(mut g) => g.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        handle.map_or(Ok(()), ReceiverHandle::shutdown)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pcphonic_desktop::devices::SetupError;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, serde_json::Value)>>);

    impl Emit for Recorder {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_owned(), payload));
        }
    }

    fn snap(connection: Connection) -> UiSnapshot {
        UiSnapshot {
            connection,
            ..UiSnapshot::default()
        }
    }

    #[test]
    fn tray_state_mapping() {
        assert_eq!(tray_state(&snap(Connection::Connected)), TrayState::Ok);
        assert_eq!(tray_state(&snap(Connection::Searching)), TrayState::Warn);
        assert_eq!(tray_state(&snap(Connection::Unstable)), TrayState::Warn);
        assert_eq!(tray_state(&snap(Connection::Problem)), TrayState::Bad);
    }

    #[test]
    fn position_choices_from_the_frontend() {
        assert_eq!(parse_position("auto"), Some(PositionChoice::Auto));
        assert_eq!(
            parse_position("ear"),
            Some(PositionChoice::Fixed(Position::Ear))
        );
        assert_eq!(
            parse_position("far"),
            Some(PositionChoice::Fixed(Position::Far))
        );
        // The pocket was only ever drawn (it is processed as the hand): not a choice.
        assert_eq!(parse_position("pocket"), None);
        assert_eq!(parse_position("Ear"), None);
        assert_eq!(parse_position(""), None);
    }

    #[test]
    fn last_hint_is_kept_for_the_window() {
        let view = AppView::new(Arc::new(Recorder::default()));
        assert_eq!(view.hint(), None);
        // Said before the window listens: still there when it asks.
        view.say(Hint::NoNetwork);
        assert_eq!(
            view.hint(),
            Some(HintKey {
                key: "hint.noNetwork"
            })
        );
        // A code on screen needs a network: that hint is no longer true.
        view.show("https://pcphonic.app/p#abc");
        assert_eq!(view.hint(), None);
        // A newer hint replaces the older one; hiding the code keeps it.
        view.say(Hint::FirewallMaybe);
        view.say(Hint::NoPhoneYet);
        view.hide();
        assert_eq!(
            view.hint(),
            Some(HintKey {
                key: "hint.noPhoneYet"
            })
        );
    }

    #[test]
    fn a_hint_taken_back_leaves_the_window() {
        let rec = Arc::new(Recorder::default());
        let view = AppView::new(Arc::clone(&rec) as Arc<dyn Emit>);
        view.say(Hint::FirewallMaybe);
        view.unsay(Hint::FirewallMaybe);
        assert_eq!(view.hint(), None);
        assert_eq!(
            rec.0.lock().unwrap().last(),
            Some(&("hint".to_owned(), serde_json::Value::Null))
        );
        // Another hint said since stays.
        view.say(Hint::NoPhoneYet);
        view.unsay(Hint::FirewallMaybe);
        assert_eq!(
            view.hint(),
            Some(HintKey {
                key: "hint.noPhoneYet"
            })
        );
        assert_eq!(
            rec.0.lock().unwrap().len(),
            3,
            "nothing told for a hint not shown"
        );
    }

    #[test]
    fn view_keeps_the_link_and_tells_the_window() {
        let rec = Arc::new(Recorder::default());
        let view = AppView::new(Arc::clone(&rec) as Arc<dyn Emit>);
        view.show("https://pcphonic.app/p#abc");
        assert_eq!(view.uri().as_deref(), Some("https://pcphonic.app/p#abc"));
        view.say(Hint::FirewallMaybe);
        view.hide();
        assert_eq!(view.uri(), None);
        let seen = rec.0.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                (
                    "pairing".to_owned(),
                    json!({ "uri": "https://pcphonic.app/p#abc" })
                ),
                ("hint".to_owned(), json!("hint.firewallMaybe")),
                ("pairing".to_owned(), json!({ "uri": null })),
            ]
        );
    }

    /// Device run D0: a start showed `startError.other` and nothing said why. The log line
    /// names each cause in the chain without personal data: no paths, no addresses.
    #[test]
    fn start_failure_cause_is_logged_without_personal_data() {
        let bind = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::AddrInUse))
            .context("cannot listen on 192.168.1.20:47001 for phones")
            .context("starting the secure server");
        let cause = start_failure_cause(&bind);
        assert!(cause.contains("starting the secure server"), "{cause}");
        assert!(cause.contains("cannot listen on"), "{cause}");
        assert!(cause.contains("AddrInUse"), "{cause}");
        assert!(!cause.contains("192.168"), "{cause}");

        let file = anyhow::anyhow!(
            r"cannot read C:\Users\Ana Pérez\AppData\Roaming\PCphonic\identity.json"
        )
        .context("loading the PC's identity");
        let cause = start_failure_cause(&file);
        assert!(cause.contains("loading the PC's identity"), "{cause}");
        assert!(!cause.contains("Users"), "{cause}");
        assert!(!cause.contains("Pérez"), "{cause}");
        assert!(!cause.contains("AppData"), "{cause}");

        // A space in the last segment: the whole run goes, up to the sentence's punctuation.
        let tail = anyhow::anyhow!(r"cannot open C:\Users\Ana Pérez.json, giving up");
        let cause = start_failure_cause(&tail);
        assert!(!cause.contains("Pérez"), "{cause}");
        assert!(!cause.contains(".json"), "{cause}");
        assert!(cause.starts_with("cannot open …"), "{cause}");
        assert!(cause.ends_with("giving up"), "{cause}");
        let quoted = anyhow::anyhow!(r#"cannot read "D:\Mis cosas\Ana Pérez\phones.json""#);
        let cause = start_failure_cause(&quoted);
        assert!(
            !cause.contains("Pérez") && !cause.contains("cosas"),
            "{cause}"
        );

        // IPv6, bracketed with a port or bare.
        let v6 = anyhow::anyhow!("cannot bind [::1]:80 or [fe80::1%3]:47001 or fe80::1");
        let cause = start_failure_cause(&v6);
        assert!(!cause.contains("::1") && !cause.contains("fe80"), "{cause}");
        assert!(cause.starts_with("cannot bind"), "{cause}");

        let rate = anyhow::Error::from(SetupError::WrongRate {
            device: "CABLE Input".into(),
            rate: 44_100,
        });
        assert_eq!(start_failure_cause(&rate), "setup: WrongRate");
        let open = anyhow::anyhow!(pcphonic_desktop::ALREADY_RUNNING);
        assert_eq!(start_failure_cause(&open), "already running");
    }

    #[test]
    fn start_errors_have_a_key() {
        let cable = anyhow::Error::from(SetupError::CableMissing).context("starting");
        assert_eq!(start_error_key(&cable), "startError.cableMissing");
        let open = anyhow::anyhow!(pcphonic_desktop::ALREADY_RUNNING);
        assert_eq!(start_error_key(&open), "startError.alreadyOpen");
        assert_eq!(
            start_error_key(&anyhow::anyhow!("cannot bind")),
            "startError.other"
        );
    }

    /// Starting a receiver needs Windows: the PC's key is protected by DPAPI.
    #[cfg(windows)]
    mod running {
        use std::thread;
        use std::time::{Duration, Instant};

        use pcphonic_desktop::{DataDir, OutputChoice, RunArgs};
        use pcphonic_proto::PAIRING_BASE;

        use super::*;

        fn scratch_config(dir: &tempfile::TempDir) -> ReceiverConfig {
            ReceiverConfig {
                data_dir: DataDir::at(dir.path().join("PCphonic")),
                // Discovery on any free port: other tests run receivers at the same time.
                run: RunArgs {
                    port: 0,
                    ..RunArgs::default()
                },
                pairing: false,
                output: OutputChoice::Null,
                console: false,
            }
        }

        #[test]
        fn start_failure_keeps_the_app_open_with_a_key() {
            // A receiver already holds this data folder: the bridge still exists and says why.
            let dir = tempfile::tempdir().unwrap();
            let first = pcphonic_desktop::start(
                scratch_config(&dir),
                Arc::new(AppView::new(Arc::new(Recorder::default()))),
            )
            .unwrap();
            let rec = Arc::new(Recorder::default());
            let bridge = Bridge::start(scratch_config(&dir), Arc::clone(&rec) as Arc<dyn Emit>);
            assert_eq!(
                bridge.start_error(),
                Some(StartError {
                    key: "startError.alreadyOpen"
                })
            );
            // Every command is harmless without a receiver.
            assert_eq!(bridge.snapshot(), None);
            bridge.set_mute(true);
            assert!(bridge.set_position("ear").is_ok());
            bridge.set_denoise(false);
            bridge.compare(true);
            bridge.open_pairing();
            assert!(bridge.phones().is_empty());
            assert_eq!(bridge.pairing_uri(), None);
            bridge.shutdown().unwrap();
            first.shutdown().unwrap();
        }

        /// With no phone paired the window gets a code at once. A PC with no home-network
        /// address (a CI runner) cannot draw one: the window is told so instead.
        #[test]
        fn opens_with_no_paired_phone() {
            let dir = tempfile::tempdir().unwrap();
            let rec = Arc::new(Recorder::default());
            let bridge = Bridge::start(scratch_config(&dir), Arc::clone(&rec) as Arc<dyn Emit>);
            assert_eq!(bridge.start_error(), None);
            let no_network = Some(HintKey {
                key: hint_key(Hint::NoNetwork),
            });
            let t0 = Instant::now();
            let uri = loop {
                if let Some(uri) = bridge.pairing_uri() {
                    break Some(uri);
                }
                if bridge.hint() == no_network {
                    break None;
                }
                assert!(
                    t0.elapsed() < Duration::from_secs(10),
                    "no pairing code and no network said: {:?}",
                    rec.0.lock().unwrap()
                );
                thread::sleep(Duration::from_millis(20));
            };
            if let Some(uri) = uri {
                assert!(uri.starts_with(PAIRING_BASE), "not a pairing link");
            } else {
                // Said only because this PC really has no address a phone could reach.
                let ifs = pcphonic_desktop::netif::list();
                assert!(
                    pcphonic_desktop::netif::advertised_addrs(
                        &ifs,
                        pcphonic_proto::MAX_PAIRING_ADDRS
                    )
                    .is_empty(),
                    "no network said on a PC with a home-network address"
                );
            }
            assert!(bridge.phones().is_empty());
            assert_eq!(
                bridge.snapshot().map(|s| s.connection),
                Some(Connection::Searching)
            );
            bridge.shutdown().unwrap();
            assert_eq!(bridge.pairing_uri(), None, "the code stays after stopping");
            assert_eq!(bridge.snapshot(), None);
            bridge.shutdown().unwrap();
        }
    }
}
