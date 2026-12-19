//! Are the phone and the PC on the same network? Compares the subnet without reading the wifi
//! name (that would require the location permission).

use std::net::Ipv4Addr;

use crate::{Check, Context, Fix, Outcome};

pub struct SameNetwork;

pub(crate) fn same_subnet(a: (Ipv4Addr, Ipv4Addr), b: (Ipv4Addr, Ipv4Addr)) -> bool {
    let mask = u32::from(a.1) & u32::from(b.1);
    u32::from(a.0) & mask == u32::from(b.0) & mask
}

impl Check for SameNetwork {
    fn id(&self) -> &'static str {
        "different_networks"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        let Some(phone) = ctx.phone_net else {
            return Outcome::Unknown;
        };
        if ctx.pc_nets.is_empty() {
            return Outcome::Unknown;
        }
        if ctx.pc_nets.iter().any(|pc| same_subnet(phone, *pc)) {
            Outcome::Ok
        } else {
            Outcome::Problem {
                message_key: "diagnostics.different_networks.message",
                fix: Some(Fix::UseCable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M24: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);

    fn ctx(phone: [u8; 4], pcs: &[[u8; 4]]) -> Context {
        Context {
            phone_net: Some((phone.into(), M24)),
            pc_nets: pcs.iter().map(|p| ((*p).into(), M24)).collect(),
            ..Context::default()
        }
    }

    #[test]
    fn same_network() {
        let c = ctx([192, 168, 1, 30], &[[10, 0, 0, 2], [192, 168, 1, 20]]);
        assert_eq!(SameNetwork.run(&c), Outcome::Ok);
    }

    #[test]
    fn guest_network() {
        let c = ctx([192, 168, 2, 30], &[[192, 168, 1, 20]]);
        assert!(matches!(SameNetwork.run(&c), Outcome::Problem { .. }));
    }

    /// The phone knows only the PC's addresses, not its masks: it passes each one with mask
    /// `255.255.255.255`, so the test becomes "PC address inside the phone's subnet".
    #[test]
    fn same_network_with_pc_host_masks() {
        const HOST: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 255);
        let phone = Some((Ipv4Addr::new(192, 168, 1, 30), M24));
        let inside = Context {
            phone_net: phone,
            pc_nets: vec![
                (Ipv4Addr::new(10, 0, 0, 2), HOST),
                (Ipv4Addr::new(192, 168, 1, 20), HOST),
            ],
            ..Context::default()
        };
        assert_eq!(SameNetwork.run(&inside), Outcome::Ok);
        let outside = Context {
            phone_net: phone,
            pc_nets: vec![(Ipv4Addr::new(192, 168, 2, 20), HOST)],
            ..Context::default()
        };
        assert!(matches!(SameNetwork.run(&outside), Outcome::Problem { .. }));
    }

    #[test]
    fn no_data_no_opinion() {
        assert_eq!(SameNetwork.run(&Context::default()), Outcome::Unknown);
    }
}
