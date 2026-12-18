use crate::{Check, Context, Fix, Outcome};

pub struct PhoneWifi;

impl Check for PhoneWifi {
    fn id(&self) -> &'static str {
        "phone_no_wifi"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match ctx.phone_on_wifi {
            Some(true) => Outcome::Ok,
            Some(false) => Outcome::Problem {
                message_key: "diagnostics.phone_no_wifi.message",
                fix: Some(Fix::OpenPhoneWifiSettings),
            },
            None => Outcome::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_no_wifi() {
        let ctx = Context {
            phone_on_wifi: Some(false),
            ..Context::default()
        };
        assert!(matches!(PhoneWifi.run(&ctx), Outcome::Problem { .. }));
    }

    #[test]
    fn with_wifi_is_ok() {
        let ctx = Context {
            phone_on_wifi: Some(true),
            ..Context::default()
        };
        assert_eq!(PhoneWifi.run(&ctx), Outcome::Ok);
    }
}
