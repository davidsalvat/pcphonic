//! Development smoke client: pairs with a running `pcphonic-desktop pair` as a fresh "phone"
//! and prints only the outcome's variant (never the PC's name, addresses or the token).
//!
//! ```text
//! cargo run -p pcphonic-transport --example pair_with -- "<URI from pair>" [--addr IP] [--stay]
//! ```
//!
//! `--addr` replaces the QR's addresses (e.g. `127.0.0.1` on the same PC; the QR only carries
//! LAN addresses). With `--stay`, after `Paired` it connects as that phone and waits, printing
//! `Connected`, then the PC's `Bye(<reason>)` (e.g. `Bye(Forgotten)` after `phones forget`) or
//! `Closed`.

use std::error::Error;
use std::net::{IpAddr, SocketAddr};

use pcphonic_proto::{Majors, PairingInfo, SUPPORTED_MAJORS};
use pcphonic_transport::{
    ClientOptions, Congestion, Identity, PairOutcome, PcTarget, PhoneEndpoint, PhoneEvent,
    monotonic_clock,
};

struct Args {
    uri: String,
    addr: Option<IpAddr>,
    stay: bool,
}

fn parse_args() -> Result<Args, Box<dyn Error>> {
    let mut uri = None;
    let mut addr = None;
    let mut stay = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--stay" => stay = true,
            "--addr" => addr = Some(it.next().ok_or("--addr needs an IP")?.parse()?),
            _ if uri.is_none() => uri = Some(a),
            _ => return Err(format!("unexpected argument {a}").into()),
        }
    }
    Ok(Args {
        uri: uri.ok_or("usage: pair_with <URI> [--addr IP] [--stay]")?,
        addr,
        stay,
    })
}

fn variant(o: &PairOutcome) -> &'static str {
    match o {
        PairOutcome::Paired { .. } => "Paired",
        PairOutcome::Expired => "Expired",
        PairOutcome::Used => "Used",
        PairOutcome::UpdatePc => "UpdatePc",
        PairOutcome::UpdatePhone => "UpdatePhone",
        PairOutcome::UpdateNeeded => "UpdateNeeded",
        PairOutcome::Unreachable => "Unreachable",
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args()?;
    let info = PairingInfo::parse(&args.uri).map_err(|e| format!("not a pairing code: {e}"))?;
    let majors = Majors::new(SUPPORTED_MAJORS).ok_or("no supported version")?;
    let endpoint = PhoneEndpoint::bind(ClientOptions {
        identity: Identity::generate()?,
        device_name: "pair_with example".to_owned(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        congestion: Congestion::Floor,
        clock: monotonic_clock(),
        majors,
    })?;
    let targets: Vec<SocketAddr> = match args.addr {
        Some(ip) => vec![SocketAddr::new(ip, info.port)],
        None => info
            .addrs
            .iter()
            .map(|ip| SocketAddr::new(*ip, info.port))
            .collect(),
    };
    let mut outcome = PairOutcome::Unreachable;
    let mut reached = None;
    for t in &targets {
        outcome = endpoint.pair_addr(&info, *t).await;
        if outcome != PairOutcome::Unreachable {
            reached = Some(*t);
            break;
        }
    }
    println!("{}", variant(&outcome));
    if !args.stay || !matches!(outcome, PairOutcome::Paired { .. }) {
        return Ok(());
    }
    let Some(addr) = reached else {
        return Ok(());
    };
    let pc = PcTarget {
        fp: info.cert_fingerprint,
        majors: info.majors,
    };
    let mut session = endpoint
        .connect_addr(&pc, addr)
        .await
        .map_err(|e| format!("connect failed: {e:?}"))?;
    println!("Connected");
    loop {
        match session.next_event().await {
            PhoneEvent::Bye(reason) => {
                println!("Bye({reason:?})");
                break;
            }
            PhoneEvent::Closed => {
                println!("Closed");
                break;
            }
            PhoneEvent::MicState(_) | PhoneEvent::Addresses { .. } => {}
        }
    }
    Ok(())
}
