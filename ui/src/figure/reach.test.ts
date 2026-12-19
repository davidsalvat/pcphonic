import { describe, expect, it } from "vitest";
import { type ArmPose, armFromAngles, rigForHeight, solveArm, TORSO_BONES } from "./arm";
import { fromAxisAngle, mul, rotate, type Vec3 } from "./orient";
import {
  chooseReach,
  followReach,
  gripsFor,
  keyPath,
  pathDuration,
  samplePath,
  type Scene,
  sceneGoal,
} from "./reach";
import { OMEGA, springStep } from "./spring";
import { expectWithinLimits } from "./test-helpers";

const DEG = Math.PI / 180;

const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const scale = (a: Vec3, s: number): Vec3 => [a[0] * s, a[1] * s, a[2] * s];
const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);

function segDist(x: Vec3, a: Vec3, b: Vec3): number {
  const ab = sub(b, a);
  const l2 = dot(ab, ab);
  const t = l2 > 0 ? Math.max(0, Math.min(1, dot(sub(x, a), ab) / l2)) : 0;
  return len(sub(x, add(a, scale(ab, t))));
}

const ANGLES = ["elev", "azim", "humeral", "elbow", "twist", "flex", "dev"] as const;
const wrap = (a: number) => Math.atan2(Math.sin(a), Math.cos(a));

describe("spring", () => {
  it("critically_damped_and_frame_rate_independent", () => {
    // One 100 ms step equals ten 10 ms steps (exact closed form).
    const one = springStep(1, 0, 0, 0.1);
    let s: [number, number] = [1, 0];
    for (let i = 0; i < 10; i++) s = springStep(s[0], s[1], 0, 0.01);
    expect(Math.abs(one[0] - s[0])).toBeLessThan(1e-12);
    expect(Math.abs(one[1] - s[1])).toBeLessThan(1e-12);
    // Critically damped: (1 + ωt)·e^(−ωt) from rest, never past the target.
    expect(one[0]).toBeCloseTo((1 + OMEGA * 0.1) * Math.exp(-OMEGA * 0.1), 12);
    let x: [number, number] = [1, 0];
    for (let i = 0; i < 200; i++) {
      x = springStep(x[0], x[1], 0, 1 / 60);
      expect(x[0]).toBeGreaterThanOrEqual(0);
    }
  });
});

describe("reach", () => {
  const rig = rigForHeight(175);

  it("no_jump_between_frames", () => {
    const start = sceneGoal(rig, "hand");
    const target = chooseReach(rig, start, undefined, gripsFor("hand"));
    let plan = target;
    let prev: ArmPose | undefined;
    const frames = 120; // 2 s at 60 fps
    for (let i = 0; i <= frames; i++) {
      // Roll: about the screen normal (the phone's own Z), 180° over the path.
      const q = mul(start.q, fromAxisAngle([0, 0, 1], (Math.PI * i) / frames));
      plan = followReach(plan, target, 1 / 60);
      expect(plan.grip).toBe(target.grip);
      const pose = solveArm(rig, { p: start.p, q }, plan, prev);
      expectWithinLimits(pose);
      if (prev) {
        for (const k of ANGLES) {
          expect(Math.abs(wrap(pose[k] - prev[k]))).toBeLessThanOrEqual(6 * DEG);
        }
        expect(Math.abs(wrap(pose.swivel - prev.swivel))).toBeLessThanOrEqual(6 * DEG);
        expect(len(sub(pose.elbowP, prev.elbowP))).toBeLessThan(0.02);
      }
      prev = pose;
    }
  });

  it("no_jump_when_rolling_about_the_long_axis", () => {
    const start = sceneGoal(rig, "hand");
    const target = chooseReach(rig, start, undefined, gripsFor("hand"));
    let plan = target;
    let prev: ArmPose | undefined;
    for (let i = 0; i <= 120; i++) {
      const q = mul(start.q, fromAxisAngle([0, 1, 0], (Math.PI * i) / 120));
      plan = followReach(plan, target, 1 / 60);
      const pose = solveArm(rig, { p: start.p, q }, plan, prev);
      if (prev) {
        for (const k of ANGLES) expect(Math.abs(wrap(pose[k] - prev[k]))).toBeLessThanOrEqual(6 * DEG);
      }
      prev = pose;
    }
  });

  it("follow_reach_moves_swivel_continuously", () => {
    const a = chooseReach(rig, sceneGoal(rig, "hand"), undefined, ["portrait"]);
    const b = { ...a, swivel: a.swivel + 1.2 };
    let plan = a;
    for (let i = 0; i < 60; i++) {
      const next = followReach(plan, b, 1 / 60);
      expect(Math.abs(next.swivel - plan.swivel)).toBeLessThan(6 * DEG);
      plan = next;
    }
    expect(Math.abs(plan.swivel - b.swivel)).toBeLessThan(0.01);
    // A new grip blends in over time, never in one step.
    const c = { ...b, grip: "ear" as const };
    const first = followReach(plan, c, 1 / 60);
    expect(first.grip).toBe("ear");
    expect(first.mix).toBeLessThan(0.1);
  });

  const SCENES: Scene[] = ["table", "hand", "ear", "pocket"];

  function checkPath(from: Scene, to: Scene) {
    const keys = keyPath(from, to);
    expect(keys.length).toBeGreaterThanOrEqual(2);
    const T = pathDuration(keys);
    const torso = rig.body.filter((c) => TORSO_BONES.has(c.bone));
    for (let i = 0; i < 120; i++) {
      const a = samplePath(keys, (T * i) / 119);
      expectWithinLimits(a);
      const pose = armFromAngles(rig, a);
      // The elbow never above the shoulder.
      expect(pose.elbowP[1]).toBeLessThan(rig.shoulder[1]);
      // The hand never inside the torso (wrist and palm centre).
      const palm = add(pose.wristP, rotate(pose.hand, [-rig.hand.palmHalf, rig.hand.palmLen / 2, 0]));
      for (const x of [pose.wristP, palm]) {
        for (const c of torso) expect(segDist(x, c.a, c.b)).toBeGreaterThan(c.r);
      }
    }
  }

  it("desk_to_ear_stays_within_limits", () => {
    checkPath("table", "ear");
    checkPath("ear", "table");
  });

  it("every_key_path_stays_within_limits", () => {
    for (const from of SCENES) for (const to of SCENES) if (from !== to) checkPath(from, to);
  });
});
