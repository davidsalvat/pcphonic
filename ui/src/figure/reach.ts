// Reaches: choosing how the arm goes for the phone (once), following that choice smoothly, and
// the authored key poses between scenes (spec §7, defects 3 and 4).
//
// - `chooseReach` is the only search: the elbow swivel and the grip, by a cost (joint strain,
//   elbow low and outside the torso, continuity with the previous pose). Call it once when a
//   reach begins, never per frame.
// - `followReach` moves a plan toward a target plan with critically damped springs
//   (ω = 12 rad/s): the swivel turns and a new grip blends in; nothing switches in one frame.
// - `keyPath` gives the arm's way between two scenes as key poses in joint space (desk → lift
//   → ear or hand, the pocket, and back), so the arm never goes through impossible poses the
//   way a straight line of the phone's position would drive it. `samplePath` interpolates them
//   (monotone cubic per joint: no overshoot, so every sample stays within the limits). IK only
//   does the final fit to the live phone.

import type { Position } from "../bridge/types";
import {
  anglesOf,
  armFromAngles,
  type ArmPose,
  type ArmRig,
  type Goal,
  type JointAngles,
  LIMITS,
  type ReachPlan,
  planCurl,
  rigForHeight,
  settledPlan,
  solveArm,
  solveWith,
  TORSO_BONES,
} from "./arm";
import { GRIP_IDS, type GripId, palmCentre } from "./grip";
import type { Quat, Vec3 } from "./orient";
import { angleSpringStep, springStep } from "./spring";
import {
  add,
  clamp,
  cross,
  dot,
  fromBasis,
  len,
  mul,
  nearAngle,
  rotate,
  scale,
  sub,
  unit,
  wrapAngle,
} from "./vec";

/** The scenes of the figure (the phone's position). */
export type Scene = Position;

const DEG = Math.PI / 180;
const UP: Vec3 = [0, 1, 0];

/** A frame from its Y and Z directions (Z kept, Y made perpendicular to it). */
function frameYZ(y: Vec3, z: Vec3): Quat {
  const zz = unit(z);
  const yy = unit(sub(y, scale(zz, dot(y, zz))));
  return fromBasis(cross(yy, zz), yy, zz);
}

/** A frame from its X and Y directions (Y kept). */
function frameXY(x: Vec3, y: Vec3): Quat {
  const yy = unit(y);
  const xx = unit(sub(x, scale(yy, dot(x, yy))));
  return fromBasis(xx, yy, cross(xx, yy));
}

/**
 * Where the phone is in a scene, for the rig's person and phone: the canonical goals.
 * - `hand`: upright in front of the face, a little low and to the right, screen to the eyes.
 * - `ear`: screen against the right ear, top toward the back of the head, bottom toward the
 *   mouth, 4 mm into the head (the collision lays it on the head).
 * - `table`: flat on the desk, screen up, top away from the person.
 * - `pocket`: in the right front trouser pocket (`ArmRig.pocket`): along the thigh, screen
 *   against the leg, only the top edge out of the opening.
 * `far` has no person and no arm; it gives the table's goal.
 */
export function sceneGoal(rig: ArmRig, scene: Scene): Goal {
  const box = rig.phone;
  const k = rig.heightM / 1.75;
  switch (scene) {
    case "hand": {
      const p = add(rig.eye, scale([0.16, -0.21, -0.26], k));
      return { p, q: frameYZ(UP, sub(rig.eye, p)) };
    }
    case "ear": {
      const a = 55 * DEG;
      const top: Vec3 = [0, Math.cos(a), Math.sin(a)];
      const q = frameYZ(top, [-1, 0, 0]);
      const p = add(add(rig.ear, scale(top, -(box.h / 2 - 0.015))), [box.d / 2 - 0.004, 0, 0]);
      return { p, q };
    }
    case "pocket":
      return { p: [...rig.pocket.p], q: [...rig.pocket.q] };
    default: {
      const a = 15 * DEG;
      const q = frameYZ([-Math.sin(a), 0, -Math.cos(a)], UP);
      return { p: add(rig.deskSpot, [0, box.d / 2, 0]), q };
    }
  }
}

/** The goal that puts the hand (wrist at `w`, rotation `h`) where it is under grip `grip`. */
function handAsGoal(rig: ArmRig, w: Vec3, h: Quat, grip: GripId): Goal {
  const c = rig.grips[grip];
  return { p: add(w, rotate(h, c.phone.p)), q: mul(h, c.phone.q) };
}

