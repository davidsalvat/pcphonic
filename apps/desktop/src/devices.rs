//! Audio device selection and the setup checks that run before anything else.
//!
//! The pure parts (name matching, rate check, error texts) are tested here; the `cpal` queries
//! live in [`list`] and [`mix_config`].

use cpal::traits::{DeviceTrait, HostTrait};

/// The rate the whole engine runs at; no resampling in phase 1.
pub const REQUIRED_RATE: u32 = pcphonic_proto::wire::SAMPLE_RATE;

/// Substring shared by every VB-CABLE endpoint name (compared without spaces, lowercase).
const CABLE_FAMILY_FLAT: &str = "vb-audiovirtualcable";
/// The capture side of VB-CABLE (what Discord uses as its microphone).
const CABLE_CAPTURE: &str = "CABLE Output";

/// A problem on this PC that the developer has to fix in Windows; the binary exits with code 2.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error(
        "VB-CABLE was not found. PCphonic phase 1 plays the phone's microphone into VB-CABLE so \
         that Discord can use \"CABLE Output\" as its microphone. Install VB-CABLE from \
         https://vb-audio.com/Cable/ (Windows asks you to approve the driver), restart if asked, \
         and check in Sound settings that there is a playback device called \"CABLE Input \
         (VB-Audio Virtual Cable)\" (Spanish Windows lists it as \"Altavoces (VB-Audio Virtual \
         Cable)\") and a recording device called \"CABLE Output (VB-Audio Virtual Cable)\"."
    )]
    CableMissing,
    #[error(
        "The recording device \"CABLE Output (VB-Audio Virtual Cable)\" was not found, so nothing \
         can listen to VB-CABLE. Reinstall VB-CABLE from https://vb-audio.com/Cable/ and check \
         that it appears in Sound settings → More sound settings → Recording."
    )]
    CaptureMissing,
    #[error(
        "There is no default playback device (speakers or headphones). Plug one in or choose one \
         in Sound settings, then run again."
    )]
    NoDefaultOutput,
    #[error(
        "\"{device}\" runs at {rate} Hz but PCphonic needs 48000 Hz (phase 1 does not resample: \
         it would add delay and distort the measurements). Open Sound settings → More sound \
         settings → {device} (Playback tab for CABLE Input and speakers, Recording tab for CABLE \
         Output) → Properties → Advanced → choose a 48000 Hz format → OK, then run again."
    )]
    WrongRate { device: String, rate: u32 },
    #[error("Set your speakers as the default output in Sound settings, then run again.")]
    DefaultOutputIsCable,
}

/// Whether `name` is a VB-CABLE endpoint (any of them, compared without spaces, lowercase).
fn is_cable(name: &str) -> bool {
    flat(name).contains(CABLE_FAMILY_FLAT)
}

fn flat(name: &str) -> String {
    name.to_lowercase().split_whitespace().collect()
}

/// `measure acoustic` plays its chirp through the default output, which must be real speakers:
/// on VB-CABLE nothing would reach the air (and the chirp would mix into the phone's audio).
pub fn check_default_output_not_cable(name: &str) -> Result<(), SetupError> {
    if is_cable(name) {
        Err(SetupError::DefaultOutputIsCable)
    } else {
        Ok(())
    }
}

/// First name containing `needle`, ignoring case.
pub fn pick<'a>(names: &'a [String], needle: &str) -> Option<&'a str> {
    let needle = needle.to_lowercase();
    names
        .iter()
        .find(|n| n.to_lowercase().contains(&needle))
        .map(String::as_str)
}

/// The VB-CABLE playback endpoint: "CABLE Input" when Windows names it so, otherwise the stereo
/// VB-CABLE endpoint under its localized name (e.g. "Altavoces (VB-Audio Virtual Cable)"), never
/// the 16-channel one.
pub fn cable_playback(names: &[String]) -> Result<&str, SetupError> {
    if let Some(n) = pick(names, "CABLE Input") {
        return Ok(n);
    }
    names
        .iter()
        .map(String::as_str)
        .find(|n| is_cable(n) && !flat(n).contains("16ch"))
        .ok_or(SetupError::CableMissing)
}

