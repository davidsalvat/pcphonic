// The right arm holding the phone: analytic two-bone IK, a forearm twist and a two-axis wrist,
// every joint inside its limits (spec §7). Pure maths on plain arrays; no search here.
//
// The phone's pose (the sensor's, as-is) is the goal; the hand is wherever the grip puts it
// relative to the phone. When the goal needs more than the joints allow, the arm stops at its
// limits and reports what is left over (`residual`, `gap`); the phone is never turned or moved
// to fit the arm (spec §7: the body adapts to the phone, never the other way round).
//
// Scene: Y up, metres, the person seated facing −Z (the desk and the computer at −Z, the camera
// behind at +Z), so the person's right is +X.
//
// Joints and their frames (all world rotations; local axes in brackets):
// - Upper arm `upper` [Y along the bone, shoulder to elbow; X the elbow's hinge axis; Z = X×Y,
//   the side the forearm folds toward]. Its direction is given by `elev` (0 hanging straight
//   down, 90° horizontal, the shoulder's comfort cone is elev ≤ 110°, and the solver keeps it at
//   most 90° so the elbow is never above the shoulder) and `azim` (the plane of
//   elevation: 0 out to the side, 90° straight ahead); `humeral` is its axial rotation measured
//   from the hanging frame carried along the shortest arc (hanging, humeral 0 folds the forearm
//   straight forward).
// - Elbow `elbow`: flexion about the upper arm's X, 0 straight to 150°.
// - Forearm `fore` = upper·Rx(elbow)·Ry(twist): `twist` is pronation (−) / supination (+) about
//   the forearm's Y; 0 is the handshake position (palm facing the body, thumb up when the
//   forearm points forward). Limit ±85°.
// - Wrist `hand` = fore·swing(flex, dev), hand frame as in grip.ts [Y fingers, −X palm, Z
//   thumb]: `flex` (+ toward the palm, − extension, ±70°) about Z and `dev` (+ radial, toward
//   the thumb, − ulnar, ±25°) about X. The swing has no twist of its own (the wrist cannot
//   turn); its direction is (−tan flex, 1, tan dev) normalised.
//
// `swivel` is the elbow's angle about the shoulder→wrist axis: 0 puts the elbow toward
// `SWIVEL_REF` (down, out and back), the natural place of a relaxed elbow. It is chosen once
// per reach (`chooseReach`) and moved only by springs (`followReach`).

import type { Capsule } from "./capsules";
import { blendCurl, type FingerCurl, fitGrips, type GripId, handForHeight, type HandDims, XIAOMI_14T_PRO } from "./grip";
import type { Quat, Vec3 } from "./orient";
import type { PhoneBox } from "./phone";
import {
  add,
  clamp,
  conj,
  cross,
  dot,
  fromBasis,
  fromTo,
  len,
  logQuat,
  mul,
  nearAngle,
  normalize,
  quatAngle,
  rotate,
  rotX,
  rotY,
  scale,
  sub,
  unit,
  wrapAngle,
} from "./vec";

const DEG = Math.PI / 180;

/** Joint limits (radians). The elbow is 0 to `elbow`; the others are ± the value. */
export const LIMITS = {
  flex: 70 * DEG,
  dev: 25 * DEG,
  twist: 85 * DEG,
  elbow: 150 * DEG,
  /** Shoulder comfort cone: the upper arm at most this far from hanging straight down. */
  elev: 110 * DEG,
} as const;

/** A goal: the phone's centre and orientation in the scene. */
export interface Goal {
  p: Vec3;
  q: Quat;
}

/** The arm's joint angles (radians), the joint space of key poses. */
export interface JointAngles {
  elev: number;
  azim: number;
  humeral: number;
  elbow: number;
  twist: number;
  flex: number;
  dev: number;
}

