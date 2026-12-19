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
   * The bone's bind-pose world rotation. With `head` it defines the bone's bind-local frame,
   * in which the capsule's ends are stored, so that `updateCapsules` with the bone's current
   * world transform moves the capsule exactly as skinning moves the mesh.
   */
  bindQ: Quat;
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

/** A world transform: position of the origin and world rotation. */
export interface BoneTransform {
  p: Vec3;
  q: Quat;
}

/** What `pushOut` found. */
export interface Push {
  /** The translation to add to the phone's position (its orientation is left as it is). */
  t: Vec3;
  /**
   * Whether the pushed phone is outside every capsule. `false` only when no way out was found
   * within `MAX_PUSH_M` (or the input was not finite): `t` is then the best effort, capped.
   */
  clear: boolean;
  /**
   * Only when not clear: how many more calls reuse this result (given back as `prefer`)
   * before the full way-out search is tried again.
   */
  retryIn?: number;
  /**
   * Only when not clear: how many calls were waited before this search (the back-off): the
   * next failed search waits twice as long, up to `RETRY_MAX_FRAMES`.
   */
  retryWait?: number;
}

/** Counts the work done by `pushOut` (contact evaluations), for tests and profiling. */
export interface PushStats {
  evaluations: number;
}

/** Bones with fewer dominant vertices than this get no capsule (too little to fit). */
export const MIN_VERTICES = 8;
/** Radius percentile: snug on the limb, ignoring the outermost folds and fingers. */
const RADIUS_PERCENTILE = 0.72;
/** Clearance left between the pushed phone and the body. */
export const SKIN_M = 0.0005;
/** Most Gauss-Seidel sweeps over the capsules before searching for a way out. */
const MAX_SWEEPS = 16;
/** Longest push: a degenerate input never flings the phone. */
export const MAX_PUSH_M = 0.5;
/** The camera island's bump on the back of the phone. */
export const ISLAND_BUMP_M = 0.0015;
/** Step of the way-out search, and how finely its answer is refined. */
const SEARCH_STEP_M = 0.01;
const SEARCH_BISECTIONS = 10;
/** A natural push this close to the previous frame's is on the same side: take it. */
const SAME_SIDE_M = 0.01;
/** Hysteresis: leave the previous way out only for one 2 cm or 30 % shorter. */
const SWITCH_MARGIN_M = 0.02;
const SWITCH_MARGIN_RATIO = 0.3;
/** Warm start: step along the previous direction, how far past it to look, and its tilt. */
const WARM_STEP_M = 0.005;
const WARM_REACH_M = 0.03;
const WARM_TILT = (5 * Math.PI) / 180;
/** Iterations of the one-dimensional searches along a capsule's segment. */
const SEGMENT_ITERATIONS = 40;
/**
 * After a full search finds no way out, calls that reuse that result before trying again; each
 * further failed search doubles the wait, up to `RETRY_MAX_FRAMES` (about 2 s at 60 Hz).
 */
export const RETRY_FRAMES = 10;
export const RETRY_MAX_FRAMES = 120;

const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const scale = (a: Vec3, s: number): Vec3 => [a[0] * s, a[1] * s, a[2] * s];
const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a: Vec3, b: Vec3): Vec3 => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];
const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);
const finite = (a: readonly number[]) => a.every(Number.isFinite);
const ZERO: Vec3 = [0, 0, 0];
const UP: Vec3 = [0, 1, 0];
const AXES: Vec3[] = [
  [1, 0, 0],
  [0, 1, 0],
  [0, 0, 1],
];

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

/** Argmin over [0, 1] of a convex (or argmax of a concave, with `sign` −1) function. */
function ternary(f: (s: number) => number, sign = 1): number {
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < SEGMENT_ITERATIONS; i++) {
    const m1 = lo + (hi - lo) / 3;
    const m2 = hi - (hi - lo) / 3;
    if (sign * f(m1) <= sign * f(m2)) hi = m2;
    else lo = m1;
  }
  return (lo + hi) / 2;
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
    if (!Number.isFinite(r) || !finite(a) || !finite(b) || !finite(bone.bindQ)) continue;
    const inv = conj(bone.bindQ);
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
 * `boneWorld` maps a bone name to its current world transform (the same kind of transform as
 * `BoneSample.head` and `bindQ` in the bind pose). Capsules whose bone is missing keep their
 * place. Updates `a` and `b` in place.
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

