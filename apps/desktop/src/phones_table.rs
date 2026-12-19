//! Real body sizes of common phones, so the window draws the user's phone at its true
//! proportions (desktop app spec §5.1). Looked up by the `PhoneShape` model, Android's
//! `Build.MANUFACTURER + " " + Build.MODEL`, compared case-insensitively on the whole string.
//! A phone missing here is drawn from its screen size ([`crate::pose::shape_for`]).
//!
//! Every size comes from the maker's own spec page (URL on each row), width × height × depth
//! in mm. A model whose size could not be checked there is left out rather than guessed.
//! The model is personal data: never log it.

/// One phone model: every `Build.MODEL` code it ships under, and its body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneModel {
    /// `Build.MANUFACTURER` ("samsung", "Xiaomi"; Redmi phones say "Xiaomi").
    pub maker: &'static str,
    /// `Build.MODEL` codes (regional variants of the same body).
    pub codes: &'static [&'static str],
    /// The marketing name, drawn under the phone.
    pub name: &'static str,
    pub width_mm: f32,
    pub height_mm: f32,
    pub depth_mm: f32,
}

const fn row(
    maker: &'static str,
    codes: &'static [&'static str],
    name: &'static str,
    (width_mm, height_mm, depth_mm): (f32, f32, f32),
) -> PhoneModel {
    PhoneModel {
        maker,
        codes,
        name,
        width_mm,
        height_mm,
        depth_mm,
    }
}

/// The table. Seeded with the Xiaomi 14T Pro and the best-selling Android phones of 2025-2026
/// (Samsung Galaxy A and S series, Redmi 14C).
pub const PHONES: &[PhoneModel] = &[
    // https://www.mi.com/global/product/xiaomi-14t-pro/specs/
    row(
        "Xiaomi",
        &["2407FPN8EG", "2407FPN8ER"],
        "Xiaomi 14T Pro",
        (75.1, 160.4, 8.39),
    ),
    // https://www.samsung.com/nz/smartphones/galaxy-s25-ultra/specs/
    row(
        "samsung",
        &[
            "SM-S938B",
            "SM-S938E",
            "SM-S938U",
            "SM-S938U1",
            "SM-S938W",
            "SM-S938N",
            "SM-S9380",
        ],
        "Galaxy S25 Ultra",
        (77.6, 162.8, 8.2),
    ),
    // https://www.samsung.com/nz/smartphones/galaxy-s25/specs/
    row(
        "samsung",
        &[
            "SM-S931B",
            "SM-S931E",
            "SM-S931U",
            "SM-S931U1",
            "SM-S931W",
            "SM-S931N",
            "SM-S9310",
        ],
        "Galaxy S25",
        (70.5, 146.9, 7.2),
    ),
    // https://www.samsung.com/nz/smartphones/galaxy-s25/specs/ (the S25+ column)
    row(
        "samsung",
        &[
            "SM-S936B",
            "SM-S936E",
            "SM-S936U",
            "SM-S936U1",
            "SM-S936W",
            "SM-S936N",
            "SM-S9360",
        ],
        "Galaxy S25+",
        (75.8, 158.4, 7.3),
    ),
    // https://www.samsung.com/ie/business/smartphones/galaxy-a/galaxy-a16-5g-blue-black-128gb-sm-a166bzkdeub/
    row(
        "samsung",
        &["SM-A166B", "SM-A1660"],
        "Galaxy A16 5G",
        (77.9, 164.4, 7.9),
    ),
    // https://www.samsung.com/uk/smartphones/galaxy-a/galaxy-a16-black-128gb-sm-a165fzkbeub/
    row("samsung", &["SM-A165F"], "Galaxy A16", (77.9, 164.4, 7.9)),
    // https://www.samsung.com/levant/smartphones/galaxy-a/galaxy-a06-black-128gb-sm-a065fzkgmea/
    row("samsung", &["SM-A065F"], "Galaxy A06", (77.3, 167.3, 8.0)),
    // https://www.samsung.com/uk/smartphones/galaxy-a/galaxy-a56-5g-awesome-lightgrey-256gb-sm-a566bzaceub/
    // https://www.samsung.com/ca/smartphones/galaxy-a/galaxy-a56-5g-awesome-graphite-128gb-sm-a566wzkaxac/
    row(
        "samsung",
        &["SM-A566B", "SM-A566W"],
        "Galaxy A56 5G",
        (77.5, 162.2, 7.4),
    ),
    // https://www.samsung.com/ie/smartphones/galaxy-a/galaxy-a36-5g-awesome-lavender-256gb-sm-a366blvgeub/
    // https://www.samsung.com/in/smartphones/galaxy-a/galaxy-a36-5g-awesome-black-256gb-sm-a366ezknins/
    // https://www.samsung.com/ca/business/smartphones/galaxy-a/galaxy-a36-5g-awesome-black-128gb-sm-a366wzkaxac/
    row(
        "samsung",
        &["SM-A366B", "SM-A366E", "SM-A366W"],
        "Galaxy A36 5G",
        (78.2, 162.9, 7.4),
    ),
    // https://www.samsung.com/ie/smartphones/galaxy-a/galaxy-a26-5g-black-256gb-sm-a266bzkceub/
    row(
        "samsung",
        &["SM-A266B"],
        "Galaxy A26 5G",
        (77.5, 164.0, 7.7),
    ),
    // https://www.mi.com/global/product/redmi-14-c/specs/
    row(
        "Xiaomi",
        &[
            "2409BRN2CA",
            "2409BRN2CC",
            "2409BRN2CG",
            "2409BRN2CL",
            "2409BRN2CY",
        ],
        "Redmi 14C",
        (77.8, 171.88, 8.22),
    ),
];

