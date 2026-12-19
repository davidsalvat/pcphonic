//! WCAG contrast of the text pairs, computed from `design/tokens.json`.

use std::path::Path;

use design_tokens::{contrast, model::Design};

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn every_text_pair_meets_aa() {
    let design = Design::load(root()).expect("design files load");
    let pairs = [
        ("text", "bg"),
        ("text", "bg-raised"),
        ("text-2", "bg"),
        ("text-2", "bg-raised"),
        ("on-accent", "accent"),
        ("on-ok", "ok"),
    ];
    for (fg, bg) in pairs {
        let ratio = contrast::ratio(
            design.tokens.rgba(fg).expect("fg colour"),
            design.tokens.rgba(bg).expect("bg colour"),
        );
        assert!(ratio >= 4.5, "{fg} on {bg} is {ratio:.2}, below 4.5");
    }
}

#[test]
fn ratio_matches_known_values() {
    use design_tokens::model::Rgba;
    let black = Rgba::new(0, 0, 0, 255);
    let white = Rgba::new(255, 255, 255, 255);
    assert!((contrast::ratio(black, white) - 21.0).abs() < 0.01);
    assert!((contrast::ratio(white, white) - 1.0).abs() < 0.01);
}
