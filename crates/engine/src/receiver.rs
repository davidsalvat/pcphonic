//! PC side: datagrams -> ring -> jitter buffer and playout -> speaker callback.
//!
//! Clock convention (same as `pcphonic_sync::ClockSync`): `offset` is what to add to PC time to get
//! phone time, so `phone_time - offset` is the same instant on the PC clock.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pcphonic_dsp::{JitterBuffer, Playout, Push};
use pcphonic_proto::datagram as quic;
use pcphonic_proto::wire::{MAX_FRAME_SAMPLES, Packet, SAMPLE_RATE, decode, encode, pcm_samples};
use pcphonic_proto::{CODEC_PCM_I16LE, Datagram, MicEvent, ModuleOpen};
use pcphonic_sync::{ClockSync, DriftEstimator, Sample};
use rtrb::{Consumer, Producer, RingBuffer};

use pcphonic_dsp::voice::{VoiceChain, VoiceCommand, VoiceConfig};

use crate::frame::Frame;
use crate::seq::{SeqClass, classify};
use crate::stats::Stats;
use crate::voice::{COMMAND_SLOTS, VoiceItem, VoiceStage, VoiceWaker};

const CLOCK_WINDOW: usize = 64;
const DRIFT_WINDOW: usize = 256;
/// MicEvent `event_seq`s remembered to drop the phone's repeats (spec §3b: each event is sent
/// three times).
const EVENTS_KEPT: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverConfig {
    /// Samples per frame (phase 1: 480). Clamped to `1..=MAX_FRAME_SAMPLES`.
    pub frame_len: usize,
    /// Frames to hold before playing (the latency/robustness trade-off).
    pub target_frames: usize,
    /// Jitter-buffer capacity; also sizes the ring between the network and audio threads.
    pub capacity_frames: usize,
    /// Output samples between drift corrections (1 000 corrects up to 1 000 ppm).
    pub correction_interval: u32,
}

/// Header fields of an audio frame, from either wire format.
#[derive(Debug, Clone, Copy)]
struct FrameMeta {
    seq: u32,
    capture_time_us: u64,
    send_time_us: u64,
    samples: u16,
}

/// What a datagram turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetEvent {
    /// An audio frame was queued for playout.
    Audio,
    /// The phone announced a session; the caller decides whether to call [`NetSide::new_session`].
    Hello { session_id: u64 },
    /// A clock-sync answer was absorbed.
    Pong,
    /// The phone ended a session; the caller checks it is the current one.
    Stop { session_id: u64 },
    /// A phone sensor event (`MicEvent`) was queued for the voice stage.
    MicEvent,
    /// Unusable or irrelevant here (counted in `Stats::ignored` when it was malformed).
    Ignored,
}

/// Creates the receiver halves and the shared stats, without the voice stage: the network side
/// feeds the audio side directly (the "chain off" path).
pub fn receiver(cfg: ReceiverConfig) -> (NetSide, AudioSide, Arc<Stats>) {
    let stats = Arc::new(Stats::new());
    let (producer, consumer) = RingBuffer::new(ring_frames(&cfg));
    let net = NetSide::new(&cfg, Ring::Direct(producer), Arc::clone(&stats));
    let audio = AudioSide::new(&cfg, consumer, Arc::clone(&stats));
    (net, audio, stats)
}

/// Everything [`receiver_with_voice`] creates.
pub struct ReceiverParts {
    pub net: NetSide,
    /// Runs on its own thread, in this order: `waker.set(thread::current())`, then
    /// [`VoiceStage::warm_up`], then loop [`VoiceStage::run_once`] → `park_timeout`. Registering
    /// before the first `run_once` means no wake-up is ever lost (an `unpark` that lands while
    /// the thread is busy makes the next park return at once).
    pub voice: VoiceStage,
    pub audio: AudioSide,
    pub stats: Arc<Stats>,
    /// Commands for the chain, applied at the stage's next frame boundary.
    pub commands: Producer<VoiceCommand>,
    /// The voice thread registers itself here; the network side wakes it after each push.
    pub waker: Arc<VoiceWaker>,
}

/// Creates the receiver with the voice stage between the network and the playout (spec §3):
/// `NetSide` → ring A → [`VoiceStage`] → ring B → `AudioSide`. Both rings hold
/// `capacity_frames`; the command queue holds 16. `Stats::voice::delay_us` is set to the
/// chain's fixed delay.
pub fn receiver_with_voice(cfg: ReceiverConfig, voice: VoiceConfig) -> ReceiverParts {
    let stats = Arc::new(Stats::new());
    let ring = ring_frames(&cfg);
    let (a_producer, a_consumer) = RingBuffer::new(ring);
    let (b_producer, b_consumer) = RingBuffer::new(ring);
    let (commands, command_consumer) = RingBuffer::new(COMMAND_SLOTS);
    let waker = Arc::new(VoiceWaker::new());
    let stage = VoiceStage::new(
        a_consumer,
        b_producer,
        command_consumer,
        VoiceChain::new(voice),
        Arc::clone(&stats),
    );
    let net = NetSide::new(
        &cfg,
        Ring::Voice {
            producer: a_producer,
            waker: Arc::clone(&waker),
        },
        Arc::clone(&stats),
    );
    // After the stage: it publishes the delay the audio side adds to method A's total.
    let audio = AudioSide::new(&cfg, b_consumer, Arc::clone(&stats));
    ReceiverParts {
        net,
        voice: stage,
        audio,
        stats,
        commands,
        waker,
    }
}

fn frame_len(cfg: &ReceiverConfig) -> usize {
    cfg.frame_len.clamp(1, MAX_FRAME_SAMPLES)
}

fn capacity(cfg: &ReceiverConfig) -> usize {
    cfg.capacity_frames.max(2)
}

/// Slots of each ring between threads. With the stage, each sensor event (after de-duplication)
/// also takes one frame-sized slot of ring A: fine at sensor rates (a few per second); a much
/// higher event rate would need more slots.
fn ring_frames(cfg: &ReceiverConfig) -> usize {
    capacity(cfg).max(4)
}

/// Where the network side's ring leads.
enum Ring {
    /// Without the voice stage: straight to the audio side.
    Direct(Producer<Frame>),
    /// Ring A into the voice stage, which is woken after each push.
    Voice {
        producer: Producer<VoiceItem>,
        waker: Arc<VoiceWaker>,
    },
}

