//! The pairing window: while open, the PC accepts one unknown phone that presents the token
//! shown in the QR code.
//!
//! Spec §3.2: the token lives 2 minutes and is then replaced (the QR is redrawn); the previous
//! token stays valid for a 15 s grace period. The first correct token consumes the window; five
//! wrong or expired tokens close it. Tokens are compared in constant time against every token
//! the window knows, with no early exit, and are zeroized on drop.

use std::fmt;
use std::time::{Duration, Instant};

use subtle::{Choice, ConstantTimeEq};
use zeroize::Zeroize;

/// Failed token checks (wrong or expired) after which the window closes.
pub const MAX_FAILURES: u32 = 5;

/// How long a token lasts and how long the previous one is still accepted after a rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowTiming {
    pub lifetime: Duration,
    pub grace: Duration,
}

impl WindowTiming {
    /// Production timing: 2-minute tokens, 15 s grace.
    pub const DEFAULT: Self = Self {
        lifetime: Duration::from_secs(120),
        grace: Duration::from_secs(15),
    };
}

/// Outcome of a token check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenCheck {
    /// The token is valid: the phone may be paired. The window is now closed (`Paired`).
    Ok,
    /// The token belonged to this window but is no longer valid.
    Expired,
    /// The token is not one this window issued.
    Wrong,
    /// The window is already closed; nothing was compared.
    Closed,
}

/// Why a window closed by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowClosed {
    /// A phone presented the right token (single use).
    Paired,
    /// [`MAX_FAILURES`] wrong or expired tokens.
    TooManyFailures,
}

/// Source of fresh tokens; replaced by a deterministic one in tests.
type TokenSource = Box<dyn FnMut() -> [u8; 16] + Send>;

/// An open (or closed) pairing window with its rotating, single-use token.
pub struct PairingWindow {
    timing: WindowTiming,
    next_token: TokenSource,
    current: [u8; 16],
    /// When `current` is due to be replaced.
    rotate_at: Instant,
    /// The previous token and the instant its grace period ends.
    grace: Option<([u8; 16], Instant)>,
    /// The token before `grace`: never valid again, remembered to answer `Expired`.
    expired: Option<[u8; 16]>,
    failures: u32,
    closed: Option<WindowClosed>,
}

impl PairingWindow {
    /// Opens a window at `now` with a token from the OS CSPRNG.
    ///
    /// # Panics
    ///
    /// If the OS random number generator fails (at open or at a rotation). That is
    /// unrecoverable: carrying on with a predictable token would be worse than stopping.
    pub fn open(now: Instant, timing: WindowTiming) -> Self {
        Self::open_with(now, timing, Box::new(random_token))
    }

    /// Like [`open`](Self::open) with an explicit token source (tests).
    pub fn open_with(now: Instant, timing: WindowTiming, mut next_token: TokenSource) -> Self {
        let current = next_token();
        Self {
            timing,
            next_token,
            current,
            rotate_at: now + timing.lifetime,
            grace: None,
            expired: None,
            failures: 0,
            closed: None,
        }
    }

    /// The token to show in the QR code now. Secret: never log it.
    pub fn token(&self) -> [u8; 16] {
        self.current
    }

    /// Replaces the token if its lifetime is over. The old token enters its grace period until
    /// `now + grace`; the one before it is remembered as expired. Returns whether it rotated
    /// (the caller then redraws the QR). A closed window never rotates.
    pub fn rotate_if_due(&mut self, now: Instant) -> bool {
        if self.closed.is_some() || now < self.rotate_at {
            return false;
        }
        let old = std::mem::replace(&mut self.current, (self.next_token)());
        // Overwrites the previous expired token in place.
        if let Some((prev, _)) = self.grace.replace((old, now + self.timing.grace)) {
            self.expired = Some(prev);
        }
        self.rotate_at = now + self.timing.lifetime;
        true
    }

    /// Checks a token presented by a phone at `now`.
    ///
    /// The token is compared against the current, grace and expired tokens in constant time,
    /// all three every time. `Ok` closes the window as `Paired`; the fifth `Wrong`/`Expired`
    /// closes it as `TooManyFailures` (that check still reports its own outcome).
    pub fn check(&mut self, token: &[u8; 16], now: Instant) -> TokenCheck {
        if self.closed.is_some() {
            return TokenCheck::Closed;
        }
        let dummy = [0u8; 16];
        // A late rotation timer must not extend a token beyond lifetime + grace.
        let current_live = now < self.rotate_at + self.timing.grace;
        let (grace_token, grace_live, has_grace) = match &self.grace {
            Some((t, until)) => (t, now < *until, true),
            None => (&dummy, false, false),
        };
        let (expired_token, has_expired) = match &self.expired {
            Some(t) => (t, true),
            None => (&dummy, false),
        };

        let is_current = token.ct_eq(&self.current);
        let is_grace = token.ct_eq(grace_token) & Choice::from(u8::from(has_grace));
        let is_expired = token.ct_eq(expired_token) & Choice::from(u8::from(has_expired));

        let ok = (is_current & Choice::from(u8::from(current_live)))
            | (is_grace & Choice::from(u8::from(grace_live)));
        let known = is_current | is_grace | is_expired;

        if bool::from(ok) {
            self.closed = Some(WindowClosed::Paired);
            return TokenCheck::Ok;
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.closed = Some(WindowClosed::TooManyFailures);
        }
        if bool::from(known) {
            TokenCheck::Expired
        } else {
            TokenCheck::Wrong
        }
    }

    /// Whether the window still admits a pairing.
    pub fn is_open(&self) -> bool {
        self.closed.is_none()
    }

    /// Why the window closed, if it did.
    pub fn closed_reason(&self) -> Option<WindowClosed> {
        self.closed
    }
}

