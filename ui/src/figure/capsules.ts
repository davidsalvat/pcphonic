// The body as capsules, and the phone kept out of it.
//
// One capsule per bone, fitted once to the person's bind-pose mesh (`fitCapsules`), then moved
// rigidly with its bone every frame (`updateCapsules`). `pushOut` returns the translation that
// takes the phone out of every capsule; the phone's orientation is the sensor's and is never
// changed (spec §7: the body adapts to the phone, the phone never enters the body).
//
// Plain arrays only (no three.js objects): the renderer builds `BoneSample[]` from its skinned
// mesh at load and feeds bone transforms in.

import { conj, type Quat, rotate, type Vec3 } from "./orient";
import type { PhoneBox } from "./phone";

/** A bone of the bind pose, in scene coordinates (metres). */
export interface BoneSample {
  name: string;
  /** The bone's origin in the bind pose. */
  head: Vec3;
  /** Where the bone ends (its child's head); `null` for a leaf bone. */
  tail: Vec3 | null;
  /** Bind-pose vertices whose dominant skin weight is this bone. */
  vertices: Vec3[];
  /**
   * The bone's bind-pose world rotation; identity when absent. It defines the bone's
   * bind-local frame (origin `head`), in which the capsule's ends are stored.
   */
  bindQ?: Quat;
}

/** A capsule: every point within `r` of the segment `a`-`b` (a sphere when `a` equals `b`). */
export interface Capsule {
  bone: string;
  /** Current ends, in the scene. */
  a: Vec3;
  b: Vec3;
  r: number;
  /** The ends in the bone's bind-local frame; `updateCapsules` maps them to `a`, `b`. */
  aLocal: Vec3;
  bLocal: Vec3;
}

/** A bone's current world transform: position of its origin and its world rotation. */
export interface BoneTransform {
  p: Vec3;
  q: Quat;
}

/** Bones with fewer dominant vertices than this get no capsule (too little to fit). */
export const MIN_VERTICES = 8;
/** Radius percentile: snug on the limb, ignoring the outermost folds and fingers. */
const RADIUS_PERCENTILE = 0.72;
/** Clearance left between the pushed phone and the body. */
export const SKIN_M = 0.0005;
/** Most correction steps per push. */
const MAX_ITERATIONS = 8;
/** Longest push: a degenerate input never flings the phone. */
export const MAX_PUSH_M = 0.5;
/** The camera island's bump on the back of the phone. */
export const ISLAND_BUMP_M = 0.0015;

const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const scale = (a: Vec3, s: number): Vec3 => [a[0] * s, a[1] * s, a[2] * s];
const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);
const finite = (a: readonly number[]) => a.every(Number.isFinite);

/** Closest point to `x` on the segment `a`-`b`. */
function closestOnSegment(x: Vec3, a: Vec3, b: Vec3): Vec3 {
  const ab = sub(b, a);
  const l2 = dot(ab, ab);
  if (!(l2 > 0)) return a;
  const t = Math.min(1, Math.max(0, dot(sub(x, a), ab) / l2));
  return add(a, scale(ab, t));
}

/** Linear-interpolated percentile `p` (0-1) of `values` (sorted in place). */
function percentile(values: number[], p: number): number {
  values.sort((x, y) => x - y);
  const i = (values.length - 1) * p;
  const lo = Math.floor(i);
  const hi = Math.min(values.length - 1, lo + 1);
  return values[lo] + (values[hi] - values[lo]) * (i - lo);
}

/**
 * One capsule per bone from its bind-pose vertices. A bone with a tail gets the segment
 * head-tail; a leaf (or a zero-length bone) gets a sphere at its vertices' centroid. The
 * radius is the 72nd percentile of the vertices' distances to that segment or centre. Bones
 * with fewer than `MIN_VERTICES` vertices are skipped (the renderer may still draw them).
 */
export function fitCapsules(bones: BoneSample[]): Capsule[] {
  const caps: Capsule[] = [];
  for (const bone of bones) {
    if (bone.vertices.length < MIN_VERTICES) continue;
    let a: Vec3;
    let b: Vec3;
    if (bone.tail && len(sub(bone.tail, bone.head)) > 1e-9) {
      a = [...bone.head];
      b = [...bone.tail];
    } else {
      let c: Vec3 = [0, 0, 0];
      for (const v of bone.vertices) c = add(c, v);
      a = scale(c, 1 / bone.vertices.length);
      b = [...a];
    }
    const r = percentile(
      bone.vertices.map((v) => len(sub(v, closestOnSegment(v, a, b)))),
      RADIUS_PERCENTILE,
    );
    if (!Number.isFinite(r) || !finite(a) || !finite(b)) continue;
    const inv = conj(bone.bindQ ?? [1, 0, 0, 0]);
    caps.push({
      bone: bone.name,
      a,
      b,
      r,
      aLocal: rotate(inv, sub(a, bone.head)),
      bLocal: rotate(inv, sub(b, bone.head)),
    });
  }
  return caps;
}

