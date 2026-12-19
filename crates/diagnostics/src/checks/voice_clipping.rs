//! The phone's voice reaches the PC distorted (the microphone clips) while the person speaks:
//! the phone is too close or the voice too loud (phase-3 spec §8, 3a.7).

use crate::{Check, Context, Outcome};

/// Seconds of clipped speech in a row before the check speaks up.
pub const CLIPPING_SECS: u32 = 5;

pub struct VoiceClipping;

impl Check for VoiceClipping {
    fn id(&self) -> &'static str {
        "voice_clipping"
    }

    fn run(&self, ctx: &Context) -> Outcome {
        match ctx.voice_clipping_secs {
            Some(s) if s >= CLIPPING_SECS => Outcome::Problem {
                message_key: "diagnostics.voice_clipping.message",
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
            voice_clipping_secs: secs,
            ..Context::default()
        }
    }

    #[test]
    fn voice_clipping_after_5_s() {
        assert_eq!(VoiceClipping.run(&ctx(Some(0))), Outcome::Ok);
        assert_eq!(VoiceClipping.run(&ctx(Some(4))), Outcome::Ok);
        assert_eq!(
            VoiceClipping.run(&ctx(Some(5))),
            Outcome::Problem {
                message_key: "diagnostics.voice_clipping.message",
                fix: None,
            }
        );
        assert!(matches!(
            VoiceClipping.run(&ctx(Some(600))),
            Outcome::Problem { .. }
        ));
        assert_eq!(VoiceClipping.run(&ctx(None)), Outcome::Unknown);
    }
}