impl Ring {
    /// Pushes a frame; `false` if the ring is full (the frame is dropped).
    fn push_frame(&mut self, frame: Frame) -> bool {
        match self {
            Self::Direct(p) => p.push(frame).is_ok(),
            Self::Voice { producer, .. } => producer.push(VoiceItem::Frame(frame)).is_ok(),
        }
    }

    /// Pushes a MicEvent to ring A; `false` if it is full or there is no stage.
    fn push_event(&mut self, e: MicEvent) -> bool {
        match self {
            Self::Direct(_) => false,
            Self::Voice { producer, .. } => producer.push(VoiceItem::Event(e)).is_ok(),
        }
    }
}

/// `event_seq`s of the MicEvents queued most recently, so the phone's repeats of one event
/// reach the stage once. Fixed size, no allocation.
#[derive(Debug, Clone, Copy, Default)]
struct SeenEvents {
    seqs: [u16; EVENTS_KEPT],
    len: usize,
    next: usize,
}

impl SeenEvents {
    fn contains(&self, seq: u16) -> bool {
        self.seqs[..self.len].contains(&seq)
    }

    fn insert(&mut self, seq: u16) {
        self.seqs[self.next] = seq;
        self.next = (self.next + 1) % EVENTS_KEPT;
        self.len = (self.len + 1).min(EVENTS_KEPT);
    }
}

/// Network-thread half.
pub struct NetSide {
    ring: Ring,
    stats: Arc<Stats>,
    clock: ClockSync,
    drift: DriftEstimator,
    frame_len: usize,
    next_ping_id: u32,
    generation: u32,
    /// A session marker could not be queued yet (ring full); audio is held back until it is.
    marker_pending: bool,
    /// `(first, highest)` sequence numbers of the current stream, for `Stats::stream_frames`.
    span: Option<(u32, u32)>,
    /// A phase-2 Mic stream was accepted by [`NetSide::start_stream`]; its frames may play.
    stream_open: bool,
    /// MicEvents of the current stream already queued (repeats are dropped).
    seen_events: SeenEvents,
}

impl NetSide {
    fn new(cfg: &ReceiverConfig, ring: Ring, stats: Arc<Stats>) -> Self {
        Self {
            ring,
            stats,
            clock: ClockSync::new(CLOCK_WINDOW),
            drift: DriftEstimator::new(DRIFT_WINDOW),
            frame_len: frame_len(cfg),
            next_ping_id: 0,
            generation: 0,
            marker_pending: false,
            span: None,
            stream_open: false,
            seen_events: SeenEvents::default(),
        }
    }

    /// A full ring dropped a frame or an event: `Stats::ring_full` without the stage,
    /// `voice.ring_full` (ring A) with it.
    fn count_ring_full(&self) {
        let counter = match self.ring {
            Ring::Voice { .. } => &self.stats.voice.ring_full,
            Ring::Direct(_) => &self.stats.ring_full,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn wake(&self) {
        if let Ring::Voice { waker, .. } = &self.ring {
            waker.wake();
        }
    }

    /// Classifies and absorbs one datagram received at `arrival_us` (PC clock).
    pub fn on_datagram(&mut self, buf: &[u8], arrival_us: u64) -> NetEvent {
        let Ok(packet) = decode(buf) else {
            self.stats.ignored.fetch_add(1, Ordering::Relaxed);
            return NetEvent::Ignored;
        };
        match packet {
            Packet::Audio { header, pcm_le } => {
                if header.sample_rate != SAMPLE_RATE
                    || usize::from(header.samples) != self.frame_len
                {
                    self.stats.ignored.fetch_add(1, Ordering::Relaxed);
                    return NetEvent::Ignored;
                }
                let meta = FrameMeta {
                    seq: header.seq,
                    capture_time_us: header.capture_time_us,
                    send_time_us: header.send_time_us,
                    samples: header.samples,
                };
                self.queue_audio(meta, pcm_le, arrival_us)
            }
            Packet::Hello { session_id, .. } => NetEvent::Hello { session_id },
            Packet::Pong { t0, t1, t2, .. } => self.absorb_pong(t0, t1, t2, arrival_us),
            Packet::Stop { session_id } => NetEvent::Stop { session_id },
            Packet::Reply { .. } | Packet::Ping { .. } => NetEvent::Ignored,
        }
    }

    /// Classifies and absorbs one phase-2 QUIC datagram received at `arrival_us` (PC clock):
    /// a Mic frame of the stream accepted by [`NetSide::start_stream`] is queued exactly like a
    /// phase-1 audio frame (PCM only, `frame_len` samples); a ClockPong feeds the clock sync.
    /// Anything malformed, unknown, of another codec or frame length, or arriving while no
    /// stream is accepted, is counted in `Stats::ignored`. A well-formed MicEvent goes to the
    /// voice stage (see [`NetSide::queue_event`]) and is never counted as ignored. Never
    /// allocates.
    pub fn on_quic_datagram(&mut self, buf: &[u8], arrival_us: u64) -> NetEvent {
        match quic::decode(buf) {
            Ok(Datagram::MicFrame { header, payload }) => {
                if !self.stream_open
                    || header.codec != CODEC_PCM_I16LE
                    || usize::from(header.samples) != self.frame_len
                {
                    self.stats.ignored.fetch_add(1, Ordering::Relaxed);
                    return NetEvent::Ignored;
                }
                let meta = FrameMeta {
                    seq: header.seq,
                    capture_time_us: header.capture_time_us,
                    send_time_us: header.send_time_us,
                    samples: header.samples,
                };
                self.queue_audio(meta, payload, arrival_us)
            }
            Ok(Datagram::ClockPong { t0, t1, t2, .. }) => self.absorb_pong(t0, t1, t2, arrival_us),
            // The PC's own kind, never expected from a phone: not malformed, just irrelevant.
            Ok(Datagram::ClockPing { .. }) => NetEvent::Ignored,
            Ok(Datagram::MicEvent(e)) => self.queue_event(e),
            // Pose never belongs to the audio path (the server hands it on elsewhere): well-formed,
            // just irrelevant here.
            Ok(Datagram::Pose(_)) => NetEvent::Ignored,
            Err(_) => {
                self.stats.ignored.fetch_add(1, Ordering::Relaxed);
                NetEvent::Ignored
            }
        }
    }

    /// Queues a phone sensor event for the voice stage, in order with the audio (the phone
    /// sends it before the frame it refers to). Without the stage, or outside an accepted
    /// stream, it has no consumer: dropped and not counted. A repeat of one of the last
    /// [`EVENTS_KEPT`] events queued is dropped and not counted. An event a full ring A drops
    /// is counted in `voice.ring_full` and not remembered, so its repeat can still get through.
    fn queue_event(&mut self, e: MicEvent) -> NetEvent {
        if !self.stream_open
            || matches!(self.ring, Ring::Direct(_))
            || self.seen_events.contains(e.event_seq)
        {
            return NetEvent::Ignored;
        }
        if self.marker_pending {
            self.flush_marker();
        }
        // Like audio, an event never overtakes a session marker.
        let queued = !self.marker_pending && self.ring.push_event(e);
        if !queued {
            self.count_ring_full();
            return NetEvent::Ignored;
        }
        self.seen_events.insert(e.event_seq);
        self.wake();
        NetEvent::MicEvent
    }

    /// A phone opened the Mic with these parameters (`ModuleOpen`). Accepted only for 48 kHz
    /// and `frame_len` samples per frame: then a new session starts (as
    /// [`NetSide::new_session`]) and `true` is returned. Otherwise `false`, and the stream's
    /// frames are ignored until an acceptable open.
    pub fn start_stream(&mut self, open: &ModuleOpen) -> bool {
        self.stream_open = open.sample_rate == SAMPLE_RATE
            && usize::from(open.samples_per_frame) == self.frame_len;
        if self.stream_open {
            self.reset();
        }
        self.stream_open
    }

    /// The phone's Mic stream ended (it stopped or left): the session ends as
    /// [`NetSide::end_session`], and any late frame of that stream is ignored until the next
    /// accepted [`NetSide::start_stream`]. (A stream that only went silent keeps
    /// `end_session`, so its audio can resume.)
    pub fn stop_stream(&mut self) {
        self.stream_open = false;
        self.reset();
    }

    /// Encodes a phase-1 clock-sync ping stamped `now_us` (PC clock) into `out`; returns its
    /// length (0 if `out` is too small).
    pub fn make_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        let id = self.next_ping_id();
        encode(&Packet::Ping { id, t0: now_us }, out).unwrap_or(0)
    }

    /// Encodes a phase-2 ClockPing datagram stamped `now_us` (PC clock) into `out`; returns its
    /// length (0 if `out` is too small).
    pub fn make_quic_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        let id = self.next_ping_id();
        quic::encode_clock_ping(id, now_us, out).unwrap_or(0)
    }

