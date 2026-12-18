//! USB tethering is on but the PC never answers on that link: the cable probably carries power
//! only (spec §6, "Cable sin datos").

use crate::{Check, Context, Outcome};

/// Seconds of silence on the tethering link before the cable is blamed.
pub const SILENT_SECS: u32 = 10;

pub struct ChargeOnlyCable;

impl Check for ChargeOnlyCable {
    fn id(&self) -> &'static str {
        "charge_only_cable"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match ctx.tether_silent_secs {
            Some(s) if s >= SILENT_SECS => Outcome::Problem {
                message_key: "diagnostics.charge_only_cable.message",
                fix: None,
            },
            Some(_) => Outcome::Ok,
            None => Outcome::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(secs: Option<u32>) -> Context {
        Context {
            tether_silent_secs: secs,
            ..Context::default()
        }
    }

    #[test]
    fn charge_only_cable_after_10s() {
        assert_eq!(ChargeOnlyCable.run(&ctx(Some(9))), Outcome::Ok);
        assert_eq!(
            ChargeOnlyCable.run(&ctx(Some(10))),
            Outcome::Problem {
                message_key: "diagnostics.charge_only_cable.message",
                fix: None,
            }
        );
        assert!(matches!(
            ChargeOnlyCable.run(&ctx(Some(600))),
            Outcome::Problem { .. }
        ));
        assert_eq!(ChargeOnlyCable.run(&ctx(None)), Outcome::Unknown);
    }
}
