import { describe, expect, it } from "vitest";
import {
  armFromAngles,
  type JointAngles,
  rigForHeight,
  settledPlan,
  solveArm,
} from "./arm";
import { fromAxisAngle, mul, type Quat, rotate, type Vec3 } from "./orient";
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

  it("canonical_hand_and_ear_have_room_to_move", () => {
    for (const scene of ["hand", "ear"] as const) {
      const goal = sceneGoal(rig, scene);
      const pose = solveArm(rig, goal, chooseReach(rig, goal, undefined, gripsFor(scene)));
      expect(pose.residual).toBeLessThan(1e-6);
      // At least 25° to the limit on the forearm and the wrist's flexion, the deviation near
      // its middle (its whole range is ±25°), the elbow clear of full flexion.
      expect(Math.abs(pose.twist)).toBeLessThanOrEqual(60 * DEG);
      expect(Math.abs(pose.flex)).toBeLessThanOrEqual(45 * DEG);
      expect(Math.abs(pose.dev)).toBeLessThanOrEqual(5 * DEG);
      expect(pose.elbow).toBeLessThanOrEqual(140 * DEG);
      // The elbow out to the side of the chest, not in front of the sternum.
      expect(pose.elbowP[0]).toBeGreaterThan(0.1);
    }
  });

  it("elbow_never_above_shoulder_near_hand_and_ear", { timeout: 60_000 }, () => {
    const r = rng(23);
    for (const scene of ["hand", "ear"] as const) {
      const base = sceneGoal(rig, scene);
      for (let i = 0; i < 300; i++) {
        // Within ±8 cm and 25° of the canonical goal.
        const p: Vec3 = [0, 1, 2].map((k) => base.p[k] + (r() * 2 - 1) * 0.08) as Vec3;
        const a: Vec3 = [r() * 2 - 1, r() * 2 - 1, r() * 2 - 1];
        const axis: Vec3 = [a[0] / len(a), a[1] / len(a), a[2] / len(a)];
        const q = mul(base.q, fromAxisAngle(axis, r() * 25 * DEG));
        const goal = { p, q };
        const pose = solveArm(rig, goal, chooseReach(rig, goal, undefined, gripsFor(scene)));
        expect(pose.elbowP[1]).toBeLessThan(rig.shoulder[1]);
        expectWithinLimits(pose);
      }
    }
  });

  it("cone_projection_is_continuous", () => {
    // A hand above the shoulder: some swivels would lift the elbow out of the shoulder
    // cone and are moved to its edge. Sweeping the plan's swivel through them frame by frame,
    // the elbow never jumps from one edge to the other (it goes round at a capped rate).
    const S = rig.shoulder;
    const goal = { p: [S[0] + 0.1, S[1] + 0.15, S[2] - 0.3] as Vec3, q: sceneGoal(rig, "hand").q };
    const moved: number[] = [];
    for (let i = 0; i < 360; i++) {
      const s = -Math.PI + (i * Math.PI) / 180;
      const pose = solveArm(rig, goal, settledPlan("portrait", s));
      if (Math.abs(Math.atan2(Math.sin(pose.swivel - s), Math.cos(pose.swivel - s))) > 1e-6) moved.push(s);
    }
    expect(moved.length).toBeGreaterThan(10);
    let prev = solveArm(rig, goal, settledPlan("portrait", moved[0] - 0.2));
    for (let s = moved[0] - 0.2; s <= moved[moved.length - 1] + 0.2; s += 0.5 * DEG) {
      const pose = solveArm(rig, goal, settledPlan("portrait", s), prev);
      // At most a few degrees of swivel per frame: a couple of centimetres at the elbow.
      expect(Math.abs(Math.atan2(Math.sin(pose.swivel - prev.swivel), Math.cos(pose.swivel - prev.swivel)))).toBeLessThan(6 * DEG);
      expect(len(sub(pose.elbowP, prev.elbowP))).toBeLessThan(0.025);
      prev = pose;
    }
  });

  it("swivel_glide_scales_with_frame_time", () => {
    // The elbow glides toward a new swivel at a fixed angular speed (about 240°/s), whatever the
    // frame rate: twice the step at 30 Hz as at 60 Hz, half at 120 Hz.
    const goal = sceneGoal(rig, "hand");
    const prev = solveArm(rig, goal, settledPlan("portrait", 0));
    const target = settledPlan("portrait", prev.swivel + 1);
    const step = (dt?: number) => {
      const pose = solveArm(rig, goal, target, prev, dt);
      return Math.abs(Math.atan2(Math.sin(pose.swivel - prev.swivel), Math.cos(pose.swivel - prev.swivel)));
    };
    expect(step()).toBeCloseTo(4 * DEG, 6);
    expect(step(1 / 60)).toBeCloseTo(4 * DEG, 6);
    expect(step(1 / 30)).toBeCloseTo(8 * DEG, 6);
    expect(step(1 / 120)).toBeCloseTo(2 * DEG, 6);
    // A long frame (a hitch) never turns the elbow by more than a quarter turn at once.
    expect(step(1)).toBeLessThanOrEqual(30 * DEG + 1e-9);
  });

  it("goal_within_limits_is_reached_exactly", () => {
    const r = rng(5);
    for (let i = 0; i < 300; i++) {
      const angles: JointAngles = {
        elev: (10 + r() * 78) * DEG,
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
