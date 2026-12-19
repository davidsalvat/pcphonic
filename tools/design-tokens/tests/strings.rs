//! The shared strings catalog (`design/i18n`): same keys in both languages, Android names and
//! escaping, and no key defined both in the catalog and in the app's own `strings.xml`.

use std::{collections::BTreeSet, fs, path::Path};

use design_tokens::{
    generate,
    model::Design,
    strings::{android_name, android_text},
};

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn design() -> Design {
    Design::load(root()).expect("design files load")
}

fn output(name: &str) -> String {
    generate(&design())
        .into_iter()
        .find(|o| o.path.ends_with(name))
        .unwrap_or_else(|| panic!("no output named {name}"))
        .contents
}

#[test]
fn es_and_en_have_same_keys() {
    let design = design();
    let es: Vec<_> = design.strings.es.iter().map(|(k, _)| k).collect();
    let en: Vec<_> = design.strings.en.iter().map(|(k, _)| k).collect();
    assert!(!es.is_empty());
    assert_eq!(es, en, "same keys in the same order");
    for (k, v) in design.strings.es.iter().chain(design.strings.en.iter()) {
        assert!(!v.trim().is_empty(), "{k} is empty");
    }
}

#[test]
fn android_names_are_flattened() {
    assert_eq!(android_name("position.ear"), "position_ear");
    assert_eq!(
        android_name("diagnostics.voice_quiet.message"),
        "diagnostics_voice_quiet_message"
    );
    let xml = output("values-es/strings_shared.xml");
    assert!(xml.contains("<string name=\"position_ear\">En la oreja</string>"));
    assert!(xml.contains("<string name=\"diagnostics_voice_quiet_message\">"));
    assert!(output("values/strings_shared.xml").contains("<string name=\"position_ear\">"));
}

#[test]
fn placeholders_become_positional() {
    assert_eq!(android_text("{value} m"), "%1$s m");
    assert_eq!(android_text("{a} y {b}"), "%1$s y %2$s");
    assert_eq!(android_text("{a} y {b} y {a}"), "%1$s y %2$s y %1$s");
    // A literal percent sign next to a placeholder must survive String.format.
    assert_eq!(android_text("{value} %"), "%1$s %%");
    // Without placeholders the text is not formatted, so `%` stays as is.
    assert_eq!(android_text("100 %"), "100 %");
    let xml = output("values-es/strings_shared.xml");
    assert!(xml.contains("<string name=\"advanced_numbers_ms\">%1$s ms</string>"));
    assert!(xml.contains("<string name=\"advanced_numbers_pct\">%1$s %%</string>"));
}

#[test]
fn xml_escapes_apostrophes_and_quotes() {
    assert_eq!(android_text("can't"), "can\\'t");
    assert_eq!(android_text("say \"hi\""), "say \\\"hi\\\"");
    assert_eq!(android_text("a & b <c>"), "a &amp; b &lt;c&gt;");
    assert_eq!(android_text("@home"), "\\@home");
    assert_eq!(android_text("one\ntwo"), "one\\ntwo");
    // Typographic quotes need no escaping.
    assert_eq!(android_text("«Original»"), "«Original»");
}

/// Names of every `<string>` in an Android resource file.
fn string_names(xml: &str) -> BTreeSet<String> {
    xml.split("<string name=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect()
}

#[test]
fn shared_and_app_keys_do_not_overlap() {
    let design = design();
    let shared: BTreeSet<String> = design
        .strings
        .es
        .iter()
        .map(|(k, _)| android_name(k))
        .collect();
    let res = root().join("apps/mobile/android/app/src/main/res");
    for dir in ["values", "values-es"] {
        let path = res.join(dir).join("strings.xml");
        let xml = fs::read_to_string(&path).expect("read the app's strings.xml");
        let own = string_names(&xml);
        assert!(!own.is_empty(), "{} has no strings", path.display());
        let both: Vec<_> = shared.intersection(&own).collect();
        assert!(
            both.is_empty(),
            "{dir}/strings.xml also defines catalog keys: {both:?}"
        );
    }
}

/// A problem page's explanation is one or two lines on a 360 dp phone (spec §10): at most 80
/// characters in every language.
#[test]
fn problem_help_fits_two_lines() {
    let design = design();
    let mut seen = 0;
    for (k, v) in design.strings.es.iter().chain(design.strings.en.iter()) {
        if k.starts_with("diagnostics.") && k.ends_with(".help") {
            seen += 1;
            let n = v.chars().count();
            assert!(n <= 80, "{k} has {n} characters (max 80): {v}");
        }
    }
    assert!(seen > 0, "no diagnostics.*.help found");
}
