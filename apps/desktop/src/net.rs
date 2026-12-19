//! The phase-2 secure connection's pieces of the receiver (spec §3, §4, §5, §6, §8): the
//! engine's network half behind the QUIC server ([`EngineSink`]) and the control thread
//! ([`Control`]). [`crate::receiver::start`] puts them together.
//!
//! Threads:
//! - **audio**: unchanged from phase 1 ([`crate::run::Renderer`]).
//! - **tokio runtime** (2 workers, spec §4.1): the QUIC [`Server`] (its datagram tasks feed the
//!   [`EngineSink`], i.e. the engine's `NetSide`), the discovery probe responder, and a task
//!   that forwards server events to the control thread. Nothing on these workers blocks.
//! - **control** (`pcphonic-control`, std thread): everything that does file or system I/O —
//!   shows the pairing code through the [`PairingView`], prints events on the console, saves
//!   paired/seen phones in `phones.json`, polls that file every second (a `phones forget`
//!   drops the phone within ~1 s), polls the interfaces every 2 s (`Addresses`, mDNS, cable
//!   warning) and says the firewall hint. It keeps the Mic owner's route for the window and takes
//!   the handle's requests ([`ControlMsg`]).
//! - **voice** (`pcphonic-voice`, phase 3, unless `--voice off`): the engine's voice stage between
//!   the network and the audio side ([`crate::voice`]), started and warmed up before the server.
//! - **keys** (`pcphonic-keys`, console only, when stdin is a terminal): `c` then Enter compares
//!   the original and the clean voice.
//! - **stats** (`pcphonic-stats`): the per-second stats loop of phase 1 (with `quic_rtt_us` and
//!   the `voice_*` columns), which also feeds the window's snapshot.
//!
//! Logging: never names, addresses, fingerprints, tokens, the pairing URI or quinn error text.
//! Phone names appear on the console only (spec §4.3), made safe for the terminal.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use pcphonic_engine::{NetEvent, NetSide};
use pcphonic_proto::control::MAX_ADDRESSES;
use pcphonic_proto::{MAX_PAIRING_ADDRS, Majors, ModuleOpen, PairingInfo, PcId};
use pcphonic_transport::mdns::Advertiser;
use pcphonic_transport::{
    Congestion, MicSink, Server, ServerEvent, TrustState, TrustedPhone, WindowClosed,
    run_responder_noting,
};
use tracing::{info, warn};

use crate::cli::Cc;
use crate::netif::{self, NetIf};
use crate::paths::DataDir;
use crate::phones::{self, SeenOnDisk, printable_name};
use crate::qr;
use crate::route::{encode_route, new_path, route_of};
use crate::run::{NetShared, SILENT_PHONE_US, end_phone_session};
use crate::view::{Hint, PairingView};

/// How often `phones.json` is checked for changes (spec §3.5: a forgotten phone drops ~1 s).
const TRUST_POLL: Duration = Duration::from_secs(1);
/// How often the interfaces are listed (spec §5.2).
const ADDR_POLL: Duration = Duration::from_secs(2);
/// A phone's `last_seen` is written at most this often.
const LAST_SEEN_EVERY: Duration = Duration::from_secs(60);
/// No phone reached the PC for this long while one was expected: say [`Hint::FirewallMaybe`].
const FIREWALL_HINT_AFTER: Duration = Duration::from_secs(30);
/// Granularity of the control loop.
const CONTROL_TICK: Duration = Duration::from_millis(100);

/// The console warning when the phone's cable (adapter `interface`) carries this PC's internet.
fn cable_data_warning(interface: u32) -> String {
    format!(
        "This PC is using the phone's connection for its internet, which may spend the phone's \
         mobile data. Run `{}` to stop that (it asks for admin once).",
        crate::cable::protect_command(interface)
    )
}

/// The tethering adapters the cable data warning was said for (Review N2): once each per run,
/// not again every time a phone starts streaming (an NCM phone is only recognised while it
/// streams, so its adapter seems to come and go with the stream).
#[derive(Debug, Default)]
struct CableWarning {
    said: Vec<u32>,
}