/** A contact: how far (skin included) the phone must move along `n` to leave one capsule. */
interface Contact {
  depth: number;
  n: Vec3;
}

const NONE: Contact = { depth: Number.NEGATIVE_INFINITY, n: UP };

/** Everything about the phone that does not change while it is being pushed. */
interface Phone {
  /** Sample points relative to the phone's centre, rotated into the scene. */
  offsets: Vec3[];
  /** Half extents of the phone's box (island excluded), in its own frame. */
  half: Vec3;
  /** Radius of a sphere around the centre holding every sample point and the box. */
  reach: number;
  p: Vec3;
  q: Quat;
  qInv: Quat;
  stats: PushStats | undefined;
}

/** A unit vector perpendicular to the unit `u`. */
function perpendicular(u: Vec3): Vec3 {
  const c = cross(u, Math.abs(u[0]) < 0.9 ? AXES[0] : AXES[1]);
  return scale(c, 1 / len(c));
}

/** The deepest of the phone's sample points inside `cap`, with the phone's centre at `centre`. */
function pointContact(ph: Phone, cap: Capsule, centre: Vec3): Contact {
  let best = NONE;
  const ab = sub(cap.b, cap.a);
  const l = len(ab);
  const u: Vec3 | null = l > 1e-9 ? scale(ab, 1 / l) : null;
  for (const o of ph.offsets) {
    const x = add(centre, o);
    const c = closestOnSegment(x, cap.a, cap.b);
    const off = sub(x, c);
    const d = len(off);
    const depth = cap.r + SKIN_M - d;
    if (depth <= best.depth) continue;
    let n: Vec3;
    if (d > 1e-9) {
      n = scale(off, 1 / d);
    } else {
      // The point is on the axis: push the phone's centre away from the axis, never along it.
      let away = sub(centre, c);
      if (u) away = sub(away, scale(u, dot(away, u)));
      const la = len(away);
      n = la > 1e-9 ? scale(away, 1 / la) : u ? perpendicular(u) : UP;
    }
    best = { depth, n };
  }
  return best;
}

/** The capsule's segment against the phone's box, with the phone's centre at `centre`. */
function boxContact(ph: Phone, cap: Capsule, centre: Vec3): Contact {
  const A = rotate(ph.qInv, sub(cap.a, centre));
  const B = rotate(ph.qInv, sub(cap.b, centre));
  const AB = sub(B, A);
  const h = ph.half;
  const at = (s: number) => add(A, scale(AB, s));
  // How deep a point is inside the box (negative outside): concave along the segment.
  const inside = (y: Vec3) => Math.min(h[0] - Math.abs(y[0]), h[1] - Math.abs(y[1]), h[2] - Math.abs(y[2]));
  const clamp = (y: Vec3): Vec3 => [
    Math.max(-h[0], Math.min(h[0], y[0])),
    Math.max(-h[1], Math.min(h[1], y[1])),
    Math.max(-h[2], Math.min(h[2], y[2])),
  ];
  const sIn = ternary((s) => inside(at(s)), -1);
  if (inside(at(sIn)) < 0) {
    // Apart: the closest points between the segment and the box (distance is convex in s).
    const s = ternary((s) => len(sub(clamp(at(s)), at(s))));
    const y = at(s);
    const off = sub(clamp(y), y);
    const d = len(off);
    if (!(d > 1e-12)) return NONE;
    return { depth: cap.r + SKIN_M - d, n: rotate(ph.q, scale(off, 1 / d)) };
  }
  // Crossing: the shortest separating move among the box's axes made perpendicular to the
  // segment, their cross products with it, and the segment's own direction. Moving along the
  // limb wins only when going off its end is the shorter way out.
  const l = len(AB);
  const dirs: Vec3[] = [];
  if (l > 1e-9) {
    const u = scale(AB, 1 / l);
    for (const e of AXES) {
      dirs.push(sub(e, scale(u, dot(e, u))), cross(u, e));
    }
    dirs.push(u);
  } else {
    dirs.push(...AXES);
  }
  let best = NONE;
  for (const raw of dirs) {
    const ln = len(raw);
    if (!(ln > 1e-9)) continue;
    const n = scale(raw, 1 / ln);
    const R = h[0] * Math.abs(n[0]) + h[1] * Math.abs(n[1]) + h[2] * Math.abs(n[2]);
    const sa = dot(A, n);
    const sb = dot(B, n);
    const below = R + cap.r + SKIN_M - Math.min(sa, sb); // move along −n
    const above = Math.max(sa, sb) + cap.r + SKIN_M + R; // move along +n
    const c: Contact =
      below <= above ? { depth: below, n: rotate(ph.q, scale(n, -1)) } : { depth: above, n: rotate(ph.q, n) };
    if (best === NONE || c.depth < best.depth) best = c;
  }
  return best;
}

