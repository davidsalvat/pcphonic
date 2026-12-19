//! The shared strings catalog (`design/i18n/{es,en}.json`) and its Android emitter
//! (`strings_shared.xml`, one per language).

use std::collections::HashSet;

use serde_json::Value;

use crate::{
    HEADER_LINE,
    model::{Design, Error},
};

/// `(dotted key, text)` pairs in declaration order, per language.
#[derive(Debug, Clone, Default)]
pub struct Strings {
    pub es: Vec<(String, String)>,
    pub en: Vec<(String, String)>,
}

/// Flattens nested objects into `(dotted key, text)` pairs; every leaf must be a string.
pub fn flatten(value: &Value) -> Result<Vec<(String, String)>, Error> {
    fn walk(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) -> Result<(), Error> {
        match value {
            Value::String(text) => out.push((prefix.to_string(), text.clone())),
            Value::Object(map) if !prefix.is_empty() || !map.is_empty() => {
                for (k, v) in map {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(&key, v, out)?;
                }
            }
            _ => {
                return Err(Error::Invalid(format!(
                    "string catalog: {prefix:?} is neither text nor a group"
                )));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk("", value, &mut out)?;
    Ok(out)
}

impl Strings {
    /// Builds the catalog from the two parsed files; the languages must have the same keys in
    /// the same order, and no two keys may flatten to the same Android name.
    pub fn from_values(es: &Value, en: &Value) -> Result<Self, Error> {
        let es = flatten(es)?;
        let en = flatten(en)?;
        let keys = |l: &[(String, String)]| l.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
        if keys(&es) != keys(&en) {
            let missing: Vec<_> = keys(&es)
                .into_iter()
                .filter(|k| !keys(&en).contains(k))
                .chain(keys(&en).into_iter().filter(|k| !keys(&es).contains(k)))
                .collect();
            return Err(Error::Invalid(format!(
                "string catalog: es and en differ (keys in one language only, or a different order): {missing:?}"
            )));
        }
        let mut seen = HashSet::new();
        for (k, _) in &es {
            if !seen.insert(android_name(k)) {
                return Err(Error::Invalid(format!(
                    "string catalog: {k:?} flattens to an Android name used twice"
                )));
            }
        }
        Ok(Self { es, en })
    }
}

/// The Android resource name of a dotted key: every `.` becomes `_`.
pub fn android_name(key: &str) -> String {
    key.replace('.', "_")
}

/// Converts catalog text to the body of an Android `<string>`: `{name}` placeholders become
/// positional `%1$s`, `%2$s`... (a repeated name reuses its number), and XML and Android
/// escaping is applied. A literal `%` is doubled only when the text has placeholders, because
/// only then does Android run it through `String.format`.
pub fn android_text(text: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let has_placeholder = text
        .char_indices()
        .any(|(i, c)| c == '{' && placeholder_at(text, i).is_some());
    let mut i = 0;
    while i < text.len() {
        if let Some((name, len)) = placeholder_at(text, i) {
            let n = match names.iter().position(|x| x == name) {
                Some(p) => p + 1,
                None => {
                    names.push(name.to_string());
                    names.len()
                }
            };
            out.push_str(&format!("%{n}$s"));
            i += len;
            continue;
        }
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        i += c.len_utf8();
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\\' => out.push_str("\\\\"),
            '%' if has_placeholder => out.push_str("%%"),
            '@' | '?' if out.is_empty() => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// `{name}` at byte offset `at`: the name and the length of the whole placeholder.
fn placeholder_at(text: &str, at: usize) -> Option<(&str, usize)> {
    let rest = text.get(at..)?.strip_prefix('{')?;
    let end = rest.find('}')?;
    let name = &rest[..end];
    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    ok.then_some((name, end + 2))
}

/// A `strings_shared.xml` for one language.
pub fn android_xml(entries: &[(String, String)], language: &str) -> String {
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- {HEADER_LINE}; {language}: design/i18n -->\n<resources>\n"
    );
    for (key, text) in entries {
        s.push_str(&format!(
            "    <string name=\"{}\">{}</string>\n",
            android_name(key),
            android_text(text)
        ));
    }
    s.push_str("</resources>\n");
    s
}

/// Both languages: `(English default, Spanish)` files.
pub fn emit(design: &Design) -> (String, String) {
    (
        android_xml(&design.strings.en, "English"),
        android_xml(&design.strings.es, "Spanish"),
    )
}