impl CableWarning {
    /// `tether`: the adapter carrying the PC's internet from a phone now, if any. True when
    /// the warning is due for it.
    fn due(&mut self, tether: Option<u32>) -> bool {
        match tether {
            Some(i) if !self.said.contains(&i) => {
                self.said.push(i);
                true
            }
            _ => false,
        }
    }
}

/// What the control thread is told: a server event, or a request from the handle.
pub enum ControlMsg {
    Server(ServerEvent),
    /// Open a pairing window (the window's "add a phone").
    OpenPairing,
}

/// The engine's network half behind the QUIC server ([`MicSink`]): Mic frames and ClockPongs
/// of the streaming phone go to `NetSide`, ClockPings come from it.
///
/// Called by the server's datagram tasks with its Mic lock held: atomics and the engine's
/// lock-free ring only; the only log is a rejected stream format (rare, once per open).
pub struct EngineSink {
    net: NetSide,
    shared: Arc<NetShared>,
    /// Audio arrived since the stream started (or since it last went silent).
    streaming: bool,
    last_audio_us: u64,
}

impl EngineSink {
    pub fn new(net: NetSide, shared: Arc<NetShared>) -> Self {
        Self {
            net,
            shared,
            streaming: false,
            last_audio_us: 0,
        }
    }
}

impl MicSink for EngineSink {
    fn stream_started(&mut self, open: &ModuleOpen) {
        self.streaming = false;
        if self.net.start_stream(open) {
            self.shared.session.fetch_add(1, Ordering::Relaxed);
            self.shared.connected.store(true, Ordering::Relaxed);
        } else {
            warn!("the phone sent audio in a format this PC does not play; ignoring it");
        }
    }

    fn on_datagram(&mut self, dg: &[u8], arrival_us: u64) {
        match self.net.on_quic_datagram(dg, arrival_us) {
            NetEvent::Audio => {
                self.last_audio_us = arrival_us;
                self.shared
                    .last_audio_us
                    .store(arrival_us, Ordering::Relaxed);
                if !self.streaming {
                    self.streaming = true;
                    self.shared.connected.store(true, Ordering::Relaxed);
                }
            }
            NetEvent::Pong => self.shared.publish_clock(&self.net),
            _ => {}
        }
    }

    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        // Called at least twice a second while a phone streams: also the place to notice that
        // its audio stopped without the stream ending (as phase 1 did after 3 s of silence).
        if self.streaming && now_us.saturating_sub(self.last_audio_us) >= SILENT_PHONE_US {
            self.streaming = false;
            end_phone_session(&mut self.net, &self.shared);
        }
        self.net.make_quic_ping(now_us, out)
    }

    fn stream_ended(&mut self) {
        self.streaming = false;
        // The stream is over: a late frame of it must not play or mark the phone connected.
        self.net.stop_stream();
        self.shared.connected.store(false, Ordering::Relaxed);
        self.shared.session.fetch_add(1, Ordering::Relaxed);
    }
}

/// Removes `pair.png` when dropped: the code must not outlive the process, however it ends.
pub struct PngGuard(pub DataDir);

impl Drop for PngGuard {
    fn drop(&mut self) {
        qr::remove_stale_png(&self.0);
    }
}

/// The Windows computer name, shown on the phone only (sent inside QUIC, never logged).
pub fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "PC".to_owned())
}

pub fn congestion(cc: Cc) -> Congestion {
    match cc {
        Cc::Floor => Congestion::Floor,
        Cc::Default => Congestion::Default,
    }
}

