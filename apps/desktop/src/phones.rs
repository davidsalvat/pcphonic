//! The trusted phones on disk (`phones.json`, spec §3.4) and the offline `phones` and `reset`
//! commands (§3.5, §8.1).
//!
//! A corrupted file is never overwritten: the user's trusted phones are only changed by an
//! explicit command (Review Focus 2). Fingerprints never reach the console except the 8-hex
//! prefix of `phones list --show-ids`.

use std::fmt::Write as _;

use anyhow::Context as _;
use pcphonic_transport::{TrustList, TrustedPhone};

use crate::paths::{DataDir, read_capped, write_atomic};

/// Largest `phones.json` read: 32 entries take a few KiB; anything bigger is not ours.
const MAX_FILE_BYTES: usize = 1024 * 1024;

/// Longest phone name printed; longer ones are cut with "…".
const MAX_NAME_CHARS: usize = 40;

/// What to tell the user when `phones.json` cannot be used.
const RESET_HINT: &str = "fix or delete it, or run `pcphonic-desktop reset` to start over \
                          (every phone will have to scan the code again)";

/// Which phones `phones forget` removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forget {
    /// As numbered by `phones list` (from 1).
    Index(usize),
    All,
}

/// Reads the trusted phones. A missing file is an empty list; an unreadable, oversized or
/// malformed one is an error naming `phones.json` (and the file is left as it is).
pub fn load(dir: &DataDir) -> anyhow::Result<TrustList> {
    let bytes = match read_capped(&dir.phones(), MAX_FILE_BYTES as u64) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TrustList::default()),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read phones.json; {RESET_HINT}"));
        }
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| anyhow::anyhow!("phones.json is not text; {RESET_HINT}"))?;
    // `TrustError` never quotes the file's content (phone names stay out of messages).
    TrustList::from_json(text).with_context(|| format!("phones.json is damaged; {RESET_HINT}"))
}

/// Writes the trusted phones atomically (temporary file, then rename).
pub fn save(dir: &DataDir, list: &TrustList) -> anyhow::Result<()> {
    dir.ensure()?;
    write_atomic(&dir.phones(), list.to_json().as_bytes())
}

/// Deletes the trusted phones file (`reset`). A missing file is fine.
pub fn delete(dir: &DataDir) -> anyhow::Result<()> {
    match std::fs::remove_file(dir.phones()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context("cannot delete phones.json"),
    }
}

/// One console line per phone: number (from 1), name, paired date, last seen. With `show_ids`,
/// also the first 8 hex characters of the phone's fingerprint (nothing more, ever).
pub fn list_lines(list: &TrustList, show_ids: bool, now: u64) -> Vec<String> {
    if list.phones().is_empty() {
        return vec!["No phones paired yet. Run `pcphonic-desktop pair` to add one.".to_owned()];
    }
    list.phones()
        .iter()
        .enumerate()
        .map(|(i, p)| line(i + 1, p, show_ids, now))
        .collect()
}

fn line(number: usize, p: &TrustedPhone, show_ids: bool, now: u64) -> String {
    let mut s = format!(
        "{number}. {}  paired {}, last seen {}",
        printable_name(&p.name),
        date(p.paired_at),
        ago(now.saturating_sub(p.last_seen)),
    );
    if show_ids {
        s.push_str("  id ");
        for b in &p.fp[..4] {
            // Writing to a String cannot fail.
            let _ = write!(s, "{b:02x}");
        }
    }
    s
}

