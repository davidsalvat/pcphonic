// Fills the time between pose samples (about 30 Hz) so the drawn phone moves smoothly, and adds
// the small shake the samples are too slow to see. Prediction only moves the pose forward in
// time, never more than `MAX_HORIZON_MS`; the samples themselves are used as they are.

import type { PoseReading } from "../bridge/types";
import { conj, fromAxisAngle, mul, normalize, type Quat, type Vec3 } from "./orient";

/** Never predict further than this past the newest sample. */
export const MAX_HORIZON_MS = 100;
/** A gap longer than this between samples starts over: no velocity, the new sample as is. */
export const STALE_MS = 1000;
/** Samples closer than this in capture time give no usable velocity. */
const MIN_DT_MS = 5;
/** Largest shake offset (metres), at motion 1. */
export const SHAKE_MAX_M = 0.006;

interface Sample {
  seq: number;
  q: Quat;
  /** Capture time on this PC's clock, ms. */
  t: number;
  motion: number;
}

/** A newer u16 sequence number than `last`, wrapping. */
function isNewer(seq: number, last: number): boolean {
  const d = (seq - last) & 0xffff;
  return d !== 0 && d < 0x8000;
}

// Band-limited shake: per axis, three sines between 8 and 14 Hz with fixed phases. The weights
// of each axis sum to 1/√3, so the offset vector never exceeds `SHAKE_MAX_M · motion`.
const SHAKE: ReadonlyArray<ReadonlyArray<readonly [hz: number, phase: number, weight: number]>> = [
  [
    [8.3, 0.0, 0.5],
    [10.9, 1.7, 0.3],
    [13.6, 4.1, 0.2],
  ],
  [
    [9.1, 2.3, 0.45],
    [11.7, 5.2, 0.35],
    [13.1, 0.9, 0.2],
  ],
  [
    [8.7, 3.9, 0.4],
    [12.3, 0.4, 0.35],
    [13.9, 2.8, 0.25],
  ],
];
const AXIS_SCALE = 1 / Math.sqrt(3);

function shakeAt(tMs: number, amplitude: number): Vec3 {
  const out: Vec3 = [0, 0, 0];
  if (amplitude <= 0) return out;
  const t = tMs / 1000;
  for (let axis = 0; axis < 3; axis++) {
    let sum = 0;
    for (const [hz, phase, weight] of SHAKE[axis]) {
      sum += weight * Math.sin(2 * Math.PI * hz * t + phase);
    }
    out[axis] = sum * AXIS_SCALE * amplitude;
  }
  return out;
}

/** The newest pose, predicted to `nowMs`, in the device → world frame of `PoseReading`. */
export class Predictor {
  private last: Sample | null = null;
  /** World-frame angular velocity: unit axis and rad/ms; null when unknown. */
  private velocity: { axis: Vec3; rate: number } | null = null;
  /**
   * Counts restarts (the first sample, and the first after a gap > 1 s). When it changes the
   * pose jumped without a glide, and the caller should re-zero the heading.
   */
  epoch = 0;

  /** A reading that arrived at `nowMs`; it was captured `ageUs` earlier. */
  push(r: PoseReading, nowMs: number): void {
    const sample: Sample = {
      seq: r.seq & 0xffff,
      q: normalize(r.quat),
      t: nowMs - r.ageUs / 1000,
      motion: Math.min(1, Math.max(0, Number.isFinite(r.motion) ? r.motion : 0)),
    };
    const prev = this.last;
    if (prev && !isNewer(sample.seq, prev.seq)) return;
    this.last = sample;
    if (!prev || sample.t - prev.t > STALE_MS) {
      this.velocity = null;
      this.epoch++;
      return;
    }
    const dt = sample.t - prev.t;
    if (dt < MIN_DT_MS) {
      this.velocity = null;
      return;
    }
    // World-frame step from the previous sample to this one, the short way round.
    let d = mul(sample.q, conj(prev.q));
    if (d[0] < 0) d = [-d[0], -d[1], -d[2], -d[3]];
    const s = Math.hypot(d[1], d[2], d[3]);
    if (s < 1e-12) {
      this.velocity = null;
      return;
    }
    const angle = 2 * Math.atan2(s, d[0]);
    this.velocity = { axis: [d[1] / s, d[2] / s, d[3] / s], rate: angle / dt };
  }

  /** The pose at `nowMs`, and the shake offset in scene metres (zero if `reducedMotion`). */
  at(nowMs: number, reducedMotion = false): { q: Quat; shake: Vec3 } {
    const last = this.last;
    if (!last) return { q: [1, 0, 0, 0], shake: [0, 0, 0] };
    const ahead = nowMs - last.t;
    let q = last.q;
    if (this.velocity && ahead > 0) {
      const h = Math.min(ahead, MAX_HORIZON_MS);
      q = mul(fromAxisAngle(this.velocity.axis, this.velocity.rate * h), last.q);
    }
    const fresh = ahead <= STALE_MS;
    const amplitude = reducedMotion || !fresh ? 0 : SHAKE_MAX_M * last.motion;
    return { q: [...q], shake: shakeAt(nowMs, amplitude) };
  }
}