/// The VB-CABLE capture endpoint ("CABLE Output").
pub fn cable_capture(names: &[String]) -> Result<&str, SetupError> {
    pick(names, CABLE_CAPTURE).ok_or(SetupError::CaptureMissing)
}

/// Fails unless `rate` is the engine's 48 kHz.
pub fn check_rate(device: &str, rate: u32) -> Result<(), SetupError> {
    if rate == REQUIRED_RATE {
        Ok(())
    } else {
        Err(SetupError::WrongRate {
            device: device.to_owned(),
            rate,
        })
    }
}

/// Which side of a device to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Output,
    Input,
}

/// Every device of `host` in one direction, with its display name.
pub fn list(host: &cpal::Host, dir: Direction) -> anyhow::Result<Vec<(String, cpal::Device)>> {
    let devices: Vec<cpal::Device> = match dir {
        Direction::Output => host.output_devices()?.collect(),
        Direction::Input => host.input_devices()?.collect(),
    };
    Ok(devices
        .into_iter()
        .filter_map(|d| {
            let name = d.description().ok()?.name().to_owned();
            Some((name, d))
        })
        .collect())
}

/// Just the names of `list`.
pub fn names(list: &[(String, cpal::Device)]) -> Vec<String> {
    list.iter().map(|(n, _)| n.clone()).collect()
}

/// Takes the device called exactly `name` out of `list`.
pub fn take(list: Vec<(String, cpal::Device)>, name: &str) -> Option<cpal::Device> {
    list.into_iter().find(|(n, _)| n == name).map(|(_, d)| d)
}

/// The device's mix format (what shared mode runs at).
pub fn mix_config(
    device: &cpal::Device,
    dir: Direction,
) -> anyhow::Result<cpal::SupportedStreamConfig> {
    Ok(match dir {
        Direction::Output => device.default_output_config()?,
        Direction::Input => device.default_input_config()?,
    })
}

/// Stream config at the mix format with the smallest fixed buffer the device reports.
pub fn low_latency_config(cfg: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let buffer_size = match cfg.buffer_size() {
        cpal::SupportedBufferSize::Range { min, .. } if *min > 0 => cpal::BufferSize::Fixed(*min),
        _ => cpal::BufferSize::Default,
    };
    cpal::StreamConfig {
        channels: cfg.channels(),
        sample_rate: cfg.sample_rate(),
        buffer_size,
    }
}

/// [`low_latency_config`], or, with `frames`, a fixed request of that many frames (experiment E1,
/// hidden `--output-frames`). In WASAPI shared mode cpal 0.18 passes the request on as the ring
/// duration; the callback period stays the device period.
pub fn config_with_frames(
    cfg: &cpal::SupportedStreamConfig,
    frames: Option<u32>,
) -> cpal::StreamConfig {
    let mut stream = low_latency_config(cfg);
    if let Some(n) = frames {
        stream.buffer_size = cpal::BufferSize::Fixed(n);
    }
    stream
}