/** Wrist position for a hand rotation `h` whose palm centre should be at `palm`. */
function wristFor(rig: ArmRig, h: Quat, palm: Vec3): Vec3 {
  return sub(palm, rotate(h, palmCentre(rig.hand)));
}

/** The grips that suit a scene (the renderer passes them to `chooseReach`). */
export function gripsFor(scene: Scene): readonly GripId[] {
  if (scene === "ear") return ["ear", "earTurned"];
  if (scene === "hand") return ["portrait", "landscape", "portraitTurned"];
  return ["portrait"];
}

// ---- choosing a reach -------------------------------------------------------------------

/** Cost weights of `chooseReach`. */
const W = {
  residual: 12,
  gap: 300,
  flex: 1,
  dev: 1,
  twist: 0.6,
  elev: 0.5,
  /** Elbow height above its lowest: per arm length. */
  low: 1.2,
  /** Elbow above the shoulder (strongly avoided). */
  high: 40,
  /** Elbow or forearm inside the torso (per metre of depth). */
  torso: 400,
  /** Upper arm swung behind the body. */
  behind: 6,
  /**
   * Room to move: a joint closer to its limit than `ROOM` (per that room, squared), so a pose
   * held still can follow the phone tilting either way.
   */
  room: 30,
  /** Rotation of the upper arm about its own axis (per 90°, squared). */
  humeral: 0.5,
  /** Elbow in front of the chest rather than out to the side (per 5 cm, squared). */
  inward: 2,
  /** Continuity with the previous pose: per radian of swivel, and for a different grip. */
  swivel: 0.25,
  grip: 0.3,
};
/** How close to each limit a joint can come before `W.room` applies (radians). */
const ROOM = { twist: 25 * DEG, flex: 25 * DEG, dev: 20 * DEG, elbow: 10 * DEG };
/**
 * Added to a reach that brings the elbow up to the shoulder's height (within `HIGH_CLEAR`, the
 * most the solver allows): any reach with the elbow clearly below is preferred.
 */
const ELBOW_HIGH = 1e6;
const HIGH_CLEAR = 0.01;
/** How far inside the shoulder (toward the sternum) the elbow sits before `W.inward` applies. */
const INWARD_CLEAR = 0.04;
/** The forearm's own thickness kept clear of the torso. */
const ARM_RADIUS = 0.045;

function segDist(x: Vec3, a: Vec3, b: Vec3): number {
  const ab = sub(b, a);
  const l2 = dot(ab, ab);
  const t = l2 > 0 ? clamp(dot(sub(x, a), ab) / l2, 0, 1) : 0;
  return len(sub(x, add(a, scale(ab, t))));
}

function reachCost(rig: ArmRig, pose: ArmPose, grip: GripId, prev?: ArmPose, prevGrip?: GripId): number {
  const L = LIMITS;
  const k = rig.heightM / 1.75;
  let c = W.residual * (pose.residual + pose.residual * pose.residual) + W.gap * pose.gap;
  c += W.flex * (pose.flex / L.flex) ** 2 + W.dev * (pose.dev / L.dev) ** 2;
  c += W.twist * (pose.twist / L.twist) ** 2 + W.elev * (pose.elev / L.elev) ** 2;
  const near = (x: number, lim: number, room: number) => (Math.max(0, Math.abs(x) - (lim - room)) / room) ** 2;
  c += W.room * (near(pose.twist, L.twist, ROOM.twist) + near(pose.flex, L.flex, ROOM.flex));
  c += W.room * (near(pose.dev, L.dev, ROOM.dev) + near(pose.elbow, L.elbow, ROOM.elbow));
  c += W.humeral * (pose.humeral / (90 * DEG)) ** 2;
  c += W.inward * (Math.max(0, rig.shoulder[0] - INWARD_CLEAR * k - pose.elbowP[0]) / (0.05 * k)) ** 2;
  if (pose.elbowP[1] > rig.shoulder[1] - HIGH_CLEAR) c += ELBOW_HIGH;
  const rel = (pose.elbowP[1] - rig.shoulder[1]) / rig.upper; // −1 hanging, +1 straight up
  c += W.low * (rel + 1) + W.high * Math.max(0, rel + 0.15);
  const mid = scale(add(pose.elbowP, pose.wristP), 0.5);
  for (const cap of rig.body) {
    if (!TORSO_BONES.has(cap.bone)) continue;
    for (const x of [pose.elbowP, mid]) {
      c += W.torso * Math.max(0, cap.r + ARM_RADIUS - segDist(x, cap.a, cap.b));
    }
  }
  const back = (pose.elbowP[2] - rig.shoulder[2]) / rig.upper;
  c += W.behind * Math.max(0, back - 0.25);
  if (prev) c += W.swivel * Math.abs(wrapAngle(pose.swivel - prev.swivel));
  if (prevGrip && prevGrip !== grip) c += W.grip;
  return c;
}