/// The discovery responder on UDP `probe_port` (47800): answers probes carrying our id (and sets
/// `probed` when it does: a phone reached this PC). If the
/// port is taken, phones still find the PC by mDNS and remembered addresses.
pub fn start_responder(
    rt: &tokio::runtime::Runtime,
    probe_port: u16,
    pc_id: PcId,
    quic_port: u16,
    majors: Majors,
    probed: Arc<AtomicBool>,
) {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, probe_port))
        .and_then(|s| s.set_nonblocking(true).map(|()| s))
        .and_then(|s| {
            let _rt = rt.enter();
            tokio::net::UdpSocket::from_std(s)
        });
    match socket {
        Ok(socket) => {
            rt.spawn(run_responder_noting(
                socket,
                pc_id,
                Arc::new(AtomicU16::new(quic_port)),
                majors,
                probed,
            ));
        }
        Err(e) => warn!(
            "the discovery port is busy ({}); phones will find this PC by its name on the \
             network instead",
            e.kind()
        ),
    }
}

/// `phones.json`'s modification time (`None`: no file).
fn phones_mtime(dir: &DataDir) -> Option<SystemTime> {
    std::fs::metadata(dir.phones())
        .and_then(|m| m.modified())
        .ok()
}

/// What to do with the firewall hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HintStep {
    Say,
    /// Take it back: a phone got through after all.
    Unsay,
}

/// Whether a phone is expected to reach the PC now: only while a pairing code is on screen. A
/// phone paired earlier stays silent until the user presses "Empezar", so an idle one cannot be
/// told from a blocked one: the PC does not guess (the phone reports its own trouble). Even
/// with a code on screen the user may still be installing the phone app, so the hint's copy
/// asks first ("¿Has escaneado el código y no conecta?…").
fn phone_expected(pairing_open: bool) -> bool {
    pairing_open
}

/// The firewall hint's rule: said once, when a phone has been expected ([`phone_expected`]) for
/// [`FIREWALL_HINT_AFTER`] and nothing from any phone reached the PC in this run (no pairing, no
/// connection, no discovery probe). Once anything did, it is never said, and
/// taken back if it was (Task 14 device run: it stayed on screen after the phone paired).
#[derive(Debug)]
struct FirewallHint {
    /// Since when a phone has been expected without one arriving.
    expecting_since: Instant,
    heard: bool,
    said: bool,
}

impl FirewallHint {
    fn new(now: Instant) -> Self {
        Self {
            expecting_since: now,
            heard: false,
            said: false,
        }
    }

    /// The wait starts again (a new pairing code is on screen).
    fn restart(&mut self, now: Instant) {
        self.expecting_since = now;
    }

    /// Something from a phone reached the PC. `Unsay` when the hint is on screen.
    fn heard(&mut self) -> Option<HintStep> {
        self.heard = true;
        std::mem::take(&mut self.said).then_some(HintStep::Unsay)
    }

    /// Every second: `Say` when the hint is due.
    fn tick(&mut self, expected: bool, now: Instant) -> Option<HintStep> {
        if !expected {
            self.expecting_since = now;
            return None;
        }
        let due = !self.heard
            && !self.said
            && now.saturating_duration_since(self.expecting_since) >= FIREWALL_HINT_AFTER;
        self.said |= due;
        due.then_some(HintStep::Say)
    }
}

/// Whether a phone's `last_seen` should be written now.
fn last_seen_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= LAST_SEEN_EVERY)
}

/// What the control thread starts with.
pub struct ControlSetup {
    pub dir: DataDir,
    pub server: Arc<Server>,
    pub trust: Arc<TrustState>,
    pub shared: Arc<NetShared>,
    pub view: Arc<dyn PairingView>,
    /// The developer console: event lines are printed.
    pub console: bool,
    /// Open a pairing window at once (`pair`, or no phone trusted yet).
    pub pairing: bool,
    /// The trusted phones on disk at start.
    pub trusted: pcphonic_transport::TrustList,
    pub pc_id: PcId,
    pub port: u16,
    pub majors: Majors,
    /// Set by the discovery responder when it answers a phone.
    pub probed: Arc<AtomicBool>,
}