    fn next_ping_id(&mut self) -> u32 {
        let id = self.next_ping_id;
        self.next_ping_id = self.next_ping_id.wrapping_add(1);
        id
    }

    /// Queues one audio frame (`pcm_le` already checked to hold `meta.samples` samples).
    fn queue_audio(&mut self, meta: FrameMeta, pcm_le: &[u8], arrival_us: u64) -> NetEvent {
        self.stats.received.fetch_add(1, Ordering::Relaxed);
        self.track_span(meta.seq);
        if self.marker_pending {
            self.flush_marker();
        }
        if self.marker_pending {
            self.count_ring_full();
            return NetEvent::Ignored;
        }
        let mut frame = Frame::empty();
        frame.seq = meta.seq;
        frame.capture_time_us = meta.capture_time_us;
        frame.send_time_us = meta.send_time_us;
        frame.arrival_time_us = arrival_us;
        frame.len = meta.samples;
        for (dst, s) in frame.samples.iter_mut().zip(pcm_samples(pcm_le)) {
            *dst = s;
        }
        if !self.ring.push_frame(frame) {
            self.count_ring_full();
            return NetEvent::Ignored;
        }
        self.wake();
        NetEvent::Audio
    }

    /// One clock-sync exchange: PC sent at `t0`, phone received at `t1` and answered at `t2`,
    /// PC received at `arrival_us`.
    fn absorb_pong(&mut self, t0: u64, t1: u64, t2: u64, arrival_us: u64) -> NetEvent {
        let sample = Sample {
            t0: t0 as i64,
            t1: t1 as i64,
            t2: t2 as i64,
            t3: arrival_us as i64,
        };
        self.clock.push(sample);
        if sample.round_trip() >= 0 {
            self.drift.push(sample.t3, sample.offset());
        }
        if let Some((offset, _)) = self.clock.estimate() {
            self.stats.offset.set(offset);
        }
        NetEvent::Pong
    }

    /// Best clock offset (phone minus PC, us) and the round trip of the sample it came from.
    pub fn clock_offset_us(&self) -> Option<(i64, i64)> {
        self.clock.estimate()
    }

    /// Drift of the phone's system clock against the PC's, in ppm, once enough pongs arrived.
    pub fn clock_drift_ppm(&self) -> Option<f64> {
        self.drift.ppm()
    }

    /// Starts a new phone session: the audio side drops its buffered audio and anchors again on
    /// the next frame. The reset travels in order with the audio (as a marker frame), so frames
    /// of the old stream queued before this call are flushed and frames of the new one are kept.
    ///
    /// The clock estimate is forgotten too: a different or rebooted phone has another clock.
    pub fn new_session(&mut self, _session_id: u64) {
        self.reset();
    }

    /// Ends the current phone session (it stopped or went silent): the audio side drops what is
    /// buffered and waits, without counting losses, until a new stream arrives and fills the
    /// buffer again. Uses the same in-order marker as [`NetSide::new_session`].
    pub fn end_session(&mut self) {
        self.reset();
    }

    fn reset(&mut self) {
        self.span = None;
        self.seen_events = SeenEvents::default();
        self.stats.stream_frames.store(0, Ordering::Relaxed);
        self.generation = self.generation.wrapping_add(1);
        self.marker_pending = true;
        self.flush_marker();
        self.clock = ClockSync::new(CLOCK_WINDOW);
        self.drift = DriftEstimator::new(DRIFT_WINDOW);
        self.stats.offset.clear();
    }

