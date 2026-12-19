import { describe, expect, it } from "vitest";
import {
  armFromAngles,
  type JointAngles,
  rigForHeight,
  settledPlan,
  solveArm,
} from "./arm";
import { mul, type Quat, rotate, type Vec3 } from "./orient";
import { chooseReach, gripsFor, sceneGoal } from "./reach";
import { expectWithinLimits, randomQuat, rng } from "./test-helpers";

const DEG = Math.PI / 180;
const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);
const quatAngle = (a: Quat, b: Quat) => {
  const d = Math.abs(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]);
  return 2 * Math.acos(Math.min(1, d));
};

describe("arm", () => {
  const rig = rigForHeight(175);

  it("limits_never_exceeded", { timeout: 30_000 }, () => {
    const r = rng(11);
    const S = rig.shoulder;
    const reach = rig.upper + rig.fore + rig.hand.palmLen;
    for (let i = 0; i < 2000; i++) {
      // A reachable goal in front of the body: in front of the chest, within arm's reach.
      let p: Vec3;
      do {
        p = [S[0] + (r() - 0.6) * 0.9, S[1] + (r() - 0.65) * 0.9, -0.12 - r() * 0.6];
      } while (len(sub(p, S)) > reach * 0.95);
      const goal = { p, q: randomQuat(r) };
      // Half the goals with the chosen reach, half with any swivel at all.
      const plan = i % 2 === 0 ? chooseReach(rig, goal) : settledPlan("portrait", (r() * 2 - 1) * Math.PI);
      const pose = solveArm(rig, goal, plan);
      expectWithinLimits(pose);
      for (const n of [pose.residual, pose.gap, ...pose.hand, ...pose.wristP]) {
        expect(Number.isFinite(n)).toBe(true);
      }
    }
  });

  it("elbow_stays_below_shoulder_for_hand_and_ear", () => {
    for (const scene of ["hand", "ear"] as const) {
      const goal = sceneGoal(rig, scene);
      const plan = chooseReach(rig, goal, undefined, gripsFor(scene));
      const pose = solveArm(rig, goal, plan);
      expect(pose.elbowP[1]).toBeLessThan(rig.shoulder[1]);
      // Low and outside: below the shoulder by a clear margin, not inside the chest.
      expect(rig.shoulder[1] - pose.elbowP[1]).toBeGreaterThan(0.08);
      expectWithinLimits(pose);
      expect(pose.residual).toBeLessThan(10 * DEG);
      expect(pose.gap).toBeLessThan(0.005);
    }
  });

  it("goal_within_limits_is_reached_exactly", () => {
    const r = rng(5);
    for (let i = 0; i < 300; i++) {
      const angles: JointAngles = {
        elev: (10 + r() * 90) * DEG,
        azim: (-20 + r() * 120) * DEG,
        humeral: (-60 + r() * 120) * DEG,
        elbow: (10 + r() * 130) * DEG,
        twist: (r() * 2 - 1) * 80 * DEG,
        flex: (r() * 2 - 1) * 65 * DEG,
        dev: (r() * 2 - 1) * 22 * DEG,
      };
      const fk = armFromAngles(rig, angles);
      const curl = rig.grips.portrait;
      const goal = { p: [...fk.wristP] as Vec3, q: fk.hand };
      // The phone where the hand holds it.
      goal.p = [0, 1, 2].map((k) => fk.wristP[k] + rotate(fk.hand, curl.phone.p)[k]) as Vec3;
      goal.q = mul(fk.hand, curl.phone.q);
      const pose = solveArm(rig, goal, settledPlan("portrait", fk.swivel));
      expect(pose.residual).toBeLessThan(1e-6);
      expect(pose.gap).toBeLessThan(1e-6);
      expect(quatAngle(pose.hand, fk.hand)).toBeLessThan(1e-6);
      for (const k of ["elev", "azim", "humeral", "elbow", "twist", "flex", "dev"] as const) {
        expect(Math.abs(pose[k] - angles[k])).toBeLessThan(1e-6);
      }
    }
  });

  it("rig_scales_with_height", () => {
    const small = rigForHeight(150);
    const tall = rigForHeight(195);
    expect(tall.upper / small.upper).toBeCloseTo(195 / 150, 6);
    expect(tall.hand.palmLen).toBeGreaterThan(small.hand.palmLen);
    // Out of range heights are clamped, never NaN.
    expect(Number.isFinite(rigForHeight(Number.NaN).upper)).toBe(true);
  });
});
