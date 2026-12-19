//! Per-stream sequence rule: only strictly newer states pass (wrapping, half-range window).

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SeqTracker {
    last: Option<u32>,
}

impl SeqTracker {
    /// Accepts the first sequence number, then only those ahead of the last accepted one by
    /// `1..2^31` (wrapping).
    pub(crate) fn accept(&mut self, seq: u32) -> bool {
        let ok = match self.last {
            None => true,
            Some(last) => (seq.wrapping_sub(last) as i32) > 0,
        };
        if ok {
            self.last = Some(seq);
        }
        ok
    }

    /// Forgets the last sequence number (new session).
    pub(crate) fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_rejects_duplicates_and_old() {
        let mut t = SeqTracker::default();
        assert!(t.accept(7));
        assert!(!t.accept(7));
        assert!(!t.accept(6));
        assert!(t.accept(8));

        let mut t = SeqTracker::default();
        assert!(t.accept(u32::MAX));
        assert!(t.accept(0));

        let mut t = SeqTracker::default();
        assert!(t.accept(10));
        assert!(!t.accept(10u32.wrapping_add(0x8000_0000)));
        assert!(t.accept(10 + 0x7FFF_FFFF));

        t.reset();
        assert!(t.accept(3));
    }
}