impl Drop for PairingWindow {
    fn drop(&mut self) {
        self.current.zeroize();
        if let Some((t, _)) = &mut self.grace {
            t.zeroize();
        }
        if let Some(t) = &mut self.expired {
            t.zeroize();
        }
    }
}

impl fmt::Debug for PairingWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingWindow")
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

/// 16 bytes from the OS CSPRNG.
fn random_token() -> [u8; 16] {
    let mut t = [0u8; 16];
    // See `PairingWindow::open`: no safe fallback exists for a failed CSPRNG.
    #[allow(clippy::expect_used)]
    getrandom::fill(&mut t).expect("the OS random number generator failed");
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    /// A window whose tokens are `[1; 16]`, `[2; 16]`, `[3; 16]`…
    fn window(now: Instant) -> PairingWindow {
        let mut n = 0u8;
        PairingWindow::open_with(
            now,
            WindowTiming::DEFAULT,
            Box::new(move || {
                n += 1;
                [n; 16]
            }),
        )
    }

    #[test]
    fn default_timing_is_two_minutes_and_15s_grace() {
        assert_eq!(WindowTiming::DEFAULT.lifetime, 120 * SEC);
        assert_eq!(WindowTiming::DEFAULT.grace, 15 * SEC);
        assert_eq!(MAX_FAILURES, 5);
    }

    #[test]
    fn token_valid_before_expiry() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert_eq!(w.token(), [1; 16]);
        assert!(w.is_open());
        assert!(!w.rotate_if_due(t0 + 119 * SEC));
        assert_eq!(w.check(&[1; 16], t0 + 119 * SEC), TokenCheck::Ok);
        assert!(!w.is_open());
        assert_eq!(w.closed_reason(), Some(WindowClosed::Paired));
    }

    #[test]
    fn rotation_keeps_grace_token_15s() {
        let t0 = Instant::now();
        let rot = t0 + 120 * SEC;
        let mut w = window(t0);
        assert!(w.rotate_if_due(rot));
        assert_eq!(w.token(), [2; 16]);
        assert!(!w.rotate_if_due(rot + SEC), "rotates once per lifetime");

        let mut late = window(t0);
        assert!(late.rotate_if_due(rot));
        assert_eq!(late.check(&[1; 16], rot + 16 * SEC), TokenCheck::Expired);
        assert!(late.is_open());

        assert_eq!(w.check(&[1; 16], rot + 10 * SEC), TokenCheck::Ok);
    }

    #[test]
    fn older_tokens_report_expired() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert!(w.rotate_if_due(t0 + 120 * SEC));
        assert!(w.rotate_if_due(t0 + 240 * SEC));
        assert_eq!(w.token(), [3; 16]);
        // [2] is the grace token (valid until +255 s); [1] is remembered as expired.
        assert_eq!(w.check(&[1; 16], t0 + 241 * SEC), TokenCheck::Expired);
        assert_eq!(w.check(&[2; 16], t0 + 241 * SEC), TokenCheck::Ok);
    }

    #[test]
    fn current_token_stays_valid_if_rotation_is_late() {
        // The server's timer may fire a little late; the current token then behaves as if it
        // had already rotated into the grace period, and no longer.
        let t0 = Instant::now();
        let mut w = window(t0);
        assert_eq!(w.check(&[1; 16], t0 + 134 * SEC), TokenCheck::Ok);
        let mut w = window(t0);
        assert_eq!(w.check(&[1; 16], t0 + 136 * SEC), TokenCheck::Expired);
    }

    #[test]
    fn token_single_use() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert_eq!(w.check(&[1; 16], t0), TokenCheck::Ok);
        assert_eq!(w.check(&[1; 16], t0), TokenCheck::Closed);
        assert!(
            !w.rotate_if_due(t0 + 120 * SEC),
            "a closed window never rotates"
        );
    }

    #[test]
    fn five_failures_close_window() {
        let t0 = Instant::now();
        let mut w = window(t0);
        for _ in 0..MAX_FAILURES - 1 {
            assert_eq!(w.check(&[9; 16], t0), TokenCheck::Wrong);
            assert!(w.is_open());
        }
        assert_eq!(w.check(&[9; 16], t0), TokenCheck::Wrong);
        assert!(!w.is_open());
        assert_eq!(w.closed_reason(), Some(WindowClosed::TooManyFailures));
        assert_eq!(
            w.check(&[1; 16], t0),
            TokenCheck::Closed,
            "even the right token"
        );
    }

    #[test]
    fn expired_token_reports_expired_not_wrong() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert!(w.rotate_if_due(t0 + 120 * SEC));
        assert_eq!(w.check(&[1; 16], t0 + 200 * SEC), TokenCheck::Expired);
        assert_eq!(w.check(&[7; 16], t0 + 200 * SEC), TokenCheck::Wrong);
    }

    #[test]
    fn expired_attempts_count_as_failures() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert!(w.rotate_if_due(t0 + 120 * SEC));
        for _ in 0..MAX_FAILURES {
            assert_eq!(w.check(&[1; 16], t0 + 200 * SEC), TokenCheck::Expired);
        }
        assert_eq!(w.closed_reason(), Some(WindowClosed::TooManyFailures));
    }

    #[test]
    fn real_tokens_are_random() {
        let t0 = Instant::now();
        let a = PairingWindow::open(t0, WindowTiming::DEFAULT);
        let b = PairingWindow::open(t0, WindowTiming::DEFAULT);
        assert_ne!(a.token(), b.token());
        assert_ne!(a.token(), [0; 16]);
    }

    #[test]
    fn debug_shows_no_token() {
        let w = window(Instant::now());
        let dbg = format!("{w:?}");
        assert!(!dbg.contains('1'), "{dbg}");
    }
}
