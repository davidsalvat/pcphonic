import { describe, expect, it } from "vitest";
import { type ArmPose, armFromAngles, planCurl, rigForHeight, settledPlan, solveArm, TORSO_BONES } from "./arm";
import { phonePoints, pushOut } from "./capsules";
import { fromAxisAngle, mul, type Quat, rotate, type Vec3 } from "./orient";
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
const quatAngle = (a: Quat, b: Quat) => {
  const d = Math.abs(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]);
  return 2 * Math.acos(Math.min(1, d));
};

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
    let reachable = true;
    let tracked = 0;
    const frames = 120; // 2 s at 60 fps
    for (let i = 0; i <= frames; i++) {
      // Roll: about the screen normal (the phone's own Z), 180° over the path.
      const q = mul(start.q, fromAxisAngle([0, 0, 1], (Math.PI * i) / frames));
      plan = followReach(rig, plan, target, 1 / 60);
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
      // While the plan can still hold the phone exactly (a fresh solve has no residual), the
      // followed arm keeps up with it instead of lagging toward a limit.
      reachable &&= solveArm(rig, { p: start.p, q }, plan).residual < 1e-6;
      if (reachable) {
        expect(pose.residual).toBeLessThanOrEqual(2 * DEG);
        tracked++;
      }
      prev = pose;
    }
    expect(tracked).toBeGreaterThanOrEqual(12);
    // The other way round, the joints can follow all of it: the hand really turns with the phone.
    const first = solveArm(rig, start, target);
    let last = first;
    for (let i = 1; i <= 40; i++) {
      const q = mul(start.q, fromAxisAngle([0, 0, 1], (-20 * DEG * i) / 40));
      last = solveArm(rig, { p: start.p, q }, target, last);
      expect(last.residual).toBeLessThanOrEqual(2 * DEG);
    }
    expect(quatAngle(first.hand, last.hand)).toBeGreaterThan(18 * DEG);
  });

  it("small_tilts_are_followed", () => {
    for (const scene of ["hand", "ear"] as const) {
      const goal = sceneGoal(rig, scene);
      const plan = chooseReach(rig, goal, undefined, gripsFor(scene));
      const rest = solveArm(rig, goal, plan);
      for (const axis of [[1, 0, 0], [0, 1, 0], [0, 0, 1]] as Vec3[]) {
        for (const sign of [1, -1]) {
          // ±20° about each of the phone's axes over 40 frames, one plan, the previous frame given.
          let pose = rest;
          for (let i = 1; i <= 40; i++) {
            const q = mul(goal.q, fromAxisAngle(axis, (sign * 20 * DEG * i) / 40));
            pose = solveArm(rig, { p: goal.p, q }, plan, pose);
            expect(pose.residual).toBeLessThanOrEqual(2 * DEG);
          }
          expect(quatAngle(rest.hand, pose.hand)).toBeGreaterThan(18 * DEG);
        }
      }
    }
  });

  it("no_jump_when_rolling_about_the_long_axis", () => {
    const start = sceneGoal(rig, "hand");
    const target = chooseReach(rig, start, undefined, gripsFor("hand"));
    let plan = target;
    let prev: ArmPose | undefined;
    for (let i = 0; i <= 120; i++) {
      const q = mul(start.q, fromAxisAngle([0, 1, 0], (Math.PI * i) / 120));
      plan = followReach(rig, plan, target, 1 / 60);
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
      const next = followReach(rig, plan, b, 1 / 60);
      expect(Math.abs(next.swivel - plan.swivel)).toBeLessThan(6 * DEG);
      plan = next;
    }
    expect(Math.abs(plan.swivel - b.swivel)).toBeLessThan(0.01);
    // A new grip blends in over time, never in one step.
    const c = { ...b, grip: "ear" as const };
    const first = followReach(rig, plan, c, 1 / 60);
    expect(first.grip).toBe("ear");
    expect(first.mix).toBeLessThan(0.1);
  });

  it("third_grip_mid_blend_has_no_jump", () => {
    for (const third of ["ear", "portrait"] as const) {
      // Portrait → landscape, a quarter of the way in, then a third grip (or back again).
      let plan = settledPlan("portrait", 0);
      const toLandscape = settledPlan("landscape", 0);
      for (let n = 0; n < 600 && (plan.grip !== "landscape" || !(plan.mix >= 0.26)); n++) {
        plan = followReach(rig, plan, toLandscape, 1 / 60);
      }
      expect(plan.mix).toBeLessThan(0.5);
      const target = settledPlan(third, 0);
      let before = planCurl(rig, plan);
      for (let i = 0; i < 120; i++) {
        plan = followReach(rig, plan, target, 1 / 60);
        const now = planCurl(rig, plan);
        // No more than a normal blend frame (the springs' fastest step is about 7 % of the way).
        expect(len(sub(now.phone.p, before.phone.p))).toBeLessThan(0.002);
        expect(quatAngle(now.phone.q, before.phone.q)).toBeLessThan(2 * DEG);
        before = now;
      }
      expect(plan.from).toBeNull();
      expect(planCurl(rig, plan)).toBe(rig.grips[third]);
    }
  });

  it("pocket_phone_sits_in_the_thigh", () => {
    for (const height of [175, 155, 195]) {
      const r = rigForHeight(height);
      const goal = sceneGoal(r, "pocket");
      const thigh = r.body.find((c) => c.bone === "thigh_r");
      expect(thigh).toBeDefined();
      if (!thigh) return;
      const inThigh = (v: Vec3) => segDist(add(goal.p, rotate(goal.q, v)), thigh.a, thigh.b) < thigh.r;
      // Mostly inside the leg's envelope (the trousers hide it): two thirds of the sample points
      // (all but the top edge and the camera island next to it) and 80 % of the phone's volume.
      const pts = phonePoints(r.phone);
      expect(pts.filter(inThigh).length / pts.length).toBeGreaterThanOrEqual(2 / 3);
      const { w, h, d } = r.phone;
      const grid: Vec3[] = [];
      for (let i = 0; i <= 6; i++) {
        for (let j = 0; j <= 16; j++) {
          for (let k = 0; k <= 2; k++) grid.push([(i / 6 - 0.5) * w, (j / 16 - 0.5) * h, (k / 2 - 0.5) * d]);
        }
      }
      expect(grid.filter(inThigh).length / grid.length).toBeGreaterThanOrEqual(0.8);
      // Only the top edge shows, at the pocket's opening.
      for (const v of pts.filter((p) => p[1] >= h / 2 - 1e-9 && p[2] < 0)) expect(inThigh(v)).toBe(false);
      // Along the thigh, top toward the hip, screen against the leg, inside the leg's width.
      const axis = sub(thigh.b, thigh.a);
      const along = dot(rotate(goal.q, [0, 1, 0]), axis) / len(axis);
      expect(along).toBeLessThan(-Math.cos(20 * DEG));
      const t = Math.max(0, Math.min(1, dot(sub(goal.p, thigh.a), axis) / dot(axis, axis)));
      const outward = sub(goal.p, add(thigh.a, scale(axis, t)));
      expect(dot(rotate(goal.q, [0, 0, 1]), outward) / len(outward)).toBeLessThan(-Math.cos(15 * DEG));
      for (const c of pts.map((v) => add(goal.p, rotate(goal.q, v)))) {
        const tc = Math.max(0, Math.min(1, dot(sub(c, thigh.a), axis) / dot(axis, axis)));
        expect(Math.abs(c[0] - (thigh.a[0] + axis[0] * tc))).toBeLessThan(thigh.r);
      }
      // Nothing else is in the way: the collision (without the thigh it is in) barely moves it.
      const push = pushOut(pts, r.phone, goal, r.body, new Set(["thigh_r"]));
      expect(push.clear).toBe(true);
      expect(len(push.t)).toBeLessThan(0.003);
    }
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