/** The deepest contact of the phone (moved by `t`) with `cap`. */
function contact(ph: Phone, cap: Capsule, t: Vec3): Contact {
  if (ph.stats) ph.stats.evaluations++;
  const centre = add(ph.p, t);
  if (len(sub(centre, closestOnSegment(centre, cap.a, cap.b))) > cap.r + SKIN_M + ph.reach) {
    return NONE;
  }
  const a = pointContact(ph, cap, centre);
  const b = boxContact(ph, cap, centre);
  return b.depth > a.depth ? b : a;
}

/** The deepest contact depth (skin included) over every capsule, with the phone moved by `t`. */
function worst(ph: Phone, caps: Capsule[], t: Vec3): number {
  let w = Number.NEGATIVE_INFINITY;
  for (const cap of caps) w = Math.max(w, contact(ph, cap, t).depth);
  return w;
}

/**
 * The way-out search's directions: 64 on a Fibonacci sphere plus the scene's axes both ways.
 * Fixed in the scene, so the set never changes with the phone's orientation.
 */
const SEARCH_DIRECTIONS: Vec3[] = (() => {
  const out: Vec3[] = [];
  const n = 64;
  for (let i = 0; i < n; i++) {
    const y = 1 - (2 * (i + 0.5)) / n;
    const r = Math.sqrt(1 - y * y);
    const a = i * 2.399963229728653;
    out.push([r * Math.cos(a), y, r * Math.sin(a)]);
  }
  for (const e of AXES) out.push(e, scale(e, -1));
  return out;
})();

/**
 * When the contacts fight (a phone wedged between two capsules), the shortest straight way
 * out: march every direction outward in lockstep, and refine the first that comes out clear.
 */
function searchWayOut(ph: Phone, caps: Capsule[]): Vec3 | null {
  const dirs = SEARCH_DIRECTIONS;
  for (let s = SEARCH_STEP_M; s <= MAX_PUSH_M + 1e-12; s += SEARCH_STEP_M) {
    let best: Vec3 | null = null;
    let bestLen = Number.POSITIVE_INFINITY;
    for (const d of dirs) {
      if (worst(ph, caps, scale(d, s)) > 0) continue;
      let lo = s - SEARCH_STEP_M;
      let hi = s;
      for (let i = 0; i < SEARCH_BISECTIONS; i++) {
        const mid = (lo + hi) / 2;
        if (worst(ph, caps, scale(d, mid)) > 0) lo = mid;
        else hi = mid;
      }
      if (hi < bestLen) {
        bestLen = hi;
        best = scale(d, hi);
      }
    }
    if (best) return best;
  }
  return null;
}

/**
 * The translation that takes the phone out of the body, keeping its orientation.
 *
 * `points` are the phone's sample points in its own frame (`phonePoints(box)`) and `box` its
 * body (`phoneBox`). `pose` places the phone; capsules of bones in `exclude` (the holding hand)
 * are ignored. `prefer` is the previous call's result, given back unchanged every frame, for a
 * steady way out (see below). `stats`, if given, counts the contact evaluations done.
 *
 * Each capsule's contact is the deepest of the sample points inside it and of its segment
 * against the phone's box (so a thin limb between sample points still counts); a sample point
 * on a capsule's axis is pushed away from the axis, not along it. Contacts are resolved
 * Gauss-Seidel style: up to `MAX_SWEEPS` sweeps, each moving the phone out of one capsule at a
 * time to `SKIN_M` (0.5 mm) outside it.
 *
 * Steadiness with `prefer`: a wedged phone (between two capsules) has several ways out, and
 * the shortest can flip sides with a tiny change of pose. So a previous way out that was clear
 * is kept (searched along its direction and slightly tilted ones, `WARM_TILT`) unless the
 * natural push is on the same side, or it or (when wedged) the mirror way out is shorter by a
 * clear margin (2 cm or 30 %). When the old way out has closed (the body moved across it),
 * the shortest straight way out is searched over directions fixed in the scene. When that
 * search found none, the result is not clear and carries `retryIn`: the next `RETRY_FRAMES`
 * calls given it back reuse it cheaply (unless it now leads out, or the natural push does),
 * then the search runs again, so an exit that opens far away is still found. Each search that
 * fails again doubles the wait (10, 20, 40, 80, then every `RETRY_MAX_FRAMES`).
 *
 * With no contact at all the result is exactly zero. The push is capped at `MAX_PUSH_M`;
 * `clear` says whether the pushed phone is outside every capsule. A non-finite pose gives
 * zero, not clear.
 */