/** A solved arm. Rotations are world rotations of each bone's frame (see the header). */
export interface ArmPose extends JointAngles {
  /** The shoulder girdle (clavicle), kept at rest: the shoulder joint stays at `rig.shoulder`. */
  shoulder: Quat;
  upper: Quat;
  fore: Quat;
  hand: Quat;
  elbowP: Vec3;
  wristP: Vec3;
  /** The elbow swivel actually used (the plan's, moved only if the shoulder cone required it). */
  swivel: number;
  /**
   * The orientation the joints could not give: the angle (radians) between the hand the grip
   * needs to hold the phone as the sensor reports it and the hand the solver produced. 0 when
   * the goal is within the limits. The renderer draws the phone at its true pose regardless and
   * lets the fingers absorb a small residual, or the hand follow imperfectly when it is large.
   */
  residual: number;
  /**
   * The position left over (metres): how far the phone, held by the solved hand, would be from
   * the goal (out of reach, or the shoulder cone moved the arm).
   */
  gap: number;
  /** Twist, flex and deviation before the limits, unwrapped for continuity between frames. */
  raw: [number, number, number];
}

/** What a reach keeps from frame to frame: chosen once, then moved by springs. */
export interface ReachPlan {
  swivel: number;
  grip: GripId;
  /**
   * While a new grip blends in: the curl the fingers had when it began (whatever blend they
   * were in), and progress `mix` (0-1) from it to `grip`.
   */
  from: FingerCurl | null;
  mix: number;
  swivelVel: number;
  mixVel: number;
}

/** A plan at rest on a grip and swivel. */
export function settledPlan(grip: GripId, swivel: number): ReachPlan {
  return { swivel, grip, from: null, mix: 1, swivelVel: 0, mixVel: 0 };
}

/** The bones of `ArmRig.body` that make up the torso (the hand and elbow stay out of them). */
export const TORSO_BONES: ReadonlySet<string> = new Set(["chest", "belly", "pelvis", "neck"]);

/**
 * Everything the solver needs about the person, as plain data. `rigForHeight` derives it from a
 * height with standard proportions; the renderer may build one from the model's bones instead.
 */
export interface ArmRig {
  heightM: number;
  /** The holding arm. The phone is always in the right hand. */
  side: "right";
  /** The shoulder joint (glenohumeral centre). */
  shoulder: Vec3;
  /** Shoulder to elbow, elbow to wrist (joint centres). */
  upper: number;
  fore: number;
  hand: HandDims;
  /** The phone held (its size), and the grips fitted to this hand and phone (`fitGrips`). */
  phone: PhoneBox;
  grips: Record<GripId, FingerCurl>;
  /** Body capsules in the scene: chest, belly, pelvis, neck, head, both thighs. */
  body: Capsule[];
  head: { c: Vec3; r: number };
  /** Between the eyes, and the right ear's opening (on the head's surface). */
  eye: Vec3;
  ear: Vec3;
  /** The desk top's height and where the phone lies on it (its centre on the surface). */
  deskY: number;
  deskSpot: Vec3;
  /**
   * The phone in the right front trouser pocket: on the thigh's upper front, along it, screen
   * against the leg, mostly inside the leg's envelope with only the top edge out of the opening
   * (the renderer hides what is inside the trousers and leaves the thigh out of the collision).
   */
  pocket: Goal;
}

const REF_HEIGHT_CM = 175;

function capsule(bone: string, a: Vec3, b: Vec3, r: number): Capsule {
  return { bone, a: [...a], b: [...b], r, aLocal: [...a], bLocal: [...b] };
}

/**
 * A seated person `heightCm` tall (clamped to 120-220; not finite → 175) with standard
 * anthropometric ratios (upper arm ≈ 0.186 H, forearm ≈ 0.146 H shoulder-to-wrist split,
 * sitting shoulder height ≈ 0.33 H over the seat), on a 0.74 m desk. The grips are fitted to
 * the hand and `box` (the Xiaomi 14T Pro by default).
 */