/// `model` is `maker` + one space + `code`, ignoring ASCII case.
fn matches(model: &str, maker: &str, code: &str) -> bool {
    model.len() == maker.len() + 1 + code.len()
        && model
            .get(..maker.len())
            .is_some_and(|m| m.eq_ignore_ascii_case(maker))
        && model.as_bytes().get(maker.len()) == Some(&b' ')
        && model
            .get(maker.len() + 1..)
            .is_some_and(|c| c.eq_ignore_ascii_case(code))
}

/// The phone whose `MANUFACTURER MODEL` is `model` (surrounding spaces ignored).
pub fn find(model: &str) -> Option<&'static PhoneModel> {
    let model = model.trim();
    PHONES
        .iter()
        .find(|p| p.codes.iter().any(|code| matches(model, p.maker, code)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_full_string_ignoring_case() {
        let name = |m| find(m).map(|p| p.name);
        assert_eq!(name("samsung SM-S938B"), Some("Galaxy S25 Ultra"));
        assert_eq!(name("SAMSUNG sm-s938b"), Some("Galaxy S25 Ultra"));
        assert_eq!(name(" Xiaomi 2409BRN2CG "), Some("Redmi 14C"));
    }

    #[test]
    fn partial_or_wrong_maker_is_unknown() {
        assert_eq!(find("SM-S938B"), None);
        assert_eq!(find("samsung SM-S938"), None);
        assert_eq!(find("samsung SM-S938BX"), None);
        assert_eq!(find("Xiaomi SM-S938B"), None);
        assert_eq!(find(""), None);
        // Multi-byte text never panics on a length that splits a character.
        assert_eq!(find("ñññññññññññññññ"), None);
    }

    #[test]
    fn every_row_is_a_plausible_phone() {
        for p in PHONES {
            assert!(!p.codes.is_empty(), "{}", p.name);
            assert!((60.0..=90.0).contains(&p.width_mm), "{}", p.name);
            assert!((130.0..=180.0).contains(&p.height_mm), "{}", p.name);
            assert!((5.0..=12.0).contains(&p.depth_mm), "{}", p.name);
        }
    }

    #[test]
    fn no_code_is_listed_twice() {
        let mut all: Vec<String> = PHONES
            .iter()
            .flat_map(|p| {
                p.codes
                    .iter()
                    .map(move |c| format!("{} {c}", p.maker).to_lowercase())
            })
            .collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }
}
