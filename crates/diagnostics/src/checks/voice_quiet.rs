//! The phone's voice reaches the PC very quietly while the person speaks: the phone is far from
//! the mouth or a case covers the microphone (phase-3 spec §8, 3a.7).

use crate::{Check, Context, Outcome};

/// Seconds of quiet speech in a row before the check speaks up.
pub const QUIET_SECS: u32 = 10;

pub struct VoiceQuiet;

impl Check for VoiceQuiet {
    fn id(&self) -> &'static str {
        "voice_quiet"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match ctx.voice_quiet_secs {
            Some(s) if s >= QUIET_SECS => Outcome::Problem {
                message_key: "diagnostics.voice_quiet.message",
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
            voice_quiet_secs: secs,
            ..Context::default()
        }
    }

    #[test]
    fn voice_quiet_after_10_s() {
        assert_eq!(VoiceQuiet.run(&ctx(Some(0))), Outcome::Ok);
        assert_eq!(VoiceQuiet.run(&ctx(Some(9))), Outcome::Ok);
        assert_eq!(
            VoiceQuiet.run(&ctx(Some(10))),
            Outcome::Problem {
                message_key: "diagnostics.voice_quiet.message",
                fix: None,
            }
        );
        assert!(matches!(
            VoiceQuiet.run(&ctx(Some(600))),
            Outcome::Problem { .. }
        ));
        assert_eq!(VoiceQuiet.run(&ctx(None)), Outcome::Unknown);
    }
}