export function rigForHeight(heightCm: number, box: PhoneBox = XIAOMI_14T_PRO): ArmRig {
  const cm = Number.isFinite(heightCm) ? clamp(heightCm, 120, 220) : REF_HEIGHT_CM;
  const k = cm / REF_HEIGHT_CM;
  const v = (x: number, y: number, z: number): Vec3 => [x * k, y * k, z * k];
  const hand = handForHeight(cm / 100);
  const head = { c: v(0, 1.235, -0.02), r: 0.08 * k };
  const deskY = 0.74;
  const thigh = capsule("thigh_r", v(0.09, 0.54, 0), v(0.1, 0.54, -0.42), 0.075 * k);
  return {
    heightM: cm / 100,
    side: "right",
    shoulder: v(0.175, 1.02, 0),
    upper: 0.32 * k,
    fore: 0.255 * k,
    hand,
    phone: { ...box },
    grips: fitGrips(hand, box),
    body: [
      capsule("chest", v(-0.05, 0.95, 0), v(0.05, 0.95, 0), 0.115 * k),
      capsule("belly", v(-0.05, 0.74, 0), v(0.05, 0.74, 0), 0.12 * k),
      capsule("pelvis", v(-0.08, 0.57, 0.02), v(0.08, 0.57, 0.02), 0.11 * k),
      capsule("neck", v(0, 1.05, 0), v(0, 1.13, -0.01), 0.055 * k),
      capsule("head", head.c, head.c, head.r),
      thigh,
      capsule("thigh_l", v(-0.09, 0.54, 0), v(-0.1, 0.54, -0.42), 0.075 * k),
    ],
    head,
    eye: v(0, 1.255, -0.095),
    ear: v(0.08, 1.23, -0.01),
    deskY,
    deskSpot: [0.24 * k, deskY, -0.42 * k],
    pocket: pocketPose(thigh, box),
  };
}

/**
 * The phone in the front pocket of a thigh capsule: 22 cm (scaled) down the thigh from the hip,
 * 20° to the outside of its top, its top edge toward the hip and raised 12° out of the leg, its
 * back 14 mm under the envelope's surface. Two thirds of it (all but the top edge and the camera
 * island beside it) are inside the leg's envelope.
 */
export function pocketPose(thigh: Capsule, box: PhoneBox): Goal {
  const k = thigh.r / 0.075;
  const t = unit(sub(thigh.b, thigh.a));
  const side = 20 * DEG;
  const lift = 12 * DEG;
  const out0: Vec3 = [Math.sin(side), Math.cos(side), 0];
  const n = unit(sub(out0, scale(t, dot(out0, t))));
  const y = unit(add(scale(t, -Math.cos(lift)), scale(n, Math.sin(lift))));
  const z = unit(sub(scale(n, -1), scale(y, -dot(n, y))));
  const q = fromBasis(cross(y, z), y, z);
  const p = add(add(thigh.a, scale(t, 0.22 * k)), scale(n, thigh.r - 0.0138 - box.d / 2));
  return { p, q };
}

const UP: Vec3 = [0, 1, 0];
const DOWN: Vec3 = [0, -1, 0];
/** Swivel 0: the elbow toward down, out (+X) and back (+Z). */
const SWIVEL_REF: Vec3 = unit([0.35, -1, 0.25]);
/** The upper arm's frame hanging straight down: hinge along +X, the forearm folding to −Z. */
const U_HANG: Quat = fromBasis([1, 0, 0], [0, -1, 0], [0, 0, -1]);
/**
 * The elevation the solver allows: the elbow at most at the shoulder's height (90°), inside the
 * 110° comfort cone. An elbow above the shoulder reads as a dislocated arm (spec §7, defect 4),
 * so a goal that would need it is reached short (`gap`) instead. A hair inside, so rounding
 * never reports more.
 */
const ELEV_SOLVE = Math.min(LIMITS.elev, 90 * DEG) - 1e-7;
/** Shortest shoulder–wrist distance allowed, a hair inside the 150° elbow. */
const ELBOW_SOLVE = LIMITS.elbow - 1e-7;

/** The wrist's swing for `flex` and `dev` (no twist). */
export function swingFrom(flex: number, dev: number): Quat {
  return fromTo(UP, unit([-Math.tan(flex), 1, Math.tan(dev)]));
}

/** The grip in use for a plan (blended while a new grip comes in). */
export function planCurl(rig: ArmRig, plan: ReachPlan): FingerCurl {
  const to = rig.grips[plan.grip];
  if (!plan.from || plan.mix >= 1) return to;
  return blendCurl(plan.from, to, clamp(plan.mix, 0, 1));
}

