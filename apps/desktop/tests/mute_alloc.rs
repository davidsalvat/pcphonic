//! The output callback must not allocate while the mute fades (real-time rule, CLAUDE.md).
//!
//! Its own test binary: the counting global allocator below does not touch any other test.
// A `GlobalAlloc` impl is `unsafe` by definition. This is the only `unsafe` here: it forwards
// every call to the system allocator unchanged and only counts.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use pcphonic_desktop::health::StreamHealth;
use pcphonic_desktop::run::{CAPACITY_FRAMES, CORRECTION_INTERVAL, FRAME_LEN, Renderer};
use pcphonic_engine::{NetEvent, ReceiverConfig, receiver};
use pcphonic_proto::wire::{AudioHeader, MAX_DATAGRAM, SAMPLE_RATE, encode_audio};

thread_local! {
    /// Counting is on for this thread only (so the test harness's own threads never count).
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

fn note() {
    // `try_with`: never panic (or allocate) while a thread is being torn down.
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: every method forwards to `System` with the same arguments; the counters are plain
// thread-local cells that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn mute_in_callback_does_not_allocate() {
    let (mut net, audio, _stats) = receiver(ReceiverConfig {
        frame_len: FRAME_LEN,
        target_frames: 1,
        capacity_frames: CAPACITY_FRAMES,
        correction_interval: CORRECTION_INTERVAL,
    });
    let mut r = Renderer::new(
        audio,
        2,
        SAMPLE_RATE,
        4096,
        Arc::new(StreamHealth::default()),
    );
    let mute = r.mute_target();
    for seq in 0..24 {
        let h = AudioHeader {
            seq,
            capture_time_us: 0,
            send_time_us: 0,
            sample_rate: SAMPLE_RATE,
            samples: FRAME_LEN as u16,
        };
        let mut buf = [0u8; MAX_DATAGRAM];
        let n = encode_audio(&h, &[12_000i16; FRAME_LEN], &mut buf).expect("encode");
        assert_eq!(net.on_datagram(&buf[..n], 0), NetEvent::Audio);
    }
    let mut out = vec![0.0f32; 480 * 2];
    // Warm-up outside the count: first-use costs are not the callback's steady state.
    r.render(&mut out, 1_000_000, 0);

    COUNTING.with(|c| c.set(true));
    mute.store(true, Ordering::Relaxed);
    r.render(&mut out, 1_010_000, 0);
    r.render(&mut out, 1_020_000, 0);
    mute.store(false, Ordering::Relaxed);
    r.render(&mut out, 1_030_000, 0);
    r.render(&mut out, 1_040_000, 0);
    COUNTING.with(|c| c.set(false));

    assert_eq!(ALLOCS.with(Cell::get), 0, "the render callback allocated");
    assert!(out.iter().any(|&x| x != 0.0), "the audio was rendered");
}

/// The counter itself works (a test that can never fail proves nothing).
#[test]
fn the_counter_sees_allocations() {
    COUNTING.with(|c| c.set(true));
    let v = std::hint::black_box(vec![1u8; 64]);
    COUNTING.with(|c| c.set(false));
    assert!(ALLOCS.with(Cell::get) >= 1);
    drop(v);
}