/** Swivels tried by the coarse scan, and wrist iterations while scanning and refining. */
const SWIVEL_STEPS = 48;
const SCAN_ITERS = 8;
const COLD_ITERS = 40;

/**
 * The elbow swivel and grip for reaching `goal`: a scan of swivels (every 7.5°) for each allowed
 * grip, refined around the best. Called once per reach; the result is followed with
 * `followReach`. `prev` (the pose when the reach starts) favours continuity; `allowed` limits
 * the grips (default: all).
 */
export function chooseReach(
  rig: ArmRig,
  goal: Goal,
  prev?: ArmPose,
  allowed: readonly GripId[] = GRIP_IDS,
  prevGrip?: GripId,
): ReachPlan {
  const search = searchReach(rig, goal, prev, allowed, prevGrip);
  for (;;) {
    const r = search.next();
    if (r.done) return r.value;
  }
}

/**
 * `chooseReach` a step at a time: it yields after each trial pose (about 200 in all), so a
 * search while the hand follows the phone can be spread over frames.
 */
export function* searchReach(
  rig: ArmRig,
  goal: Goal,
  prev?: ArmPose,
  allowed: readonly GripId[] = GRIP_IDS,
  prevGrip?: GripId,
): Generator<void, ReachPlan, void> {
  let best = settledPlan(allowed[0] ?? "portrait", 0);
  let bestCost = Number.POSITIVE_INFINITY;
  const costAt = (grip: GripId, swivel: number) => {
    const plan = settledPlan(grip, swivel);
    const pose = solveWith(rig, goal, plan, undefined, scanning ? SCAN_ITERS : COLD_ITERS);
    return reachCost(rig, pose, grip, prev, prevGrip);
  };
  let scanning = true;
  for (const grip of allowed) {
    for (let i = 0; i < SWIVEL_STEPS; i++) {
      const s = -Math.PI + (2 * Math.PI * i) / SWIVEL_STEPS;
      const c = costAt(grip, s);
      if (c < bestCost) {
        bestCost = c;
        best = settledPlan(grip, s);
      }
      yield;
    }
  }
  scanning = false;
  bestCost = costAt(best.grip, best.swivel);
  // Golden-section refinement within one coarse step either side.
  const step = (2 * Math.PI) / SWIVEL_STEPS;
  let lo = best.swivel - step;
  let hi = best.swivel + step;
  const g = (Math.sqrt(5) - 1) / 2;
  let a = hi - g * (hi - lo);
  let b = lo + g * (hi - lo);
  let fa = costAt(best.grip, a);
  let fb = costAt(best.grip, b);
  for (let i = 0; i < 24; i++) {
    yield;
    if (fa < fb) {
      hi = b;
      b = a;
      fb = fa;
      a = hi - g * (hi - lo);
      fa = costAt(best.grip, a);
    } else {
      lo = a;
      a = b;
      fa = fb;
      b = lo + g * (hi - lo);
      fb = costAt(best.grip, b);
    }
  }
  const s = (lo + hi) / 2;
  if (costAt(best.grip, s) < bestCost) best = settledPlan(best.grip, s);
  return { ...best, swivel: wrapAngle(best.swivel) };
}

/**
 * Moves `plan` toward `target` over `dt` seconds with critically damped springs (ω = 12
 * rad/s): the swivel the short way round, and a new grip blended in (`from` → `grip`, `mix`
 * 0 → 1). A new grip always starts from where the fingers are, even mid-blend (going back, or
 * on to a third grip), so the phone never moves in the hand in one frame.
 */
