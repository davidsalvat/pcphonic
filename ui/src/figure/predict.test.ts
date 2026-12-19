import { describe, expect, it } from "vitest";
import type { PoseReading } from "../bridge/types";
import { fromAxisAngle, type Quat } from "./orient";
import { Predictor, SHAKE_MAX_M, SHAKE_RAMP_MS } from "./predict";

const close = (a: readonly number[], b: readonly number[], eps = 1e-9) => {
  a.forEach((v, i) => expect(Math.abs(v - b[i])).toBeLessThan(eps));
};

function reading(seq: number, quat: Quat, motion = 0, ageUs = 0): PoseReading {
  return { seq, quat: [...quat], motion, near: false, noYaw: false, ageUs };
}

/** Constant spin about world Z at `rate` rad/s, one sample every 33 ms. */
function spin(p: Predictor, rate: number, n: number, motion = 0): number {
  let t = 1000;
  for (let i = 0; i < n; i++) {
    t = 1000 + i * 33;
    p.push(reading(i, fromAxisAngle([0, 0, 1], (rate * (t - 1000)) / 1000), motion), t);
  }
  return t;
}

const length = (v: readonly number[]) => Math.hypot(...v);

describe("Predictor", () => {
  it("before_any_sample_is_identity_and_still", () => {
    const out = new Predictor().at(5);
    close(out.q, [1, 0, 0, 0]);
    close(out.shake, [0, 0, 0]);
  });

  it("predicts_constant_spin", () => {
    const p = new Predictor();
    const last = spin(p, 2, 5);
    close(p.at(last + 50).q, fromAxisAngle([0, 0, 1], (2 * (last + 50 - 1000)) / 1000), 1e-9);
  });

  it("prediction_is_capped", () => {
    const p = new Predictor();
    const last = spin(p, 2, 5);
    close(p.at(last + 300).q, p.at(last + 100).q, 1e-12);
    close(p.at(last + 100).q, fromAxisAngle([0, 0, 1], (2 * (last + 100 - 1000)) / 1000), 1e-9);
  });

  it("uses_pc_arrival_time_not_webview_delivery_time", () => {
    // Three samples that reached the PC 33 ms apart are handed to the webview together.
    const p = new Predictor();
    const now = 2000;
    for (let i = 0; i < 3; i++) {
      const capture = now - 66 + i * 33;
      p.push(reading(i, fromAxisAngle([0, 0, 1], capture / 1000), 0, (now - capture) * 1000), now);
    }
    close(p.at(now + 20).q, fromAxisAngle([0, 0, 1], (now + 20) / 1000), 1e-9);
  });

  it("older_and_duplicate_seq_are_ignored_across_wrap", () => {
    const p = new Predictor();
    const a = fromAxisAngle([1, 0, 0], 0.3);
    p.push(reading(65535, a), 1000);
    p.push(reading(0, a), 1033); // wrapped: newer
    p.push(reading(65534, fromAxisAngle([1, 0, 0], 1.2)), 1040); // older
    p.push(reading(0, fromAxisAngle([1, 0, 0], 1.2)), 1045); // duplicate
    close(p.at(1045).q, a, 1e-12);
  });

  it("stale_pose_snaps", () => {
    const p = new Predictor();
    const last = spin(p, 2, 5);
    const fresh = fromAxisAngle([0, 1, 0], 0.8);
    const epoch = p.epoch;
    p.push(reading(5, fresh), last + 1500);
    expect(p.epoch).toBe(epoch + 1);
    close(p.at(last + 1500).q, fresh, 1e-12);
    // No velocity is carried over from before the gap.
    close(p.at(last + 1550).q, fresh, 1e-12);
  });

  it("seq_restart_after_gap_is_accepted", () => {
    const p = new Predictor();
    p.push(reading(500, fromAxisAngle([1, 0, 0], 0.3)), 1000);
    p.push(reading(501, fromAxisAngle([1, 0, 0], 0.4)), 1033);
    const epoch = p.epoch;
    const fresh = fromAxisAngle([0, 1, 0], 1.1);
    p.push(reading(0, fresh), 2533); // the phone restarted its count
    expect(p.epoch).toBe(epoch + 1);
    close(p.at(2533).q, fresh, 1e-12);
    close(p.at(2600).q, fresh, 1e-12);
  });

  it("reset_accepts_any_seq", () => {
    const p = new Predictor();
    p.push(reading(500, fromAxisAngle([1, 0, 0], 0.3)), 1000);
    p.push(reading(501, fromAxisAngle([1, 0, 0], 0.4)), 1033);
    const epoch = p.epoch;
    p.reset();
    expect(p.epoch).toBeGreaterThan(epoch);
    close(p.at(1040).q, [1, 0, 0, 0]);
    const fresh = fromAxisAngle([0, 1, 0], 1.1);
    p.push(reading(3, fresh), 1050);
    close(p.at(1050).q, fresh, 1e-12);
    close(p.at(1080).q, fresh, 1e-12);
  });

  it("close_samples_keep_the_previous_velocity", () => {
    const p = new Predictor();
    const last = spin(p, 2, 5);
    // A sample 2 ms after the last one, on the same spin.
    p.push(reading(5, fromAxisAngle([0, 0, 1], (2 * (last + 2 - 1000)) / 1000)), last + 2);
    close(p.at(last + 52).q, fromAxisAngle([0, 0, 1], (2 * (last + 52 - 1000)) / 1000), 1e-9);
  });

  it("shake_ramp_is_bounded_and_continuous", () => {
    const p = new Predictor();
    let t = spin(p, 0, 5, 0);
    for (let k = 0; k < 20; k++) p.at(t + k);
    t += 33;
    p.push(reading(5, [1, 0, 0, 0], 1), t);
    let prev = p.at(t).shake;
    for (let k = 1; k <= 300; k++) {
      const s = p.at(t + k).shake;
      const ramp = Math.min(1, k / SHAKE_RAMP_MS);
      expect(length(s)).toBeLessThanOrEqual(SHAKE_MAX_M * ramp + 1e-12);
      expect(length([s[0] - prev[0], s[1] - prev[1], s[2] - prev[2]])).toBeLessThan(0.0007);
      prev = s;
    }
    // And down again: no step to zero when motion stops.
    p.push(reading(6, [1, 0, 0, 0], 0), t + 300);
    for (let k = 301; k <= 500; k++) {
      const s = p.at(t + k).shake;
      expect(length([s[0] - prev[0], s[1] - prev[1], s[2] - prev[2]])).toBeLessThan(0.0007);
      prev = s;
    }
    close(p.at(t + 500).shake, [0, 0, 0], 1e-15);
  });

  it("shake_follows_motion", () => {
    const still = new Predictor();
    const tStill = spin(still, 0, 5, 0);
    const busy = new Predictor();
    const tBusy = spin(busy, 0, 5, 1);
    const calm = new Predictor();
    const tCalm = spin(calm, 0, 5, 1);
    let peak = 0;
    for (let ms = 0; ms < 3000; ms += 1) {
      close(still.at(tStill + (ms % 100)).shake, [0, 0, 0]);
      const s = busy.at(tBusy + ms * 0.37).shake;
      peak = Math.max(peak, length(s));
      expect(length(s)).toBeLessThanOrEqual(SHAKE_MAX_M + 1e-12);
      close(calm.at(tCalm + ms * 0.37, true).shake, [0, 0, 0]);
    }
    expect(SHAKE_MAX_M).toBeLessThanOrEqual(0.006);
    expect(peak).toBeGreaterThan(SHAKE_MAX_M * 0.3);
  });

  it("shake_ramps_after_reduced_motion_ends", () => {
    const p = new Predictor();
    const t = spin(p, 0, 5, 1);
    for (let k = 0; k <= 300; k++) close(p.at(t + k, true).shake, [0, 0, 0]);
    // Reduced motion turned off: the shake grows from nothing, it does not jump to full size.
    for (let k = 1; k <= 150; k++) {
      const s = p.at(t + 300 + k).shake;
      expect(length(s)).toBeLessThanOrEqual(SHAKE_MAX_M * Math.min(1, k / SHAKE_RAMP_MS) + 1e-12);
    }
  });
});
