//! Android resources: `colors.xml` and the VectorDrawables (icons and logo).

use crate::{
    HEADER_LINE,
    model::{Design, Icon, Logo, Rgba},
    num,
};

const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>";
const NS: &str = "xmlns:android=\"http://schemas.android.com/apk/res/android\"";

fn argb(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", c.a, c.r, c.g, c.b)
}

pub fn colors(design: &Design) -> String {
    let mut s = format!("{XML_DECL}\n<!-- {HEADER_LINE} -->\n<resources>\n");
    for (name, c) in design.tokens.colours() {
        s.push_str(&format!(
            "    <color name=\"{}\">{}</color>\n",
            name.replace('-', "_"),
            argb(c)
        ));
    }
    s.push_str("</resources>\n");
    s
}

/// A line icon on a 24 grid: stroke only, white so Compose or the system can tint it.
pub fn icon(icon: &Icon) -> String {
    // Raw strings with real newlines: a `\` line continuation would strip the indentation.
    format!(
        r##"{XML_DECL}
<!-- {HEADER_LINE} -->
<vector {NS}
    android:width="24dp"
    android:height="24dp"
    android:viewportWidth="24"
    android:viewportHeight="24">
    <path
        android:pathData="{}"
        android:strokeColor="#FFFFFFFF"
        android:strokeWidth="{}"
        android:strokeLineCap="round"
        android:strokeLineJoin="round" />
</vector>
"##,
        icon.path,
        num(icon.stroke)
    )
}

/// Where the logo goes inside a drawable: its size in dp, the viewport and an optional
/// `(scale, translate_x, translate_y)` group transform.
struct Placement {
    dp: f64,
    viewport: f64,
    transform: Option<(f64, f64, f64)>,
}

fn logo_vector(logo: &Logo, mono: bool, at: &Placement) -> String {
    let colour = |token: &Option<String>| match (mono, token) {
        (false, Some(t)) => format!("@color/{}", t.replace('-', "_")),
        _ => "#FFFFFFFF".to_string(),
    };
    let dp = num(at.dp);
    let vp = num(at.viewport);
    let paths = format!(
        r##"    <path
        android:pathData="{}{}"
        android:fillColor="{}"
        android:fillType="evenOdd" />
    <path
        android:pathData="{}"
        android:strokeColor="{}"
        android:strokeWidth="{}"
        android:strokeLineCap="round" />
"##,
        logo.disc.path,
        logo.hole.path,
        colour(&logo.disc.fill),
        logo.arc.path,
        colour(&logo.arc.stroke),
        num(logo.arc.width.unwrap_or(7.5)),
    );
    // Inside a transform group the paths sit one level deeper.
    let body = match at.transform {
        Some((scale, tx, ty)) => {
            let indented: String = paths.lines().map(|l| format!("    {l}\n")).collect();
            format!(
                "    <group\n        android:scaleX=\"{0}\"\n        android:scaleY=\"{0}\"\n        android:translateX=\"{1}\"\n        android:translateY=\"{2}\">\n{indented}    </group>\n",
                num(scale),
                num(tx),
                num(ty)
            )
        }
        None => paths,
    };
    format!(
        r##"{XML_DECL}
<!-- {HEADER_LINE} -->
<vector {NS}
    android:width="{dp}dp"
    android:height="{dp}dp"
    android:viewportWidth="{vp}"
    android:viewportHeight="{vp}">
{body}</vector>
"##
    )
}

/// The logo on its own grid. `mono` is white (tintable) with the same cut-out hole.
pub fn logo(logo: &Logo, mono: bool) -> String {
    let at = Placement {
        dp: logo.viewport,
        viewport: logo.viewport,
        transform: None,
    };
    logo_vector(logo, mono, &at)
}

// Adaptive launcher icon layers (spec §5): the logo on a 108 viewport, scaled and moved so its
// farthest point (the arc's caps) sits inside the 66 dp safe circle with 2 dp to spare.
const LAUNCHER_VIEWPORT: f64 = 108.0;
const LAUNCHER_SCALE: f64 = 0.736;
const LAUNCHER_TRANSLATE: (f64, f64) = (13.95, 17.2);

/// The launcher foreground (`mono` false, in colour) or its themed-icon monochrome layer.
pub fn launcher_layer(logo: &Logo, mono: bool) -> String {
    let at = Placement {
        dp: LAUNCHER_VIEWPORT,
        viewport: LAUNCHER_VIEWPORT,
        transform: Some((LAUNCHER_SCALE, LAUNCHER_TRANSLATE.0, LAUNCHER_TRANSLATE.1)),
    };
    logo_vector(logo, mono, &at)
}

/// The status-bar icon: the one-colour logo at 24 dp, no transform (spec §5).
pub fn notification_icon(logo: &Logo) -> String {
    let at = Placement {
        dp: 24.0,
        viewport: logo.viewport,
        transform: None,
    };
    logo_vector(logo, true, &at)
}