export function followReach(rig: ArmRig, plan: ReachPlan, target: ReachPlan, dt: number): ReachPlan {
  let { grip, from, mix, mixVel } = plan;
  if (target.grip !== grip) {
    from = planCurl(rig, plan);
    mix = 0;
    mixVel = 0;
    grip = target.grip;
  }
  const [swivel, swivelVel] = angleSpringStep(plan.swivel, plan.swivelVel, target.swivel, dt);
  if (from) {
    [mix, mixVel] = springStep(mix, mixVel, 1, dt);
    if (1 - mix < 1e-4 && Math.abs(mixVel) < 1e-3) {
      from = null;
      mix = 1;
      mixVel = 0;
    }
  }
  return { swivel, swivelVel, grip, from, mix, mixVel };
}

// ---- following the live phone ----------------------------------------------------------

/**
 * When the hand may look for a new reach while following the phone: it has stayed far from what
 * the phone needs (`residual`, `gap`) for `holdMs`, at least `coolMs` after the last look,
 * and the phone has turned `turn` since then (a phone kept still is looked at once). The new
 * reach is taken only when it costs at most `better` of the current one.
 */
const REPLAN = { residual: 20 * DEG, gap: 0.01, holdMs: 300, coolMs: 400, turn: 20 * DEG, better: 0.8 };
/**
 * The fastest the elbow and the wrist move while following the phone (m/s), where the solved
 * arm may jump: for `CAP_MS` after a snap or a new reach, and while the phone asks for a
 * hold the hand cannot keep (`REPLAN`'s residual or gap). There the arm catches up over a few
 * frames. Holding the phone, the arm is the solved one: the hand never trails the phone.
 */
const LIVE_SPEED = { elbow: 1.2, wrist: 1.6 };
const CAP_MS = 150;

/**
 * The hand following the live phone: the reach chosen when the hold starts, moved by springs
 * toward a new one only when that is clearly better (`REPLAN`), and the arm solved each frame
 * from the last (it glides, never flips).
 */
export class LiveReach {
  plan: ReachPlan;
  target: ReachPlan;
  prev: ArmPose | null = null;
  /** New reaches taken since the hold started. */
  replans = 0;
  private badSince: number | null = null;
  private shown: ArmPose | null;
  /** Until when the arm's speed is capped (after a snap or a new reach). */
  private capUntil: number;
  private search: { steps: Generator<void, ReachPlan, void>; goal: Goal; pose: ArmPose } | null = null;
  private lookedAt: number;
  /** How far the phone has turned since the last look (radians, summed frame to frame). */
  private turned = 0;
  private lastQ: Quat;

  /**
   * `initial`: the reach to start from when one is known (the end of the key-pose path that led
   * here); otherwise one is chosen for `goal` (a few milliseconds). `shown`: the arm drawn
   * until now, when this hold replaces another (a snap): the solver starts afresh, but the
   * drawn arm still moves from there at `LIVE_SPEED`.
   */
  constructor(
    rig: ArmRig,
    goal: Goal,
    allowed: readonly GripId[],
    nowMs: number,
    prev?: ArmPose,
    prevGrip?: GripId,
    initial?: ReachPlan,
    shown?: ArmPose,
  ) {
    this.shown = shown && finitePose(shown) ? shown : null;
    if (prev && !finitePose(prev)) prev = undefined;
    this.capUntil = this.shown ? nowMs + CAP_MS : -1;
    this.plan = initial ?? chooseReach(rig, goal, prev, allowed, prevGrip);
    this.target = this.plan;
    this.lookedAt = nowMs;
    this.lastQ = goal.q;
  }

