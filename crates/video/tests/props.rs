//! Property tests of fragmenting + reassembly.

use pcphonic_video::{
    AccessUnit, FRAME_TIMEOUT_US, Fragment, FragmentHeader, Fragmenter, FrameClose,
    MAX_ACCESS_UNIT, PushOutcome, REASSEMBLY_SLOTS, Reassembler, data_fragment_count,
};
use proptest::prelude::*;

type Owned = (FragmentHeader, Vec<u8>);

fn au_bytes(seed: u32, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| {
            (i as u32)
                .wrapping_mul(2_654_435_761)
                .wrapping_add(seed)
                .to_le_bytes()[3]
        })
        .collect()
}

fn frags(f: &mut Fragmenter, data: &[u8], frame_id: u32, keyframe: bool, pct: u8) -> Vec<Owned> {
    let au = AccessUnit {
        data,
        frame_id,
        capture_time_us: 1_000 + u64::from(frame_id),
        keyframe,
    };
    f.fragment(&au, pct)
        .expect("fragment")
        .iter()
        .map(|fr| (fr.header, fr.payload.to_vec()))
        .collect()
}

fn push(r: &mut Reassembler, o: &Owned, now: u64) -> PushOutcome {
    r.push(
        &Fragment {
            header: o.0,
            payload: &o.1,
        },
        now,
    )
}

/// A deterministic shuffle of `0..n` from `seed`.
fn shuffled(n: usize, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    let mut s = seed | 1;
    for i in (1..n).rev() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        order.swap(i, (s % (i as u64 + 1)) as usize);
    }
    order
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn any_k_of_n_rebuilds_the_frame(
        len in 1usize..=150_000, pct in 10u8..=20, seed: u64, extra: usize, keyframe: bool,
        dups in proptest::collection::vec(any::<usize>(), 0..8),
    ) {
        let data = au_bytes(seed as u32, len);
        let mut f = Fragmenter::new(0);
        let fs = frags(&mut f, &data, 42, keyframe, pct);
        let k = data_fragment_count(len);
        let n = fs.len();
        let keep = k + extra % (n - k + 1);
        let order = shuffled(n, seed);
        let mut r = Reassembler::new(0);
        for &i in &order[..keep] {
            push(&mut r, &fs[i], 5);
        }
        for d in dups {
            push(&mut r, &fs[order[d % keep]], 5);
        }
        let frame = r.take_ready().expect("frame");
        prop_assert_eq!(frame.data, &data[..]);
        prop_assert_eq!(frame.capture_time_us, 1_042);
        prop_assert_eq!(frame.keyframe, keyframe);
        prop_assert!(r.take_ready().is_none());
    }

    #[test]
    fn fewer_than_k_never_yields(len in 1_200usize..=150_000, pct in 10u8..=20, seed: u64, fewer: usize) {
        let data = au_bytes(seed as u32, len);
        let mut f = Fragmenter::new(0);
        let fs = frags(&mut f, &data, 7, false, pct);
        let k = data_fragment_count(len);
        let keep = fewer % k;
        let mut r = Reassembler::new(0);
        for &i in &shuffled(fs.len(), seed)[..keep] {
            push(&mut r, &fs[i], 0);
        }
        prop_assert!(r.take_ready().is_none());
        r.tick(FRAME_TIMEOUT_US);
        let mut ev = Vec::new();
        r.drain_events(|e| ev.push(e));
        let expected: Vec<FrameClose> =
            if keep == 0 { vec![] } else { vec![FrameClose::Lost { frame_id: 7 }] };
        prop_assert_eq!(ev, expected);
    }

    /// Arbitrary headers and payloads on the reassembler's own stream: no panic, bounded slots,
    /// bounded slices.
    #[test]
    fn no_panic_on_arbitrary_fragments(
        garbage in proptest::collection::vec(
            (any::<(u8, u32, u16, u16, u16, u64, u8)>(), proptest::collection::vec(any::<u8>(), 0..=1300), 0u64..30_000),
            0..200,
        ),
    ) {
        let mut r = Reassembler::new(0);
        let mut now = 0u64;
        for ((stream, frame_id, idx, k, m, cap, flags), payload, dt) in garbage {
            now += dt;
            let header = FragmentHeader {
                stream_id: stream % 2,
                frame_id: frame_id % 1_000,
                frag_index: idx % 8,
                frag_count: k % 6,
                fec_count: m % 3,
                capture_time_us: cap % 3,
                flags,
            };
            r.push(&Fragment { header, payload: &payload }, now);
            r.tick(now);
            prop_assert!(r.held_frames() <= REASSEMBLY_SLOTS);
            while let Some(fr) = r.take_ready() {
                prop_assert!(fr.data.len() <= MAX_ACCESS_UNIT);
            }
            r.drain_events(|_| {});
            r.fragment_accounting(|e, g| assert!(g <= e));
        }
    }

    /// Valid frames mixed with arbitrary fragments that a well-behaved stream never disturbs:
    /// other streams, malformed fragments, and well-formed fragments of older frames.
    #[test]
    fn valid_frames_survive_noise(
        lens in proptest::collection::vec(1usize..=20_000, 1..12),
        noise in proptest::collection::vec(
            (any::<(u8, u32, u16, u16, u16, u8)>(), proptest::collection::vec(any::<u8>(), 0..=1300)),
            0..120,
        ),
        seed: u64,
    ) {
        let mut f = Fragmenter::new(0);
        let mut valid: Vec<Owned> = Vec::new();
        let mut datas = Vec::new();
        for (j, &len) in lens.iter().enumerate() {
            let id = 1_000 + j as u32;
            let data = au_bytes(id, len);
            valid.extend(frags(&mut f, &data, id, j == 0, 10));
            datas.push(data);
        }
        // Noise: frames 720..1000 (older than every valid frame, closer than RESYNC_FRAMES) or
        // another stream.
        let noise: Vec<Owned> = noise
            .into_iter()
            .map(|((stream, frame, idx, k, m, flags), payload)| {
                let header = FragmentHeader {
                    stream_id: stream % 2,
                    frame_id: 720 + frame % 280,
                    frag_index: idx % 8,
                    frag_count: k % 6,
                    fec_count: m % 3,
                    capture_time_us: 0,
                    flags,
                };
                (header, payload)
            })
            .collect();
        let mut r = Reassembler::new(0);
        let mut s = seed | 1;
        let (mut vi, mut ni) = (0, 0);
        let mut delivered = Vec::new();
        while vi < valid.len() || ni < noise.len() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let take_noise = ni < noise.len() && (vi == valid.len() || s % 3 == 0);
            if take_noise {
                push(&mut r, &noise[ni], 0);
                ni += 1;
            } else {
                push(&mut r, &valid[vi], 0);
                vi += 1;
            }
            while let Some(fr) = r.take_ready() {
                if fr.frame_id >= 1_000 {
                    delivered.push((fr.frame_id, fr.data.to_vec()));
                }
            }
        }
        prop_assert_eq!(delivered.len(), datas.len());
        for (j, (id, data)) in delivered.iter().enumerate() {
            prop_assert_eq!(*id, 1_000 + j as u32);
            prop_assert_eq!(data, &datas[j]);
        }
    }
}
