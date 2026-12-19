//! The voice stage (spec §2.b, §3): runs the PC voice chain on the frames between the network
//! side and the playout, on its own thread.
//!
//! ```text
//! NetSide ──ring A──▶ VoiceStage::run_once ──ring B──▶ AudioSide
//!                        ▲ command queue (profile, Original, denoiser, automatic profile)
//! ```
//!
//! The chain delays its content by a fixed amount (528 or 48 samples), so its time must stay
//! continuous: the stage follows the sequence numbers with [`crate::seq::classify`] and fills
//! short gaps itself with concealment frames, so a loss is one artefact instead of two.
//!
//! The phone's sensor events (ring A, between frames) keep a [`SensorState`]. Before each real
//! frame the stage runs the [`AutoProfile`] (spec §8 3b.3): its choice goes to the chain as a
//! `SetProfile`, and a handling span sets the chain's extra denoiser attenuation. The automatic
//! choice is off until [`VoiceStage::set_auto`] or a `SetAuto(true)` command turns it on; a
//! `SetProfile` command is the user's choice and wins until the session ends.
//!
//! Real-time contract: after [`VoiceStage::warm_up`] on the thread that calls
//! [`VoiceStage::run_once`], `run_once` allocates nothing, takes no lock, logs nothing and does
//! no I/O; its work is bounded by the ring and command-queue sizes.

use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Instant;

pub use pcphonic_dsp::voice::SensorState;
use pcphonic_dsp::voice::{
    AutoProfile, ChainReport, FRAME, Posture, ProfileId, RATE, VoiceChain, VoiceCommand, from_i16,
    lin_to_db, to_i16,
};
use pcphonic_proto::MicEvent;
use pcphonic_proto::datagram::{event_kind, posture};
use rtrb::{Consumer, Producer};

use crate::frame::Frame;
use crate::seq::{SeqClass, classify};
use crate::stats::{AutoSwitch, Stats, store_f32};

/// Slots of the command queue.
pub(crate) const COMMAND_SLOTS: usize = 16;
/// Duration of one chain frame (10 ms), us.
const FRAME_US: u64 = (FRAME as u64) * 1_000_000 / (RATE as u64);
/// Frames in the speech-level window (1 s).
const SPEECH_WINDOW: usize = 100;
/// VAD at or above this marks a speech frame (the leveler's gate; the automatic profile reads
/// its close voice on the same frames).
const SPEECH_VAD: f32 = pcphonic_dsp::voice::auto::SPEECH_VAD;
/// Samples of the equal-power crossfade at each join of a concealment run (2.5 ms).
const JOIN: usize = 120;
/// Samples over which the join's continuation turns from a point into a mirror reflection
/// (1 ms); see [`join_into`].
const SLOPE_SAMPLES: usize = 48;

/// Gains at the start and end of concealment frame `j` (1-based): a linear fade from
/// 1 - (j-1)/2 to 1 - j/2, never below 0. `fade(0).1` is 1 (the real frame before the run).
fn fade(j: u32) -> (f32, f32) {
    let start = (1.0 - (j as f32 - 1.0) / 2.0).clamp(0.0, 1.0);
    let end = (1.0 - j as f32 / 2.0).clamp(0.0, 1.0);
    (start, end)
}

/// Equal-power crossfade over the first [`JOIN`] samples of `incoming` from the outgoing
/// frame's continuation. The outgoing frame is `tail` times `gain` at its end (`tail` is the
/// raw source; a concealment frame is `tail` faded, so it ends at `gain`). Repeating a frame
/// from its first sample, or starting a real frame after a faded one, would otherwise splice
/// two unrelated samples together (a click).
///
/// The continuation is `tail` reflected about its last sample: a point reflection
/// (`2 tail[N-1] - tail[N-2-i]`) at the join, so value and slope continue, turning into a
/// mirror reflection (`tail[N-2-i]`, the same content at the same amplitude) over
/// [`SLOPE_SAMPLES`]. On noisy or high-frequency content the point reflection can reach
/// about twice the tail's peak (the slope says nothing about the next millisecond), so the
/// continuation is clamped to the peak of the tail it reflects. Each crossfaded sample is then
/// clamped to the larger of the two sides' local peaks (the reflected tail times `gain`, and
/// the incoming head), so a join never exceeds the frames around it, whatever the content.
/// Arithmetic on fixed arrays only; no allocation; the chain's delay is unchanged.
fn join_into(
    incoming: &mut [f32; FRAME],
    tail: &[f32; FRAME],
    gain: f32,
    weights: &[(f32, f32); JOIN],
) {
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    // The samples the reflection reads: tail[N-2-i] for i < JOIN, and the last one.
    let tail_peak = peak(&tail[FRAME - 2 - (JOIN - 1)..]);
    let bound = (tail_peak * gain).max(peak(&incoming[..JOIN]));
    let end = tail[FRAME - 1];
    for (i, (b, &(w_in, w_out))) in incoming.iter_mut().zip(weights).enumerate() {
        let mirror = tail[FRAME - 2 - i];
        let point = (1.0 - i as f32 / SLOPE_SAMPLES as f32).max(0.0);
        let cont = (mirror + 2.0 * (end - mirror) * point).clamp(-tail_peak, tail_peak);
        *b = (*b * w_in + cont * gain * w_out).clamp(-bound, bound);
    }
}
/// Wakes the voice thread when a frame is queued. Empty until the voice thread registers
/// itself; waking an empty waker does nothing (the thread's `park_timeout` covers that window).
#[derive(Debug, Default)]
pub struct VoiceWaker(OnceLock<Thread>);

impl VoiceWaker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the thread to wake. Only the first call counts.
    pub fn set(&self, t: Thread) {
        // A second registration is ignored on purpose: one voice thread per receiver.
        let _ = self.0.set(t);
    }

    /// Unparks the registered thread, if any. No allocation, no lock.
    pub fn wake(&self) {
        if let Some(t) = self.0.get() {
            t.unpark();
        }
    }
}

/// What travels in ring A, in arrival order: audio (and session markers) or a phone sensor
/// event. `Copy` and allocation-free; its size is the frame's.
#[derive(Clone, Copy)]
// Boxing the frame would allocate per frame on the real-time path; the ring slot is a frame
// either way (spec §12.13).
#[allow(clippy::large_enum_variant)]
pub enum VoiceItem {
    Frame(Frame),
    Event(MicEvent),
}

/// Event kinds the stage knows (`event_kind` 0..=3): one "latest `event_seq`" slot each.
const KNOWN_EVENT_KINDS: usize = 4;
/// A kind's latest `event_seq` this far behind the stream's newest is forgotten (a quarter of
/// the u16 space: late repeats are a few events old, never thousands).
const STALE_SPAN: u16 = 0x4000;

/// One frame of the speech-level window.
#[derive(Clone, Copy, Debug, Default)]
struct SpeechSlot {
    speech: bool,
    /// Sum of squares of the frame's input samples.
    sum_sq: f64,
    clips: u32,
}

/// The voice chain between the network and the playout. See the module docs.
pub struct VoiceStage {
    input: Consumer<VoiceItem>,
    output: Producer<Frame>,
    commands: Consumer<VoiceCommand>,
    chain: VoiceChain,
    stats: Arc<Stats>,
    /// Most items taken from ring A per [`VoiceStage::run_once`] (its capacity).
    max_drain: usize,
    /// Last accepted sequence number + 1; `None` before the first frame of a session.
    expected: Option<u32>,
    /// The last accepted real frame's input, before the chain (the concealment source).
    last_raw: [f32; FRAME],
    last_capture_us: u64,
    last_send_us: u64,
    /// The chain's working buffer.
    buf: [f32; FRAME],
    report: ChainReport,
    /// A session marker (its seq) that ring B could not take yet: audio waits behind it.
    marker_pending: Option<u32>,
    speech: [SpeechSlot; SPEECH_WINDOW],
    speech_head: usize,
    /// Equal-power weights `(incoming, outgoing)` of the [`JOIN`]-sample crossfade.
    join: [(f32, f32); JOIN],
    sensor: SensorState,
    /// `event_seq` of the event behind each known kind's current value, so a late repeat of an
    /// older event never overrides a newer one.
    event_seqs: [Option<u16>; KNOWN_EVENT_KINDS],
    /// The newest `event_seq` seen this session (any kind, known or not).
    newest_event_seq: Option<u16>,
    /// The automatic profile and the handling spans.
    auto: AutoProfile,
    /// Chain frames processed (real and concealed): the automatic profile's clock.
    frames: u64,
    /// Input RMS of the speech frames of the last second, dBFS; NaN without speech.
    speech_level: f32,
    /// Tests only: every chain input frame with its seq.
    #[cfg(test)]
    tap: Vec<(u32, [f32; FRAME])>,
    /// Tests only: the sensor state each real frame was processed with.
    #[cfg(test)]
    sensor_tap: Vec<(u32, SensorState)>,
}

impl VoiceStage {
    /// A stage reading ring A (`input`) and writing ring B (`output`). Publishes the chain's
    /// fixed delay in `stats.voice.delay_us`.
    pub(crate) fn new(
        input: Consumer<VoiceItem>,
        output: Producer<Frame>,
        commands: Consumer<VoiceCommand>,
        chain: VoiceChain,
        stats: Arc<Stats>,
    ) -> Self {
        let delay_us = chain.latency_samples() as u64 * 1_000_000 / RATE as u64;
        stats.voice.delay_us.store(delay_us, Ordering::Relaxed);
        stats.voice.set_profile(chain.config().profile);
        let mut auto = AutoProfile::new();
        auto.set_enabled(false);
        auto.set_current(chain.config().profile);
        Self {
            auto,
            frames: 0,
            speech_level: f32::NAN,
            max_drain: input.buffer().capacity(),
            input,
            output,
            commands,
            chain,
            stats,
            expected: None,
            last_raw: [0.0; FRAME],
            last_capture_us: 0,
            last_send_us: 0,
            buf: [0.0; FRAME],
            report: ChainReport::default(),
            marker_pending: None,
            speech: [SpeechSlot::default(); SPEECH_WINDOW],
            speech_head: 0,
            sensor: SensorState::default(),
            event_seqs: [None; KNOWN_EVENT_KINDS],
            newest_event_seq: None,
            #[cfg(test)]
            tap: Vec::new(),
            #[cfg(test)]
            sensor_tap: Vec::new(),
            join: std::array::from_fn(|i| {
                let x = (i as f32 + 0.5) / JOIN as f32 * std::f32::consts::FRAC_PI_2;
                (x.sin(), x.cos())
            }),
        }
    }

    /// Per-thread setup: call it on the thread that will call [`VoiceStage::run_once`], before
    /// audio flows (the denoiser allocates its scratch on first use per thread).
    pub fn warm_up(&mut self) {
        self.chain.warm_up();
    }

    /// Applies the queued commands, then processes everything in ring A (at most its capacity)
    /// into ring B, applying sensor events in their place in the stream. `now_us` is the PC
    /// clock (same as the frames' arrival times). Returns how many frames were pushed to ring B
    /// (concealment frames and session markers included).
    pub fn run_once(&mut self, now_us: u64) -> usize {
        for _ in 0..COMMAND_SLOTS {
            let Ok(c) = self.commands.pop() else {
                break;
            };
            match c {
                // The user's choice: the automatic one waits for the next session.
                VoiceCommand::SetProfile(id) => {
                    self.auto.user_override();
                    self.auto.set_current(id);
                    self.chain.command(c);
                }
                VoiceCommand::SetAuto(on) => self.auto.set_enabled(on),
                _ => self.chain.command(c),
            }
        }
        let mut pushed = 0;
        for _ in 0..self.max_drain {
            let Ok(item) = self.input.pop() else {
                break;
            };
            match &item {
                VoiceItem::Frame(frame) => pushed += self.handle(frame, now_us),
                VoiceItem::Event(e) => self.apply_event(e),
            }
        }
        pushed
    }

    /// The latest sensor state of this session.
    pub fn sensor_state(&self) -> SensorState {
        self.sensor
    }

