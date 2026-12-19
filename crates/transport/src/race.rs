//! Happy eyeballs over a PC's candidate addresses (spec §4.7).
//!
//! One pinned TLS handshake starts per address every [`STAGGER`] (best source first, see
//! [`CandidateSet`]); when every attempt in flight has failed, the next starts at once. The
//! first handshake that authenticates the PC wins: only then does the phone say `Hello` (or
//! send its pairing token), on that one connection, and the other attempts are dropped. So a
//! PC reachable on two paths (cable and wifi) never sees two sessions racing to replace each
//! other, and the pairing token travels at most once.
//!
//! When every address fails, the most telling error is reported: `Forgotten > UpdatePc >
//! UpdatePhone > UpdateNeeded > Unreachable` (pairing: `Paired > Expired > Used > UpdatePc >
//! UpdatePhone > UpdateNeeded > Unreachable`). A stale address now used by another PC fails
//! the pinned handshake and only ever counts as `Unreachable`.

use std::future::{Future, poll_fn};
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use pcphonic_proto::PairingInfo;

use crate::candidates::{CandidateSet, Source};
use crate::client::{
    ConnectError, Handshaken, PairOutcome, PcTarget, PhoneEndpoint, PhoneSession, pair_failure,
};

/// Delay between starting two attempts.
pub const STAGGER: Duration = Duration::from_millis(250);

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Attempts started one per address every `stagger`, yielded as they finish.
pub(crate) struct Race<'a, T> {
    addrs: std::vec::IntoIter<SocketAddr>,
    make: Box<dyn FnMut(SocketAddr) -> BoxFuture<'a, T> + Send + 'a>,
    pending: Vec<BoxFuture<'a, T>>,
    timer: Pin<Box<tokio::time::Sleep>>,
    stagger: Duration,
}

impl<'a, T> Race<'a, T> {
    pub(crate) fn new(
        addrs: Vec<SocketAddr>,
        stagger: Duration,
        make: impl FnMut(SocketAddr) -> BoxFuture<'a, T> + Send + 'a,
    ) -> Self {
        Self {
            addrs: addrs.into_iter(),
            make: Box::new(make),
            pending: Vec::new(),
            timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
            stagger,
        }
    }

    /// The next attempt to finish; `None` once every address was tried and every attempt ended.
    /// Attempts not yet finished keep their place while the caller handles a result.
    pub(crate) async fn next(&mut self) -> Option<T> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<T>> {
        loop {
            // Start the next attempt when its turn comes, or at once if nothing is in flight.
            if self.addrs.len() > 0
                && (self.pending.is_empty() || self.timer.as_mut().poll(cx).is_ready())
                && let Some(addr) = self.addrs.next()
            {
                self.pending.push((self.make)(addr));
                let next = tokio::time::Instant::now() + self.stagger;
                self.timer.as_mut().reset(next);
                // Poll the new timer once so it wakes us.
                continue;
            }
            for i in 0..self.pending.len() {
                if let Poll::Ready(v) = self.pending[i].as_mut().poll(cx) {
                    drop(self.pending.swap_remove(i));
                    return Poll::Ready(Some(v));
                }
            }
            if self.pending.is_empty() && self.addrs.len() == 0 {
                return Poll::Ready(None);
            }
            return Poll::Pending;
        }
    }
}

/// Higher is more telling (see the module docs).
fn connect_rank(e: ConnectError) -> u8 {
    match e {
        ConnectError::Unreachable => 0,
        ConnectError::UpdateNeeded => 1,
        ConnectError::UpdatePhone => 2,
        ConnectError::UpdatePc => 3,
        ConnectError::Forgotten => 4,
        ConnectError::SaidForgotten => 5,
    }
}

fn pair_rank(o: &PairOutcome) -> u8 {
    match o {
        PairOutcome::Unreachable => 0,
        PairOutcome::UpdateNeeded => 1,
        PairOutcome::UpdatePhone => 2,
        PairOutcome::UpdatePc => 3,
        PairOutcome::Used => 4,
        PairOutcome::Expired => 5,
        PairOutcome::Paired { .. } => 6,
    }
}

impl PhoneEndpoint {
    /// Connects to a trusted PC, racing its candidate addresses (see the module docs).
    pub async fn connect(
        &self,
        pc: &PcTarget,
        c: &CandidateSet,
    ) -> Result<PhoneSession, ConnectError> {
        let target = *pc;
        let mut race = Race::new(c.ordered(), STAGGER, move |addr| {
            Box::pin(self.handshake(target.fp, target.majors, addr))
                as BoxFuture<'_, Result<Handshaken, ConnectError>>
        });
        let mut worst = ConnectError::Unreachable;
        while let Some(attempt) = race.next().await {
            let result = match attempt {
                Ok(conn) => self.finish_connect(conn, pc).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(session) => return Ok(session),
                // The genuine PC refused us: no other address can do better.
                Err(e @ (ConnectError::Forgotten | ConnectError::SaidForgotten)) => return Err(e),
                Err(e) if connect_rank(e) > connect_rank(worst) => worst = e,
                Err(_) => {}
            }
        }
        Err(worst)
    }