/// The control thread's state.
pub struct Control {
    dir: DataDir,
    server: Arc<Server>,
    trust: Arc<TrustState>,
    shared: Arc<NetShared>,
    view: Arc<dyn PairingView>,
    console: bool,
    /// A pairing window should be open (`pair`, `run` with no phone, or the window asked)
    /// until it closes.
    pairing_wanted: bool,
    pairing_open: bool,
    /// A code is on the view (it must be hidden when the window closes).
    code_shown: bool,
    /// The addresses in the QR on screen.
    qr_addrs: Vec<IpAddr>,
    no_network_said: bool,
    seen: SeenOnDisk,
    phones_mtime: Option<SystemTime>,
    load_error_said: bool,
    /// The addresses last given to the server (`None`: never).
    addrs: Option<Vec<IpAddr>>,
    advertiser: Option<Advertiser>,
    mdns_error_said: bool,
    pc_id: PcId,
    port: u16,
    majors: Majors,
    cable_warning: CableWarning,
    last_seen_written: HashMap<[u8; 32], Instant>,
    firewall: FirewallHint,
    /// The discovery responder answered a phone (set by its task).
    probed: Arc<AtomicBool>,
    /// The interfaces last listed (every 2 s), for the route.
    ifs: Vec<NetIf>,
    /// The Mic owner's `(PC, phone)` addresses at the last route check, to notice a new
    /// path (wifi to cable). Personal data: never logged.
    mic_addrs: Option<(IpAddr, IpAddr)>,
}

impl Control {
    pub fn new(s: ControlSetup) -> Self {
        let mut seen = SeenOnDisk::default();
        seen.note(&s.trusted);
        Self {
            phones_mtime: phones_mtime(&s.dir),
            dir: s.dir,
            server: s.server,
            trust: s.trust,
            shared: s.shared,
            view: s.view,
            console: s.console,
            pairing_wanted: s.pairing,
            pairing_open: false,
            code_shown: false,
            qr_addrs: Vec::new(),
            no_network_said: false,
            seen,
            load_error_said: false,
            addrs: None,
            advertiser: None,
            mdns_error_said: false,
            pc_id: s.pc_id,
            port: s.port,
            majors: s.majors,
            cable_warning: CableWarning::default(),
            last_seen_written: HashMap::new(),
            firewall: FirewallHint::new(Instant::now()),
            probed: s.probed,
            ifs: Vec::new(),
            mic_addrs: None,
        }
    }

    /// The control loop, until `stop`.
    pub fn run(mut self, msgs: &Receiver<ControlMsg>, stop: &AtomicBool) {
        // Addresses at start-up, before any phone connects (and before the QR is drawn).
        self.poll_addresses();
        let mut next_trust = Instant::now() + TRUST_POLL;
        let mut next_addrs = Instant::now() + ADDR_POLL;
        while !stop.load(Ordering::Relaxed) {
            match msgs.recv_timeout(CONTROL_TICK) {
                Ok(m) => self.on_msg(m),
                Err(RecvTimeoutError::Timeout) => {}
                // Every sender is gone (shutting down): keep polling until `stop`.
                Err(RecvTimeoutError::Disconnected) => thread::sleep(CONTROL_TICK),
            }
            let now = Instant::now();
            if now >= next_trust {
                next_trust = now + TRUST_POLL;
                self.poll_trust();
                self.publish_quic_rtt();
                self.publish_route(false);
                self.maybe_firewall_hint();
            }
            if now >= next_addrs {
                // Handle a pending `PairingClosed` first, so a window that just closed by
                // itself (e.g. too many wrong codes) is never re-opened by an address change.
                while let Ok(m) = msgs.try_recv() {
                    self.on_msg(m);
                }
                next_addrs = now + ADDR_POLL;
                self.poll_addresses();
            }
        }
        if self.pairing_open {
            self.server.close_pairing();
        }
        if self.code_shown {
            self.code_shown = false;
            self.view.hide();
        }
        qr::remove_stale_png(&self.dir);
        if let Some(adv) = self.advertiser.take() {
            adv.stop();
        }
    }

    fn on_msg(&mut self, m: ControlMsg) {
        match m {
            ControlMsg::Server(e) => self.on_event(e),
            ControlMsg::OpenPairing => {
                self.pairing_wanted = true;
                self.no_network_said = false;
                let ifs = netif::list();
                self.update_pairing(&ifs);
            }
        }
    }

