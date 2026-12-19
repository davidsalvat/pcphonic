//! The PC's list of trusted phones and the state the client verifier reads.
//!
//! Stored by the desktop app as `phones.json` (spec §3.4): a JSON array of
//! `{fp (lowercase hex), name, paired_at, last_seen}` (unix seconds), at most [`MAX_PHONES`].
//! No secrets live here, but fingerprints and names are still never logged: `Debug` hides them.

use std::fmt;
use std::sync::{Mutex, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use subtle::{Choice, ConstantTimeEq};

use crate::window::PairingWindow;

/// Most phones a PC remembers; pairing one more forgets the least recently seen.
pub const MAX_PHONES: usize = 32;

/// A phone the PC trusts, identified by its certificate fingerprint.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPhone {
    #[serde(with = "hex")]
    pub fp: [u8; 32],
    pub name: String,
    /// Unix seconds.
    pub paired_at: u64,
    /// Unix seconds.
    pub last_seen: u64,
}

impl fmt::Debug for TrustedPhone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedPhone")
            .field("paired_at", &self.paired_at)
            .field("last_seen", &self.last_seen)
            .finish_non_exhaustive()
    }
}

/// Why a stored trust list was refused. Never silently repaired: the caller reports it
/// (Review Focus 2) instead of overwriting the user's trusted phones.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TrustError {
    /// Not valid JSON for the format. Only the position is kept: `serde_json` messages can
    /// quote the offending value (e.g. a phone's name).
    #[error("the trusted phones list is malformed (line {line}, column {column})")]
    Json { line: usize, column: usize },
    #[error("the trusted phones list has more than {MAX_PHONES} entries")]
    TooManyPhones,
    #[error("the trusted phones list has the same phone twice")]
    Duplicate,
}

impl From<serde_json::Error> for TrustError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json {
            line: e.line(),
            column: e.column(),
        }
    }
}

/// The phones a PC trusts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustList {
    phones: Vec<TrustedPhone>,
}

impl TrustList {
    /// Parses a stored list (a JSON array). Rejects more than [`MAX_PHONES`] entries and
    /// repeated fingerprints.
    pub fn from_json(json: &str) -> Result<Self, TrustError> {
        let phones: Vec<TrustedPhone> = serde_json::from_str(json)?;
        if phones.len() > MAX_PHONES {
            return Err(TrustError::TooManyPhones);
        }
        for (i, p) in phones.iter().enumerate() {
            if phones[..i].iter().any(|q| q.fp == p.fp) {
                return Err(TrustError::Duplicate);
            }
        }
        Ok(Self { phones })
    }

    /// Serializes the list as a pretty-printed JSON array.
    pub fn to_json(&self) -> String {
        // Infallible: plain strings, integers and hex strings, no maps with non-string keys.
        #[allow(clippy::expect_used)]
        serde_json::to_string_pretty(&self.phones).expect("trust list serialization")
    }

    /// Adds a phone. A phone with the same fingerprint is replaced in place (a re-pairing);
    /// when the list is full, the least recently seen phone is forgotten first.
    pub fn add(&mut self, p: TrustedPhone) {
        if let Some(i) = self.index_of(&p.fp) {
            self.phones[i] = p;
            return;
        }
        if self.phones.len() >= MAX_PHONES
            && let Some(oldest) = self
                .phones
                .iter()
                .enumerate()
                .min_by_key(|(_, q)| q.last_seen)
                .map(|(i, _)| i)
        {
            self.phones.remove(oldest);
        }
        self.phones.push(p);
    }

    /// Removes the phone at `i` (as listed by [`phones`](Self::phones)).
    pub fn remove_index(&mut self, i: usize) -> Option<TrustedPhone> {
        (i < self.phones.len()).then(|| self.phones.remove(i))
    }

    /// Forgets every phone.
    pub fn clear(&mut self) {
        self.phones.clear();
    }

    /// Whether `fp` is trusted. Compares against every entry in constant time.
    pub fn contains(&self, fp: &[u8; 32]) -> bool {
        let found = self
            .phones
            .iter()
            .fold(Choice::from(0), |acc, p| acc | p.fp.ct_eq(fp));
        found.into()
    }

    /// Records that the phone `fp` was seen at `now` (unix seconds). Unknown phones are ignored.
    pub fn touch(&mut self, fp: &[u8; 32], now: u64) {
        if let Some(i) = self.index_of(fp) {
            self.phones[i].last_seen = now;
        }
    }

