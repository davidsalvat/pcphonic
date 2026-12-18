use crate::{Check, Context, Outcome};

pub struct Vpn;

impl Check for Vpn {
    fn id(&self) -> &'static str {
        "vpn_active"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match (ctx.phone_vpn_active, ctx.pc_vpn_active) {
            (Some(true), _) | (_, Some(true)) => Outcome::Problem {
                message_key: "diagnostics.vpn_active.message",
                fix: None,
            },
            (None, None) => Outcome::Unknown,
            _ => Outcome::Ok,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_on_either_side() {
        let ctx = Context {
            pc_vpn_active: Some(true),
            phone_vpn_active: Some(false),
            ..Context::default()
        };
        assert!(matches!(Vpn.run(&ctx), Outcome::Problem { .. }));
    }

    #[test]
    fn no_vpn() {
        let ctx = Context {
            pc_vpn_active: Some(false),
            ..Context::default()
        };
        assert_eq!(Vpn.run(&ctx), Outcome::Ok);
    }
}
