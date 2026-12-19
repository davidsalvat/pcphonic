import { describe, expect, it } from "vitest";
import { type ArmPose, armFromAngles, planCurl, rigForHeight, settledPlan, solveArm, TORSO_BONES } from "./arm";
import { phonePoints, pushOut } from "./capsules";
import { fromAxisAngle, mul, type Quat, rotate, type Vec3 } from "./orient";
import {
  chooseReach,
  followReach,
  gripsFor,
  keyPath,
  LiveReach,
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

describe("live reach", () => {
  /** A 180° roll about the screen's normal over 3 s, back over 3 s, at 60 Hz in `scene`. */
  const rollSweep = (scene: Scene) => {
    const rig = rigForHeight(175);
    const rest = sceneGoal(rig, scene);
    const allowed = gripsFor(scene);
    const live = new LiveReach(rig, rest, allowed, 0);
    let prev: ArmPose | null = null;
    let elbow = 0;
    let wrist = 0;
    let worstResidual = 0;
    for (let i = 0; i <= 8 * 60; i++) {
      const s = i / 60;
      const a = s < 3 ? (s / 3) * Math.PI : s < 6 ? ((6 - s) / 3) * Math.PI : 0;
      const pose = live.step(rig, { p: rest.p, q: mul(rest.q, fromAxisAngle([0, 0, 1], a)) }, allowed, s * 1000, 1 / 60);
      if (prev) {
        elbow = Math.max(elbow, len(sub(pose.elbowP, prev.elbowP)));
        wrist = Math.max(wrist, len(sub(pose.wristP, prev.wristP)));
      }
      if (s > 7) worstResidual = Math.max(worstResidual, pose.residual);
      prev = pose;
    }
    return { elbow, wrist, replans: live.replans, worstResidual };
  };

  for (const scene of ["ear", "hand"] as const) {
    it(`an_upside_down_roll_keeps_the_elbow_steady_${scene}`, () => {
      const r = rollSweep(scene);
      expect(r.elbow).toBeLessThan(0.025);
      expect(r.wrist).toBeLessThan(0.03);
      expect(r.replans).toBeLessThanOrEqual(3);
      // Back upright, the hand holds the phone again.
      expect(r.worstResidual).toBeLessThan(10 * DEG);
    });
  }

  it("an_upside_down_phone_is_held_by_a_turned_grip", () => {
    const rig = rigForHeight(175);
    for (const scene of ["ear", "hand"] as const) {
      const rest = sceneGoal(rig, scene);
      const goal = { p: rest.p, q: mul(rest.q, fromAxisAngle([0, 0, 1], Math.PI)) };
      const plan = chooseReach(rig, goal, undefined, gripsFor(scene));
      expect(solveArm(rig, goal, plan).residual).toBeLessThan(10 * DEG);
    }
  });

  it("after_a_snap_the_drawn_arm_moves_on_from_where_it_was", () => {
    const rig = rigForHeight(175);
    const ear = sceneGoal(rig, "ear");
    const hand = sceneGoal(rig, "hand");
    const held = new LiveReach(rig, hand, gripsFor("hand"), 0);
    const before = held.step(rig, hand, gripsFor("hand"), 0, 1 / 60);
    // The stream snapped to a far pose: a new hold, the arm still drawn from the old one.
    const snapped = new LiveReach(rig, ear, gripsFor("ear"), 16, before, held.plan.grip, undefined, before);
    let prev = before;
    for (let i = 1; i <= 60; i++) {
      const pose = snapped.step(rig, ear, gripsFor("ear"), 16 + i * 16.7, 1 / 60);
      expect(len(sub(pose.elbowP, prev.elbowP))).toBeLessThan(0.025);
      prev = pose;
    }
    // And it gets there.
    expect(prev.residual).toBeLessThan(10 * DEG);
  });

  const finite = (p: ArmPose) =>
    [...p.elbowP, ...p.wristP, ...p.hand, p.elev, p.azim, p.humeral, p.elbow, p.twist, p.flex, p.dev].every(Number.isFinite);

  it("a_frame_with_no_time_keeps_a_still_arm", () => {
    const rig = rigForHeight(175);
    const goal = sceneGoal(rig, "hand");
    const live = new LiveReach(rig, goal, gripsFor("hand"), 0);
    const a = live.step(rig, goal, gripsFor("hand"), 0, 1 / 60);
    for (let i = 0; i < 3; i++) {
      const b = live.step(rig, goal, gripsFor("hand"), 16, 0);
      expect(finite(b)).toBe(true);
      expect(len(sub(b.wristP, a.wristP))).toBeLessThan(0.002);
    }
  });

  it("after_a_pause_the_arm_carries_on", () => {
    const rig = rigForHeight(175);
    const goal = sceneGoal(rig, "ear");
    const live = new LiveReach(rig, goal, gripsFor("ear"), 0);
    for (let i = 0; i < 30; i++) live.step(rig, goal, gripsFor("ear"), i * 16.7, 1 / 60);
    // The loop paused (Settings open): the first frame back has dt 0, then the phone moved.
    live.step(rig, goal, gripsFor("ear"), 5000, 0);
    const moved = { p: goal.p, q: mul(goal.q, fromAxisAngle([0, 0, 1], 20 * DEG)) };
    let pose = live.step(rig, moved, gripsFor("ear"), 5016, 1 / 60);
    for (let i = 2; i < 60; i++) pose = live.step(rig, moved, gripsFor("ear"), 5000 + i * 16.7, 1 / 60);
    expect(finite(pose)).toBe(true);
    expect(pose.residual).toBeLessThan(15 * DEG);
  });

  it("a_broken_pose_handed_on_is_ignored", () => {
    const rig = rigForHeight(175);
    const goal = sceneGoal(rig, "hand");
    const good = new LiveReach(rig, goal, gripsFor("hand"), 0).step(rig, goal, gripsFor("hand"), 0, 1 / 60);
    const broken: ArmPose = { ...good, elev: Number.NaN, elbowP: [Number.NaN, 0, 0], wristP: [Number.NaN, 0, 0] };
    const live = new LiveReach(rig, goal, gripsFor("hand"), 0, broken, "portrait", undefined, broken);
    let pose = live.step(rig, goal, gripsFor("hand"), 16, 1 / 60);
    for (let i = 2; i < 10; i++) pose = live.step(rig, goal, gripsFor("hand"), i * 16.7, 1 / 60);
    expect(finite(pose)).toBe(true);
    expect(pose.residual).toBeLessThan(10 * DEG);
  });

  it("re_plans_at_most_once_while_the_phone_stays_put", () => {
    const rig = rigForHeight(175);
    const rest = sceneGoal(rig, "ear");
    const allowed = gripsFor("ear");
    // Held as it was, then the phone turned where no hold reaches it, and kept there.
    const live = new LiveReach(rig, rest, allowed, 0);
    const odd = { p: rest.p, q: mul(rest.q, fromAxisAngle([1, 0, 0], 120 * DEG)) };
    for (let i = 0; i <= 20 * 60; i++) live.step(rig, odd, allowed, (i / 60) * 1000, 1 / 60);
    expect(live.replans).toBeLessThanOrEqual(1);
  });
});
