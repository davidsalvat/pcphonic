import { describe, expect, it } from "vitest";
import type { PoseReading } from "../bridge/types";
import { fromAxisAngle, type Quat } from "./orient";
import { Predictor, SHAKE_MAX_M } from "./predict";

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

  it("uses_capture_time_not_arrival_time", () => {
    // Three samples 33 ms apart in capture time arrive together (a wifi stall).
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

  it("shake_follows_motion", () => {
    const still = new Predictor();
    const tStill = spin(still, 0, 5, 0);
    const busy = new Predictor();
    const tBusy = spin(busy, 0, 5, 1);
    let peak = 0;
    for (let ms = 0; ms < 3000; ms += 1) {
      close(still.at(tStill + (ms % 100)).shake, [0, 0, 0]);
      const s = busy.at(tBusy + ms * 0.37).shake;
      peak = Math.max(peak, length(s));
      expect(length(s)).toBeLessThanOrEqual(SHAKE_MAX_M + 1e-12);
      close(busy.at(tBusy + ms * 0.37, true).shake, [0, 0, 0]);
    }
    expect(SHAKE_MAX_M).toBeLessThanOrEqual(0.006);
    expect(peak).toBeGreaterThan(SHAKE_MAX_M * 0.3);
  });
});