export function pushOut(
  points: Vec3[],
  box: PhoneBox,
  pose: BoneTransform,
  caps: Capsule[],
  exclude: Set<string>,
  prefer?: Push,
  stats?: PushStats,
): Push {
  if (!finite(pose.p) || !finite(pose.q)) return { t: [0, 0, 0], clear: false };
  const live = caps.filter(
    (c) => !exclude.has(c.bone) && finite(c.a) && finite(c.b) && Number.isFinite(c.r) && c.r > 0,
  );
  const half: Vec3 = [box.w / 2, box.h / 2, box.d / 2];
  const offsets = points.map((v) => rotate(pose.q, v));
  const ph: Phone = {
    offsets,
    half,
    reach: Math.max(len(half), ...offsets.map(len)),
    p: pose.p,
    q: pose.q,
    qInv: conj(pose.q),
    stats,
  };

  // No contact where the phone is: exactly zero, whatever the previous frame did.
  if (worst(ph, live, ZERO) <= 0) return { t: [0, 0, 0], clear: true };

  const outside = (t: Vec3) => len(t) <= MAX_PUSH_M + 1e-12 && worst(ph, live, t) <= SKIN_M + 1e-9;
  const resolved = sweeps(ph, live);
  const natural = outside(resolved) ? resolved : null;
  const last = prefer && finite(prefer.t) ? prefer : null;

  if (last && last.clear && len(last.t) > 1e-9) {
    // The previous frame's way out, moved as little as possible.
    if (natural && len(sub(natural, last.t)) <= SAME_SIDE_M) return { t: natural, clear: true };
    const warm = warmWayOut(ph, live, last.t);
    if (warm) {
      if (natural && shorterByMargin(natural, warm)) return { t: natural, clear: true };
      if (!natural) {
        // Wedged: the mirror way out is the other candidate for the hysteresis.
        const l = len(last.t);
        const sMax = Math.min(MAX_PUSH_M, l + WARM_REACH_M);
        const back = alongRay(ph, live, scale(last.t, -1 / l), l, sMax);
        if (back && shorterByMargin(back, warm)) return { t: back, clear: true };
      }
      return { t: warm, clear: true };
    }
    if (natural) return { t: natural, clear: true };
    // The old way out closed: search for a new one below.
  } else if (natural) {
    return { t: natural, clear: true };
  } else if (last && !last.clear && (last.retryIn ?? 0) > 0) {
    // No way out last time: reuse that result for a few calls before searching again, unless
    // it now leads out (the body moved), which calls for a fresh, short way out.
    const kept = capped(ph, live, last.t);
    if (!kept.clear) return { ...kept, retryIn: (last.retryIn ?? 1) - 1, retryWait: last.retryWait ?? RETRY_FRAMES };
  }
  const out = searchWayOut(ph, live);
  if (out) return { t: out, clear: true };
  const failed = capped(ph, live, resolved);
  if (failed.clear) return failed;
  // Still hopeless after the wait ran out: wait twice as long before the next search.
  const backOff = last && !last.clear && (last.retryIn ?? 0) <= 0 && last.retryWait !== undefined;
  const wait = backOff ? Math.min(RETRY_MAX_FRAMES, 2 * (last.retryWait ?? RETRY_FRAMES)) : RETRY_FRAMES;
  return { ...failed, retryIn: wait, retryWait: wait };
}

