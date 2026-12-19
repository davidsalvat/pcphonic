//! The Spanish strings the checks and the phase-5 voice screen need exist in
//! `ui/src/i18n/es.json` (phase-3 spec §9).

const ES_JSON: &str = include_str!("../../../ui/src/i18n/es.json");

#[test]
fn es_json_has_every_voice_key() {
    let es: serde_json::Value = serde_json::from_str(ES_JSON).expect("es.json parses");
    for key in [
        "voice.clean",
        "voice.original",
        "voice.compare",
        "voice.profile.ear",
        "voice.profile.hand",
        "voice.profile.table",
        "voice.profile.far",
        "voice.profile.auto",
        "voice.denoise",
        "voice.less_delay",
        "diagnostics.voice_quiet.message",
        "diagnostics.voice_clipping.message",
    ] {
        let value = key
            .split('.')
            .try_fold(&es, |v, part| v.get(part))
            .and_then(serde_json::Value::as_str);
        assert!(
            value.is_some_and(|s| !s.trim().is_empty()),
            "missing or empty: {key}"
        );
    }
}
