use crate::{Check, Context, Fix, Outcome};

pub struct VirtualMic;

impl Check for VirtualMic {
    fn id(&self) -> &'static str {
        "virtual_mic_missing"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match ctx.virtual_mic_installed {
            Some(true) => Outcome::Ok,
            Some(false) => Outcome::Problem {
                message_key: "diagnostics.virtual_mic_missing.message",
                fix: Some(Fix::InstallVirtualMic),
            },
            None => Outcome::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_all;

    #[test]
    fn mic_is_missing() {
        let ctx = Context {
            virtual_mic_installed: Some(false),
            ..Context::default()
        };
        assert_eq!(
            VirtualMic.run(&ctx),
            Outcome::Problem {
                message_key: "diagnostics.virtual_mic_missing.message",
                fix: Some(Fix::InstallVirtualMic),
            }
        );
    }

    #[test]
    fn run_all_returns_only_problems() {
        let ctx = Context {
            virtual_mic_installed: Some(false),
            phone_on_wifi: Some(true),
            ..Context::default()
        };
        let ids: Vec<_> = run_all(&ctx).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, vec!["virtual_mic_missing"]);
    }
}