  /** The arm for this frame's goal (`dt` seconds after the last). */
  step(rig: ArmRig, goal: Goal, allowed: readonly GripId[], nowMs: number, dt: number): ArmPose {
    const t = this.target;
    const settled = this.plan.grip === t.grip && this.plan.swivel === t.swivel && this.plan.from === null && this.plan.swivelVel === 0;
    if (this.prev && !settled) this.plan = followReach(rig, this.plan, t, dt);
    // A pose that went bad (it never should) is dropped: the next solve starts afresh.
    if (this.prev && !finitePose(this.prev)) this.prev = null;
    let solved = solveArm(rig, goal, this.plan, this.prev ?? undefined, dt);
    if (!finitePose(solved)) solved = solveArm(rig, goal, this.plan, undefined, dt);
    const from = this.prev ?? this.shown;
    this.shown = null;
    const holding = solved.residual <= REPLAN.residual && solved.gap <= REPLAN.gap;
    // A new reach is capped while the hand moves over to it (and `CAP_MS` at least).
    const capped = nowMs < this.capUntil || !holding || (this.replans > 0 && !settled);
    const limited = from && capped ? limitSpeed(rig, from, solved, dt) : solved;
    const pose = finitePose(limited) ? limited : solved;
    if (finitePose(pose)) this.prev = pose;
    this.turned += quatTurn(goal.q, this.lastQ);
    this.lastQ = goal.q;
    const bad = solved.residual > REPLAN.residual || solved.gap > REPLAN.gap;
    if (!bad) this.badSince = null;
    else if (this.badSince === null) this.badSince = nowMs;
    else if (
      nowMs - this.badSince > REPLAN.holdMs &&
      nowMs - this.lookedAt > REPLAN.coolMs &&
      this.turned > REPLAN.turn
    ) {
      this.lookedAt = nowMs;
      this.turned = 0;
      this.badSince = null;
      this.search = { steps: searchReach(rig, goal, pose, allowed, this.target.grip), goal, pose };
    }
    // A look in progress: a slice of it per frame (`SEARCH_STEPS`), so no frame pays for all.
    if (this.search) {
      const look = this.search;
      for (let i = 0; i < SEARCH_STEPS; i++) {
        const r = look.steps.next();
        if (!r.done) continue;
        this.search = null;
        if (clearlyBetter(rig, look.goal, this.target, r.value, look.pose)) {
          this.target = r.value;
          this.replans++;
          this.capUntil = nowMs + CAP_MS;
        }
        break;
      }
    }
    return pose;
  }
}

/**
 * `next` held to `LIVE_SPEED` from `prev` (`dt` seconds before): the joint angles part way,
 * with the solver's residual and gap (what the phone asks for, not what is drawn).
 */
function limitSpeed(rig: ArmRig, prev: ArmPose, next: ArmPose, dt: number): ArmPose {
  // No time passed (the first frame after a pause): nothing to limit against.
  if (!(dt > 0)) return next;
  const over = Math.max(
    len(sub(next.elbowP, prev.elbowP)) / (LIVE_SPEED.elbow * dt),
    len(sub(next.wristP, prev.wristP)) / (LIVE_SPEED.wrist * dt),
  );
  if (!Number.isFinite(over) || over <= 1) return next;
  let k = 1 / over;
  let pose = armFromAngles(rig, blendAngles(prev, next, k));
  // The angles move the joints nearly in proportion; once more if not.
  for (let i = 0; i < 3; i++) {
    const o = Math.max(
      len(sub(pose.elbowP, prev.elbowP)) / (LIVE_SPEED.elbow * dt),
      len(sub(pose.wristP, prev.wristP)) / (LIVE_SPEED.wrist * dt),
    );
    if (!Number.isFinite(o) || o <= 1) break;
    k /= o;
    pose = armFromAngles(rig, blendAngles(prev, next, k));
  }
  return { ...pose, residual: next.residual, gap: next.gap };
}

/** Whether every number of a pose is finite (a NaN must never be carried to the next frame). */
function finitePose(p: ArmPose): boolean {
  const n = [p.elev, p.azim, p.humeral, p.elbow, p.twist, p.flex, p.dev, ...p.elbowP, ...p.wristP, ...p.hand];
  return n.every(Number.isFinite);
}

/** Joint angles part way (`t` 0-1) from `a` to `b`, the turning ones the short way. */
export function blendAngles(a: JointAngles, b: JointAngles, t: number): JointAngles {
  const l = (x: number, y: number) => x + (y - x) * t;
  return {
    elev: l(a.elev, b.elev),
    azim: l(a.azim, nearAngle(b.azim, a.azim)),
    humeral: l(a.humeral, nearAngle(b.humeral, a.humeral)),
    elbow: l(a.elbow, b.elbow),
    twist: l(a.twist, b.twist),
    flex: l(a.flex, b.flex),
    dev: l(a.dev, b.dev),
  };
}

/** Trial poses of a look per frame (the whole search is about 200: ~12 frames). */
const SEARCH_STEPS = 16;

