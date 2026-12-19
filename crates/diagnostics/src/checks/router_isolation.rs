//! Same network, but the PC never answers: the router keeps the devices apart (guest network
//! or "AP/client isolation"). Spec §5.3: some PC address lies inside the phone's wifi subnet,
//! yet neither the broadcast probe nor any handshake got a reply during the search.

use crate::checks::same_network::same_subnet;
use crate::{Check, Context, Fix, Outcome};

pub struct RouterIsolation;

impl Check for RouterIsolation {
    fn id(&self) -> &'static str {
        "router_isolation"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        let (Some(true), Some(phone), Some(answered)) =
            (ctx.phone_on_wifi, ctx.phone_net, ctx.pc_answered)
        else {
            return Outcome::Unknown;
        };
        let same_net = ctx.pc_nets.iter().any(|pc| same_subnet(phone, *pc));
        if same_net && !answered {
            Outcome::Problem {
                message_key: "diagnostics.router_isolation.message",
                fix: Some(Fix::UseCable),
            }
        } else {
            Outcome::Ok
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const M24: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
    const HOST: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 255);

    fn ctx(pc: [u8; 4], answered: Option<bool>) -> Context {
        Context {
            phone_on_wifi: Some(true),
            phone_net: Some((Ipv4Addr::new(192, 168, 1, 30), M24)),
            pc_nets: vec![(pc.into(), HOST)],
            pc_answered: answered,
            ..Context::default()
        }
    }

    #[test]
    fn router_isolation_detected() {
        assert_eq!(
            RouterIsolation.run(&ctx([192, 168, 1, 20], Some(false))),
            Outcome::Problem {
                message_key: "diagnostics.router_isolation.message",
                fix: Some(Fix::UseCable),
            }
        );
    }

    #[test]
    fn router_isolation_ok_when_pc_answered() {
        assert_eq!(
            RouterIsolation.run(&ctx([192, 168, 1, 20], Some(true))),
            Outcome::Ok
        );
    }

    #[test]
    fn other_subnet_is_not_isolation() {
        // That is `same_network`'s problem, not this one.
        assert_eq!(
            RouterIsolation.run(&ctx([192, 168, 2, 20], Some(false))),
            Outcome::Ok
        );
    }

    #[test]
    fn unknown_without_data_or_off_wifi() {
        assert_eq!(
            RouterIsolation.run(&ctx([192, 168, 1, 20], None)),
            Outcome::Unknown
        );
        let mut c = ctx([192, 168, 1, 20], Some(false));
        c.phone_on_wifi = Some(false);
        assert_eq!(RouterIsolation.run(&c), Outcome::Unknown);
        assert_eq!(RouterIsolation.run(&Context::default()), Outcome::Unknown);
    }
}