    /// Follows the highest sequence number of the stream so the phone's audio clock can be
    /// measured from what it produced, whatever was lost or late on the way.
    fn track_span(&mut self, seq: u32) {
        let (first, highest) = match self.span {
            None => (seq, seq),
            Some((first, highest)) => match classify(seq, highest.wrapping_add(1)) {
                // A duplicate, or a reordered or late frame: nothing new was produced.
                SeqClass::Late => return,
                // The phone restarted its counter: a new stream.
                SeqClass::Restart => (seq, seq),
                // Frames lost in transit still count as produced.
                SeqClass::InOrder | SeqClass::Gap(_) | SeqClass::LongGap => (first, seq),
            },
        };
        self.span = Some((first, highest));
        let frames = u64::from(highest.wrapping_sub(first)) + 1;
        self.stats.stream_frames.store(frames, Ordering::Relaxed);
    }

    fn flush_marker(&mut self) {
        let mut marker = Frame::empty();
        marker.seq = self.generation;
        if self.ring.push_frame(marker) {
            self.marker_pending = false;
            self.wake();
        }
    }
}

/// Audio-callback half: owns the jitter buffer and playout.
pub struct AudioSide {
    consumer: Consumer<Frame>,
    playout: Playout,
    stats: Arc<Stats>,
    frame_len: usize,
    max_drain: usize,
    /// Audio (or a concealed loss) has been played since the last session marker.
    has_played: bool,
    /// Samples of the silence frame already counted that later silent samples can still fill.
    silent_carry: usize,
    last_resyncs: u32,
    /// The voice stage's fixed delay (0 without it), added to method A's total.
    voice_delay_us: i64,
}

impl AudioSide {
    fn new(cfg: &ReceiverConfig, consumer: Consumer<Frame>, stats: Arc<Stats>) -> Self {
        let frame_len = frame_len(cfg);
        let jitter = JitterBuffer::new(capacity(cfg), frame_len, cfg.target_frames);
        let voice_delay_us = stats.voice.delay_us.load(Ordering::Relaxed) as i64;
        Self {
            consumer,
            playout: Playout::new(jitter, cfg.correction_interval),
            stats,
            frame_len,
            max_drain: ring_frames(cfg),
            has_played: false,
            silent_carry: 0,
            last_resyncs: 0,
            voice_delay_us,
        }
    }

    /// Fills `out` with the next audio. `device_time_us` is when this buffer starts playing on the
    /// PC clock and `output_latency_us` what the device adds after that.
    ///
    /// Real-time safe: no allocation, locks, logging or I/O; work is bounded by the ring size
    /// and `out.len()`.
    pub fn fill(&mut self, out: &mut [i16], device_time_us: u64, output_latency_us: u64) {
        let offset = self.stats.offset.get();
        for _ in 0..self.max_drain {
            let Ok(frame) = self.consumer.pop() else {
                break;
            };
            self.ingest(&frame, device_time_us, output_latency_us, offset);
        }

        // Depth as the callback sees it: everything queued, before this buffer is consumed.
        let depth = (self.playout.depth_samples() + self.frame_len / 2) / self.frame_len;
        let report = self.playout.fill(out);
        let s = &self.stats;
        s.lost
            .fetch_add(u64::from(report.frames_missing), Ordering::Relaxed);
        s.frames_skipped_quiet
            .fetch_add(u64::from(report.frames_skipped_quiet), Ordering::Relaxed);
        s.frames_shed
            .fetch_add(u64::from(report.frames_shed), Ordering::Relaxed);
        // An underrun (the stream is late, nothing lost) is a dropout but not a loss.
        s.silence_frames.fetch_add(
            u64::from(report.frames_missing)
                + u64::from(report.frames_shed)
                + u64::from(report.frames_underrun),
            Ordering::Relaxed,
        );
        if report.frames_played + report.frames_missing + report.frames_underrun > 0 {
            self.has_played = true;
        }
        if report.samples_silent > 0 {
            if self.has_played {
                // The stream dried up or re-anchored after playing: a dropout.
                let silent = report.samples_silent as usize;
                let fresh = silent.saturating_sub(self.silent_carry);
                let frames = fresh.div_ceil(self.frame_len);
                self.silent_carry =
                    (self.silent_carry + frames * self.frame_len).saturating_sub(silent);
                s.silence_frames.fetch_add(frames as u64, Ordering::Relaxed);
            }
        } else {
            self.silent_carry = 0;
        }
        let resyncs = self.playout.jitter_mut().resyncs();
        let new_resyncs = resyncs.wrapping_sub(self.last_resyncs);
        self.last_resyncs = resyncs;
        s.resyncs
            .fetch_add(u64::from(new_resyncs), Ordering::Relaxed);
        s.samples_dropped
            .fetch_add(u64::from(report.samples_dropped), Ordering::Relaxed);
        s.samples_duplicated
            .fetch_add(u64::from(report.samples_duplicated), Ordering::Relaxed);
        s.depth_frames.store(depth as u64, Ordering::Relaxed);
        s.target_frames
            .store(self.playout.target_frames() as u64, Ordering::Relaxed);
    }