    /// The trusted phones, in insertion order.
    pub fn phones(&self) -> &[TrustedPhone] {
        &self.phones
    }

    /// Position of `fp`, scanning every entry in constant time.
    fn index_of(&self, fp: &[u8; 32]) -> Option<usize> {
        let mut found = None;
        for (i, p) in self.phones.iter().enumerate() {
            if bool::from(p.fp.ct_eq(fp)) {
                found = Some(i);
            }
        }
        found
    }
}

/// What the client verifier consults on every handshake: the live trust list and the pairing
/// window (if any). Shared as `Arc<TrustState>` between the server and its verifier.
#[derive(Debug, Default)]
pub struct TrustState {
    list: RwLock<TrustList>,
    window: Mutex<Option<PairingWindow>>,
}

impl TrustState {
    /// State with `list` and no pairing window.
    pub fn new(list: TrustList) -> Self {
        Self {
            list: RwLock::new(list),
            window: Mutex::new(None),
        }
    }

    /// Whether `fp` is in the trust list (constant time per entry).
    pub fn is_trusted(&self, fp: &[u8; 32]) -> bool {
        self.list
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(fp)
    }

    /// Whether a pairing window is open (so an unknown certificate may complete TLS).
    pub fn window_open(&self) -> bool {
        self.with_window(|w| w.as_ref().is_some_and(PairingWindow::is_open))
    }

    /// Replaces the whole list (e.g. `phones.json` reloaded after `phones forget`).
    pub fn replace_list(&self, list: TrustList) {
        *self.list.write().unwrap_or_else(PoisonError::into_inner) = list;
    }

    /// Runs `f` with the list locked for writing (add a paired phone, touch `last_seen`).
    pub fn with_list<R>(&self, f: impl FnOnce(&mut TrustList) -> R) -> R {
        f(&mut self.list.write().unwrap_or_else(PoisonError::into_inner))
    }