    /// Turns the automatic profile on or off (as the `SetAuto` command does), before audio
    /// flows. Off by default: a stage made with a profile keeps it.
    pub fn set_auto(&mut self, on: bool) {
        self.auto.set_enabled(on);
    }

    /// The automatic profile is on and the user has not chosen a profile this session.
    pub fn is_auto(&self) -> bool {
        self.auto.is_active()
    }

    /// The profile in effect (the chain applies a change at its next frame).
    pub fn profile(&self) -> ProfileId {
        self.chain.config().profile
    }

    /// Takes one sensor event into [`SensorState`]. Unknown kinds and values (a newer phone)
    /// are ignored, as is an event older than the one behind the kind's current value.
    fn apply_event(&mut self, e: &MicEvent) {
        self.stats.voice.events.fetch_add(1, Ordering::Relaxed);
        // Serial-number order over the u16 wrap: `a` is newer than `b` if it is ahead by less
        // than half the space. A kind's slot is only comparable while it is near the newest
        // event of the stream (any kind): one further behind than `STALE_SPAN` is forgotten, so
        // a long run of other kinds can never make a kind look older than it is.
        let newer = |a: u16, b: u16| (1..0x8000).contains(&a.wrapping_sub(b));
        let newest = match self.newest_event_seq {
            Some(n) if !newer(e.event_seq, n) => n,
            _ => e.event_seq,
        };
        self.newest_event_seq = Some(newest);
        for slot in &mut self.event_seqs {
            if slot.is_some_and(|s| newest.wrapping_sub(s) >= STALE_SPAN) {
                *slot = None;
            }
        }
        let Some(last) = self.event_seqs.get_mut(usize::from(e.kind)) else {
            return;
        };
        if last.is_some_and(|l| !newer(e.event_seq, l)) {
            return;
        }
        let s = &mut self.sensor;
        let flag = match e.value {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        let applied = match e.kind {
            event_kind::PROXIMITY => flag.map(|near| s.near = Some(near)),
            event_kind::POSTURE => {
                let p = match u8::try_from(e.value) {
                    Ok(posture::HANDHELD) => Some(Posture::Handheld),
                    Ok(posture::LYING_STILL) => Some(Posture::LyingStill),
                    Ok(posture::MOVING) => Some(Posture::Moving),
                    _ => None,
                };
                p.map(|p| s.posture = Some(p))
            }
            event_kind::HANDLING => flag.map(|on| s.handling = on),
            event_kind::OWN_VIBRATION => flag.map(|on| s.vibrating = on),
            _ => None,
        };
        if applied.is_some() {
            *last = Some(e.event_seq);
        }
    }

    fn handle(&mut self, frame: &Frame, now_us: u64) -> usize {
        if frame.len == 0 {
            // Session marker: forget the stream and pass the marker on, in order.
            self.chain.reset_session();
            self.sensor = SensorState::default();
            // The session ends: a user's profile choice no longer holds back the automatic one.
            self.auto.reset_session();
            self.event_seqs = [None; KNOWN_EVENT_KINDS];
            self.newest_event_seq = None;
            // The new session's speech level starts empty (final review M8).
            self.speech = [SpeechSlot::default(); SPEECH_WINDOW];
            self.speech_head = 0;
            self.speech_level = f32::NAN;
            let v = &self.stats.voice;
            store_f32(&v.speech_rms_dbfs_1s, f32::NAN);
            store_f32(&v.speech_clip_ratio_1s, f32::NAN);
            self.expected = None;
            self.marker_pending = Some(frame.seq);
            return self.flush_marker();
        }
        #[cfg(test)]
        self.sensor_tap.push((frame.seq, self.sensor));
        let mut pushed = 0;
        if self.marker_pending.is_some() {
            pushed += self.flush_marker();
            if self.marker_pending.is_some() {
                // Same rule as the network side: audio never overtakes a marker.
                self.stats.ring_full.fetch_add(1, Ordering::Relaxed);
                return pushed;
            }
        }
        let v = &self.stats.voice;
        v.wake.record(now_us.saturating_sub(frame.arrival_time_us));
        if usize::from(frame.len) != FRAME {
            // Never sent by phase-1/2 phones: passed through as is, outside the sequence.
            v.short.fetch_add(1, Ordering::Relaxed);
            return pushed + self.push(*frame);
        }
        let class = self
            .expected
            .map_or(SeqClass::InOrder, |e| classify(frame.seq, e));
        // Gain of the concealment run's last frame at its end, when this frame follows one.
        let mut after_conceal = None;
        match class {
            SeqClass::InOrder => {}
            SeqClass::Late => {
                v.late.fetch_add(1, Ordering::Relaxed);
                return pushed;
            }
            SeqClass::Gap(k) if self.output.slots() > k as usize => {
                for j in 1..=k {
                    let ok = self.conceal(j, frame.arrival_time_us);
                    // Counted when pushed, so a frame ring B dropped is only in `ring_full`.
                    self.stats
                        .voice
                        .concealed
                        .fetch_add(ok as u64, Ordering::Relaxed);
                    pushed += ok;
                }
                after_conceal = Some(fade(k).1);
            }
            // A short gap that ring B has no room to conceal (a backlog after a stall): the
            // concealment would be computed only to be dropped, so it is a long gap instead.
            SeqClass::Gap(_) | SeqClass::LongGap => {
                v.gap_resets.fetch_add(1, Ordering::Relaxed);
                self.chain.reset_session();
            }
            SeqClass::Restart => {
                v.restarts.fetch_add(1, Ordering::Relaxed);
                self.chain.reset_session();
            }
        }
        self.expected = Some(frame.seq.wrapping_add(1));
        self.last_capture_us = frame.capture_time_us;
        self.last_send_us = frame.send_time_us;
        from_i16(&frame.samples[..FRAME], &mut self.buf);
        if let Some(gain) = after_conceal {
            // Join concealed -> real, while `last_raw` still holds the concealment source.
            self.crossfade_in(gain);
        }
        // The raw input, not the crossfaded one, is the source of a later concealment.
        from_i16(&frame.samples[..FRAME], &mut self.last_raw);
        let mut out = *frame;
        self.auto_step(now_us);
        self.process_into(&mut out);
        self.publish_input();
        pushed + self.push(out)
    }

    /// Concealment frame `j` (1-based) for the gap revealed by a frame that arrived at
    /// `arrival_us`: the last real input faded linearly from 1 - (j-1)/2 to 1 - j/2 (silence
    /// from j = 3), stamped as the slot it stands for. Its start is crossfaded from the
    /// previous frame (see [`VoiceStage::crossfade_in`]).
    fn conceal(&mut self, j: u32, arrival_us: u64) -> usize {
        let (start, end) = fade(j);
        for (i, (b, &x)) in self.buf.iter_mut().zip(&self.last_raw).enumerate() {
            let g = start + (end - start) * (i as f32 / FRAME as f32);
            *b = x * g;
        }
        // Joins real -> concealed (j = 1) and concealed -> concealed: the previous frame
        // ended at gain `fade(j - 1).1`, which is `start`.
        self.crossfade_in(start);
        let mut out = Frame::empty();
        // `expected` is the first missing slot.
        out.seq = self.expected.unwrap_or(0).wrapping_add(j - 1);
        out.capture_time_us = self.last_capture_us + FRAME_US * u64::from(j);
        out.send_time_us = self.last_send_us + FRAME_US * u64::from(j);
        out.arrival_time_us = arrival_us;
        out.len = FRAME as u16;
        out.concealed = true;
        self.process_into(&mut out);
        self.push(out)
    }

    /// The join into `self.buf` from the outgoing frame (source `last_raw`, which ended at
    /// `gain`); see [`join_into`].
    fn crossfade_in(&mut self, gain: f32) {
        join_into(&mut self.buf, &self.last_raw, gain, &self.join);
    }

    /// The automatic profile, before a real frame: a switch goes to the chain as `SetProfile`
    /// (applied to this frame) and into the stats' switch log (at `now_us`, the PC clock), and
    /// a handling span sets the extra denoiser attenuation. The VAD is the previous frame's: in
    /// clean mode this frame's output is the previous frame's input (the denoiser's 10 ms), so
    /// a switch starts on the very audio whose VAD allowed it.
    fn auto_step(&mut self, now_us: u64) {
        let now = self.frames;
        let from = self.auto.current();
        if let Some(to) = self
            .auto
            .update(&self.sensor, self.report.vad, self.speech_level, now)
        {
            self.chain.command(VoiceCommand::SetProfile(to));
            if let Some(reason) = self.auto.last_reason() {
                self.stats.voice.record_auto_switch(AutoSwitch {
                    at_ms: now_us / 1_000,
                    from,
                    to,
                    reason,
                });
            }
        }
        self.chain.set_extra_atten_db(self.auto.extra_atten_db(now));
    }
    /// Runs `self.buf` through the chain into `out`'s samples and publishes the chain's gauges.
    fn process_into(&mut self, out: &mut Frame) {
        #[cfg(test)]
        self.tap.push((out.seq, self.buf));
        let t0 = Instant::now();
        self.chain.process(&mut self.buf, &mut self.report);
        self.stats.voice.set_profile(self.chain.config().profile);
        self.frames += 1;
        let saturated = to_i16(&self.buf, &mut out.samples[..FRAME]);
        let us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
        let v = &self.stats.voice;
        v.process.record(us);
        let r = &self.report;
        v.saturated
            .fetch_add(u64::from(saturated), Ordering::Relaxed);
        v.non_finite
            .fetch_add(u64::from(r.non_finite), Ordering::Relaxed);
        store_f32(&v.vad, r.vad);
        store_f32(&v.gain_db, r.gain_db);
        store_f32(&v.deesser_gr_db, r.deesser_gr_db);
        store_f32(&v.comp_gr_db, r.comp_gr_db);
        store_f32(&v.limiter_gr_db, r.limiter_gr_db);
        store_f32(&v.out_lufs_s, r.out_short_term_lufs);
    }

    /// Input-side figures of the real frame just processed (concealment frames are not input).
    fn publish_input(&mut self) {
        let r = &self.report;
        let v = &self.stats.voice;
        v.raise_in_peak(r.input.peak);
        store_f32(&v.in_rms_dbfs, lin_to_db(r.input.rms));
        v.in_clips
            .fetch_add(u64::from(r.input.clips), Ordering::Relaxed);
        if r.bypassed {
            v.bypassed.fetch_add(1, Ordering::Relaxed);
        }
        let rms = f64::from(r.input.rms);
        self.speech[self.speech_head] = SpeechSlot {
            speech: r.vad >= SPEECH_VAD,
            sum_sq: rms * rms * FRAME as f64,
            clips: r.input.clips,
        };
        self.speech_head = (self.speech_head + 1) % SPEECH_WINDOW;
        let (mut frames, mut sum_sq, mut clips) = (0u32, 0.0f64, 0u64);
        for s in self.speech.iter().filter(|s| s.speech) {
            frames += 1;
            sum_sq += s.sum_sq;
            clips += u64::from(s.clips);
        }
        let (level, ratio) = if frames == 0 {
            (f32::NAN, f32::NAN)
        } else {
            let samples = f64::from(frames) * FRAME as f64;
            (
                lin_to_db((sum_sq / samples).sqrt() as f32),
                (clips as f64 / samples) as f32,
            )
        };
        self.speech_level = level;
        store_f32(&v.speech_rms_dbfs_1s, level);
        store_f32(&v.speech_clip_ratio_1s, ratio);
    }

    /// Pushes to ring B; a full ring drops the frame and counts it in `Stats::ring_full`.
    fn push(&mut self, frame: Frame) -> usize {
        if self.output.push(frame).is_ok() {
            1
        } else {
            self.stats.ring_full.fetch_add(1, Ordering::Relaxed);
            0
        }
    }

    fn flush_marker(&mut self) -> usize {
        let Some(seq) = self.marker_pending else {
            return 0;
        };
        let mut marker = Frame::empty();
        marker.seq = seq;
        if self.output.push(marker).is_ok() {
            self.marker_pending = None;
            1
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receiver::{NetEvent, ReceiverConfig, ReceiverParts, receiver, receiver_with_voice};
    use crate::stats::AutoSwitch;
    use crate::stats::load_f32;
    use pcphonic_dsp::voice::{
        AutoReason, Biquad, Coeffs, Posture, ProfileId, VoiceConfig, db_to_lin,
    };
    use pcphonic_proto::datagram::{MicHeader, encode_mic, encode_mic_event, event_kind, posture};
    use pcphonic_proto::wire::{AudioHeader, Packet, SAMPLE_RATE, encode, encode_audio};
    use pcphonic_proto::{CODEC_PCM_I16LE, MicEvent, ModuleId, ModuleOpen};
    use rtrb::RingBuffer;
    use std::f64::consts::PI;
    use std::time::Duration;

    const FL: usize = FRAME;

    fn hand() -> VoiceConfig {
        VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        }
    }

    struct Rig {
        a: Producer<VoiceItem>,
        stage: VoiceStage,
        b: Consumer<Frame>,
        stats: Arc<Stats>,
        commands: Producer<VoiceCommand>,
    }

    /// A warmed-up stage on rings of `capacity`, fed and drained by the test directly.
    fn rig(capacity: usize) -> Rig {
        rig_with(capacity, hand())
    }

    fn rig_with(capacity: usize, cfg: VoiceConfig) -> Rig {
        let (a, input) = RingBuffer::new(capacity);
        let (output, b) = RingBuffer::new(capacity);
        let (commands, cmd) = RingBuffer::new(COMMAND_SLOTS);
        let stats = Arc::new(Stats::new());
        let mut stage = VoiceStage::new(input, output, cmd, VoiceChain::new(cfg), stats.clone());
        stage.warm_up();
        Rig {
            a,
            stage,
            b,
            stats,
            commands,
        }
    }

    fn arrival(seq: u32) -> u64 {
        u64::from(seq) * 10_000 + 7_000
    }

    /// Frame `seq` with distinctive timestamps and a 440 Hz tone at about -20 dBFS.
    fn frame(seq: u32) -> Frame {
        let mut f = Frame::empty();
        f.seq = seq;
        f.capture_time_us = u64::from(seq) * 10_000 + 11;
        f.send_time_us = u64::from(seq) * 10_000 + 222;
        f.arrival_time_us = arrival(seq);
        f.len = FL as u16;
        for (i, s) in f.samples.iter_mut().enumerate() {
            let t = (u64::from(seq) * FL as u64 + i as u64) as f64 / 48_000.0;
            *s = (3_000.0 * (2.0 * PI * 440.0 * t).sin()) as i16;
        }
        f
    }

    fn feed(r: &mut Rig, seqs: impl IntoIterator<Item = u32>) -> usize {
        let mut pushed = 0;
        for seq in seqs {
            r.a.push(VoiceItem::Frame(frame(seq))).expect("ring A");
            pushed += r.stage.run_once(arrival(seq) + 300);
        }
        pushed
    }

    fn drain(r: &mut Rig) -> Vec<Frame> {
        let mut out = Vec::new();
        while let Ok(f) = r.b.pop() {
            out.push(f);
        }
        out
    }

    fn count(a: &std::sync::atomic::AtomicU64) -> u64 {
        a.load(Ordering::Relaxed)
    }

    #[test]
    fn stage_is_send() {
        fn send<T: Send>() {}
        send::<VoiceStage>();
    }

    #[test]
    fn in_order_frames_pass_with_their_timestamps() {
        let mut r = rig(16);
        assert_eq!(feed(&mut r, 0..10), 10);
        let out = drain(&mut r);
        assert_eq!(out.len(), 10);
        for (f, seq) in out.iter().zip(0..) {
            let want = frame(seq);
            assert_eq!(f.seq, seq);
            assert_eq!(f.capture_time_us, want.capture_time_us);
            assert_eq!(f.send_time_us, want.send_time_us);
            assert_eq!(f.arrival_time_us, want.arrival_time_us);
            assert_eq!(f.len, FL as u16);
            assert!(!f.concealed);
        }
        assert!(
            out[9].pcm().iter().any(|&s| s != 0),
            "the chain's output, not silence"
        );
        let v = &r.stats.voice;
        for c in [&v.late, &v.concealed, &v.gap_resets, &v.restarts, &v.short] {
            assert_eq!(count(c), 0);
        }
        assert_eq!(r.stats.ring_full.load(Ordering::Relaxed), 0);
        assert_eq!(v.process.take().count, 10);
        let wake = v.wake.snapshot();
        assert_eq!(wake.count, 10);
        assert_eq!(wake.max_us, 300, "now - arrival");
        assert_eq!(count(&v.delay_us), 11_000);
        assert!(load_f32(&v.in_rms_dbfs) > -30.0);
        assert!(v.take_in_peak() > 0.05);
    }

    #[test]
    fn gap_of_1_3_5_pushes_k_concealed_frames() {
        for k in [1u32, 3, 5] {
            let mut r = rig(16);
            feed(&mut r, 0..10);
            drain(&mut r);
            let next = 10 + k;
            assert_eq!(feed(&mut r, [next]), k as usize + 1, "k {k}");
            let out = drain(&mut r);
            assert_eq!(out.len(), k as usize + 1);
            for (j, f) in (1..=k).zip(&out) {
                assert_eq!(f.seq, 9 + j, "k {k}");
                assert!(f.concealed);
                assert_eq!(f.len, FL as u16);
                assert_eq!(
                    f.capture_time_us,
                    frame(9).capture_time_us + 10_000 * u64::from(j)
                );
                assert_eq!(
                    f.send_time_us,
                    frame(9).send_time_us + 10_000 * u64::from(j)
                );
                assert_eq!(f.arrival_time_us, arrival(next));
            }
            let real = out[k as usize];
            assert_eq!(real.seq, next);
            assert!(!real.concealed);
            assert_eq!(real.capture_time_us, frame(next).capture_time_us);
            assert_eq!(count(&r.stats.voice.concealed), u64::from(k));
            assert_eq!(count(&r.stats.voice.gap_resets), 0);
        }
    }

    /// The same gaps through the whole receiver: the playout plays the concealment frames, so
    /// they count as lost and no silence is inserted.
    #[test]
    fn concealed_frames_count_as_lost_without_silence() {
        for k in [1u32, 3, 5] {
            let mut p = receiver_with_voice(
                ReceiverConfig {
                    target_frames: 8,
                    capacity_frames: 32,
                    ..cfg()
                },
                hand(),
            );
            p.voice.warm_up();
            let mut t = 1_000_000;
            let mut out = vec![0i16; FL];
            for seq in 0..300u32 {
                if !(100..100 + k).contains(&seq) {
                    assert_eq!(p.net.on_datagram(&audio(seq), t), NetEvent::Audio);
                }
                p.voice.run_once(t + 200);
                p.audio.fill(&mut out, t, 20_000);
                t += 10_000;
            }
            let s = &p.stats;
            assert_eq!(count(&s.voice.concealed), u64::from(k));
            assert_eq!(count(&s.lost), u64::from(k), "k {k}");
            assert_eq!(count(&s.silence_frames), 0, "k {k}");
            assert_eq!(count(&s.late), 0);
            assert!(out.iter().any(|&s| s != 0), "still playing");
        }
    }

    /// Highest playout target over 20 s of a calm stream through the whole receiver (desktop
    /// target 2), with a gap of `k` frames every 50 frames from frame 100 (`k` = 0: no loss).
    fn peak_target_with_gaps(k: u32) -> u64 {
        let mut p = receiver_with_voice(
            ReceiverConfig {
                target_frames: 2,
                capacity_frames: 32,
                ..cfg()
            },
            hand(),
        );
        p.voice.warm_up();
        let mut t = 1_000_000;
        let mut out = vec![0i16; FL];
        let mut peak = 0;
        for seq in 0..2_000u32 {
            if !(seq >= 100 && seq % 50 < k) {
                assert_eq!(p.net.on_datagram(&audio(seq), t), NetEvent::Audio);
            }
            p.voice.run_once(t + 200);
            // The device callback half a frame after the arrival.
            p.audio.fill(&mut out, t + 5_000, 20_000);
            peak = peak.max(count(&p.stats.target_frames));
            t += 10_000;
        }
        assert_eq!(
            count(&p.stats.voice.concealed),
            u64::from(k) * 38,
            "k {k}: every gap concealed"
        );
        peak
    }

    /// Spec §2.b, controller ruling R1: the stage's concealment frames are not arrivals, so a
    /// gap of 1-5 frames leaves the playout's target where the same stream without loss has it.
    #[test]
    fn concealed_frames_leave_the_playout_target_unchanged() {
        let calm = peak_target_with_gaps(0);
        for k in 1..=5 {
            assert_eq!(peak_target_with_gaps(k), calm, "gap of {k}");
        }
    }

    #[test]
    fn gap_of_6_resets_and_pushes_as_is() {
        let mut r = rig(16);
        feed(&mut r, 0..10);
        drain(&mut r);
        assert_eq!(feed(&mut r, [16]), 1);
        let out = drain(&mut r);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].seq, 16);
        assert!(!out[0].concealed);
        assert_eq!(out[0].capture_time_us, frame(16).capture_time_us);
        assert_eq!(count(&r.stats.voice.gap_resets), 1);
        assert_eq!(count(&r.stats.voice.concealed), 0);
        // The stream goes on in order from there.
        assert_eq!(feed(&mut r, 17..20), 3);
        assert_eq!(count(&r.stats.voice.gap_resets), 1);
    }