/** Whether reach `next` for `goal` costs clearly less than holding `current`. */
function clearlyBetter(rig: ArmRig, goal: Goal, current: ReachPlan, next: ReachPlan, pose: ArmPose): boolean {
  if (next.grip === current.grip && Math.abs(wrapAngle(next.swivel - current.swivel)) < 5 * DEG) return false;
  const cost = (p: ReachPlan) =>
    reachCost(rig, solveWith(rig, goal, settledPlan(p.grip, p.swivel), undefined, COLD_ITERS), p.grip, pose, current.grip);
  return cost(next) < REPLAN.better * cost(current);
}

/** The angle between two rotations (radians). */
function quatTurn(a: Quat, b: Quat): number {
  const d = Math.abs(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]);
  return 2 * Math.acos(Math.min(1, d));
}

// ---- key poses between scenes -----------------------------------------------------------

/** A key pose: joint angles at time `t` (seconds from the path's start). */
export interface KeyPose {
  t: number;
  angles: JointAngles;
  /** The grip holding the phone at this key (`null`: the hand is reaching or picking it). */
  grip: GripId | null;
}

type KeyName = "table" | "lift" | "hand" | "ear" | "pocket" | "pocketLift";

/** The sequence of keys from one scene to another (reversed for the way back). */
const ROUTES: Record<string, KeyName[]> = {
  "table>hand": ["table", "lift", "hand"],
  "table>ear": ["table", "lift", "ear"],
  "hand>ear": ["hand", "ear"],
  "pocket>hand": ["pocket", "pocketLift", "lift", "hand"],
  "pocket>ear": ["pocket", "pocketLift", "lift", "ear"],
  "pocket>table": ["pocket", "pocketLift", "table"],
};

function route(from: KeyName, to: KeyName): KeyName[] {
  const there = ROUTES[`${from}>${to}`];
  if (there) return there.slice();
  const back = ROUTES[`${to}>${from}`];
  return back ? back.slice().reverse() : [from, to];
}

/** The key poses of a rig, solved once (IK of authored hand and phone placements). */
function solveKeys(rig: ArmRig): Record<KeyName, { angles: JointAngles; grip: GripId | null }> {
  const k = rig.heightM / 1.75;
  const out = {} as Record<KeyName, { angles: JointAngles; grip: GripId | null }>;
  const put = (name: KeyName, goal: Goal, grip: GripId, holds: boolean) => {
    const plan = chooseReach(rig, goal, undefined, [grip]);
    out[name] = { angles: anglesOf(solveArm(rig, goal, plan)), grip: holds ? grip : null };
  };
  // Over the phone on the desk, palm down on the screen, fingers across it toward the far
  // left: ready to take the long edges.
  const table = sceneGoal(rig, "table");
  const a = 35 * DEG;
  const hTable = frameXY(UP, [-Math.sin(a), 0, -Math.cos(a)]);
  const palmTable = add(table.p, [0, rig.phone.d / 2, 0]);
  put("table", handAsGoal(rig, wristFor(rig, hTable, palmTable), hTable, "portrait"), "portrait", false);
  // Lifted toward the chest, screen turning to the face.
  const lift = add(rig.shoulder, scale([-0.04, -0.33, -0.3], k));
  put("lift", { p: lift, q: frameYZ(add(UP, [0, 0, -0.4]), sub(rig.eye, lift)) }, "portrait", true);
  put("hand", sceneGoal(rig, "hand"), "portrait", true);
  put("ear", sceneGoal(rig, "ear"), "ear", true);
  // At the pocket's opening (the phone's top edge), fingers pointing into it along the thigh
  // over the phone's back, palm toward the leg.
  const pocket = rig.pocket;
  const opening = add(pocket.p, rotate(pocket.q, [0, rig.phone.h / 2, 0]));
  const hPocket = frameXY([1, 0.5, 0], unit([-0.4, -0.75, -0.55]));
  const tip = add(opening, rotate(pocket.q, [0, -0.02 * k, -(rig.phone.d / 2 + 0.012 * k)]));
  const wPocket = sub(tip, rotate(hPocket, [0, rig.hand.palmLen + 0.05 * k, 0]));
  put("pocket", handAsGoal(rig, wPocket, hPocket, "portrait"), "portrait", false);
  // Out of the pocket, phone in hand above the thigh.
  const above = add(opening, scale([0.05, 0.15, -0.18], k));
  put("pocketLift", { p: above, q: frameYZ([0, 0.3, -1], add(sub(rig.eye, above), [0, 0, 0])) }, "portrait", true);
  return out;
}