/** Elevation, plane and humeral rotation of an upper-arm frame. */
function shoulderAngles(U: Quat): [number, number, number] {
  const y = rotate(U, UP);
  const elev = Math.acos(clamp(-y[1], -1, 1));
  const azim = Math.atan2(-y[2], y[0]);
  const r = mul(conj(mul(fromTo(DOWN, y), U_HANG)), U);
  return [elev, azim, wrapAngle(2 * Math.atan2(r[2], r[0]))];
}

/** The swivel of an elbow position: its angle about the shoulder→wrist axis. */
function swivelOf(S: Vec3, E: Vec3, W: Vec3): number {
  const dir = unit(sub(W, S), DOWN);
  const u = swivelBasis(dir);
  const off = sub(E, S);
  const e = sub(off, scale(dir, dot(off, dir)));
  return Math.atan2(dot(e, u[1]), dot(e, u[0]));
}

/**
 * The swivel's basis around `dir`: u (swivel 0) and v = dir × u (swivel 90°).
 *
 * Singular where `dir` is parallel to `SWIVEL_REF` (the wrist straight down, out and back from
 * the shoulder, behind the hip): the reference has no part across `dir` there, the fallback
 * `dir × Z` takes over and swivel 0 turns by up to 180° across that direction. No scene, key
 * pose or path puts the wrist there (it would be behind the seat), so the swivel stays
 * continuous wherever the arm goes; a goal that crosses it would see the elbow flip.
 */
function swivelBasis(dir: Vec3): [Vec3, Vec3] {
  let u = sub(SWIVEL_REF, scale(dir, dot(SWIVEL_REF, dir)));
  if (len(u) < 1e-6) u = cross(dir, [0, 0, 1]);
  u = unit(u);
  return [u, cross(dir, u)];
}

interface Chain {
  E: Vec3;
  W: Vec3;
  U: Quat;
  F0: Quat;
  elbow: number;
  swivel: number;
}

/**
 * Fastest glide of the elbow's swivel when the previous frame is given (rad/s): 4° per frame at
 * 60 Hz. The step per call is this times the frame time, capped at `SWIVEL_STEP_MAX` so a long
 * frame (a hitch) never swings the elbow round at once.
 */
export const SWIVEL_RATE = 240 * DEG;
const SWIVEL_STEP_MAX = 30 * DEG;
/** The frame time assumed when the caller gives none (s). */
const DEFAULT_DT = 1 / 60;

function swivelStep(dt: number): number {
  const t = Number.isFinite(dt) && dt > 0 ? dt : DEFAULT_DT;
  return Math.min(SWIVEL_STEP_MAX, SWIVEL_RATE * t);
}

/**
 * The swivel allowed by the shoulder cone, whose forbidden range is φ0 ± `half` (`half` 0: no
 * cone): `swivel` itself when allowed, otherwise the nearest edge. Given the previous frame's
 * swivel it glides there instead, at most `step` per call and only the allowed way round
 * (from the previous swivel, moved to its nearest edge if the range has come over it): the
 * elbow never jumps across the cone, nor catches up in one frame after it went round.
 */
function coneSwivel(phi0: number, half: number, swivel: number, prevSwivel: number | undefined, step: number): number {
  const edge = (s: number) => {
    const off = wrapAngle(s - phi0);
    return Math.abs(off) < half ? phi0 + (off < 0 ? -half : half) : s;
  };
  const want = edge(swivel);
  if (prevSwivel === undefined) return want;
  // Offsets from φ0 in [0, 2π): the allowed range is the interval [half, 2π − half].
  const pos = (s: number) => {
    const o = wrapAngle(s - phi0);
    return o < 0 ? o + 2 * Math.PI : o;
  };
  if (half <= 0) return prevSwivel + clamp(wrapAngle(want - prevSwivel), -step, step);
  const a = clamp(pos(edge(prevSwivel)), half, 2 * Math.PI - half);
  const b = clamp(pos(want), half, 2 * Math.PI - half);
  return phi0 + a + clamp(b - a, -step, step);
}