/**
 * Moves each capsule rigidly with its bone: `a = p + q·aLocal` (same for `b`), where
 * `boneWorld` maps a bone name to its current world transform. Capsules whose bone is missing
 * keep their place. Updates `a` and `b` in place.
 */
export function updateCapsules(caps: Capsule[], boneWorld: ReadonlyMap<string, BoneTransform>): void {
  for (const cap of caps) {
    const t = boneWorld.get(cap.bone);
    if (!t) continue;
    const a = add(t.p, rotate(t.q, cap.aLocal));
    const b = add(t.p, rotate(t.q, cap.bLocal));
    cap.a[0] = a[0];
    cap.a[1] = a[1];
    cap.a[2] = a[2];
    cap.b[0] = b[0];
    cap.b[1] = b[1];
    cap.b[2] = b[2];
  }
}

/**
 * The translation that takes the phone out of the body. `points` are the phone's sample
 * points in its own frame (`phonePoints`), placed by `pose`; capsules of bones in `exclude`
 * (the holding hand) are ignored. Each step finds the deepest point inside any capsule and
 * moves the whole phone along that contact's normal until the point sits `SKIN_M` outside;
 * up to `MAX_ITERATIONS` steps are summed. With no contact the result is exactly zero. The
 * orientation is never changed. The result is capped at `MAX_PUSH_M`, and is zero for a
 * non-finite input.
 */
export function pushOut(
  points: Vec3[],
  pose: BoneTransform,
  caps: Capsule[],
  exclude: Set<string>,
): Vec3 {
  if (!finite(pose.p) || !finite(pose.q)) return [0, 0, 0];
  const live = caps.filter((c) => !exclude.has(c.bone) && finite(c.a) && finite(c.b) && c.r > 0);
  const world = points.map((v) => add(pose.p, rotate(pose.q, v)));
  let total: Vec3 = [0, 0, 0];
  for (let step = 0; step < MAX_ITERATIONS; step++) {
    let deepest = 0;
    let normal: Vec3 = [0, 1, 0];
    for (const x of world) {
      const at = add(x, total);
      for (const cap of live) {
        const c = closestOnSegment(at, cap.a, cap.b);
        const off = sub(at, c);
        const d = len(off);
        const depth = cap.r + SKIN_M - d;
        if (depth <= deepest) continue;
        deepest = depth;
        if (d > 1e-9) {
          normal = scale(off, 1 / d);
        } else {
          // The point is on the axis: push the phone's centre away from it, else up.
          const away = sub(add(pose.p, total), c);
          const l = len(away);
          normal = l > 1e-9 ? scale(away, 1 / l) : [0, 1, 0];
        }
      }
    }
    if (deepest <= 0) break;
    total = add(total, scale(normal, deepest));
  }
  const l = len(total);
  if (!Number.isFinite(l)) return [0, 0, 0];
  return l > MAX_PUSH_M ? scale(total, MAX_PUSH_M / l) : total;
}

/**
 * Thirty sample points of the phone in its own frame (centre at the origin, X width, Y height,
 * Z depth, screen toward +Z): 8 corners, 12 edge midpoints, 6 face centres and the 4 corners
 * of the camera island on the back (−Z), in the upper area toward −X. The island is a square
 * 0.4·w wide, inset 0.08·w from the side and top edges, standing `ISLAND_BUMP_M` (1.5 mm) out
 * of the back.
 */
export function phonePoints(box: PhoneBox): Vec3[] {
  const [x, y, z] = [box.w / 2, box.h / 2, box.d / 2];
  const pts: Vec3[] = [];
  const s = [-1, 1];
  for (const i of s) for (const j of s) for (const k of s) pts.push([i * x, j * y, k * z]);
  for (const i of s) for (const j of s) pts.push([0, i * y, j * z], [i * x, 0, j * z], [i * x, j * y, 0]);
  for (const i of s) pts.push([i * x, 0, 0], [0, i * y, 0], [0, 0, i * z]);
  const inset = 0.08 * box.w;
  const side = 0.4 * box.w;
  const back = -z - ISLAND_BUMP_M;
  for (const ix of [-x + inset, -x + inset + side]) {
    for (const iy of [y - inset, y - inset - side]) pts.push([ix, iy, back]);
  }
  return pts;
}