    #[test]
    fn late_and_duplicate_dropped() {
        let mut r = rig(16);
        feed(&mut r, 0..10);
        drain(&mut r);
        // A duplicate of the last frame and a late one: dropped, never processed.
        assert_eq!(feed(&mut r, [9, 5]), 0);
        assert_eq!(count(&r.stats.voice.late), 2);
        assert_eq!(feed(&mut r, [10]), 1);
        // Frame 11 is concealed when 12 reveals the gap; when it arrives after all, it is late.
        assert_eq!(feed(&mut r, [12]), 2);
        assert_eq!(feed(&mut r, [11]), 0);
        assert_eq!(count(&r.stats.voice.late), 3);
        let seqs: Vec<u32> = drain(&mut r).iter().map(|f| f.seq).collect();
        assert_eq!(seqs, [10, 11, 12]);
        assert_eq!(
            r.stats.voice.process.take().count,
            10 + 3,
            "late never processed"
        );
    }

    #[test]
    fn restart_behind_and_ahead_reanchors_and_keeps_playing() {
        let mut r = rig(64);
        feed(&mut r, 1_000..1_010);
        // 510 behind (>= 100): a restart, played at once; the next in-order frame too.
        assert_eq!(feed(&mut r, [500, 501]), 2);
        assert_eq!(count(&r.stats.voice.restarts), 1);
        // 300 ahead of the expected 502: a restart.
        assert_eq!(feed(&mut r, [802, 803]), 2);
        assert_eq!(count(&r.stats.voice.restarts), 2);
        // Far behind across the wrap, then the stream crosses u32::MAX in order.
        let w = u32::MAX - 1;
        assert_eq!(feed(&mut r, [w, w + 1, 0, 1]), 4);
        assert_eq!(count(&r.stats.voice.restarts), 3);
        // From expected 2, 100 behind across the wrap: a restart again.
        let behind = 2u32.wrapping_sub(100);
        assert_eq!(feed(&mut r, [behind, behind.wrapping_add(1)]), 2);
        assert_eq!(count(&r.stats.voice.restarts), 4);
        // 300 ahead across the wrap.
        let ahead = behind.wrapping_add(2).wrapping_add(300);
        assert_eq!(feed(&mut r, [ahead, ahead.wrapping_add(1)]), 2);
        assert_eq!(count(&r.stats.voice.restarts), 5);

        let out = drain(&mut r);
        let seqs: Vec<u32> = out.iter().map(|f| f.seq).collect();
        let mut want: Vec<u32> = (1_000..1_010).collect();
        want.extend([500, 501, 802, 803, w, w + 1, 0, 1]);
        want.extend([behind, behind.wrapping_add(1), ahead, ahead.wrapping_add(1)]);
        assert_eq!(seqs, want, "every frame keeps playing");
        assert!(out.iter().all(|f| !f.concealed));
        for c in [
            &r.stats.voice.late,
            &r.stats.voice.gap_resets,
            &r.stats.voice.concealed,
        ] {
            assert_eq!(count(c), 0);
        }
    }