/** Shoulder and elbow for a wrist goal: two-bone IK with the swivel and the shoulder cone. */
function solveChain(rig: ArmRig, Wgoal: Vec3, swivel: number, prevSwivel: number | undefined, step: number): Chain {
  const S = rig.shoulder;
  const l1 = rig.upper;
  const l2 = rig.fore;
  let dir = unit(sub(Wgoal, S), DOWN);
  const dMin = Math.sqrt(l1 * l1 + l2 * l2 - 2 * l1 * l2 * Math.cos(Math.PI - ELBOW_SOLVE));
  const d = clamp(len(sub(Wgoal, S)), dMin, l1 + l2 - 1e-9);
  const ca = clamp((l1 * l1 + d * d - l2 * l2) / (2 * l1 * d), -1, 1);
  const sa = Math.sqrt(1 - ca * ca);
  let [u, v] = swivelBasis(dir);

  // Shoulder cone: the elbow direction's height is A + B·cos(φ − φ0); swivels within `half` of
  // φ0 lift it out of the cone and are moved to the nearest edge. With the previous frame's
  // swivel the elbow glides (`coneSwivel`): it never crosses that range in one frame, keeps to
  // the side it was on and goes round the allowed way at a capped rate.
  let phi = swivel;
  const yMax = -Math.cos(ELEV_SOLVE);
  const A = dir[1] * ca;
  const B = sa * Math.hypot(u[1], v[1]);
  const phi0 = Math.atan2(v[1], u[1]);
  let tooHigh = false;
  if (B > 1e-12) {
    const c = (yMax - A) / B;
    if (c <= -1) {
      phi = phi0 + Math.PI;
      tooHigh = A - B > yMax;
    } else {
      phi = coneSwivel(phi0, c < 1 ? Math.acos(c) : 0, swivel, prevSwivel, step);
    }
  } else {
    tooHigh = A > yMax;
    phi = coneSwivel(0, 0, swivel, prevSwivel, step);
  }
  let e = add(scale(u, Math.cos(phi)), scale(v, Math.sin(phi)));
  let Ed = add(scale(dir, ca), scale(e, sa));
  if (tooHigh || Ed[1] > yMax) {
    // Even the lowest elbow is outside the cone (the hand far above the shoulder): turn the
    // whole arm down about the shoulder to the cone's edge; the hand falls short (`gap`).
    const elev = Math.acos(clamp(-Ed[1], -1, 1));
    const axis = unit(cross(Ed, DOWN), [1, 0, 0]);
    const ang = elev - ELEV_SOLVE;
    const r: Quat = [Math.cos(ang / 2), ...scale(axis, Math.sin(ang / 2))] as Quat;
    dir = rotate(r, dir);
    e = rotate(r, e);
    Ed = rotate(r, Ed);
    [u, v] = swivelBasis(dir);
    phi = Math.atan2(dot(e, v), dot(e, u));
  }
  const E = add(S, scale(Ed, l1));
  const W = add(S, scale(dir, d));
  const yu = unit(Ed);
  const yf = unit(sub(W, E));
  const x = unit(cross(e, dir), [1, 0, 0]);
  const U = fromBasis(x, yu, cross(x, yu));
  const F0 = fromBasis(x, yf, cross(x, yf));
  const elbow = Math.atan2(len(cross(yu, yf)), dot(yu, yf));
  return { E, W, U, F0, elbow, swivel: wrapAngle(phi) };
}

/** The hand for wrist angles x = [twist, flex, dev] on a forearm frame `F0` (twist not applied). */
const handOf = (F0: Quat, x: number[]): Quat => mul(mul(F0, rotY(x[0])), swingFrom(x[1], x[2]));

const BOX = [LIMITS.twist, LIMITS.flex, LIMITS.dev];
/** Largest change of a wrist angle per Gauss-Newton step, and steps per frame with a warm start. */
const STEP_WARM = 1.2 * DEG;
const ITER_WARM = 4;
const STEP_COLD = 10 * DEG;
const ITER_COLD = 40;