/** Up to `MAX_SWEEPS` Gauss-Seidel sweeps from no push: each moves out of one capsule. */
function sweeps(ph: Phone, caps: Capsule[]): Vec3 {
  let t: Vec3 = [0, 0, 0];
  for (let sweep = 0; sweep < MAX_SWEEPS; sweep++) {
    let any = false;
    for (const cap of caps) {
      const c = contact(ph, cap, t);
      if (c.depth > 0) {
        t = add(t, scale(c.n, c.depth));
        any = true;
      }
    }
    if (!any) break;
  }
  return t;
}

/** `t` capped at `MAX_PUSH_M` (zero if not finite), with whether it is outside. */
function capped(ph: Phone, caps: Capsule[], t: Vec3): Push {
  const l = len(t);
  if (!Number.isFinite(l)) return { t: [0, 0, 0], clear: false };
  const c = l > MAX_PUSH_M ? scale(t, MAX_PUSH_M / l) : [...t] as Vec3;
  return { t: c, clear: worst(ph, caps, c) <= SKIN_M + 1e-9 };
}

/** Whether `a` is shorter than `b` by a clear margin (hysteresis between two ways out). */
function shorterByMargin(a: Vec3, b: Vec3): boolean {
  const la = len(a);
  const lb = len(b);
  return la < lb - SWITCH_MARGIN_M || la < lb * (1 - SWITCH_MARGIN_RATIO);
}

/**
 * The edge of the way out along the unit `d`, starting from the previous frame's length `from`:
 * if the phone is outside there, step back toward the body while it stays outside; if not,
 * step outward up to `sMax`. Then bisect to the edge. The steps taken follow how far the body
 * moved since the last frame, so a steady contact costs a few checks. `null` if no step is out.
 */
function alongRay(ph: Phone, caps: Capsule[], d: Vec3, from: number, sMax: number): Vec3 | null {
  const out = (s: number) => s > 0 && worst(ph, caps, scale(d, s)) <= 0;
  let lo: number;
  let hi: number;
  if (out(from)) {
    hi = from;
    while (hi - WARM_STEP_M > 0 && out(hi - WARM_STEP_M)) hi -= WARM_STEP_M;
    lo = Math.max(0, hi - WARM_STEP_M);
  } else {
    lo = from;
    hi = Number.NaN;
    for (let s = from + WARM_STEP_M; s < sMax + WARM_STEP_M; s += WARM_STEP_M) {
      const c = Math.min(s, sMax);
      if (out(c)) {
        hi = c;
        break;
      }
      lo = c;
    }
    if (Number.isNaN(hi)) return null;
  }
  for (let i = 0; i < SEARCH_BISECTIONS; i++) {
    const mid = (lo + hi) / 2;
    if (out(mid)) hi = mid;
    else lo = mid;
  }
  return scale(d, hi);
}

/**
 * The way out near the previous frame's: along its direction and along directions tilted by
 * `WARM_TILT` toward four sides, so it follows the body gradually. A tilted one is taken only
 * when it is shorter by more than a millimetre, so the push does not dither.
 */
function warmWayOut(ph: Phone, caps: Capsule[], prefer: Vec3): Vec3 | null {
  const l = len(prefer);
  const d = scale(prefer, 1 / l);
  const sMax = Math.min(MAX_PUSH_M, l + WARM_REACH_M);
  let best = alongRay(ph, caps, d, l, sMax);
  const e1 = perpendicular(d);
  const e2 = cross(d, e1);
  const [c, s] = [Math.cos(WARM_TILT), Math.sin(WARM_TILT)];
  for (const e of [e1, scale(e1, -1), e2, scale(e2, -1)]) {
    const tilted = add(scale(d, c), scale(e, s));
    const r = alongRay(ph, caps, tilted, l, sMax);
    if (r && (!best || len(r) < len(best) - 0.001)) best = r;
  }
  return best;
}

/**
 * Thirty sample points of the phone in its own frame (centre at the origin, X width, Y height,
 * Z depth, screen toward +Z): 8 corners, 12 edge midpoints, 6 face centres and the 4 corners
 * of the camera island on the back (−Z): upper area, top-left seen from the back, which is +X
 * in this frame. The island is a square 0.4·w wide, inset 0.08·w from the side and top edges,
 * standing `ISLAND_BUMP_M` (1.5 mm) out of the back.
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
  for (const ix of [x - inset, x - inset - side]) {
    for (const iy of [y - inset, y - inset - side]) pts.push([ix, iy, back]);
  }
  return pts;
}
