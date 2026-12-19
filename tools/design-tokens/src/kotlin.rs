//! `Tokens.kt`: the Compose-side constants.

use crate::{
    HEADER_LINE,
    model::{Design, SpacingUnit},
    num, pascal,
};

fn text_unit(value: f64, unit: SpacingUnit) -> String {
    let suffix = match unit {
        SpacingUnit::Px | SpacingUnit::Sp => "sp",
        SpacingUnit::Em => "em",
    };
    if value < 0.0 {
        format!("({}).{suffix}", num(value))
    } else {
        format!("{}.{suffix}", num(value))
    }
}

pub fn emit(design: &Design) -> String {
    let t = &design.tokens;
    let mut s = String::new();
    s.push_str(&format!("// {HEADER_LINE}\n"));
    s.push_str("package app.pcphonic.ui\n\n");
    s.push_str("import androidx.compose.ui.graphics.Color\n");
    s.push_str("import androidx.compose.ui.text.font.FontWeight\n");
    s.push_str("import androidx.compose.ui.unit.dp\n");
    s.push_str("import androidx.compose.ui.unit.em\n");
    s.push_str("import androidx.compose.ui.unit.sp\n\n");
    s.push_str("/** Design tokens of the phone app (phone values of design/tokens.json). */\n");
    s.push_str("object Tokens {\n");

    s.push_str("    // Colours\n");
    for (name, c) in t.colours() {
        s.push_str(&format!(
            "    val {} = Color(0x{:02X}{:02X}{:02X}{:02X})\n",
            pascal(name),
            c.a,
            c.r,
            c.g,
            c.b
        ));
    }

    s.push_str("\n    // Type (phone): size, weight, letter spacing\n");
    for (name, style) in &t.types {
        let m = &style.phone;
        let p = pascal(name);
        s.push_str(&format!("    val {p}Size = {}.sp\n", num(m.size)));
        s.push_str(&format!("    val {p}Weight = FontWeight({})\n", m.weight));
        let spacing = match m.letter_spacing {
            Some(l) => text_unit(l.value, l.unit),
            None => "0.sp".to_string(),
        };
        s.push_str(&format!("    val {p}LetterSpacing = {spacing}\n"));
    }

    s.push_str("\n    // Sizes (phone)\n");
    for (name, size) in &t.sizes {
        if let Some(v) = size.phone {
            s.push_str(&format!("    val {} = {}.dp\n", pascal(name), num(v)));
        }
    }

    s.push_str("\n    // Motion, in milliseconds\n");
    for (name, ms) in &t.motion {
        s.push_str(&format!("    const val Motion{} = {ms}\n", pascal(name)));
    }
    s.push_str("}\n");
    s
}