/** Solves a 3×3 system (symmetric, damped), with `fixed` components held at 0. */
function solve3(M: number[][], g: number[], fixed: boolean[]): number[] {
  const idx = [0, 1, 2].filter((i) => !fixed[i]);
  const out = [0, 0, 0];
  if (idx.length === 0) return out;
  const m = idx.map((i) => idx.map((j) => M[i][j]));
  const b = idx.map((i) => g[i]);
  const n = idx.length;
  // Gaussian elimination (n ≤ 3, the matrix is positive definite thanks to the damping).
  for (let c = 0; c < n; c++) {
    for (let r = c + 1; r < n; r++) {
      const f = m[r][c] / m[c][c];
      for (let k = c; k < n; k++) m[r][k] -= f * m[c][k];
      b[r] -= f * b[c];
    }
  }
  const x = new Array(n).fill(0);
  for (let r = n - 1; r >= 0; r--) {
    let s = b[r];
    for (let k = r + 1; k < n; k++) s -= m[r][k] * x[k];
    x[r] = s / m[r][r];
  }
  idx.forEach((i, k) => {
    out[i] = x[k];
  });
  return out;
}

/**
 * The wrist angles nearest (in orientation) to `Hgoal` within the limits: projected
 * Gauss-Newton on the rotation left over, each step capped. With `start` (the previous frame)
 * it takes only a few capped steps from there, so the wrist never jumps between frames.
 */
function fitWrist(F0: Quat, Hgoal: Quat, start: number[], warm: boolean, coldIters = ITER_COLD): number[] {
  let x = start.map((v, i) => clamp(v, -BOX[i], BOX[i]));
  const err = (y: number[]) => logQuat(mul(conj(handOf(F0, y)), Hgoal));
  const cap = warm ? STEP_WARM : STEP_COLD;
  const iters = warm ? ITER_WARM : coldIters;
  for (let it = 0; it < iters; it++) {
    const e0 = err(x);
    const J: Vec3[] = [];
    for (let i = 0; i < 3; i++) {
      const y = x.slice();
      y[i] += 1e-6;
      J.push(scale(sub(err(y), e0), 1e6));
    }
    const M = [0, 1, 2].map((i) => [0, 1, 2].map((j) => dot(J[i], J[j]) + (i === j ? 1e-9 : 0)));
    const g = [0, 1, 2].map((i) => -dot(J[i], e0));
    let step = solve3(M, g, [false, false, false]);
    // Hold the angles already at a limit that the step would push further out.
    const fixed = step.map((s, i) => (x[i] >= BOX[i] - 1e-12 && s > 0) || (x[i] <= -BOX[i] + 1e-12 && s < 0));
    if (fixed.some(Boolean)) step = solve3(M, g, fixed);
    const big = Math.max(...step.map(Math.abs));
    if (big > cap) step = step.map((s) => (s * cap) / big);
    x = x.map((v, i) => clamp(v + step[i], -BOX[i], BOX[i]));
    if (big < 1e-9) break;
  }
  return x;
}

/** Twist, flex and deviation of a forearm-relative hand rotation, unwrapped near `near`. */
function decompose(F0: Quat, H: Quat, near?: [number, number, number]): [number, number, number] {
  const L = mul(conj(F0), H);
  let t = wrapAngle(2 * Math.atan2(L[2], L[0]));
  if (near) t = nearAngle(t, near[0]);
  const s = mul(rotY(-t), L);
  const d = rotate(s, UP);
  let f = Math.atan2(-d[0], d[1]);
  let dv = Math.atan2(d[2], d[1]);
  if (near) {
    f = nearAngle(f, near[1]);
    dv = nearAngle(dv, near[2]);
  }
  return [t, f, dv];
}

const within = (x: number[]) => x.every((v, i) => Math.abs(v) <= BOX[i]);

/**
 * The arm holding the phone at `goal` with the plan's grip and swivel. Pass the previous
 * frame's pose as `prev` while the motion is continuous: the wrist then moves at most a few
 * degrees per call (it glides instead of flipping when the goal crosses the limits). Leave it
 * out after a jump (a new reach, a stale pose snapped) to get the exact answer at once.
 * Every returned angle is within `LIMITS`. `dt` (seconds since `prev`, default 1/60) sets how
 * far the elbow's swivel may glide in this call (`SWIVEL_RATE`).
 */