    /// Prints a line on the developer console (nothing in the desktop app).
    fn print(&self, line: &str) {
        if self.console {
            println!("{line}");
        }
    }

    fn on_event(&mut self, e: ServerEvent) {
        match e {
            ServerEvent::PairingCode(info) => self.show_code(&info),
            ServerEvent::PairingClosed(why) => {
                self.pairing_open = false;
                self.pairing_wanted = false;
                self.shared.quiet.store(false, Ordering::Relaxed);
                qr::remove_stale_png(&self.dir);
                if self.code_shown {
                    self.code_shown = false;
                    self.view.hide();
                }
                if why == WindowClosed::TooManyFailures {
                    self.print("Too many wrong codes — run `pair` again");
                }
            }
            ServerEvent::Paired(phone) => {
                self.phone_heard();
                self.print(&format!("Paired: {}", printable_name(&phone.name)));
                self.save_paired(phone);
            }
            ServerEvent::Connected { fp, name } => {
                self.phone_heard();
                self.print(&format!("Phone connected: {}", printable_name(&name)));
                self.save_seen(&fp);
                // The Mic owner's replacement connection (wifi to cable) keeps the stream with
                // no Mic event: notice the new path now, not at the next poll.
                self.mic_changed();
            }
            ServerEvent::Disconnected { fp, name } => {
                self.print(&format!("Phone disconnected: {}", printable_name(&name)));
                self.save_seen(&fp);
            }
            ServerEvent::MicStarted { .. } => {
                self.print("The phone's microphone is on");
                self.mic_changed();
            }
            ServerEvent::MicStopped { .. } => {
                self.print("The phone's microphone is off");
                self.mic_changed();
            }
        }
    }

    /// Hands the code to the view. The URI (it holds the token) is never logged.
    fn show_code(&mut self, info: &PairingInfo) {
        self.pairing_open = true;
        let Ok(uri) = info.to_uri() else {
            warn!("the pairing code could not be built");
            return;
        };
        self.shared.quiet.store(true, Ordering::Relaxed);
        self.code_shown = true;
        self.view.show(&uri);
    }

    fn save_paired(&mut self, phone: TrustedPhone) {
        let fp = phone.fp;
        match phones::record_paired(&self.dir, phone) {
            Ok(list) => {
                self.seen.note(&list);
                self.last_seen_written.insert(fp, Instant::now());
            }
            Err(e) => warn!("the new phone could not be saved: {e:#}"),
        }
    }

    fn save_seen(&mut self, fp: &[u8; 32]) {
        let now = Instant::now();
        if !last_seen_due(self.last_seen_written.get(fp).copied(), now) {
            return;
        }
        let unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        match phones::record_seen(&self.dir, fp, unix) {
            Ok(list) => {
                // Only after a good write: a failed one is retried at the next event.
                self.last_seen_written.insert(*fp, now);
                self.seen.note(&list);
            }
            Err(e) => warn!("when the phone was last seen could not be saved: {e:#}"),
        }
    }

    /// `phones.json` changed (a `phones forget`, `reset`, or our own write): trust what it
    /// says, plus phones paired a moment ago that are not written yet.
    fn poll_trust(&mut self) {
        let mtime = phones_mtime(&self.dir);
        if mtime == self.phones_mtime {
            return;
        }
        match phones::load(&self.dir) {
            Ok(disk) => {
                // Remembered only after a good read: a failed one (e.g. caught mid-rename) is
                // retried next second, so a `forget` is never missed.
                self.phones_mtime = mtime;
                self.load_error_said = false;
                // Merged against the live list under the trust lock: a phone the server pairs
                // at this very moment is seen by the merge and kept (never told it was
                // forgotten).
                let seen = &self.seen;
                self.server
                    .reload_trust_with(|memory| seen.merge(&disk, memory));
                self.seen.note(&disk);
            }
            Err(e) if !self.load_error_said => {
                self.load_error_said = true;
                warn!("{e:#}; the phones trusted until now stay trusted");
            }
            Err(_) => {}
        }
    }