const keyCache = new WeakMap<ArmRig, ReturnType<typeof solveKeys>>();
let defaultRig: ArmRig | null = null;

/** Joint speed used to time the keys, and the shortest and longest step between two keys. */
const KEY_SPEED = 2.4; // rad/s on the joint that moves most
const KEY_MIN_S = 0.3;
const KEY_MAX_S = 1.0;

const CHANNELS = ["elev", "azim", "humeral", "elbow", "twist", "flex", "dev"] as const;

/**
 * The arm's way from scene `from` to scene `to` as key poses in joint space, timed by how far
 * the joints move. Desk to ear or hand goes desk → lift → ear/hand; the pocket goes through a
 * lift above the thigh (then straight to the desk, or on through the chest lift to the ear or
 * hand); back is the same way reversed. `far` has no person (a cross-fade): any
 * path to or from it is the other scene's single key. The same scene gives its single key.
 * Angles that wrap (plane of elevation, humeral rotation) are unwrapped along the path.
 */
export function keyPath(from: Scene, to: Scene, rig?: ArmRig): KeyPose[] {
  const r = rig ?? (defaultRig ??= rigForHeight(175));
  let keys = keyCache.get(r);
  if (!keys) {
    keys = solveKeys(r);
    keyCache.set(r, keys);
  }
  // No person in the far scene: the path is the other scene's key alone.
  const a = from === "far" ? to : from;
  const b = to === "far" ? a : to;
  if (a === "far" || b === "far") return [];
  const names: KeyName[] = a === b ? [a] : route(a, b);
  const out: KeyPose[] = [];
  for (const name of names) {
    const k = keys[name];
    const angles = { ...k.angles };
    const last = out[out.length - 1];
    if (last) {
      angles.azim = nearAngle(angles.azim, last.angles.azim);
      angles.humeral = nearAngle(angles.humeral, last.angles.humeral);
      const move = Math.max(...CHANNELS.map((c) => Math.abs(angles[c] - last.angles[c])));
      out.push({ t: last.t + clamp(move / KEY_SPEED, KEY_MIN_S, KEY_MAX_S), angles, grip: k.grip });
    } else {
      out.push({ t: 0, angles, grip: k.grip });
    }
  }
  return out;
}

/** How long a key path lasts (seconds). */
export function pathDuration(keys: KeyPose[]): number {
  return keys.length ? keys[keys.length - 1].t : 0;
}

/**
 * The joint angles at time `t` along a key path: per joint a monotone cubic (Fritsch-Butland
 * tangents, at rest at both ends), so the motion eases in and out and never overshoots a key —
 * every sample stays between its neighbouring keys and so within the limits.
 */
export function samplePath(keys: KeyPose[], t: number): JointAngles {
  if (keys.length === 0) throw new Error("empty key path");
  if (keys.length === 1 || t <= keys[0].t) return { ...keys[0].angles };
  const n = keys.length - 1;
  if (t >= keys[n].t) return { ...keys[n].angles };
  let i = 0;
  while (i < n - 1 && t > keys[i + 1].t) i++;
  const t0 = keys[i].t;
  const h = keys[i + 1].t - t0;
  const s = clamp((t - t0) / h, 0, 1);
  const out = {} as JointAngles;
  for (const c of CHANNELS) {
    const y = keys.map((k) => k.angles[c]);
    const slope = (j: number) => (y[j + 1] - y[j]) / (keys[j + 1].t - keys[j].t);
    const tangent = (j: number) => {
      if (j === 0 || j === n) return 0;
      const d0 = slope(j - 1);
      const d1 = slope(j);
      if (d0 * d1 <= 0) return 0;
      const h0 = keys[j].t - keys[j - 1].t;
      const h1 = keys[j + 1].t - keys[j].t;
      const w1 = 2 * h1 + h0;
      const w2 = h1 + 2 * h0;
      return (w1 + w2) / (w1 / d0 + w2 / d1);
    };
    const m0 = tangent(i);
    const m1 = tangent(i + 1);
    const s2 = s * s;
    const s3 = s2 * s;
    out[c] =
      (2 * s3 - 3 * s2 + 1) * y[i] +
      (s3 - 2 * s2 + s) * h * m0 +
      (-2 * s3 + 3 * s2) * y[i + 1] +
      (s3 - s2) * h * m1;
  }
  return out;
}