    /// Pairs with the PC of a scanned QR, racing the QR's addresses. The token is sent only on
    /// the first connection that authenticates the PC, and only once: that exchange's answer is
    /// the outcome.
    pub async fn pair(&self, info: &PairingInfo) -> PairOutcome {
        let mut c = CandidateSet::new();
        for ip in &info.addrs {
            c.add(SocketAddr::new(*ip, info.port), Source::LastKnown);
        }
        let (fp, majors) = (info.cert_fingerprint, info.majors);
        let mut race = Race::new(c.ordered(), STAGGER, move |addr| {
            Box::pin(self.handshake(fp, majors, addr))
                as BoxFuture<'_, Result<Handshaken, ConnectError>>
        });
        let mut worst = PairOutcome::Unreachable;
        while let Some(attempt) = race.next().await {
            match attempt {
                Ok(conn) => return self.finish_pair(conn, info).await,
                Err(e) => {
                    let out = pair_failure(e);
                    if pair_rank(&out) > pair_rank(&worst) {
                        worst = out;
                    }
                }
            }
        }
        worst
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    /// Each attempt at port `p` finishes after `p` ms with `p`, and records when it started.
    fn timed(
        log: Arc<Mutex<Vec<(u16, Duration)>>>,
        t0: tokio::time::Instant,
    ) -> impl FnMut(SocketAddr) -> BoxFuture<'static, u16> + Send {
        move |a| {
            let log = Arc::clone(&log);
            Box::pin(async move {
                log.lock().unwrap().push((a.port(), t0.elapsed()));
                tokio::time::sleep(Duration::from_millis(u64::from(a.port()))).await;
                a.port()
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn attempts_start_every_250ms_and_finish_in_any_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let t0 = tokio::time::Instant::now();
        let mut race = Race::new(
            vec![addr(2_000), addr(100), addr(1_000)],
            STAGGER,
            timed(Arc::clone(&log), t0),
        );
        // 100 ms attempt started at 250 ms finishes first, at 350 ms.
        assert_eq!(race.next().await, Some(100));
        assert_eq!(t0.elapsed(), Duration::from_millis(350));
        assert_eq!(race.next().await, Some(1_000));
        assert_eq!(race.next().await, Some(2_000));
        assert_eq!(race.next().await, None);
        let starts: Vec<_> = log.lock().unwrap().iter().map(|(_, t)| *t).collect();
        assert_eq!(
            starts,
            vec![
                Duration::ZERO,
                Duration::from_millis(250),
                Duration::from_millis(500)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn next_attempt_starts_at_once_when_all_failed() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let t0 = tokio::time::Instant::now();
        let mut race = Race::new(
            vec![addr(10), addr(20)],
            STAGGER,
            timed(Arc::clone(&log), t0),
        );
        assert_eq!(race.next().await, Some(10));
        assert_eq!(race.next().await, Some(20));
        // The second started when the first ended (10 ms), not at 250 ms.
        assert_eq!(log.lock().unwrap()[1].1, Duration::from_millis(10));
        assert_eq!(t0.elapsed(), Duration::from_millis(30));
    }

    #[tokio::test(start_paused = true)]
    async fn empty_race_ends_at_once() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut race = Race::new(vec![], STAGGER, timed(log, tokio::time::Instant::now()));
        assert_eq!(race.next().await, None);
    }

    #[test]
    fn error_precedence() {
        let mut v = [
            ConnectError::UpdateNeeded,
            ConnectError::Forgotten,
            ConnectError::SaidForgotten,
            ConnectError::Unreachable,
            ConnectError::UpdatePc,
            ConnectError::UpdatePhone,
        ];
        v.sort_by_key(|e| std::cmp::Reverse(connect_rank(*e)));
        assert_eq!(
            v,
            [
                ConnectError::SaidForgotten,
                ConnectError::Forgotten,
                ConnectError::UpdatePc,
                ConnectError::UpdatePhone,
                ConnectError::UpdateNeeded,
                ConnectError::Unreachable,
            ]
        );
        let paired = PairOutcome::Paired {
            pc_name: String::new(),
            port: 1,
            addrs: vec![],
        };
        let order = [
            paired,
            PairOutcome::Expired,
            PairOutcome::Used,
            PairOutcome::UpdatePc,
            PairOutcome::UpdatePhone,
            PairOutcome::UpdateNeeded,
            PairOutcome::Unreachable,
        ];
        assert!(
            order
                .windows(2)
                .all(|w| pair_rank(&w[0]) > pair_rank(&w[1]))
        );
    }
}