    #[test]
    fn session_marker_resets_and_clears_expected() {
        let mut r = rig(16);
        feed(&mut r, 0..10);
        drain(&mut r);
        let mut marker = Frame::empty();
        marker.seq = 7;
        r.a.push(VoiceItem::Frame(marker)).expect("ring A");
        assert_eq!(r.stage.run_once(0), 1);
        // Without `expected`, a frame that would be late (3) or a jump (500) just starts over.
        assert_eq!(feed(&mut r, [3, 4]), 2);
        r.a.push(VoiceItem::Frame(marker)).expect("ring A");
        assert_eq!(feed(&mut r, [500]), 2, "marker and frame");
        let out = drain(&mut r);
        let kinds: Vec<(u32, u16)> = out.iter().map(|f| (f.seq, f.len)).collect();
        assert_eq!(
            kinds,
            [
                (7, 0),
                (3, FL as u16),
                (4, FL as u16),
                (7, 0),
                (500, FL as u16)
            ]
        );
        let v = &r.stats.voice;
        for c in [&v.late, &v.gap_resets, &v.restarts, &v.concealed] {
            assert_eq!(count(c), 0);
        }
    }

    /// Final review M8: the 1 s speech-level window starts over at a session marker, so the new
    /// session's level (the automatic profile's Far timer, the voice checks) never blends in
    /// the previous session's speech.
    #[test]
    fn session_marker_clears_the_speech_level() {
        let mut r = rig(16);
        // The 440 Hz tone reads as speech to RNNoise (see `auto_run`).
        for seq in 0..50 {
            feed(&mut r, [seq]);
            drain(&mut r);
        }
        let v = &r.stats.voice;
        assert!(load_f32(&v.speech_rms_dbfs_1s).is_finite(), "speech seen");
        assert!(r.stage.speech_level.is_finite());
        let mut marker = Frame::empty();
        marker.seq = 50;
        r.a.push(VoiceItem::Frame(marker)).expect("ring A");
        r.stage.run_once(0);
        assert!(r.stage.speech_level.is_nan());
        assert!(load_f32(&r.stats.voice.speech_rms_dbfs_1s).is_nan());
        assert!(load_f32(&r.stats.voice.speech_clip_ratio_1s).is_nan());
        // Silence in the new session: still no speech level, the old speech is gone.
        for seq in 0..10 {
            let mut f = frame(seq);
            f.samples.fill(0);
            r.a.push(VoiceItem::Frame(f)).expect("ring A");
            r.stage.run_once(arrival(seq) + 300);
            drain(&mut r);
        }
        assert!(r.stage.speech_level.is_nan());
        assert!(load_f32(&r.stats.voice.speech_rms_dbfs_1s).is_nan());
    }

    #[test]
    fn marker_waits_for_ring_b_and_audio_never_overtakes_it() {
        let mut r = rig(4);
        feed(&mut r, 0..4);
        let mut marker = Frame::empty();
        marker.seq = 9;
        r.a.push(VoiceItem::Frame(marker)).expect("ring A");
        r.a.push(VoiceItem::Frame(frame(0))).expect("ring A");
        assert_eq!(r.stage.run_once(0), 0, "ring B full");
        assert_eq!(r.stats.ring_full.load(Ordering::Relaxed), 1);
        drain(&mut r);
        assert_eq!(feed(&mut r, [1]), 2, "the marker first, then audio");
        let out = drain(&mut r);
        assert_eq!((out[0].len, out[0].seq, out[1].seq), (0, 9, 1));
    }

    #[test]
    fn short_frame_forwarded_and_counted() {
        let mut r = rig(16);
        feed(&mut r, 0..10);
        drain(&mut r);
        let mut short = frame(10);
        short.len = 240;
        r.a.push(VoiceItem::Frame(short)).expect("ring A");
        assert_eq!(r.stage.run_once(0), 1);
        let out = drain(&mut r);
        assert_eq!(out[0].len, 240);
        assert_eq!(out[0].pcm(), short.pcm(), "unprocessed");
        assert_eq!(count(&r.stats.voice.short), 1);
        // It does not move the sequence: the next real frame is still in order.
        assert_eq!(feed(&mut r, [10]), 1);
        assert_eq!(count(&r.stats.voice.concealed), 0);
        assert_eq!(count(&r.stats.voice.late), 0);
    }