export function solveArm(rig: ArmRig, goal: Goal, plan: ReachPlan, prev?: ArmPose, dt = DEFAULT_DT): ArmPose {
  return solveWith(rig, goal, plan, prev, ITER_COLD, dt);
}

/**
 * `solveArm` with a bound on the cold wrist fit's iterations: `chooseReach` scans with a few
 * (enough to rank swivels) and refines with the full count.
 */
export function solveWith(
  rig: ArmRig,
  goal: Goal,
  plan: ReachPlan,
  prev: ArmPose | undefined,
  coldIters: number,
  dt = DEFAULT_DT,
): ArmPose {
  const step = swivelStep(dt);
  const curl = planCurl(rig, plan);
  const Hneed = normalize(mul(goal.q, conj(curl.phone.q)));
  const wristFor = (H: Quat) => sub(goal.p, rotate(H, curl.phone.p));
  let H = prev ? prev.hand : Hneed;
  let chain = solveChain(rig, wristFor(H), plan.swivel, prev?.swivel, step);
  let x: number[] = [0, 0, 0];
  let raw: [number, number, number] = [0, 0, 0];
  const prevX = prev ? [prev.twist, prev.flex, prev.dev] : null;
  for (let pass = 0; pass < 2; pass++) {
    raw = decompose(chain.F0, Hneed, prev ? (prevX as [number, number, number]) : undefined);
    const exact = within(raw) && (!prevX || raw.every((v, i) => Math.abs(v - prevX[i]) <= STEP_WARM * ITER_WARM));
    if (exact) x = raw.slice();
    else if (prevX) x = fitWrist(chain.F0, Hneed, prevX, true);
    else x = fitWrist(chain.F0, Hneed, raw, false, coldIters);
    H = handOf(chain.F0, x);
    if (pass === 0) chain = solveChain(rig, wristFor(H), plan.swivel, prev?.swivel, step);
  }
  const fore = mul(chain.F0, rotY(x[0]));
  const [elev, azim, humeral] = shoulderAngles(chain.U);
  return {
    shoulder: [1, 0, 0, 0],
    upper: chain.U,
    fore,
    hand: H,
    elbowP: chain.E,
    wristP: chain.W,
    swivel: chain.swivel,
    elev,
    azim,
    humeral,
    elbow: chain.elbow,
    twist: x[0],
    flex: x[1],
    dev: x[2],
    residual: quatAngle(H, Hneed),
    gap: len(sub(add(chain.W, rotate(H, curl.phone.p)), goal.p)),
    raw,
  };
}

/**
 * The arm for joint angles (forward kinematics), e.g. a sample of a key-pose path. `residual`
 * and `gap` are 0: there is no goal.
 */
export function armFromAngles(rig: ArmRig, a: JointAngles): ArmPose {
  const se = Math.sin(a.elev);
  const yu: Vec3 = [se * Math.cos(a.azim), -Math.cos(a.elev), -se * Math.sin(a.azim)];
  const U = mul(mul(fromTo(DOWN, yu), U_HANG), rotY(a.humeral));
  const E = add(rig.shoulder, scale(yu, rig.upper));
  const F0 = mul(U, rotX(a.elbow));
  const W = add(E, scale(rotate(F0, UP), rig.fore));
  const fore = mul(F0, rotY(a.twist));
  const hand = mul(fore, swingFrom(a.flex, a.dev));
  return {
    ...a,
    shoulder: [1, 0, 0, 0],
    upper: U,
    fore,
    hand,
    elbowP: E,
    wristP: W,
    swivel: swivelOf(rig.shoulder, E, W),
    residual: 0,
    gap: 0,
    raw: [a.twist, a.flex, a.dev],
  };
}

/** The joint angles of a pose (to start or end a key-pose path at it). */
export function anglesOf(p: JointAngles): JointAngles {
  return { elev: p.elev, azim: p.azim, humeral: p.humeral, elbow: p.elbow, twist: p.twist, flex: p.flex, dev: p.dev };
}