    fn ingest(&mut self, frame: &Frame, device_time_us: u64, output_us: u64, offset: Option<i64>) {
        if frame.len == 0 {
            // Session marker: forget the old stream.
            self.playout.reset();
            self.has_played = false;
            self.silent_carry = 0;
            return;
        }
        // Playout starts after everything already queued.
        let queued_us =
            (self.playout.depth_samples() as u64 * 1_000_000 / u64::from(SAMPLE_RATE)) as i64;
        let s = &self.stats;
        // Arrival on the PC clock in samples: lateness is measured from when the datagram
        // reached the PC, not from when this callback happened to drain it.
        let arrival = frame.arrival_time_us.saturating_mul(u64::from(SAMPLE_RATE)) / 1_000_000;
        // A concealment frame is not an arrival (it was made when a later frame revealed the
        // gap): it fills its slot without teaching the playout's spread a fake lateness.
        let pushed = if frame.concealed {
            self.playout.push_concealed(frame.seq, frame.pcm())
        } else {
            self.playout.push(frame.seq, frame.pcm(), arrival)
        };
        match pushed {
            Push::Stored if frame.concealed => {
                // The voice stage's stand-in for a lost frame: it plays, but counts as lost
                // (today's meaning of `lost`), and its made-up timestamps are not measured.
                s.lost.fetch_add(1, Ordering::Relaxed);
            }
            Push::Stored => {
                let capture = frame.capture_time_us as i64;
                let send = frame.send_time_us as i64;
                let arrival = frame.arrival_time_us as i64;
                let play_start = device_time_us as i64 + queued_us;
                // Every recorded frame has a complete breakdown, so nothing is recorded until
                // the clock offset is known.
                if let Some(off) = offset {
                    let capture_to_send = send - capture;
                    let jitter_wait = play_start - arrival;
                    s.capture_to_send.record(capture_to_send.max(0) as u64);
                    s.jitter_wait.record(jitter_wait.max(0) as u64);
                    s.output.record(output_us);
                    let network = arrival - (send - off);
                    // The voice chain's fixed delay is in the content, not the timestamps.
                    let total =
                        play_start + output_us as i64 + self.voice_delay_us - (capture - off);
                    s.network.record(network.max(0) as u64);
                    s.total.record(total.max(0) as u64);
                }
            }
            // A stand-in made after its slot already played as missing: that slot is counted in
            // `lost` already, so it is not counted a second time as late.
            Push::Late if frame.concealed => {}
            Push::Late => {
                s.late.fetch_add(1, Ordering::Relaxed);
            }
            Push::Duplicate => {
                s.duplicate.fetch_add(1, Ordering::Relaxed);
            }
            Push::TooFarAhead => {
                s.ignored.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::wire::{AudioHeader, encode_audio};

    const FL: usize = 480;

    fn cfg() -> ReceiverConfig {
        ReceiverConfig {
            frame_len: FL,
            target_frames: 3,
            capacity_frames: 16,
            correction_interval: 1000,
        }
    }

    fn audio(seq: u32, value: i16) -> Vec<u8> {
        let h = AudioHeader {
            seq,
            capture_time_us: u64::from(seq) * 10_000,
            send_time_us: u64::from(seq) * 10_000 + 100,
            sample_rate: SAMPLE_RATE,
            samples: FL as u16,
        };
        let mut out = vec![0u8; 1500];
        let n = encode_audio(&h, &[value; FL], &mut out).unwrap();
        out.truncate(n);
        out
    }

    /// Delivers `seqs` (value = tag) one per 10 ms callback and returns every output buffer.
    fn run(
        net: &mut NetSide,
        audio_side: &mut AudioSide,
        seqs: &[u32],
        tag: i16,
        t: &mut u64,
    ) -> Vec<Vec<i16>> {
        let mut outs = Vec::new();
        for &seq in seqs {
            assert_eq!(net.on_datagram(&audio(seq, tag), *t), NetEvent::Audio);
            let mut out = vec![0i16; FL];
            audio_side.fill(&mut out, *t, 20_000);
            outs.push(out);
            *t += 10_000;
        }
        outs
    }

    #[test]
    fn new_session_resets_and_replays() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        let mut t = 1_000_000;
        let a: Vec<u32> = (100..200).collect();
        let outs = run(&mut net, &mut audio_side, &a, 111, &mut t);
        assert!(
            outs.last().unwrap().iter().all(|&s| s == 111),
            "stream A plays"
        );
        let lost_before = stats.lost.load(Ordering::Relaxed);
        let late_before = stats.late.load(Ordering::Relaxed);

        net.new_session(2);
        let b: Vec<u32> = (0..100).collect();
        let outs = run(&mut net, &mut audio_side, &b, 222, &mut t);

        assert!(
            outs.last().unwrap().iter().all(|&s| s == 222),
            "stream B plays"
        );
        let played_b = outs.iter().filter(|o| o.iter().all(|&s| s == 222)).count();
        assert!(
            played_b >= 100 - 3 - 2,
            "B plays after buffering: {played_b}"
        );
        assert_eq!(
            stats.late.load(Ordering::Relaxed),
            late_before,
            "no late storm"
        );
        assert_eq!(
            stats.lost.load(Ordering::Relaxed),
            lost_before,
            "jump is not a loss"
        );
    }

    #[test]
    fn late_concealed_frame_is_not_counted_late() {
        // The voice stage made a stand-in for frame 3 only after the playout had already played
        // slot 3 as missing (counted in `lost`). The stand-in is dropped and not counted again as
        // late; a real frame that late still is.
        let stats = Arc::new(Stats::new());
        let (mut tx, rx) = RingBuffer::new(16);
        let mut audio_side = AudioSide::new(&cfg(), rx, Arc::clone(&stats));
        let frame = |seq: u32, concealed: bool| {
            let mut f = Frame::empty();
            f.seq = seq;
            f.len = FL as u16;
            f.concealed = concealed;
            f.samples[..FL].fill(100);
            f.capture_time_us = u64::from(seq) * 10_000;
            f.send_time_us = f.capture_time_us;
            f.arrival_time_us = 1_000_000 + f.capture_time_us;
            f
        };
        let mut out = vec![0i16; FL];
        let mut t = 1_000_000;
        for seq in 0..20u32 {
            if seq != 3 {
                tx.push(frame(seq, false)).unwrap();
            }
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        let lost = || stats.lost.load(Ordering::Relaxed);
        let late = || stats.late.load(Ordering::Relaxed);
        assert_eq!((lost(), late()), (1, 0), "slot 3 played as missing");

        tx.push(frame(3, true)).unwrap();
        audio_side.fill(&mut out, t, 20_000);
        assert_eq!((lost(), late()), (1, 0), "the late stand-in counts nowhere");

        tx.push(frame(3, false)).unwrap();
        audio_side.fill(&mut out, t + 10_000, 20_000);
        assert_eq!((lost(), late()), (1, 1), "a late real frame is late");
    }

    #[test]
    fn stream_frames_follow_the_highest_sequence_number() {
        let (mut net, _audio, stats) = receiver(cfg());
        let frames = || stats.stream_frames.load(Ordering::Relaxed);
        assert_eq!(frames(), 0);
        // Wraps around u32; a loss (gap), reordering and a late duplicate do not change it.
        let base = u32::MAX - 2;
        for k in [0u32, 1, 3, 2, 2, 5, 4] {
            net.on_datagram(&audio(base.wrapping_add(k), 1), 0);
        }
        assert_eq!(frames(), 6);
        // Up to 3 s of frames lost in transit still count as produced.
        net.on_datagram(&audio(base.wrapping_add(305), 1), 0);
        assert_eq!(frames(), 306);
        // The counter jumps back (the phone app restarted): a new stream.
        net.on_datagram(&audio(base.wrapping_sub(1_000), 1), 0);
        assert_eq!(frames(), 1);
        net.on_datagram(&audio(10, 1), 0);
        assert_eq!(frames(), 1, "far ahead of the new stream: restart again");
        assert_eq!(frames(), 1);
        net.on_datagram(&audio(11, 1), 0);
        assert_eq!(frames(), 2);
        // A forward jump longer than a phone can be silent without ending the session too.
        net.on_datagram(&audio(1_000_000, 1), 0);
        assert_eq!(frames(), 1);
        // A session change starts over.
        net.new_session(3);
        assert_eq!(frames(), 0);
        net.on_datagram(&audio(500, 1), 0);
        assert_eq!(frames(), 1);
        net.end_session();
        assert_eq!(frames(), 0);
    }

    /// The shared `seq::classify` rule moved the "behind" boundary by one frame: 99 behind the
    /// highest is now a restart (it used to take 100), 98 is still a late frame.
    #[test]
    fn ninety_nine_behind_the_highest_restarts_the_span() {
        let (mut net, _audio, stats) = receiver(cfg());
        let frames = || stats.stream_frames.load(Ordering::Relaxed);
        for seq in 1_000..1_010 {
            net.on_datagram(&audio(seq, 1), 0);
        }
        assert_eq!(frames(), 10);
        net.on_datagram(&audio(1_009 - 98, 1), 0);
        assert_eq!(frames(), 10, "98 behind: late");
        net.on_datagram(&audio(1_009 - 99, 1), 0);
        assert_eq!(frames(), 1, "99 behind: a restart");
    }

    #[test]
    fn arrival_stall_is_a_dropout_not_a_loss_or_late_storm() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        let mut t = 1_000_000;
        let mut out = vec![0i16; FL];
        for period in 0..300u32 {
            // Frames 100..=103 are held up 40 ms by the network and land with frame 104.
            let arrivals: Vec<u32> = match period {
                100..=103 => Vec::new(),
                104 => (100..=104).collect(),
                _ => vec![period],
            };
            for seq in arrivals {
                assert_eq!(net.on_datagram(&audio(seq, 111), t), NetEvent::Audio);
            }
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        assert_eq!(stats.received.load(Ordering::Relaxed), 300);
        assert_eq!(stats.lost.load(Ordering::Relaxed), 0, "nothing was lost");
        assert_eq!(stats.late.load(Ordering::Relaxed), 0, "no late storm");
        let silent = stats.silence_frames.load(Ordering::Relaxed);
        assert!(
            (1..=4).contains(&silent),
            "the stall is a dropout: {silent}"
        );
        assert!(out.iter().all(|&s| s == 111), "still playing");
    }

    #[test]
    fn clumped_arrivals_raise_the_target_gauge_and_a_new_session_restores_it() {
        let (mut net, mut audio_side, stats) = receiver(ReceiverConfig {
            capacity_frames: 32,
            target_frames: 2,
            ..cfg()
        });
        let target = || stats.target_frames.load(Ordering::Relaxed);
        let mut t = 1_000_000;
        let mut out = vec![0i16; FL];
        for period in 0..1_000u32 {
            // Calm for 5 s, then the ten frames of each 100 ms land together.
            let arrivals: Vec<u32> = if period < 500 {
                vec![period]
            } else if period % 10 == 9 {
                (period - 9..=period).collect()
            } else {
                Vec::new()
            };
            for seq in arrivals {
                assert_eq!(net.on_datagram(&audio(seq, 111), t), NetEvent::Audio);
            }
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
            if period == 499 {
                assert_eq!(target(), 2, "calm keeps the base target");
            }
        }
        assert!(target() >= 9, "clumps raise the target: {}", target());
        let silence = stats.silence_frames.load(Ordering::Relaxed);
        assert!(silence <= 9, "one stall's worth at the switch: {silence}");
        assert_eq!(stats.frames_shed.load(Ordering::Relaxed), 0);

        net.new_session(2);
        assert_eq!(net.on_datagram(&audio(0, 222), t), NetEvent::Audio);
        audio_side.fill(&mut out, t, 20_000);
        assert_eq!(target(), 2, "a new phone starts from the base target");
    }

    #[test]
    fn pauses_skipped_while_draining_are_counted_apart_from_silence() {
        let (mut net, mut audio_side, stats) = receiver(ReceiverConfig {
            capacity_frames: 32,
            target_frames: 2,
            ..cfg()
        });
        // 200 ms of voice, 200 ms of pause.
        let value = |seq: u32| {
            if (seq / 20).is_multiple_of(2) {
                20_000
            } else {
                5
            }
        };
        let mut t = 1_000_000;
        let mut out = vec![0i16; FL];
        for period in 0..3_000u32 {
            // 20 s of clumps, then calm.
            let arrivals: Vec<u32> = if period >= 2_000 {
                vec![period]
            } else if period % 10 == 9 {
                (period - 9..=period).collect()
            } else {
                Vec::new()
            };
            for seq in arrivals {
                assert_eq!(net.on_datagram(&audio(seq, value(seq)), t), NetEvent::Audio);
            }
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        let skipped = stats.frames_skipped_quiet.load(Ordering::Relaxed);
        assert!(skipped > 0, "the excess drained through pauses");
        assert_eq!(stats.frames_shed.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn frames_of_old_stream_queued_before_new_session_are_flushed() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        for seq in 100..103 {
            net.on_datagram(&audio(seq, 111), 0);
        }
        net.new_session(2);
        for seq in 0..6 {
            net.on_datagram(&audio(seq, 222), 0);
        }
        let mut out = vec![0i16; FL];
        let mut t = 1_000_000;
        let mut seen = Vec::new();
        for _ in 0..6 {
            audio_side.fill(&mut out, t, 0);
            seen.push(out[0]);
            t += 10_000;
        }
        assert!(!seen.contains(&111), "old audio never plays: {seen:?}");
        assert!(seen.contains(&222));
        assert_eq!(stats.late.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn resync_while_playing_counts_a_dropout_and_a_resync() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        let mut t = 1_000_000;
        let a: Vec<u32> = (100..140).collect();
        run(&mut net, &mut audio_side, &a, 111, &mut t);
        assert_eq!(
            stats.silence_frames.load(Ordering::Relaxed),
            0,
            "start-up buffering is not a dropout"
        );
        assert_eq!(stats.resyncs.load(Ordering::Relaxed), 0);

        // The stream jumps without a session marker: two consistent far frames re-anchor it.
        let b: Vec<u32> = (5_000..5_030).collect();
        let outs = run(&mut net, &mut audio_side, &b, 222, &mut t);
        assert_eq!(stats.resyncs.load(Ordering::Relaxed), 1);
        let silent = stats.silence_frames.load(Ordering::Relaxed);
        let lost = stats.lost.load(Ordering::Relaxed);
        assert!(
            silent > lost,
            "buffering silence after the jump is counted: silent {silent} lost {lost}"
        );
        assert!(silent <= lost + 6, "silent {silent} lost {lost}");
        assert!(outs.last().unwrap().iter().all(|&s| s == 222));
    }

    #[test]
    fn end_session_stops_counting_losses_and_next_stream_plays() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        let mut t = 1_000_000;
        let a: Vec<u32> = (100..150).collect();
        run(&mut net, &mut audio_side, &a, 111, &mut t);

        net.end_session();
        let lost = stats.lost.load(Ordering::Relaxed);
        let silent = stats.silence_frames.load(Ordering::Relaxed);
        let mut out = vec![0i16; FL];
        for _ in 0..500 {
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        assert!(out.iter().all(|&s| s == 0), "nothing plays after the end");
        assert_eq!(
            stats.lost.load(Ordering::Relaxed),
            lost,
            "no loss while idle"
        );
        assert_eq!(
            stats.silence_frames.load(Ordering::Relaxed),
            silent,
            "no dropouts while idle"
        );

        // The same phone comes back (no hello): it buffers and plays normally.
        let b: Vec<u32> = (150..250).collect();
        let outs = run(&mut net, &mut audio_side, &b, 222, &mut t);
        assert!(outs.last().unwrap().iter().all(|&s| s == 222));
        assert_eq!(stats.lost.load(Ordering::Relaxed), lost);
        assert_eq!(stats.silence_frames.load(Ordering::Relaxed), silent);
    }

    fn pong(net: &mut NetSide, phone_ahead_us: u64, t0: u64) {
        let mut buf = [0u8; 64];
        let n = encode(
            &Packet::Pong {
                id: 0,
                t0,
                t1: t0 + phone_ahead_us + 2_000,
                t2: t0 + phone_ahead_us + 2_050,
            },
            &mut buf,
        )
        .unwrap();
        assert_eq!(net.on_datagram(&buf[..n], t0 + 4_050), NetEvent::Pong);
    }

    #[test]
    fn session_changes_forget_the_clock() {
        for end in [false, true] {
            let (mut net, _audio, stats) = receiver(cfg());
            for k in 0..20u64 {
                pong(&mut net, 5_000_000, k * 100_000);
            }
            assert!(net.clock_offset_us().is_some());
            assert!(net.clock_drift_ppm().is_some());
            if end {
                net.end_session();
            } else {
                net.new_session(9);
            }
            assert_eq!(net.clock_offset_us(), None, "end {end}");
            assert_eq!(net.clock_drift_ppm(), None, "end {end}");
            assert_eq!(stats.offset.get(), None, "end {end}");
            // A rebooted phone with a different clock is measured from scratch.
            pong(&mut net, 1_000_000, 10_000_000);
            let (off, _) = net.clock_offset_us().unwrap();
            assert!((off - 1_000_000).abs() < 100, "{off}");
        }
    }

    #[test]
    fn stop_carries_its_session_id() {
        let (mut net, _audio, _stats) = receiver(cfg());
        let mut buf = [0u8; 64];
        let n = encode(&Packet::Stop { session_id: 77 }, &mut buf).unwrap();
        assert_eq!(
            net.on_datagram(&buf[..n], 0),
            NetEvent::Stop { session_id: 77 }
        );
    }

    #[test]
    fn malformed_and_foreign_datagrams_are_counted_not_queued() {
        let (mut net, _audio, stats) = receiver(cfg());
        assert_eq!(net.on_datagram(b"junk", 0), NetEvent::Ignored);
        let mut wrong = audio(0, 1);
        wrong.truncate(10);
        assert_eq!(net.on_datagram(&wrong, 0), NetEvent::Ignored);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 2);
        assert_eq!(stats.received.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn pong_gives_clock_offset() {
        let (mut net, _audio, stats) = receiver(cfg());
        let mut buf = [0u8; 64];
        let n = net.make_ping(1_000, &mut buf);
        assert!(matches!(
            decode(&buf[..n]),
            Ok(Packet::Ping { id: 0, t0: 1_000 })
        ));
        // Phone clock = PC + 5 s, symmetric 2 ms legs.
        let mut pong = [0u8; 64];
        let n = encode(
            &Packet::Pong {
                id: 0,
                t0: 1_000,
                t1: 5_003_000,
                t2: 5_003_050,
            },
            &mut pong,
        )
        .unwrap();
        assert_eq!(net.on_datagram(&pong[..n], 5_050), NetEvent::Pong);
        let (off, _) = net.clock_offset_us().unwrap();
        assert!((off - 5_000_000).abs() < 100, "{off}");
        assert_eq!(stats.offset.get(), Some(off));
    }

    // ---- Phase 2: QUIC datagrams (spec §4.4, §4.8) ----

    use pcphonic_proto::datagram::{MicHeader, encode_clock_ping, encode_clock_pong, encode_mic};
    use pcphonic_proto::{CODEC_PCM_I16LE, Datagram, ModuleId, ModuleOpen};

    fn mic_open(sample_rate: u32, samples_per_frame: u16) -> ModuleOpen {
        ModuleOpen {
            module: ModuleId::Mic as u8,
            sample_rate,
            samples_per_frame,
            codec: CODEC_PCM_I16LE,
        }
    }

    fn mic_frame(seq: u32, value: i16) -> Vec<u8> {
        let h = MicHeader {
            seq,
            capture_time_us: u64::from(seq) * 10_000,
            send_time_us: u64::from(seq) * 10_000 + 100,
            codec: CODEC_PCM_I16LE,
            samples: FL as u16,
        };
        let mut out = vec![0u8; 1500];
        let n = encode_mic(&h, &[value; FL], &mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn quic_mic_frame_queues_like_phase1_audio() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        let mut t = 1_000_000;
        let mut out = vec![0i16; FL];
        for seq in 0..20 {
            assert_eq!(
                net.on_quic_datagram(&mic_frame(seq, 333), t),
                NetEvent::Audio
            );
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        assert!(out.iter().all(|&s| s == 333), "QUIC audio plays");
        assert_eq!(stats.received.load(Ordering::Relaxed), 20);
        assert_eq!(stats.stream_frames.load(Ordering::Relaxed), 20);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn start_stream_rejects_wrong_rate_or_frame_len() {
        let (mut net, _audio, stats) = receiver(cfg());
        assert!(!net.start_stream(&mic_open(44_100, FL as u16)));
        assert!(!net.start_stream(&mic_open(SAMPLE_RATE, 960)));
        // Frames of a refused stream are not played.
        assert_eq!(net.on_quic_datagram(&mic_frame(0, 1), 0), NetEvent::Ignored);
        assert_eq!(stats.received.load(Ordering::Relaxed), 0);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 1);
        // A valid open starts the stream.
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        assert_eq!(net.on_quic_datagram(&mic_frame(0, 1), 0), NetEvent::Audio);
        // A later refused open stops it again.
        assert!(!net.start_stream(&mic_open(SAMPLE_RATE, 240)));
        assert_eq!(net.on_quic_datagram(&mic_frame(1, 1), 0), NetEvent::Ignored);
    }

    #[test]
    fn start_stream_is_a_new_session() {
        let (mut net, _audio, stats) = receiver(cfg());
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        for seq in 0..5 {
            net.on_quic_datagram(&mic_frame(seq, 1), 0);
        }
        for k in 0..20u64 {
            pong_quic(&mut net, 5_000_000, k * 100_000);
        }
        assert_eq!(stats.stream_frames.load(Ordering::Relaxed), 5);
        assert!(net.clock_offset_us().is_some());
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        assert_eq!(stats.stream_frames.load(Ordering::Relaxed), 0);
        assert_eq!(
            net.clock_offset_us(),
            None,
            "another stream, maybe another phone"
        );
    }

    fn pong_quic(net: &mut NetSide, phone_ahead_us: u64, t0: u64) {
        let mut buf = [0u8; 64];
        let n = encode_clock_pong(
            0,
            t0,
            t0 + phone_ahead_us + 2_000,
            t0 + phone_ahead_us + 2_050,
            &mut buf,
        )
        .unwrap();
        assert_eq!(net.on_quic_datagram(&buf[..n], t0 + 4_050), NetEvent::Pong);
    }

    #[test]
    fn quic_pong_feeds_clock_offset() {
        let (mut net, _audio, stats) = receiver(cfg());
        let mut buf = [0u8; 64];
        let n = net.make_quic_ping(1_000, &mut buf);
        assert_eq!(
            pcphonic_proto::datagram::decode(&buf[..n]),
            Ok(Datagram::ClockPing { id: 0, t0: 1_000 })
        );
        let n = net.make_quic_ping(2_000, &mut buf);
        assert_eq!(
            pcphonic_proto::datagram::decode(&buf[..n]),
            Ok(Datagram::ClockPing { id: 1, t0: 2_000 })
        );
        assert_eq!(net.make_quic_ping(3_000, &mut [0u8; 4]), 0, "too small");
        // Phone clock = PC + 5 s, symmetric 2 ms legs.
        let mut pong = [0u8; 64];
        let n = encode_clock_pong(0, 1_000, 5_003_000, 5_003_050, &mut pong).unwrap();
        assert_eq!(net.on_quic_datagram(&pong[..n], 5_050), NetEvent::Pong);
        let (off, _) = net.clock_offset_us().unwrap();
        assert!((off - 5_000_000).abs() < 100, "{off}");
        assert_eq!(stats.offset.get(), Some(off));
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn non_pcm_codec_is_ignored_and_counted() {
        let (mut net, _audio, stats) = receiver(cfg());
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        let mut dg = mic_frame(0, 1);
        // Codec byte (module, kind, seq, capture, send = 2 + 4 + 8 + 8): another codec.
        dg[22] = 7;
        assert_eq!(net.on_quic_datagram(&dg, 0), NetEvent::Ignored);
        // PCM with the wrong frame length for the session.
        let h = MicHeader {
            seq: 1,
            capture_time_us: 0,
            send_time_us: 0,
            codec: CODEC_PCM_I16LE,
            samples: 240,
        };
        let mut short = vec![0u8; 1500];
        let n = encode_mic(&h, &[0; 240], &mut short).unwrap();
        assert_eq!(net.on_quic_datagram(&short[..n], 0), NetEvent::Ignored);
        // Malformed and unknown datagrams.
        assert_eq!(net.on_quic_datagram(&[1], 0), NetEvent::Ignored);
        assert_eq!(net.on_quic_datagram(&[9, 9, 0, 0], 0), NetEvent::Ignored);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 4);
        assert_eq!(stats.received.load(Ordering::Relaxed), 0);
        // A ClockPing is the PC's own kind: dropped, not counted as malformed.
        let mut ping = [0u8; 64];
        let n = encode_clock_ping(1, 2, &mut ping).unwrap();
        assert_eq!(net.on_quic_datagram(&ping[..n], 0), NetEvent::Ignored);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn stopped_stream_ignores_late_frames_until_the_next_open() {
        let (mut net, _audio, stats) = receiver(cfg());
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        assert_eq!(net.on_quic_datagram(&mic_frame(0, 1), 0), NetEvent::Audio);
        net.stop_stream();
        assert_eq!(net.on_quic_datagram(&mic_frame(1, 1), 0), NetEvent::Ignored);
        assert_eq!(
            stats.stream_frames.load(Ordering::Relaxed),
            0,
            "session ended"
        );
        // A silent stream that only ended its session (not the stream) still resumes.
        assert!(net.start_stream(&mic_open(SAMPLE_RATE, FL as u16)));
        net.end_session();
        assert_eq!(net.on_quic_datagram(&mic_frame(2, 1), 0), NetEvent::Audio);
    }
}