/// The name as sent by the phone, made safe for a terminal: control characters (escape
/// sequences, newlines) become spaces, and long names are cut.
fn printable_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_NAME_CHARS)
        .collect();
    if name.chars().count() > MAX_NAME_CHARS {
        out.push('…');
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "(no name)".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `YYYY-MM-DD` (UTC) for unix seconds.
fn date(unix: u64) -> String {
    let (y, m, d) = civil_from_days(unix / 86_400);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a proleptic Gregorian date (H. Hinnant's `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

/// "just now", "5 min ago", "3 h ago", "4 days ago".
fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{} min ago", secs / 60),
        3_600..86_400 => format!("{} h ago", secs / 3_600),
        _ => match secs / 86_400 {
            1 => "1 day ago".to_owned(),
            d => format!("{d} days ago"),
        },
    }
}

/// Removes phones from the stored list; returns how many were removed. A running `run` picks
/// the change up from the file (spec §3.5).
pub fn forget(dir: &DataDir, which: Forget) -> anyhow::Result<usize> {
    let mut list = load(dir)?;
    let removed = match which {
        Forget::All => {
            let n = list.phones().len();
            list.clear();
            n
        }
        Forget::Index(n) => {
            let count = list.phones().len();
            if n == 0 || list.remove_index(n - 1).is_none() {
                anyhow::bail!(
                    "there is no phone number {n} ({count} paired); `pcphonic-desktop phones list` \
                     shows the numbers"
                );
            }
            1
        }
    };
    // Nothing to write when there was no file and nothing to forget.
    if removed > 0 || dir.phones().exists() {
        save(dir, &list)?;
    }
    Ok(removed)
}

/// `reset` goes ahead only on `yes` (trimmed, any case).
pub fn confirm_reset(answer: &str) -> bool {
    answer.trim().eq_ignore_ascii_case("yes")
}

#[cfg(test)]
mod tests {
    use pcphonic_transport::TrustedPhone;

    use super::*;

    const DAY: u64 = 86_400;
    /// 2026-12-18T00:00:00Z.
    const T0: u64 = 1_797_552_000;

    fn temp() -> (tempfile::TempDir, DataDir) {
        let t = tempfile::tempdir().unwrap();
        let d = DataDir::at(t.path().join("PCphonic"));
        (t, d)
    }

    fn phone(b: u8, name: &str) -> TrustedPhone {
        TrustedPhone {
            fp: [b; 32],
            name: name.to_owned(),
            paired_at: T0,
            last_seen: T0 + 3_600,
        }
    }

    fn list_of(n: u8) -> TrustList {
        let mut l = TrustList::default();
        for i in 0..n {
            l.add(phone(0xa0 + i, &format!("Phone {i}")));
        }
        l
    }

    fn has_hex_run(s: &str, len: usize) -> bool {
        let mut run = 0;
        for c in s.chars() {
            run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
            if run >= len {
                return true;
            }
        }
        false
    }

    #[test]
    fn missing_phones_file_is_empty() {
        let (_t, d) = temp();
        assert!(load(&d).unwrap().phones().is_empty());
        assert!(!d.path().exists(), "loading must not create anything");
    }

    #[test]
    fn corrupted_phones_file_is_an_error_naming_the_file() {
        let (_t, d) = temp();
        d.ensure().unwrap();
        std::fs::write(d.phones(), "{ not json").unwrap();
        let err = format!("{:#}", load(&d).unwrap_err());
        assert!(err.contains("phones.json"), "{err}");
        assert!(err.contains("reset"), "{err}");
    }

    #[test]
    fn corrupted_file_is_left_untouched() {
        let (_t, d) = temp();
        d.ensure().unwrap();
        let junk = "[{\"fp\": \"zz\"}]";
        std::fs::write(d.phones(), junk).unwrap();
        assert!(load(&d).is_err());
        assert!(forget(&d, Forget::All).is_err());
        assert_eq!(std::fs::read_to_string(d.phones()).unwrap(), junk);
    }

    #[test]
    fn oversized_phones_file_is_an_error() {
        let (_t, d) = temp();
        d.ensure().unwrap();
        std::fs::write(d.phones(), vec![b' '; MAX_FILE_BYTES + 1]).unwrap();
        let err = format!("{:#}", load(&d).unwrap_err());
        assert!(err.contains("phones.json"), "{err}");
    }

    #[test]
    fn non_utf8_phones_file_is_an_error() {
        let (_t, d) = temp();
        d.ensure().unwrap();
        std::fs::write(d.phones(), [0xff, 0xfe, 0x00]).unwrap();
        assert!(load(&d).is_err());
    }

    #[test]
    fn save_is_atomic() {
        let (_t, d) = temp();
        let l = list_of(3);
        save(&d, &l).unwrap();
        save(&d, &l).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "phones.json")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_eq!(load(&d).unwrap(), l);
    }

    #[test]
    fn list_hides_ids_by_default() {
        let l = list_of(2);
        let lines = list_lines(&l, false, T0 + 2 * DAY);
        assert_eq!(lines.len(), 2);
        for line in &lines {
            assert!(!has_hex_run(line, 8), "{line}");
        }
        assert!(lines[0].starts_with("1."), "{}", lines[0]);
        assert!(lines[0].contains("Phone 0"), "{}", lines[0]);
        assert!(lines[0].contains("2026-12-18"), "{}", lines[0]);
        assert!(lines[1].starts_with("2."), "{}", lines[1]);
    }

    #[test]
    fn list_with_show_ids_prints_8_hex() {
        let l = list_of(1);
        let lines = list_lines(&l, true, T0 + 2 * DAY);
        assert!(lines[0].contains("a0a0a0a0"), "{}", lines[0]);
        assert!(has_hex_run(&lines[0], 8));
        assert!(!has_hex_run(&lines[0], 9), "{}", lines[0]);
    }

    #[test]
    fn list_of_nothing_says_how_to_pair() {
        let lines = list_lines(&TrustList::default(), false, T0);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("pair"), "{}", lines[0]);
    }

    #[test]
    fn last_seen_is_relative() {
        let l = list_of(1);
        let seen = T0 + 3_600;
        let cases = [
            (seen + 10, "just now"),
            (seen + 5 * 60, "5 min ago"),
            (seen + 3 * 3_600, "3 h ago"),
            (seen + 4 * DAY, "4 days ago"),
            (seen - 100, "just now"),
        ];
        for (now, want) in cases {
            let line = &list_lines(&l, false, now)[0];
            assert!(line.contains(want), "{now}: {line}");
        }
    }

    #[test]
    fn names_cannot_inject_terminal_sequences() {
        let mut l = TrustList::default();
        l.add(phone(1, "Evil\u{1b}[2J\r\nPhone\u{7}"));
        let line = &list_lines(&l, false, T0)[0];
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.contains("Evil"), "{line}");
    }

    #[test]
    fn forget_index_out_of_range_is_error() {
        let (_t, d) = temp();
        save(&d, &list_of(2)).unwrap();
        assert!(forget(&d, Forget::Index(0)).is_err());
        let err = format!("{:#}", forget(&d, Forget::Index(3)).unwrap_err());
        assert!(err.contains("phones list"), "{err}");
        assert_eq!(load(&d).unwrap().phones().len(), 2);
    }

    #[test]
    fn forget_index_removes_that_phone() {
        let (_t, d) = temp();
        save(&d, &list_of(3)).unwrap();
        assert_eq!(forget(&d, Forget::Index(2)).unwrap(), 1);
        let left = load(&d).unwrap();
        let names: Vec<_> = left.phones().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Phone 0", "Phone 2"]);
    }

    #[test]
    fn forget_all_empties() {
        let (_t, d) = temp();
        save(&d, &list_of(3)).unwrap();
        assert_eq!(forget(&d, Forget::All).unwrap(), 3);
        assert!(load(&d).unwrap().phones().is_empty());
        assert!(d.phones().exists());
    }

    #[test]
    fn forget_with_no_file_is_fine() {
        let (_t, d) = temp();
        assert_eq!(forget(&d, Forget::All).unwrap(), 0);
        assert!(forget(&d, Forget::Index(1)).is_err());
    }

    #[test]
    fn delete_removes_the_file() {
        let (_t, d) = temp();
        delete(&d).unwrap();
        save(&d, &list_of(1)).unwrap();
        delete(&d).unwrap();
        assert!(!d.phones().exists());
    }

    #[test]
    fn reset_needs_yes() {
        for yes in ["yes", "YES", " Yes\r\n", "yes\n"] {
            assert!(confirm_reset(yes), "{yes:?}");
        }
        for no in ["", "y", "no", "yes please", "ye s", "\n"] {
            assert!(!confirm_reset(no), "{no:?}");
        }
    }
}