/// Frames per callback to plan scratch buffers for: the fixed buffer (or 10 ms) times 4, at
/// least 4096. WASAPI may hand over its whole ring on the first callback; larger callbacks are
/// processed in chunks, so this only needs to be generous, not exact.
pub fn scratch_frames(cfg: &cpal::StreamConfig) -> usize {
    let period = match cfg.buffer_size {
        cpal::BufferSize::Fixed(n) => n as usize,
        cpal::BufferSize::Default => cfg.sample_rate as usize / 100,
    };
    (period * 4).max(4096)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn pick_matches_case_insensitive() {
        let n = names(&["Speakers (Realtek)", "CABLE Input (VB-Audio Virtual Cable)"]);
        assert_eq!(
            pick(&n, "cable input"),
            Some("CABLE Input (VB-Audio Virtual Cable)")
        );
        assert_eq!(pick(&n, "REALTEK"), Some("Speakers (Realtek)"));
        assert_eq!(pick(&n, "nothing"), None);
    }

    #[test]
    fn missing_cable_is_a_setup_error() {
        let n = names(&["Speakers (Realtek)", "Headphones (USB)"]);
        let err = cable_playback(&n).expect_err("no cable");
        assert!(matches!(err, SetupError::CableMissing));
        let text = err.to_string();
        assert!(text.contains("CABLE Input"), "{text}");
        assert!(
            text.contains("Altavoces (VB-Audio Virtual Cable)"),
            "{text}"
        );
    }

    #[test]
    fn cable_playback_skips_the_16_channel_endpoint() {
        let n = names(&[
            "CABLE In 16ch (VB-Audio Virtual Cable)",
            "Altavoces (VB-Audio Virtual Cable)",
        ]);
        assert_eq!(
            cable_playback(&n).ok(),
            Some("Altavoces (VB-Audio Virtual Cable)")
        );
        let n = names(&[
            "CABLE In 16 Ch (VB-Audio Virtual Cable)",
            "CABLE Input (VB-Audio Virtual Cable)",
        ]);
        assert_eq!(
            cable_playback(&n).ok(),
            Some("CABLE Input (VB-Audio Virtual Cable)")
        );
        let n = names(&["CABLE In 16ch (VB-Audio Virtual Cable)"]);
        assert!(cable_playback(&n).is_err());
    }

    #[test]
    fn acoustic_refuses_vb_cable_as_the_default_output() {
        for name in [
            "CABLE Input (VB-Audio Virtual Cable)",
            "Altavoces (VB-Audio Virtual Cable)",
            "CABLE In 16ch (VB-Audio  Virtual Cable)",
        ] {
            let err = check_default_output_not_cable(name).expect_err(name);
            assert!(matches!(err, SetupError::DefaultOutputIsCable));
            assert_eq!(
                err.to_string(),
                "Set your speakers as the default output in Sound settings, then run again."
            );
        }
        assert!(check_default_output_not_cable("Speakers (Realtek(R) Audio)").is_ok());
        assert!(check_default_output_not_cable("default output").is_ok());
    }

    #[test]
    fn config_with_frames_overrides_only_the_buffer() {
        use cpal::{BufferSize, SampleFormat, SupportedBufferSize, SupportedStreamConfig};
        let unknown =
            SupportedStreamConfig::new(2, 48_000, SupportedBufferSize::Unknown, SampleFormat::F32);
        let c = config_with_frames(&unknown, None);
        assert_eq!(
            (c.channels, c.sample_rate, c.buffer_size),
            (2, 48_000, BufferSize::Default)
        );
        let c = config_with_frames(&unknown, Some(240));
        assert_eq!(
            (c.channels, c.sample_rate, c.buffer_size),
            (2, 48_000, BufferSize::Fixed(240))
        );
        let ranged = SupportedStreamConfig::new(
            1,
            48_000,
            SupportedBufferSize::Range {
                min: 128,
                max: 4_096,
            },
            SampleFormat::I16,
        );
        assert_eq!(
            config_with_frames(&ranged, None).buffer_size,
            BufferSize::Fixed(128)
        );
        assert_eq!(
            config_with_frames(&ranged, Some(240)).buffer_size,
            BufferSize::Fixed(240)
        );
    }

    #[test]
    fn cable_at_44100_is_a_setup_error_naming_48000() {
        let err = check_rate("CABLE Input (VB-Audio Virtual Cable)", 44_100).expect_err("44.1k");
        let text = err.to_string();
        assert!(text.contains("48000"), "{text}");
        assert!(text.contains("44100"), "{text}");
        assert!(text.contains("CABLE Input"), "{text}");
        assert!(check_rate("CABLE Input (VB-Audio Virtual Cable)", 48_000).is_ok());
    }
}