    /// xorshift64 with a splitmix64-scrambled seed (the dsp fixtures' generator).
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            Self(if z == 0 { 1 } else { z })
        }

        fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.unit()
        }
    }

    /// Klatt resonator (all-pole, unity gain at DC).
    fn resonator(f_hz: f64, bw_hz: f64) -> Coeffs {
        let t = 1.0 / RATE;
        let c = -(-2.0 * PI * bw_hz * t).exp();
        let b = 2.0 * (-PI * bw_hz * t).exp() * (2.0 * PI * f_hz * t).cos();
        Coeffs {
            b0: 1.0 - b - c,
            b1: 0.0,
            b2: 0.0,
            a1: -b,
            a2: -c,
        }
    }

    /// The dsp fixtures' synthetic voice (`crates/dsp/tests/support::synth_voice`), condensed:
    /// a Rosenberg glottal pulse train (pitch 100-190 Hz with a slow contour, 1 % jitter, 3 %
    /// shimmer, a little aspiration), differentiated, through three formant resonators (one
    /// vowel per syllable), in 120-280 ms syllables and 400-900 ms pauses between phrases. About
    /// -20 dBFS RMS, as `i16`.
    fn synth_voice(frames: usize, seed: u64) -> Vec<i16> {
        const VOWELS: [[f64; 3]; 5] = [
            [730.0, 1090.0, 2440.0],
            [270.0, 2290.0, 3010.0],
            [300.0, 870.0, 2240.0],
            [530.0, 1840.0, 2480.0],
            [570.0, 840.0, 2410.0],
        ];
        const BW: [f64; 3] = [80.0, 100.0, 140.0];
        let n = frames * FL;
        let samples = |secs: f64| (secs * RATE).round() as usize;
        let mut rng = Rng::new(seed);
        let mut env = vec![0.0f64; n];
        let mut vowel_at = vec![0usize; n];
        let mut base_f0 = vec![150.0f64; n];
        let (attack, release) = (samples(0.025), samples(0.040));
        let mut t = samples(0.5);
        'phrases: while t < n {
            let syllables = 3 + (rng.unit() * 4.0) as usize;
            let f0 = rng.range(100.0, 190.0);
            for _ in 0..syllables {
                let len = samples(rng.range(0.12, 0.28));
                let vowel = (rng.unit() * VOWELS.len() as f64) as usize % VOWELS.len();
                for i in 0..len {
                    let at = t + i;
                    if at >= n {
                        break 'phrases;
                    }
                    env[at] = if i < attack {
                        0.5 * (1.0 - (PI * i as f64 / attack as f64).cos())
                    } else if i + release > len {
                        0.5 * (1.0 - (PI * (len - i) as f64 / release as f64).cos())
                    } else {
                        1.0
                    };
                    vowel_at[at] = vowel;
                    base_f0[at] = f0;
                }
                t += len + samples(rng.range(0.02, 0.06));
            }
            t += samples(rng.range(0.4, 0.9));
        }
        let mut formants: Vec<Biquad> = (0..3)
            .map(|k| Biquad::new(resonator(VOWELS[0][k], BW[k])))
            .collect();
        let mut current = 0usize;
        let (mut period, mut pos, mut amp, mut prev) = (0usize, 0usize, 1.0f64, 0.0f64);
        let mut out = vec![0.0f64; n];
        for i in 0..n {
            if pos >= period {
                let contour = 1.0 + 0.08 * (2.0 * PI * 0.7 * i as f64 / RATE).sin();
                let jitter = 1.0 + 0.01 * (rng.unit() * 2.0 - 1.0);
                let f0 = (base_f0[i] * contour * jitter).clamp(90.0, 220.0);
                period = (RATE / f0).round() as usize;
                pos = 0;
                amp = 1.0 + 0.03 * (rng.unit() * 2.0 - 1.0);
            }
            let (tp, tn, p) = (0.40 * period as f64, 0.16 * period as f64, pos as f64);
            let g = if p < tp {
                0.5 * (1.0 - (PI * p / tp).cos())
            } else if p < tp + tn {
                (PI * (p - tp) / (2.0 * tn)).cos()
            } else {
                0.0
            };
            let g = amp * g + 0.02 * (rng.unit() * 2.0 - 1.0);
            let mut s = (g - prev) as f32;
            prev = g;
            pos += 1;
            if vowel_at[i] != current && env[i] > 0.0 {
                current = vowel_at[i];
                for (k, f) in formants.iter_mut().enumerate() {
                    f.ramp_to(resonator(VOWELS[current][k], BW[k]), samples(0.010) as u32);
                }
            }
            for f in formants.iter_mut() {
                s = f.process(s);
            }
            out[i] = f64::from(s) * env[i];
        }
        let rms = (out.iter().map(|s| s * s).sum::<f64>() / n as f64).sqrt();
        let gain = 0.1 / rms.max(1e-12) * 32_768.0;
        out.iter()
            .map(|s| (s * gain).round().clamp(-32_768.0, 32_767.0) as i16)
            .collect()
    }

    /// Runs `seqs` of `pcm` (frame `seq` = `pcm[seq * 480..]`) through a fresh stage; returns
    /// the output samples and the chain's input samples, both laid out by seq.
    fn through_stage(
        cfg: VoiceConfig,
        pcm: &[i16],
        seqs: impl IntoIterator<Item = u32>,
    ) -> (Vec<i16>, Vec<f32>) {
        let mut r = rig_with(16, cfg);
        let mut out = vec![0i16; pcm.len()];
        for seq in seqs {
            let mut f = frame(seq);
            let at = seq as usize * FL;
            f.samples[..FL].copy_from_slice(&pcm[at..at + FL]);
            r.a.push(VoiceItem::Frame(f)).expect("ring A");
            r.stage.run_once(arrival(seq));
            for o in drain(&mut r) {
                let at = o.seq as usize * FL;
                out[at..at + FL].copy_from_slice(o.pcm());
            }
        }
        let mut input = vec![0.0f32; pcm.len()];
        for (seq, buf) in &r.stage.tap {
            let at = *seq as usize * FL;
            input[at..at + FL].copy_from_slice(buf);
        }
        (out, input)
    }

    /// Frames of content in the concealment tests (7 s).
    const CONTENT_FRAMES: usize = 700;

    fn frame_dbfs(pcm: &[i16], frame: usize) -> f64 {
        let x = &pcm[frame * FL..(frame + 1) * FL];
        let ms = x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / FL as f64;
        10.0 * (ms / 32_768f64.powi(2)).log10().max(-30.0)
    }

    /// Three frames to lose in turn, each inside a syllable of the voiced fixture (it and its
    /// neighbours above -25 dBFS), at least 600 ms apart, from 3.5 s on: by then the leveler
    /// has left its fast start, so a loss does not change its whole trajectory (a loss at
    /// 1.2 s, during the fast start, moved the gain by about 0.1 dB for seconds: -37 dB of
    /// peak 2 s later). Every content type loses these same frames.
    fn lost_frames(voiced: &[i16]) -> Vec<usize> {
        let mut lost = Vec::new();
        let mut f = 350;
        while lost.len() < 3 && f + 10 < CONTENT_FRAMES {
            if (f - 1..=f + 1).all(|g| frame_dbfs(voiced, g) > -25.0) {
                lost.push(f);
                f += 60;
            } else {
                f += 1;
            }
        }
        assert_eq!(lost.len(), 3, "the fixture has speech to lose: {lost:?}");
        lost
    }

    /// White noise high-passed above 3 kHz (4th order), about `rms_dbfs` RMS: fricative-like
    /// content, where a sample's slope says nothing about the next millisecond.
    fn hiss(n: usize, seed: u64, rms_dbfs: f64) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        let mut hpf = [
            Biquad::new(Coeffs::highpass(3_000.0, 0.541_2)),
            Biquad::new(Coeffs::highpass(3_000.0, 1.306_6)),
        ];
        let mut x: Vec<f64> = (0..n)
            .map(|_| {
                let mut s = (rng.unit() * 2.0 - 1.0) as f32;
                for b in &mut hpf {
                    s = b.process(s);
                }
                f64::from(s)
            })
            .collect();
        let rms = (x.iter().map(|s| s * s).sum::<f64>() / n as f64).sqrt();
        let g = 10f64.powf(rms_dbfs / 20.0) / rms.max(1e-12);
        x.iter_mut().for_each(|s| *s *= g);
        x
    }

    fn to_pcm(x: impl Iterator<Item = f64>) -> Vec<i16> {
        x.map(|s| (s * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16)
            .collect()
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Content {
        /// The dsp fixtures' synthetic voice.
        Voiced,
        /// Hiss only, -20 dBFS RMS.
        Unvoiced,
        /// The voice with hiss bursts (fricatives) of 120 ms every 300 ms at -24 dBFS, 5 ms
        /// raised-cosine edges: two of the three lost frames fall inside a burst on a vowel,
        /// one on the vowel alone.
        Mixed,
    }

    fn content(c: Content) -> Vec<i16> {
        let n = CONTENT_FRAMES * FL;
        let voice = synth_voice(CONTENT_FRAMES, 1);
        match c {
            Content::Voiced => voice,
            Content::Unvoiced => to_pcm(hiss(n, 7, -20.0).into_iter()),
            Content::Mixed => {
                let noise = hiss(n, 7, -24.0);
                let (period, on, edge) = (30 * FL, 12 * FL, 240usize);
                let env = |i: usize| {
                    let p = i % period;
                    if p >= on {
                        0.0
                    } else {
                        let d = p.min(on - p).min(edge) as f64 / edge as f64;
                        0.5 * (1.0 - (PI * d).cos())
                    }
                };
                to_pcm(
                    voice
                        .iter()
                        .zip(&noise)
                        .enumerate()
                        .map(|(i, (&v, &h))| f64::from(v) / 32_768.0 + h * env(i)),
                )
            }
        }
    }

    const CONTENTS: [Content; 3] = [Content::Voiced, Content::Unvoiced, Content::Mixed];

    struct Divergence {
        /// Largest |gapped - clean| outside the window, dB of the clean output's peak.
        outside_db: f64,
        /// Largest sample-to-sample step of the gapped output in the window (one sample of
        /// margin each side), and of the uninterrupted output anywhere.
        window_step: i32,
        content_step: i32,
        /// Largest |sample| of the chain's input over every join of the run (the [`JOIN`]
        /// samples after each boundary: real -> concealed, concealed -> concealed and
        /// concealed -> real), over the larger peak of the two real frames around the loss
        /// (`lost - 1` and `lost + run`).
        join_peak_ratio: f64,
    }

    /// `pcm` with `run` frames from `lost` missing against the same content uninterrupted
    /// (`clean`, the output), both through the stage with `cfg`, sample-aligned by seq. The
    /// window is the chain's content time of the lost frames and the two frames after them
    /// (output samples shifted by the chain's delay), plus, with the denoiser in clean mode,
    /// the frame before them: RNNoise's output for a frame is weighted by the next frame's
    /// analysis, so a change reaches back one frame.
    fn divergence(
        cfg: VoiceConfig,
        pcm: &[i16],
        clean: &[i16],
        lost: usize,
        run: usize,
    ) -> Divergence {
        let (gapped, input) = through_stage(
            cfg,
            pcm,
            (0..CONTENT_FRAMES as u32).filter(|&s| !(lost..lost + run).contains(&(s as usize))),
        );
        let delay = VoiceChain::new(cfg).latency_samples();
        let before = usize::from(cfg.denoise && !cfg.less_delay);
        let window = (lost - before) * FL + delay..(lost + run + 2) * FL + delay;
        let abs_max = |x: &[i16]| x.iter().map(|&s| i32::from(s).abs()).max().unwrap_or(0);
        let peak = f64::from(abs_max(clean).max(1));
        let outside = clean
            .iter()
            .zip(&gapped)
            .enumerate()
            .filter(|(i, _)| !window.contains(i))
            .map(|(_, (&a, &b))| (i32::from(a) - i32::from(b)).abs())
            .max()
            .unwrap_or(0);
        let step = |x: &[i16]| {
            x.windows(2)
                .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
                .max()
                .unwrap_or(0)
        };
        let frame_peak = |f: usize| f64::from(abs_max(&pcm[f * FL..(f + 1) * FL])) / 32_768.0;
        let around = frame_peak(lost - 1).max(frame_peak(lost + run));
        let join_peak = (lost..=lost + run)
            .flat_map(|f| &input[f * FL..f * FL + JOIN])
            .fold(0.0f64, |m, &s| m.max(f64::from(s.abs())));
        Divergence {
            outside_db: 20.0 * (f64::from(outside.max(1)) / peak).log10(),
            window_step: step(&gapped[window.start - 1..window.end + 1]),
            content_step: step(clean),
            join_peak_ratio: join_peak / around.max(1e-9),
        }
    }

    /// Clean mode with the denoiser (the default), without it, and "less delay".
    fn modes() -> [VoiceConfig; 3] {
        [
            hand(),
            VoiceConfig {
                denoise: false,
                ..hand()
            },
            VoiceConfig {
                less_delay: true,
                ..hand()
            },
        ]
    }

    /// §7 "Concealment content", the -40 dB half: a lost frame is one artefact, confined to the
    /// window of [`divergence`]; outside it the outputs differ by at most -40 dB of the peak.
    /// Asserted on speech (the voiced fixture, the ruled scope); printed for the unvoiced and
    /// mixed content, where the chain's own reaction to a concealed hiss reaches further (see
    /// the task report). Prints the worst value and the margin.
    #[test]
    fn concealment_content() {
        let lost_frames = lost_frames(&content(Content::Voiced));
        for c in CONTENTS {
            let pcm = content(c);
            let mut worst = f64::NEG_INFINITY;
            for cfg in modes() {
                let (clean, _) = through_stage(cfg, &pcm, 0..CONTENT_FRAMES as u32);
                for &lost in &lost_frames {
                    let d = divergence(cfg, &pcm, &clean, lost, 1);
                    println!(
                        "concealment ({c:?}, less_delay {}, denoise {}, frame {lost}): largest \
                         |delta| outside the window {:.1} dB of peak",
                        cfg.less_delay, cfg.denoise, d.outside_db
                    );
                    worst = worst.max(d.outside_db);
                }
            }
            println!(
                "concealment ({c:?}): worst {worst:.1} dB outside the window, margin {:.1} dB",
                -40.0 - worst
            );
            if c == Content::Voiced {
                assert!(worst <= -40.0, "{worst:.1} dB");
            }
        }
    }

    /// §7 "Concealment content", the step half, and the joins' level, for runs of 1, 3 and 5
    /// lost frames, on every content type and mode:
    /// - no step in the window of the output larger than the uninterrupted output's own
    ///   largest step;
    /// - no sample of the chain's input in a join larger than the larger peak of the two real
    ///   frames around the loss (`join_peak_ratio` <= 1.0).
    ///
    /// Prints the worst step multiple and join peak ratio per content type.
    #[test]
    fn concealment_has_no_step_or_peak_beyond_the_content() {
        let lost_frames = lost_frames(&content(Content::Voiced));
        let mut failures = Vec::new();
        for c in CONTENTS {
            let pcm = content(c);
            let (mut step, mut peak) = (0.0f64, 0.0f64);
            for cfg in modes() {
                let (clean, _) = through_stage(cfg, &pcm, 0..CONTENT_FRAMES as u32);
                for &lost in &lost_frames {
                    for run in [1, 3, 5] {
                        let d = divergence(cfg, &pcm, &clean, lost, run);
                        let multiple = f64::from(d.window_step) / f64::from(d.content_step.max(1));
                        step = step.max(multiple);
                        peak = peak.max(d.join_peak_ratio);
                        if multiple > 1.0 || d.join_peak_ratio > 1.0 {
                            failures.push((c, cfg.less_delay, cfg.denoise, lost, run));
                        }
                    }
                }
            }
            println!("concealment joins ({c:?}): step {step:.2}x, join peak ratio {peak:.2}x");
        }
        assert!(
            failures.is_empty(),
            "over the step or peak bound: {failures:?}"
        );
    }

    /// The concealment source before the chain: frame 1 carries the last frame's content
    /// (fading from 1 to 0.5), frame 2 is quieter (0.5 to 0), frame 3 on is silent, and the
    /// join keeps the frame's start continuous with the outgoing end.
    #[test]
    fn concealment_frames_fade_out() {
        let mut r = rig(16);
        let tone = frame(3);
        let mut raw = [0.0f32; FRAME];
        from_i16(&tone.samples[..FRAME], &mut raw);
        r.stage.last_raw = raw;
        let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
        let mut energy = Vec::new();
        for j in 1..=3 {
            let (start, end) = fade(j);
            for (i, (b, &x)) in r.stage.buf.iter_mut().zip(&raw).enumerate() {
                *b = x * (start + (end - start) * (i as f32 / FRAME as f32));
            }
            r.stage.crossfade_in(start);
            energy.push(rms(&r.stage.buf) / rms(&raw));
            if j == 1 {
                let jump = (r.stage.buf[0] - raw[FRAME - 1]).abs();
                let own = raw
                    .windows(2)
                    .map(|w| (w[1] - w[0]).abs())
                    .fold(0.0, f32::max);
                assert!(jump <= own, "join step {jump} vs the frame's own {own}");
            }
        }
        assert!((0.65..0.9).contains(&energy[0]), "{energy:?}");
        assert!((0.15..0.45).contains(&energy[1]), "{energy:?}");
        assert_eq!(energy[2], 0.0, "{energy:?}");
    }

    /// Ring B without room for a short gap's concealment: a long gap instead (no frames
    /// computed only to be dropped), and nothing counted as concealed.
    #[test]
    fn gap_without_room_in_ring_b_is_a_long_gap() {
        let mut r = rig(4);
        feed(&mut r, 0..3);
        assert_eq!(feed(&mut r, [5]), 1, "only the real frame fits");
        assert_eq!(count(&r.stats.voice.concealed), 0);
        assert_eq!(count(&r.stats.voice.gap_resets), 1);
        assert_eq!(count(&r.stats.ring_full), 0);
    }

    // ---- Through the receiver (NetSide -> ring A -> stage -> ring B -> AudioSide) ----

    fn cfg() -> ReceiverConfig {
        ReceiverConfig {
            frame_len: FL,
            target_frames: 3,
            capacity_frames: 16,
            correction_interval: 1000,
        }
    }

    fn audio(seq: u32) -> Vec<u8> {
        let h = AudioHeader {
            seq,
            capture_time_us: u64::from(seq) * 10_000,
            send_time_us: u64::from(seq) * 10_000 + 100,
            sample_rate: SAMPLE_RATE,
            samples: FL as u16,
        };
        let pcm: Vec<i16> = frame(seq).pcm().to_vec();
        let mut out = vec![0u8; 1500];
        let n = encode_audio(&h, &pcm, &mut out).expect("encode");
        out.truncate(n);
        out
    }

    /// Review Focus 1: the voice thread stalls (PC under load) while the network and the audio
    /// callback go on, and ring A fills. The overflow is counted apart, nothing blocks, one
    /// `run_once` drains the backlog, and the stream keeps playing.
    #[test]
    fn ring_a_overflow_counts_and_recovers() {
        let mut p = receiver_with_voice(cfg(), hand());
        p.voice.warm_up();
        let mut out = vec![0i16; FL];
        let mut t = 1_000_000;
        let mut seq = 0u32;
        for _ in 0..100 {
            assert_eq!(p.net.on_datagram(&audio(seq), t), NetEvent::Audio);
            assert_eq!(p.voice.run_once(t), 1);
            p.audio.fill(&mut out, t, 20_000);
            seq += 1;
            t += 10_000;
        }
        // The stage stalls for capacity + 10 frames.
        let cap = 16u32;
        for k in 0..cap + 10 {
            let ev = p.net.on_datagram(&audio(seq), t);
            assert_eq!(ev == NetEvent::Audio, k < cap, "frame {k} of the stall");
            p.audio.fill(&mut out, t, 20_000);
            seq += 1;
            t += 10_000;
        }
        assert_eq!(count(&p.stats.voice.ring_full), 10);
        assert_eq!(count(&p.stats.ring_full), 0);
        assert_eq!(
            p.voice.run_once(t),
            cap as usize,
            "one call drains the backlog"
        );
        // The audio callback takes the backlog from ring B (it holds exactly ring A's worth).
        p.audio.fill(&mut out, t, 20_000);
        t += 10_000;

        for _ in 0..100 {
            assert_eq!(p.net.on_datagram(&audio(seq), t), NetEvent::Audio);
            assert_eq!(p.voice.run_once(t), 1, "seq {seq} reaches ring B");
            p.audio.fill(&mut out, t, 20_000);
            seq += 1;
            t += 10_000;
        }
        assert_eq!(count(&p.stats.voice.ring_full), 10);
        assert_eq!(count(&p.stats.ring_full), 0, "no ring_full storm");
        assert_eq!(count(&p.stats.voice.gap_resets), 1, "the 10 dropped frames");
        assert!(out.iter().any(|&s| s != 0), "the stream keeps playing");
    }

    #[test]
    fn waker_unparks_after_push() {
        let mut p = receiver_with_voice(cfg(), hand());
        let waker = p.waker.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            waker.set(std::thread::current());
            ready_tx.send(()).expect("ready");
            let start = Instant::now();
            std::thread::park_timeout(Duration::from_secs(5));
            done_tx.send(start.elapsed()).expect("done");
        });
        ready_rx.recv().expect("ready");
        std::thread::sleep(Duration::from_millis(20));
        let pushed = Instant::now();
        assert_eq!(p.net.on_datagram(&audio(0), 0), NetEvent::Audio);
        let parked = done_rx.recv().expect("done");
        t.join().expect("thread");
        assert!(
            pushed.elapsed() < Duration::from_millis(100),
            "woke {:?} after the push (parked {parked:?})",
            pushed.elapsed()
        );
    }

    #[test]
    fn receiver_without_voice_is_unchanged() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        let mut out = vec![0i16; FL];
        let mut t = 1_000_000;
        for seq in 0..50 {
            assert_eq!(net.on_datagram(&audio(seq), t), NetEvent::Audio);
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        // The raw tone plays untouched.
        assert!(out.iter().map(|&s| i32::from(s).abs()).max().unwrap_or(0) > 2_900);
        let v = &stats.voice;
        assert_eq!(count(&v.delay_us), 0);
        assert_eq!(v.process.take().count, 0);
        assert_eq!(v.wake.snapshot().count, 0);
        for c in [&v.late, &v.concealed, &v.ring_full, &v.short, &v.saturated] {
            assert_eq!(count(c), 0);
        }
    }

    fn pong(net: &mut crate::receiver::NetSide) {
        let mut buf = [0u8; 64];
        let n = encode(
            &Packet::Pong {
                id: 0,
                t0: 0,
                t1: 2_000,
                t2: 2_050,
            },
            &mut buf,
        )
        .expect("encode");
        assert_eq!(net.on_datagram(&buf[..n], 4_050), NetEvent::Pong);
    }

    #[test]
    fn total_includes_voice_delay() {
        let mut totals = Vec::new();
        for less_delay in [None, Some(false), Some(true)] {
            let (mut net, mut audio_side, stats, mut stage) = match less_delay {
                None => {
                    let (n, a, s) = receiver(cfg());
                    (n, a, s, None)
                }
                Some(less_delay) => {
                    let p = receiver_with_voice(
                        cfg(),
                        VoiceConfig {
                            less_delay,
                            ..hand()
                        },
                    );
                    (p.net, p.audio, p.stats, Some(p.voice))
                }
            };
            if let Some(s) = stage.as_mut() {
                s.warm_up();
            }
            pong(&mut net);
            let mut out = vec![0i16; FL];
            let mut t = 1_000_000;
            for seq in 0..100 {
                // Arrival 2 ms after send, on a phone clock equal to the PC's.
                let at = u64::from(seq) * 10_000 + 2_100;
                assert_eq!(net.on_datagram(&audio(seq), at), NetEvent::Audio);
                if let Some(s) = stage.as_mut() {
                    s.run_once(at);
                }
                audio_side.fill(&mut out, t, 20_000);
                t += 10_000;
            }
            totals.push((stats.total.snapshot(), count(&stats.voice.delay_us)));
        }
        assert!(
            totals[0].0.count > 50,
            "method A recorded: {:?}",
            totals[0].0
        );
        assert_eq!(totals[0].1, 0);
        assert_eq!(totals[1].1, 11_000);
        assert_eq!(totals[2].1, 1_000);
        for (with, delay) in &totals[1..] {
            let without = totals[0].0;
            assert_eq!(with.count, without.count);
            assert_eq!(
                with.sum_us - without.sum_us,
                delay * without.count,
                "{delay}"
            );
        }
    }

    // ---- MicEvent path (3b) ----

    fn mic_open() -> ModuleOpen {
        ModuleOpen {
            module: ModuleId::Mic as u8,
            sample_rate: SAMPLE_RATE,
            samples_per_frame: FL as u16,
            codec: CODEC_PCM_I16LE,
        }
    }

    /// Frame `seq` as a phase-2 QUIC Mic datagram.
    fn quic_frame(seq: u32) -> Vec<u8> {
        let f = frame(seq);
        let h = MicHeader {
            seq,
            capture_time_us: f.capture_time_us,
            send_time_us: f.send_time_us,
            codec: CODEC_PCM_I16LE,
            samples: FL as u16,
        };
        let mut out = vec![0u8; 1500];
        let n = encode_mic(&h, f.pcm(), &mut out).expect("encode");
        out.truncate(n);
        out
    }

    fn mic_event(event_seq: u16, kind: u8, value: i16) -> Vec<u8> {
        let e = MicEvent {
            event_seq,
            capture_time_us: u64::from(event_seq) * 1_000,
            kind,
            value,
        };
        let mut out = [0u8; 64];
        let n = encode_mic_event(&e, &mut out).expect("encode");
        out[..n].to_vec()
    }

    /// A receiver with the stage and an accepted stream.
    fn streaming() -> ReceiverParts {
        let mut p = receiver_with_voice(cfg(), hand());
        p.voice.warm_up();
        assert!(p.net.start_stream(&mic_open()));
        p.voice.run_once(0);
        p
    }

    #[test]
    fn repeated_event_delivered_once() {
        let mut p = streaming();
        let ev = mic_event(0, event_kind::PROXIMITY, 1);
        assert_eq!(p.net.on_quic_datagram(&ev, 1_000), NetEvent::MicEvent);
        // The two repeats the phone sends for loss.
        assert_eq!(p.net.on_quic_datagram(&ev, 2_000), NetEvent::Ignored);
        assert_eq!(p.net.on_quic_datagram(&ev, 3_000), NetEvent::Ignored);
        assert_eq!(p.voice.run_once(4_000), 0, "events push nothing to ring B");
        assert_eq!(count(&p.stats.voice.events), 1);
        assert_eq!(count(&p.stats.ignored), 0, "repeats are not malformed");
        assert_eq!(p.voice.sensor_state().near, Some(true));
        // A repeat arriving after the stage applied it is still a repeat.
        assert_eq!(p.net.on_quic_datagram(&ev, 5_000), NetEvent::Ignored);
        p.voice.run_once(6_000);
        assert_eq!(count(&p.stats.voice.events), 1);
    }

    #[test]
    fn dedupe_window_holds_the_last_16_event_seqs() {
        let mut p = streaming();
        for s in 0..17u16 {
            let ev = mic_event(s, 200, 0);
            assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
            p.voice.run_once(0);
        }
        // Seqs 1..=16 are remembered; 0 fell out of the window.
        let again = mic_event(16, 200, 0);
        assert_eq!(p.net.on_quic_datagram(&again, 0), NetEvent::Ignored);
        let again = mic_event(1, 200, 0);
        assert_eq!(p.net.on_quic_datagram(&again, 0), NetEvent::Ignored);
        let old = mic_event(0, 200, 0);
        assert_eq!(p.net.on_quic_datagram(&old, 0), NetEvent::MicEvent);
    }

    #[test]
    fn event_reaches_stage_before_next_frame() {
        let mut p = streaming();
        for seq in 0..5 {
            let q = quic_frame(seq);
            assert_eq!(p.net.on_quic_datagram(&q, arrival(seq)), NetEvent::Audio);
            p.voice.run_once(arrival(seq) + 300);
        }
        // The phone sends the event before the next Mic frame; one wake-up handles both.
        let ev = mic_event(0, event_kind::POSTURE, i16::from(posture::LYING_STILL));
        assert_eq!(p.net.on_quic_datagram(&ev, arrival(5)), NetEvent::MicEvent);
        let q = quic_frame(5);
        assert_eq!(p.net.on_quic_datagram(&q, arrival(5)), NetEvent::Audio);
        assert_eq!(p.voice.run_once(arrival(5) + 300), 1);
        let seen = &p.voice.sensor_tap;
        let at = |seq: u32| seen.iter().find(|(s, _)| *s == seq).map(|(_, st)| *st);
        assert_eq!(at(4).and_then(|s| s.posture), None);
        assert_eq!(
            at(5).and_then(|s| s.posture),
            Some(Posture::LyingStill),
            "frame 5 is processed with the event already applied"
        );
    }

    #[test]
    fn events_without_voice_are_not_counted_ignored() {
        let (mut net, mut audio_side, stats) = receiver(cfg());
        assert!(net.start_stream(&mic_open()));
        let ev = mic_event(0, event_kind::HANDLING, 1);
        assert_eq!(net.on_quic_datagram(&ev, 0), NetEvent::Ignored);
        assert_eq!(count(&stats.ignored), 0);
        assert_eq!(count(&stats.received), 0);
        assert_eq!(count(&stats.voice.events), 0);
        assert_eq!(count(&stats.ring_full), 0);
        // Audio is unaffected.
        let mut out = vec![0i16; FL];
        let mut t = 1_000_000;
        for seq in 0..20 {
            assert_eq!(net.on_quic_datagram(&quic_frame(seq), t), NetEvent::Audio);
            audio_side.fill(&mut out, t, 20_000);
            t += 10_000;
        }
        assert!(out.iter().any(|&s| s != 0));
        assert_eq!(count(&stats.ignored), 0);
    }

    #[test]
    fn events_outside_a_stream_are_dropped_uncounted() {
        let mut p = receiver_with_voice(cfg(), hand());
        let ev = mic_event(0, event_kind::PROXIMITY, 1);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::Ignored);
        assert!(p.net.start_stream(&mic_open()));
        p.net.stop_stream();
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::Ignored);
        p.voice.run_once(0);
        assert_eq!(count(&p.stats.voice.events), 0);
        assert_eq!(count(&p.stats.ignored), 0);
    }

    #[test]
    fn malformed_event_is_counted_ignored_and_oversized_is_accepted() {
        let mut p = streaming();
        let ev = mic_event(3, event_kind::PROXIMITY, 0);
        assert_eq!(p.net.on_quic_datagram(&ev[..10], 0), NetEvent::Ignored);
        assert_eq!(count(&p.stats.ignored), 1, "truncated: malformed");
        let mut long = ev.clone();
        long.extend_from_slice(&[0x55; 32]);
        assert_eq!(p.net.on_quic_datagram(&long, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(false));
        assert_eq!(count(&p.stats.ignored), 1);
    }

    #[test]
    fn unknown_kind_or_value_reaches_the_stage_and_changes_nothing() {
        let mut p = streaming();
        for (s, (kind, value)) in [
            (200u8, 1i16),
            (event_kind::PROXIMITY, 7),
            (event_kind::POSTURE, 3),
            (event_kind::HANDLING, -1),
            (event_kind::OWN_VIBRATION, 2),
        ]
        .into_iter()
        .enumerate()
        {
            let ev = mic_event(s as u16, kind, value);
            assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        }
        p.voice.run_once(0);
        assert_eq!(count(&p.stats.voice.events), 5);
        assert_eq!(p.voice.sensor_state(), SensorState::default());
    }

    #[test]
    fn sensor_state_keeps_the_latest_per_kind() {
        let mut p = streaming();
        let events = [
            (0u16, event_kind::PROXIMITY, 1i16),
            (1, event_kind::POSTURE, i16::from(posture::HANDHELD)),
            (2, event_kind::HANDLING, 1),
            (3, event_kind::OWN_VIBRATION, 1),
            (4, event_kind::POSTURE, i16::from(posture::MOVING)),
            (5, event_kind::HANDLING, 0),
        ];
        for (s, kind, value) in events {
            p.net.on_quic_datagram(&mic_event(s, kind, value), 0);
        }
        p.voice.run_once(0);
        assert_eq!(
            p.voice.sensor_state(),
            SensorState {
                near: Some(true),
                posture: Some(Posture::Moving),
                handling: false,
                vibrating: true,
            }
        );
    }

    #[test]
    fn older_event_does_not_override_a_newer_one() {
        let mut p = streaming();
        // Event 0 (far) is lost; event 1 (near) arrives; then a late repeat of event 0.
        p.net
            .on_quic_datagram(&mic_event(1, event_kind::PROXIMITY, 1), 0);
        p.net
            .on_quic_datagram(&mic_event(0, event_kind::PROXIMITY, 0), 0);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(true));
        // Across the u16 wrap, 0 is newer than 65 535.
        let mut p = streaming();
        p.net
            .on_quic_datagram(&mic_event(65_535, event_kind::PROXIMITY, 0), 0);
        p.net
            .on_quic_datagram(&mic_event(0, event_kind::PROXIMITY, 1), 0);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(true));
    }

    /// One `event_seq` counter serves every kind: 40 000 posture events between two proximity
    /// events must not make the second proximity event look older than the first.
    #[test]
    fn a_long_run_of_other_kinds_does_not_freeze_a_kind() {
        let mut p = streaming();
        let ev = mic_event(0, event_kind::PROXIMITY, 0);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(false));
        for s in 1..=40_000u16 {
            let value = i16::from(posture::LYING_STILL);
            let ev = mic_event(s, event_kind::POSTURE, value);
            assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
            p.voice.run_once(0);
        }
        let ev = mic_event(40_001, event_kind::PROXIMITY, 1);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(true), "lifted to the ear");
        // A late repeat of a recent event (outside the 16-seq dedupe window) is still old.
        let late = mic_event(39_980, event_kind::POSTURE, i16::from(posture::MOVING));
        assert_eq!(p.net.on_quic_datagram(&late, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().posture, Some(Posture::LyingStill));
    }

    #[test]
    fn new_stream_forgets_sensor_state_and_event_seqs() {
        let mut p = streaming();
        let ev = mic_event(0, event_kind::PROXIMITY, 1);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(true));
        // A new stream (another phone, or the same one restarted) counts events from 0 again.
        assert!(p.net.start_stream(&mic_open()));
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state(), SensorState::default());
        let ev = mic_event(0, event_kind::PROXIMITY, 0);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        p.voice.run_once(0);
        assert_eq!(p.voice.sensor_state().near, Some(false));
    }

    #[test]
    fn event_dropped_by_a_full_ring_a_is_counted_and_its_repeat_delivered() {
        let mut p = streaming();
        for seq in 0..16 {
            assert_eq!(
                p.net.on_quic_datagram(&quic_frame(seq), arrival(seq)),
                NetEvent::Audio
            );
        }
        let ev = mic_event(0, event_kind::HANDLING, 1);
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::Ignored);
        assert_eq!(count(&p.stats.voice.ring_full), 1);
        assert_eq!(count(&p.stats.ignored), 0);
        p.voice.run_once(arrival(16));
        // The repeat gets through: a dropped event is not remembered as seen.
        assert_eq!(p.net.on_quic_datagram(&ev, 0), NetEvent::MicEvent);
        p.voice.run_once(arrival(16));
        assert!(p.voice.sensor_state().handling);
    }

    // ---- Automatic profile (3b) ----

    fn sensor(event_seq: u16, kind: u8, value: i16) -> VoiceItem {
        VoiceItem::Event(MicEvent {
            event_seq,
            capture_time_us: 0,
            kind,
            value,
        })
    }

    /// The phone lying still with nothing near (events 0 and 1 of a session).
    fn lying_far() -> [VoiceItem; 2] {
        [
            sensor(0, event_kind::POSTURE, i16::from(posture::LYING_STILL)),
            sensor(1, event_kind::PROXIMITY, 0),
        ]
    }

    /// Pushes `events`, then frame `seq` carrying `pcm`, and runs the stage once. Returns what
    /// the stage pushed to ring B.
    fn step(r: &mut Rig, seq: u32, pcm: &[i16], events: &[VoiceItem]) -> Vec<Frame> {
        for e in events {
            r.a.push(*e).expect("ring A");
        }
        let mut f = frame(seq);
        f.samples[..FL].copy_from_slice(pcm);
        r.a.push(VoiceItem::Frame(f)).expect("ring A");
        r.stage.run_once(arrival(seq) + 300);
        drain(r)
    }

    /// Runs `n` silent frames from `first`, with `events` (frame, event) before their frame;
    /// returns the profile in effect after each frame.
    fn run_silent(r: &mut Rig, first: u32, n: u32, events: &[(u32, VoiceItem)]) -> Vec<ProfileId> {
        run_voice(r, first, n, events, 0, &[])
    }

    /// [`run_silent`], but the frames from `voice_at` carry `voice` (whole frames).
    fn run_voice(
        r: &mut Rig,
        first: u32,
        n: u32,
        events: &[(u32, VoiceItem)],
        voice_at: u32,
        voice: &[i16],
    ) -> Vec<ProfileId> {
        let silence = [0i16; FL];
        (first..first + n)
            .map(|seq| {
                let now: Vec<VoiceItem> = events
                    .iter()
                    .filter(|(at, _)| *at == seq)
                    .map(|(_, e)| *e)
                    .collect();
                let k = seq.wrapping_sub(voice_at) as usize * FL;
                let pcm = voice.get(k..k + FL).unwrap_or(&silence);
                step(r, seq, pcm, &now);
                r.stage.profile()
            })
            .collect()
    }

    /// One second of the synthetic voice at its own level (about -20 dBFS RMS): a voice heard
    /// close, at the ear (Task 14 device run, D1: Ear needs it).
    fn close_voice() -> Vec<i16> {
        let v = synth_voice(150, 7);
        v[50 * FL..].to_vec()
    }

    fn at_frame(at: u32, events: &[VoiceItem]) -> Vec<(u32, VoiceItem)> {
        events.iter().map(|e| (at, *e)).collect()
    }

    #[test]
    fn auto_profile_follows_sensor_events() {
        let mut r = rig(16);
        r.stage.set_auto(true);
        let p = run_silent(&mut r, 0, 300, &at_frame(0, &lying_far()));
        assert_eq!(
            p.iter().position(|&x| x == ProfileId::Table),
            Some(200),
            "2 s after the phone was laid down"
        );
        assert!(p[200..].iter().all(|&x| x == ProfileId::Table));
        assert!(p[..200].iter().all(|&x| x == ProfileId::Hand));
        // Lifted to the ear.
        let to_ear = [
            sensor(2, event_kind::PROXIMITY, 1),
            sensor(3, event_kind::POSTURE, i16::from(posture::HANDHELD)),
        ];
        // Silent: near and held without a close voice may be a pocket (Task 14 device run,
        // D1), so Hand, never Ear.
        let p = run_silent(&mut r, 300, 300, &at_frame(350, &to_ear));
        assert_eq!(p.iter().position(|&x| x == ProfileId::Hand), Some(250));
        assert!(!p.contains(&ProfileId::Ear));
        // Talking at the ear: Ear, 2 s after the close voice is first heard, in a pause.
        let p = run_voice(&mut r, 600, 400, &[], 600, &close_voice());
        let at = p.iter().position(|&x| x == ProfileId::Ear).expect("Ear");
        assert!((200..=300).contains(&at), "Ear at {at}");
        assert!(p[at..].iter().all(|&x| x == ProfileId::Ear));
        assert_eq!(r.stage.chain.config().profile, ProfileId::Ear);
    }

    /// Under the automatic profile the active profile is visible: the `profile` gauge after
    /// every frame, and each switch in the log with its time, profiles and reason.
    #[test]
    fn auto_switches_are_published_in_the_stats() {
        let mut r = rig(16);
        assert_eq!(
            r.stats.voice.profile(),
            Some(ProfileId::Hand),
            "set at start"
        );
        r.stage.set_auto(true);
        // Face down on the table, then picked up to the ear, talking.
        let face_down = [
            sensor(0, event_kind::POSTURE, i16::from(posture::LYING_STILL)),
            sensor(1, event_kind::PROXIMITY, 1),
        ];
        let held = [sensor(2, event_kind::POSTURE, i16::from(posture::HANDHELD))];
        let mut events = at_frame(0, &face_down);
        events.extend(at_frame(300, &held));
        let p = run_voice(&mut r, 0, 600, &events, 300, &close_voice());
        assert_eq!(p[250], ProfileId::Table, "face down is a table");
        assert_eq!(r.stats.voice.profile(), Some(ProfileId::Ear));
        let to_ear = p.iter().position(|&x| x == ProfileId::Ear).expect("Ear");
        let to_ear = u32::try_from(to_ear).expect("small");
        assert!((500..=600).contains(&to_ear), "Ear at {to_ear}");
        let (log, total) = r.stats.voice.auto_switch_log();
        assert_eq!(total, 2);
        // `run_voice` runs frame `seq` at PC time arrival(seq) + 300 us.
        let ms = |seq: u32| (arrival(seq) + 300) / 1_000;
        assert_eq!(
            log,
            [
                AutoSwitch {
                    at_ms: ms(200),
                    from: ProfileId::Hand,
                    to: ProfileId::Table,
                    reason: AutoReason::FaceDown,
                },
                AutoSwitch {
                    at_ms: ms(to_ear),
                    from: ProfileId::Table,
                    to: ProfileId::Ear,
                    reason: AutoReason::NearAndHeld,
                },
            ]
        );
        // The user's choice is published too, and is not an automatic switch.
        r.commands
            .push(VoiceCommand::SetProfile(ProfileId::Far))
            .expect("queue");
        run_silent(&mut r, 600, 2, &[]);
        assert_eq!(r.stats.voice.profile(), Some(ProfileId::Far));
        assert_eq!(r.stats.voice.auto_switch_log().1, 2);
    }

    #[test]
    fn auto_is_off_until_asked() {
        let mut r = rig(16);
        let p = run_silent(&mut r, 0, 400, &at_frame(0, &lying_far()));
        assert!(p.iter().all(|&x| x == ProfileId::Hand));
        // "Automático": the condition has held for 4 s, so the next quiet frame switches.
        r.commands.push(VoiceCommand::SetAuto(true)).expect("queue");
        let p = run_silent(&mut r, 400, 5, &[]);
        assert_eq!(p[0], ProfileId::Table);
        // Off again: the phone goes to the ear and nothing changes.
        r.commands
            .push(VoiceCommand::SetAuto(false))
            .expect("queue");
        let to_ear = [
            sensor(2, event_kind::PROXIMITY, 1),
            sensor(3, event_kind::POSTURE, i16::from(posture::HANDHELD)),
        ];
        let p = run_silent(&mut r, 405, 400, &at_frame(410, &to_ear));
        assert!(p.iter().all(|&x| x == ProfileId::Table));
    }

    #[test]
    fn console_profile_is_the_users_choice() {
        let mut r = rig(16);
        r.stage.set_auto(true);
        r.commands
            .push(VoiceCommand::SetProfile(ProfileId::Far))
            .expect("queue");
        let p = run_silent(&mut r, 0, 600, &at_frame(0, &lying_far()));
        assert!(
            p.iter().all(|&x| x == ProfileId::Far),
            "the user's choice holds"
        );
        // The session ends (marker); the next one is automatic again.
        let mut marker = Frame::empty();
        marker.seq = 600;
        r.a.push(VoiceItem::Frame(marker)).expect("ring A");
        r.stage.run_once(arrival(600));
        drain(&mut r);
        let p = run_silent(&mut r, 601, 300, &at_frame(601, &lying_far()));
        assert_eq!(p.iter().position(|&x| x == ProfileId::Table), Some(200));
    }

    /// Handling spans (spec §8 3b.3): 10 dB more denoiser attenuation from the span's first
    /// frame until 100 ms after it ends, whatever the profile choice.
    #[test]
    fn handling_span_ducks_the_denoiser() {
        let mut r = rig(16);
        let silence = [0i16; FL];
        let mut atten = Vec::new();
        for seq in 0..80u32 {
            let events: &[VoiceItem] = match seq {
                10 => &[sensor(0, event_kind::HANDLING, 1)],
                40 => &[sensor(1, event_kind::HANDLING, 0)],
                _ => &[],
            };
            step(&mut r, seq, &silence, events);
            atten.push(r.stage.chain.denoise_atten_db());
        }
        for (seq, &a) in atten.iter().enumerate() {
            let want = if (10..50).contains(&seq) { 35.0 } else { 25.0 };
            assert_eq!(a, want, "frame {seq}");
        }
        assert_eq!(r.stage.profile(), ProfileId::Hand);
    }

    /// Largest sample-to-sample step of `x`.
    fn max_step(x: &[i16]) -> i32 {
        x.windows(2)
            .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
            .max()
            .unwrap_or(0)
    }

    /// Frames of the speech part of [`auto_switch_is_click_free`], then of the tone part.
    const SPEECH_PART: u32 = 1_200;
    const TONE_PART: u32 = 2_700;

    /// Frames where [`auto_switch_is_click_free`]'s tone gives way to a short close voice (Ear
    /// needs one, Task 14 device run D1).
    const CLOSE_BURSTS: [u32; 2] = [SPEECH_PART + 600, SPEECH_PART + 1_700];
    /// Length of each burst (the first half second of [`close_voice`]: a short phrase).
    const BURST_FRAMES: u32 = 50;

    /// What one run of [`auto_switch_is_click_free`]'s signal gave: the output by seq, and the
    /// profile and leveler gain after each frame.
    struct AutoRun {
        out: Vec<i16>,
        profiles: Vec<ProfileId>,
        gains: Vec<f32>,
    }

    /// Runs `frames` frames of [`auto_switch_is_click_free`]'s signal through a stage made with
    /// `cfg`, the automatic profile on or off, with `events` and `commands` before their frames.
    fn auto_run(
        cfg: VoiceConfig,
        auto: bool,
        frames: u32,
        events: &[(u32, VoiceItem)],
        commands: &[(u32, VoiceCommand)],
    ) -> AutoRun {
        // RNNoise reads a steady 440 Hz tone as speech (VAD 0.95-1.0 at -58 dBFS), so the VAD
        // gate would rightly hold every switch; 2 kHz reads 0.001 at any level.
        const TONE_HZ: f32 = 2_000.0;
        let voice = synth_voice(SPEECH_PART as usize, 3);
        let quiet = db_to_lin(-35.0);
        let tone_amp = db_to_lin(-58.0) * std::f32::consts::SQRT_2 * 32_768.0;
        let burst = close_voice();
        let mut r = rig_with(16, cfg);
        r.stage.set_auto(auto);
        let mut run = AutoRun {
            out: vec![0i16; frames as usize * FL],
            profiles: Vec::new(),
            gains: Vec::new(),
        };
        for seq in 0..frames {
            let now: Vec<VoiceItem> = events
                .iter()
                .filter(|(at, _)| *at == seq)
                .map(|(_, e)| *e)
                .collect();
            let mut x = [0i16; FL];
            for (i, s) in x.iter_mut().enumerate() {
                let n = seq as usize * FL + i;
                *s = if seq < SPEECH_PART {
                    (f32::from(voice[n]) * quiet).round() as i16
                } else {
                    let t = n as f32 / 48_000.0;
                    (tone_amp * (2.0 * std::f32::consts::PI * TONE_HZ * t).sin()).round() as i16
                };
            }
            if let Some(&at) = CLOSE_BURSTS
                .iter()
                .find(|&&at| (at..at + BURST_FRAMES).contains(&seq))
            {
                let k = (seq - at) as usize * FL;
                x.copy_from_slice(&burst[k..k + FL]);
            }
            for &(_, c) in commands.iter().filter(|(at, _)| *at == seq) {
                r.commands.push(c).expect("queue");
            }
            for o in step(&mut r, seq, &x, &now) {
                let at = o.seq as usize * FL;
                run.out[at..at + FL].copy_from_slice(o.pcm());
            }
            run.profiles.push(r.stage.profile());
            run.gains.push(r.stage.report.gain_db);
        }
        run
    }

    /// Spec §7 "Clicks" for the automatic profile, with the concealment test's bound: across
    /// every automatic switch, and a handling span, no sample-to-sample step of the output is
    /// larger than the signal's own largest step, in every mode.
    ///
    /// 12 s of quiet synthetic speech (-55 dBFS) with the phone lying still: Hand -> Table at
    /// 2 s, then Table -> Far after 5 s of quiet speech, both in pauses, while the leveler
    /// climbs to Far's +36 dB maximum. Then a 2 kHz tone at -58 dBFS while the phone is held
    /// near without a close voice (a pocket: Far at its maximum -> Hand, whose maximum is 6 dB
    /// lower), a half-second close voice at the ear (-> Ear: a close voice drives the gain far
    /// below every maximum, so Ear is never entered at Far's), back to the hand, onto the
    /// table, picked up from the table to the ear with a close voice (Table -> Ear, review
    /// M5), and a handling span.
    /// - On the tone, a switch's window (1.5 s, the leveler's whole ramp) is compared with the
    ///   tone's own step: the larger of the steady second before and the steady second after.
    /// - On speech, as in the concealment test, the window (50 ms: the 20 ms ramps and the
    ///   delays; no maximum is lowered there) is compared with the same window of the
    ///   uninterrupted signal: two runs that never switch, one with the profile before and one
    ///   with the profile after.
    #[test]
    fn auto_switch_is_click_free() {
        const B: u32 = SPEECH_PART;
        const END: u32 = SPEECH_PART + TONE_PART;
        const WINDOW: u32 = 150;
        const RAMPS: u32 = 5;
        let events: Vec<(u32, VoiceItem)> = [
            (0, lying_far()[0]),
            (0, lying_far()[1]),
            (B + 100, sensor(2, event_kind::PROXIMITY, 1)),
            (
                B + 100,
                sensor(3, event_kind::POSTURE, i16::from(posture::HANDHELD)),
            ),
            (B + 900, sensor(4, event_kind::PROXIMITY, 0)),
            (
                B + 1_200,
                sensor(5, event_kind::POSTURE, i16::from(posture::LYING_STILL)),
            ),
            (B + 1_700, sensor(6, event_kind::PROXIMITY, 1)),
            (
                B + 1_700,
                sensor(7, event_kind::POSTURE, i16::from(posture::HANDHELD)),
            ),
            (B + 2_400, sensor(8, event_kind::HANDLING, 1)),
            (B + 2_430, sensor(9, event_kind::HANDLING, 0)),
        ]
        .into();
        let mut worst = 0.0f64;
        for cfg in modes() {
            let run = auto_run(cfg, true, END, &events, &[]);
            let switches: Vec<(u32, ProfileId)> = (1..END)
                .filter(|&k| run.profiles[k as usize] != run.profiles[k as usize - 1])
                .map(|k| (k, run.profiles[k as usize]))
                .collect();
            let names: Vec<ProfileId> = switches.iter().map(|s| s.1).collect();
            assert_eq!(
                names,
                [
                    ProfileId::Table,
                    ProfileId::Far,
                    ProfileId::Hand,
                    ProfileId::Ear,
                    ProfileId::Hand,
                    ProfileId::Table,
                    ProfileId::Ear
                ],
                "{cfg:?}: {switches:?}"
            );
            assert!(switches[1].0 < B, "{cfg:?}: Far is reached in speech");
            // The required case: a profile at its maximum gain (Far, +36 dB) to a lower maximum
            // (Hand, +30 dB), ramped down.
            let (to_hand, _) = switches[2];
            assert_eq!(run.gains[to_hand as usize - 1], 36.0, "{cfg:?}");
            assert!(run.gains[to_hand as usize + 30] > 30.0, "{cfg:?}: ramping");
            assert_eq!(run.gains[(to_hand + WINDOW) as usize], 30.0, "{cfg:?}");
            // Ear only after the close voice, which ends before the window of the switch.
            let (to_ear, _) = switches[3];
            let burst_end = CLOSE_BURSTS[0] + BURST_FRAMES;
            assert!(to_ear > burst_end + 100, "{cfg:?}: {switches:?}");
            // Picked up from the table: straight to Ear (no Hand on the way), after the voice.
            let (picked, _) = switches[6];
            assert!(
                picked > CLOSE_BURSTS[1] + BURST_FRAMES + 100,
                "{cfg:?}: {switches:?}"
            );

            let frames =
                |out: &[i16], a: u32, b: u32| max_step(&out[a as usize * FL..b as usize * FL]);
            let mut check = |what: &str, s: u32, window: i32, own: i32| {
                let multiple = f64::from(window) / f64::from(own.max(1));
                println!("{cfg:?}: {what} at {s}: step {window}, own {own} ({multiple:.3}x)");
                worst = worst.max(multiple);
                // One LSB for the i16 rounding: the runs compared differ by less than that.
                assert!(
                    window <= own + 1,
                    "{cfg:?}: {what} at frame {s}: {window} > {own}"
                );
            };
            // On the tone: the switches, and the handling span.
            let mut on_tone: Vec<(u32, &str)> =
                switches[2..].iter().map(|s| (s.0, "switch")).collect();
            on_tone.push((B + 2_400, "handling"));
            for (s, what) in on_tone {
                let window = frames(&run.out, s - 1, s + WINDOW);
                let own =
                    frames(&run.out, s - 100, s - 1).max(frames(&run.out, s + WINDOW, s + 250));
                check(what, s, window, own);
            }
            // On speech: against the uninterrupted signal under each profile, with the same
            // history (the earlier switches at the same frames, given as the user's choice with
            // the automatic profile off): one run without this switch, and one with it made 6
            // frames earlier, so its 20 ms ramps and the 10 ms denoiser delay are over before the
            // window (review M2).
            for (n, &(s, after)) in switches[..2].iter().enumerate() {
                let earlier: Vec<(u32, VoiceCommand)> = switches[..n]
                    .iter()
                    .map(|&(at, p)| (at, VoiceCommand::SetProfile(p)))
                    .collect();
                let mut moved = earlier.clone();
                moved.push((s - 6, VoiceCommand::SetProfile(after)));
                let own = frames(
                    &auto_run(cfg, false, B, &[], &earlier).out,
                    s - 1,
                    s + RAMPS,
                )
                .max(frames(
                    &auto_run(cfg, false, B, &[], &moved).out,
                    s - 1,
                    s + RAMPS,
                ));
                let window = frames(&run.out, s - 1, s + RAMPS);
                check("switch in speech", s, window, own);
            }
        }
        println!("worst switch step: {worst:.3}x the signal's own");
    }
}