    fn publish_quic_rtt(&self) {
        let rtt = self
            .server
            .mic_rtt()
            .map_or(-1, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
        self.shared.quic_rtt_us.store(rtt, Ordering::Relaxed);
    }

    /// The Mic owner or its connection changed: its round trip and route at once, so the window
    /// never waits up to a second on unknown or stale values.
    fn mic_changed(&mut self) {
        self.publish_quic_rtt();
        self.publish_route(true);
    }

    /// The route of the Mic owner's connection (none without one): the cable when it arrived
    /// on a phone's USB tethering adapter from the phone itself. With `fresh`, an address no
    /// listed interface has (a cable plugged in since the last listing) lists them again. A
    /// new path bumps [`NetShared::path`]. The addresses are never logged.
    fn publish_route(&mut self, fresh: bool) {
        let addrs = self.server.mic_addrs();
        if new_path(self.mic_addrs, addrs) {
            self.shared.path.fetch_add(1, Ordering::Relaxed);
        }
        self.mic_addrs = addrs;
        if fresh
            && let Some((local, _)) = addrs
            && !self.ifs.iter().any(|i| i.addrs.contains(&local))
        {
            self.ifs = netif::list();
        }
        let route = addrs.map(|(local, peer)| route_of(local, peer, &self.ifs));
        self.shared
            .route
            .store(encode_route(route), Ordering::Relaxed);
    }

    fn maybe_firewall_hint(&mut self) {
        if self.probed.load(Ordering::Relaxed) {
            self.phone_heard();
        }
        let expected = phone_expected(self.pairing_open);
        if self.firewall.tick(expected, Instant::now()) == Some(HintStep::Say) {
            self.view.say(Hint::FirewallMaybe);
        }
    }

    /// Something from a phone reached the PC: the firewall hint no longer applies.
    fn phone_heard(&mut self) {
        if self.firewall.heard() == Some(HintStep::Unsay) {
            self.view.unsay(Hint::FirewallMaybe);
        }
    }

    /// Lists the interfaces: addresses to the server (and so to the phones) and to mDNS when
    /// they change, the pairing window opened or redrawn with current addresses, and the cable
    /// data warning when the phone's cable carries the PC's internet (once per adapter).
    fn poll_addresses(&mut self) {
        let ifs = netif::list();
        self.update_addresses(&ifs);
        self.update_pairing(&ifs);
        let tether = netif::default_route_tether(&ifs, self.server.mic_peer_ip()).map(|i| i.index);
        if self.cable_warning.due(tether)
            && let Some(i) = tether
        {
            self.print(&cable_data_warning(i));
        }
        self.ifs = ifs;
    }

    fn update_addresses(&mut self, ifs: &[NetIf]) {
        let addrs = netif::advertised_addrs(ifs, MAX_ADDRESSES);
        if self.addrs.as_ref() == Some(&addrs) {
            return;
        }
        self.server.set_addresses(addrs.clone());
        // mDNS with no address would mean "every address" (public ones too): keep the last.
        if !addrs.is_empty() {
            let result = match &mut self.advertiser {
                Some(adv) => adv.update(&addrs),
                None => Advertiser::start(self.pc_id, self.port, self.majors, &addrs)
                    .map(|adv| self.advertiser = Some(adv)),
            };
            if result.is_err() && !self.mdns_error_said {
                self.mdns_error_said = true;
                warn!(
                    "the announcement on the local network failed; phones will look for this PC \
                     by discovery and remembered addresses"
                );
            }
        }
        self.addrs = Some(addrs);
    }

    fn update_pairing(&mut self, ifs: &[NetIf]) {
        if !self.pairing_wanted {
            return;
        }
        // The server closed the window by itself (pairing done or too many wrong codes) and its
        // event is still on the way: never re-open it.
        if self.pairing_open && !self.trust.window_open() {
            return;
        }
        let qr_addrs = netif::advertised_addrs(ifs, MAX_PAIRING_ADDRS);
        if qr_addrs.is_empty() {
            if !self.pairing_open && !self.no_network_said {
                self.no_network_said = true;
                self.view.say(Hint::NoNetwork);
            }
            return;
        }
        if !self.pairing_open || qr_addrs != self.qr_addrs {
            self.qr_addrs = qr_addrs.clone();
            self.firewall.restart(Instant::now());
            info!("pairing window open");
            // Draws through `ServerEvent::PairingCode`.
            let _ = self.server.open_pairing(qr_addrs);
            self.pairing_open = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use pcphonic_engine::{ReceiverConfig, receiver};
    use pcphonic_proto::datagram::{MicHeader, encode_clock_pong, encode_mic};
    use pcphonic_proto::{CODEC_PCM_I16LE, Datagram, ModuleId};

    use super::*;
    use crate::run;

    fn sink() -> (EngineSink, Arc<NetShared>, Arc<pcphonic_engine::Stats>) {
        let (net, _audio, stats) = receiver(ReceiverConfig {
            frame_len: run::FRAME_LEN,
            target_frames: 2,
            capacity_frames: 64,
            correction_interval: 1_000,
        });
        let shared = Arc::new(NetShared::new());
        (EngineSink::new(net, Arc::clone(&shared)), shared, stats)
    }

    fn open(rate: u32) -> ModuleOpen {
        ModuleOpen {
            module: ModuleId::Mic as u8,
            sample_rate: rate,
            samples_per_frame: run::FRAME_LEN as u16,
            codec: CODEC_PCM_I16LE,
        }
    }

    fn frame(seq: u32) -> Vec<u8> {
        let h = MicHeader {
            seq,
            capture_time_us: 0,
            send_time_us: 0,
            codec: CODEC_PCM_I16LE,
            samples: run::FRAME_LEN as u16,
        };
        let mut out = vec![0u8; 1100];
        let n = encode_mic(&h, &[5; run::FRAME_LEN], &mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn engine_sink_plays_a_started_stream_and_ends_it() {
        let (mut s, shared, stats) = sink();
        let session = || shared.session.load(Ordering::Relaxed);
        s.stream_started(&open(48_000));
        assert_eq!(session(), 1);
        assert!(shared.connected.load(Ordering::Relaxed));
        s.on_datagram(&frame(0), 1_000_000);
        s.on_datagram(&frame(1), 1_010_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
        assert_eq!(shared.last_audio_us.load(Ordering::Relaxed), 1_010_000);
        s.stream_ended();
        assert_eq!(session(), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
        // A late frame of the ended stream neither plays nor marks the phone connected.
        s.on_datagram(&frame(2), 1_020_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
    }

    #[test]
    fn engine_sink_refuses_a_format_it_cannot_play() {
        let (mut s, shared, stats) = sink();
        s.stream_started(&open(44_100));
        assert_eq!(shared.session.load(Ordering::Relaxed), 0);
        s.on_datagram(&frame(0), 1_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 0);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn engine_sink_pings_and_absorbs_pongs() {
        let (mut s, shared, _stats) = sink();
        s.stream_started(&open(48_000));
        let mut buf = [0u8; 64];
        let n = s.make_clock_ping(1_000, &mut buf);
        assert!(matches!(
            pcphonic_proto::datagram::decode(&buf[..n]),
            Ok(Datagram::ClockPing { t0: 1_000, .. })
        ));
        let mut pong = [0u8; 64];
        let n = encode_clock_pong(0, 1_000, 5_003_000, 5_003_050, &mut pong).unwrap();
        s.on_datagram(&pong[..n], 5_050);
        assert!(shared.clock_rtt_us.load(Ordering::Relaxed) >= 0);
    }

    #[test]
    fn engine_sink_ends_a_silent_stream_once_and_resumes() {
        let (mut s, shared, stats) = sink();
        let mut buf = [0u8; 64];
        s.stream_started(&open(48_000));
        s.on_datagram(&frame(0), 1_000_000);
        // 2.9 s later: still streaming.
        s.make_clock_ping(3_900_000, &mut buf);
        assert_eq!(shared.session.load(Ordering::Relaxed), 1);
        // 3 s of silence: the session ends (once).
        s.make_clock_ping(4_000_000, &mut buf);
        s.make_clock_ping(4_500_000, &mut buf);
        assert_eq!(shared.session.load(Ordering::Relaxed), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
        // The phone's audio comes back without a new open: it plays again.
        s.on_datagram(&frame(400), 4_600_000);
        assert!(shared.connected.load(Ordering::Relaxed));
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn firewall_hint_needs_an_expected_phone_and_30_s() {
        let t = Instant::now();
        let mut h = FirewallHint::new(t);
        assert_eq!(h.tick(true, t + Duration::from_secs(29)), None);
        assert_eq!(
            h.tick(true, t + Duration::from_secs(30)),
            Some(HintStep::Say)
        );
        // Said once.
        assert_eq!(h.tick(true, t + Duration::from_secs(90)), None);

        let mut h = FirewallHint::new(t);
        assert_eq!(
            h.tick(false, t + Duration::from_secs(60)),
            None,
            "nobody expected"
        );
        // The wait starts when a phone becomes expected.
        assert_eq!(h.tick(true, t + Duration::from_secs(61)), None);
        assert_eq!(
            h.tick(true, t + Duration::from_secs(91)),
            Some(HintStep::Say)
        );
    }

    /// Task 15 review: a phone paired in an earlier run only probes after "Empezar", so an idle
    /// one looks exactly like a blocked one. Trusted phones alone never make the PC expect one:
    /// only an open pairing window does.
    #[test]
    fn firewall_hint_expects_a_phone_only_while_pairing() {
        let t = Instant::now();
        let mut h = FirewallHint::new(t);
        for s in 0..=60 {
            let said = h.tick(phone_expected(false), t + Duration::from_secs(s));
            assert_eq!(said, None, "no code on screen, {s} s");
        }
        let mut h = FirewallHint::new(t);
        assert_eq!(
            h.tick(phone_expected(true), t + Duration::from_secs(30)),
            Some(HintStep::Say)
        );
    }

    /// Task 14 device run: the hint stayed on screen after the phone paired (it was said while
    /// the code waited to be scanned). Once anything from a phone reached the PC in this run
    /// (paired, connected, or a discovery probe answered) it is never said, and one already
    /// said is taken back.
    #[test]
    fn firewall_hint_never_after_a_phone_got_through() {
        let t = Instant::now();
        let s30 = t + Duration::from_secs(30);

        let mut h = FirewallHint::new(t);
        assert_eq!(h.heard(), None, "nothing said yet: nothing to take back");
        assert_eq!(h.tick(true, s30), None);

        let mut h = FirewallHint::new(t);
        assert_eq!(h.tick(true, s30), Some(HintStep::Say));
        assert_eq!(h.heard(), Some(HintStep::Unsay));
        assert_eq!(h.heard(), None, "taken back once");
        assert_eq!(h.tick(true, s30 + Duration::from_secs(60)), None);
    }

    #[test]
    fn last_seen_written_at_most_once_a_minute() {
        let t = Instant::now();
        assert!(last_seen_due(None, t));
        assert!(!last_seen_due(Some(t), t + Duration::from_secs(59)));
        assert!(last_seen_due(Some(t), t + Duration::from_secs(60)));
    }

    #[test]
    fn pc_name_is_never_empty() {
        assert!(!pc_name().trim().is_empty());
    }

    /// Review N2: the cable data warning is said once per tethering adapter, not again each
    /// time a phone starts streaming (an NCM phone is only recognised while it streams).
    #[test]
    fn cable_warning_said_once_per_adapter() {
        let mut w = CableWarning::default();
        assert!(!w.due(None));
        assert!(w.due(Some(12)));
        assert!(!w.due(Some(12)), "still carrying it");
        assert!(!w.due(None), "the stream stopped");
        assert!(!w.due(Some(12)), "the stream started again");
        assert!(w.due(Some(15)), "another phone's cable");
        assert!(!w.due(Some(12)));
    }
}
