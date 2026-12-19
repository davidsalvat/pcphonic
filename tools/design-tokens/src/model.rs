//! The design source files (`design/*.json`) as typed data.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::Map;

use crate::strings::Strings;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse {path}: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("invalid design data: {0}")]
    Invalid(String),
}

/// An 8-bit RGBA colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parses `#RRGGBB` or the CSS form `rgb(R G B / A)` (A in 0..=1).
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            if hex.len() != 6 || !hex.is_ascii() {
                return None;
            }
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            return Some(Self::new(byte(0)?, byte(2)?, byte(4)?, 255));
        }
        let inner = text.strip_prefix("rgb(")?.strip_suffix(')')?;
        let (rgb, alpha) = match inner.split_once('/') {
            Some((rgb, alpha)) => (rgb, alpha.trim().parse::<f64>().ok()?),
            None => (inner, 1.0),
        };
        let mut parts = rgb.split_whitespace().map(|p| p.parse::<u8>().ok());
        let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
        if parts.next().is_some() || !(0.0..=1.0).contains(&alpha) {
            return None;
        }
        Some(Self::new(r, g, b, (alpha * 255.0).round() as u8))
    }
}

#[derive(Debug, Deserialize)]
struct Token {
    #[serde(rename = "$value")]
    value: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Spacing {
    pub value: f64,
    /// `px` (desktop), `sp` (phone) or `em`.
    pub unit: SpacingUnit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpacingUnit {
    Px,
    Sp,
    Em,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Metrics {
    pub size: f64,
    pub weight: u16,
    #[serde(default, rename = "letterSpacing")]
    pub letter_spacing: Option<Spacing>,
}

#[derive(Debug, Deserialize)]
pub struct TypeStyle {
    /// Absent for phone-only styles (the problem page's sentence).
    #[serde(default)]
    pub desktop: Option<Metrics>,
    pub phone: Metrics,
}

#[derive(Debug, Deserialize)]
pub struct Size {
    #[serde(default)]
    pub desktop: Option<f64>,
    #[serde(default)]
    pub phone: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawTokens {
    color: Map<String, serde_json::Value>,
    shadow: Map<String, serde_json::Value>,
    font: Map<String, serde_json::Value>,
    #[serde(rename = "type")]
    types: Map<String, serde_json::Value>,
    size: Map<String, serde_json::Value>,
    motion: Map<String, serde_json::Value>,
}

/// `design/tokens.json`, in the order it is declared.
#[derive(Debug)]
pub struct Tokens {
    colors: Vec<(String, String, Rgba)>,
    shadows: Vec<(String, String)>,
    font_family: String,
    pub types: Vec<(String, TypeStyle)>,
    pub sizes: Vec<(String, Size)>,
    /// Durations in milliseconds.
    pub motion: Vec<(String, u32)>,
}

fn from_value<T: for<'de> Deserialize<'de>>(
    group: &str,
    name: &str,
    value: &serde_json::Value,
) -> Result<T, Error> {
    serde_json::from_value(value.clone())
        .map_err(|e| Error::Invalid(format!("{group}.{name}: {e}")))
}

impl Tokens {
    fn from_raw(raw: RawTokens) -> Result<Self, Error> {
        let mut colors = Vec::new();
        for (name, v) in &raw.color {
            let t: Token = from_value("color", name, v)?;
            let rgba = Rgba::parse(&t.value)
                .ok_or_else(|| Error::Invalid(format!("color.{name}: bad colour {:?}", t.value)))?;
            colors.push((name.clone(), t.value, rgba));
        }
        let mut shadows = Vec::new();
        for (name, v) in &raw.shadow {
            let t: Token = from_value("shadow", name, v)?;
            shadows.push((name.clone(), t.value));
        }
        let family = raw
            .font
            .get("family")
            .ok_or_else(|| Error::Invalid("font.family is missing".into()))?;
        let font_family = from_value::<Token>("font", "family", family)?.value;
        let mut types = Vec::new();
        for (name, v) in &raw.types {
            types.push((name.clone(), from_value("type", name, v)?));
        }
        let mut sizes = Vec::new();
        for (name, v) in &raw.size {
            sizes.push((name.clone(), from_value("size", name, v)?));
        }
        let mut motion = Vec::new();
        for (name, v) in &raw.motion {
            let t: Token = from_value("motion", name, v)?;
            let ms = t
                .value
                .strip_suffix("ms")
                .and_then(|n| n.parse::<u32>().ok())
                .ok_or_else(|| Error::Invalid(format!("motion.{name}: want \"<n>ms\"")))?;
            motion.push((name.clone(), ms));
        }
        Ok(Self {
            colors,
            shadows,
            font_family,
            types,
            sizes,
            motion,
        })
    }

    pub fn colour_names(&self) -> impl Iterator<Item = &str> {
        self.colors.iter().map(|(n, ..)| n.as_str())
    }

    /// `(name, colour)` in declaration order.
    pub fn colours(&self) -> impl Iterator<Item = (&str, Rgba)> {
        self.colors.iter().map(|(n, _, c)| (n.as_str(), *c))
    }

    pub fn rgba(&self, name: &str) -> Option<Rgba> {
        self.colors
            .iter()
            .find(|(n, ..)| n == name)
            .map(|(.., c)| *c)
    }

    /// The CSS custom properties these tokens describe, as `(name without "--", value)`.
    /// A future CSS emitter writes exactly these; a test compares them with today's desktop file.
    pub fn css_properties(&self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self
            .colors
            .iter()
            .map(|(n, v, _)| (n.clone(), v.clone()))
            .collect();
        out.extend(self.shadows.iter().cloned());
        out.push(("font".into(), self.font_family.clone()));
        out
    }
}

#[derive(Debug, Deserialize)]
pub struct Icon {
    pub stroke: f64,
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct LogoPart {
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub stroke: Option<String>,
    #[serde(default)]
    pub width: Option<f64>,
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct Logo {
    pub viewport: f64,
    pub disc: LogoPart,
    pub hole: LogoPart,
    pub arc: LogoPart,
}

/// Everything read from `design/`.
#[derive(Debug)]
pub struct Design {
    pub tokens: Tokens,
    /// `(kebab-case name, icon)` in declaration order.
    pub icons: Vec<(String, Icon)>,
    pub logo: Logo,
    pub strings: Strings,
}

fn read_json<T: for<'de> Deserialize<'de>>(root: &Path, name: &str) -> Result<T, Error> {
    let path = root.join("design").join(name);
    let text = fs::read_to_string(&path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| Error::Json { path, source })
}

impl Design {
    pub fn load(root: &Path) -> Result<Self, Error> {
        let tokens = Tokens::from_raw(read_json(root, "tokens.json")?)?;
        let icons: Map<String, serde_json::Value> = read_json(root, "icons.json")?;
        let icons = icons
            .iter()
            .map(|(n, v)| Ok((n.clone(), from_value("icon", n, v)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        let logo: Logo = read_json(root, "logo.json")?;
        for token in [&logo.disc.fill, &logo.arc.stroke].into_iter().flatten() {
            if tokens.rgba(token).is_none() {
                return Err(Error::Invalid(format!(
                    "logo refers to unknown colour {token:?}"
                )));
            }
        }
        let strings = Strings::from_values(
            &read_json(root, "i18n/es.json")?,
            &read_json(root, "i18n/en.json")?,
        )?;
        Ok(Self {
            tokens,
            icons,
            logo,
            strings,
        })
    }
}