    /// Runs `f` with the pairing window locked (open, rotate, check, close).
    pub fn with_window<R>(&self, f: impl FnOnce(&mut Option<PairingWindow>) -> R) -> R {
        f(&mut self.window.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// `serde(with)` for a 32-byte fingerprint as 64 lowercase hex characters.
mod hex {
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    const DIGITS: &[u8; 16] = b"0123456789abcdef";

    pub(super) fn serialize<S: Serializer>(fp: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(64);
        for b in fp {
            out.push(char::from(DIGITS[usize::from(b >> 4)]));
            out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
        }
        s.serialize_str(&out)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return Err(D::Error::custom("fingerprint must be 64 hex characters"));
        }
        let mut fp = [0u8; 32];
        for (out, [h, l]) in fp.iter_mut().zip(bytes.as_chunks::<2>().0) {
            let (Some(hi), Some(lo)) = (nibble(*h), nibble(*l)) else {
                return Err(D::Error::custom("fingerprint must be hex"));
            };
            *out = hi << 4 | lo;
        }
        Ok(fp)
    }

    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(b: u8, last_seen: u64) -> TrustedPhone {
        TrustedPhone {
            fp: [b; 32],
            name: format!("phone {b}"),
            paired_at: 100,
            last_seen,
        }
    }

    #[test]
    fn json_round_trip() {
        let mut list = TrustList::default();
        list.add(phone(0xab, 5));
        list.add(TrustedPhone {
            name: "Móvil de \"Ana\"".into(),
            ..phone(0x01, 7)
        });
        let json = list.to_json();
        assert!(
            json.contains(&"ab".repeat(32)),
            "fp is lowercase hex: {json}"
        );
        let back = TrustList::from_json(&json).unwrap();
        assert_eq!(back.phones(), list.phones());
    }

    #[test]
    fn json_format_is_a_plain_array() {
        let json = r#"[{"fp":"0101010101010101010101010101010101010101010101010101010101010101","name":"a","paired_at":1,"last_seen":2}]"#;
        let list = TrustList::from_json(json).unwrap();
        assert_eq!(
            list.phones(),
            &[TrustedPhone {
                fp: [1; 32],
                name: "a".into(),
                paired_at: 1,
                last_seen: 2
            }]
        );
        assert!(TrustList::from_json("[]").unwrap().phones().is_empty());
    }

    #[test]
    fn bad_json_rejected() {
        for bad in [
            "",
            "{}",
            "[{\"fp\":\"01\",\"name\":\"a\",\"paired_at\":1,\"last_seen\":2}]",
            "[{\"fp\":\"zz01010101010101010101010101010101010101010101010101010101010101\",\"name\":\"a\",\"paired_at\":1,\"last_seen\":2}]",
            "[{\"fp\":\"0101010101010101010101010101010101010101010101010101010101010101\",\"name\":\"a\"}]",
        ] {
            assert!(
                matches!(TrustList::from_json(bad), Err(TrustError::Json { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn json_error_does_not_quote_values() {
        let json = r#"[{"fp":"0101010101010101010101010101010101010101010101010101010101010101","name":"secret-name","paired_at":"secret-value","last_seen":2}]"#;
        let e = TrustList::from_json(json).unwrap_err();
        assert!(!e.to_string().contains("secret"), "{e}");
    }

    #[test]
    fn too_many_or_duplicate_entries_rejected() {
        let mut many = Vec::new();
        for i in 0..=MAX_PHONES {
            many.push(phone(u8::try_from(i).unwrap(), 1));
        }
        let json = serde_json::to_string(&many).unwrap();
        assert!(matches!(
            TrustList::from_json(&json),
            Err(TrustError::TooManyPhones)
        ));

        let dup = serde_json::to_string(&[phone(1, 1), phone(1, 2)]).unwrap();
        assert!(matches!(
            TrustList::from_json(&dup),
            Err(TrustError::Duplicate)
        ));
    }

    #[test]
    fn same_fp_replaces() {
        let mut list = TrustList::default();
        list.add(phone(1, 1));
        list.add(phone(2, 1));
        list.add(TrustedPhone {
            name: "renamed".into(),
            ..phone(1, 9)
        });
        assert_eq!(list.phones().len(), 2);
        assert_eq!(list.phones()[0].name, "renamed");
        assert_eq!(list.phones()[0].last_seen, 9);
    }

    #[test]
    fn thirty_third_evicts_least_recently_seen() {
        let mut list = TrustList::default();
        for i in 0..MAX_PHONES {
            let i = u8::try_from(i).unwrap();
            // Phone 7 is the least recently seen.
            let seen = if i == 7 { 1 } else { 100 + u64::from(i) };
            list.add(phone(i, seen));
        }
        assert_eq!(list.phones().len(), MAX_PHONES);
        list.add(phone(200, 1000));
        assert_eq!(list.phones().len(), MAX_PHONES);
        assert!(!list.contains(&[7; 32]));
        assert!(list.contains(&[200; 32]));
        assert!(list.contains(&[0; 32]));
    }

    #[test]
    fn remove_index_out_of_range_is_none() {
        let mut list = TrustList::default();
        list.add(phone(1, 1));
        list.add(phone(2, 1));
        assert_eq!(list.remove_index(2), None);
        assert_eq!(list.remove_index(0).map(|p| p.fp), Some([1; 32]));
        assert_eq!(list.phones().len(), 1);
        list.clear();
        assert!(list.phones().is_empty());
        assert_eq!(list.remove_index(0), None);
    }

    #[test]
    fn contains_and_touch() {
        let mut list = TrustList::default();
        list.add(phone(1, 1));
        assert!(list.contains(&[1; 32]));
        assert!(!list.contains(&[2; 32]));
        list.touch(&[1; 32], 50);
        list.touch(&[2; 32], 60);
        assert_eq!(list.phones()[0].last_seen, 50);
        assert_eq!(list.phones().len(), 1);
    }

    #[test]
    fn trust_state_tracks_list_and_window() {
        let mut list = TrustList::default();
        list.add(phone(1, 1));
        let state = TrustState::new(list);
        assert!(state.is_trusted(&[1; 32]));
        assert!(!state.window_open());

        state.with_window(|w| {
            *w = Some(crate::PairingWindow::open(
                std::time::Instant::now(),
                crate::WindowTiming::DEFAULT,
            ));
        });
        assert!(state.window_open());

        state.replace_list(TrustList::default());
        assert!(!state.is_trusted(&[1; 32]));

        state.with_list(|l| l.add(phone(3, 1)));
        assert!(state.is_trusted(&[3; 32]));
    }

    #[test]
    fn debug_hides_fp_and_name() {
        let dbg = format!("{:?}", phone(0xab, 1));
        assert!(!dbg.contains("phone 171") && !dbg.contains("171"), "{dbg}");
    }
}
