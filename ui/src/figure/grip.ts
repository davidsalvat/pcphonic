// The right hand and how it holds the phone (spec §7, defect 1: no fingers lying straight
// across the phone).
//
// Every grip has the same anatomy: the palm on the phone's back, the fingers curled around one
// long edge, the thumb on the other long edge. Grips differ in where along the phone the hand
// sits, which long edge the fingers wrap and how far the hand is turned on the back. The finger
// and thumb curls are fitted once per hand size and phone size (`fitGrip`), never per frame.
//
// Hand frame (right hand, origin at the wrist joint, metres):
//   +Y toward the fingertips, −X the way the palm faces (out of the palm), +Z the thumb side.
// It is right-handed. Fingers flex toward the palm: a curl angle α turns a phalanx from +Y
// toward −X, about +Z. Phone frame: the one of `phone.ts`/`capsules.ts` (X width, Y height,
// Z depth, the screen toward +Z, the back at −Z).

import type { Quat, Vec3 } from "./orient";
import type { PhoneBox } from "./phone";
import { add, clamp, conj, fromBasis, lerp, lerp3, mul, rotate, rotX, rotY, rotZ, scale, slerp, sub } from "./vec";

/**
 * The holds. `portraitTurned` and `earTurned` are the same hands with the phone turned end for
 * end in them (upside down): a phone rolled half a turn is held, not chased round by the wrist.
 */
export type GripId = "portrait" | "landscape" | "ear" | "portraitTurned" | "earTurned";
export const GRIP_IDS: readonly GripId[] = ["portrait", "landscape", "ear", "portraitTurned", "earTurned"];
/** The holds fitted from a spec (the turned ones are these with the phone turned). */
export type FittedGripId = "portrait" | "landscape" | "ear";
/** The hold a turned grip is turned from (itself for the others). */
export function baseGrip(id: GripId): FittedGripId {
  return id === "portraitTurned" ? "portrait" : id === "earTurned" ? "ear" : id;
}

export type Finger = "index" | "middle" | "ring" | "pinky";
export const FINGERS: readonly Finger[] = ["index", "middle", "ring", "pinky"];

/** The Xiaomi 14T Pro: 75.1 × 160.4 × 8.39 mm. */
export const XIAOMI_14T_PRO: PhoneBox = { w: 0.0751, h: 0.1604, d: 0.00839 };

export interface FingerDims {
  /** The knuckle (MCP joint), in the hand frame. */
  mcp: Vec3;
  /** Proximal, middle and distal phalanx lengths. */
  bones: [number, number, number];
}

export interface HandDims {
  /** Wrist joint to the middle knuckle. */
  palmLen: number;
  /** Half the palm's thickness: the palm's skin is at X = −palmHalf. */
  palmHalf: number;
  /** Radius of a finger (bone line to skin). */
  fingerRadius: number;
  fingers: Record<Finger, FingerDims>;
  thumb: {
    /** The thumb's base joint (CMC), in the hand frame. */
    cmc: Vec3;
    /** Metacarpal, proximal and distal lengths. */
    bones: [number, number, number];
    radius: number;
  };
}

/**
 * The thumb's pose. Its own frame starts with the thumb along +Z (the hand's thumb side), the
 * pad toward +Y; `yaw` turns it about the palm's axis (toward the fingers), `pitch` tips it
 * toward the palm side (−X), `roll` turns it about its own length (opposition turns the pad to
 * face the fingers). Then `cmc`, `mcp` and `ip` flex its three bones toward the pad.
 */
export interface ThumbCurl {
  yaw: number;
  pitch: number;
  roll: number;
  cmc: number;
  mcp: number;
  ip: number;
}

/** A grip: where the phone sits in the hand, and how every finger closes on it. */
export interface FingerCurl {
  /** The phone's pose in the hand frame (its centre and rotation). */
  phone: { p: Vec3; q: Quat };
  /** Per finger, the MCP, PIP and DIP flexion (radians). */
  fingers: Record<Finger, [number, number, number]>;
  /**
   * Per finger, the sideways spread at the knuckle (radians, + toward the thumb): the finger's
   * plane turned about the hand's X axis. Fingers spread about ±20°.
   */
  spread: Record<Finger, number>;
  thumb: ThumbCurl;
}

/**
 * How each grip places the hand on the phone's back.
 * - `edge`: the long edge the fingers wrap (+1: the phone's +X edge, −1: −X). The thumb takes
 *   the other one; for a right hand the thumb then points to the phone's top (edge −1) or
 *   bottom (edge +1).
 * - `along`: the palm centre's place along the phone's height, as a fraction of it.
 * - `tilt`: the fingers turned from straight across toward the end the thumb points to
 *   (radians).
 * - `inset`: how far the middle knuckle stays short of the wrapped edge (metres).
 */
export interface GripSpec {
  edge: 1 | -1;
  along: number;
  tilt: number;
  inset: number;
}

const DEG = Math.PI / 180;

// The three grips share one hold, the way a person keeps the phone in hand while moving it from
// the face to the ear or turning it sideways: fingers around the phone's −X edge (the left one
// seen from the screen), thumb along the +X edge pointing to the top. Only where the hand sits
// along the phone and how far it is turned differ.
export const GRIP_SPECS: Readonly<Record<FittedGripId, Readonly<GripSpec>>> = {
  // Upright in front of the face: the phone resting in the palm, wrist below its lower half,
  // fingers up the back and around the left edge, the thumb up the right edge. Turned this far
  // the forearm holds it with 25° of supination to spare and the wrist near the middle of its
  // range, so tilting the phone in a still hand is followed (spec §7).
  portrait: { edge: -1, along: -0.35, tilt: 70 * DEG, inset: 0.01 },
  // Turned with its top to the left: the hand holds the right end from below, fingers under
  // the lower edge, the thumb along the upper edge toward the middle.
  landscape: { edge: -1, along: -0.3, tilt: 10 * DEG, inset: 0.004 },
  // Against the right ear: the hand behind the lower end, fingers up and around the front
  // edge, the thumb along the rear edge. Low on the phone, so the wrist sits by the jaw and the
  // elbow is clear of full flexion, out to the side.
  ear: { edge: -1, along: -0.45, tilt: 70 * DEG, inset: 0.01 },
};

/** Proportions of a 1.75 m adult; `handForHeight` scales them. */
const REF_HEIGHT_M = 1.75;

/**
 * A right hand for a person `heightM` tall: hand length (wrist crease to the middle fingertip)
 * about 0.108 × height, palm about 53 % of it, with typical knuckle spacing and phalanx ratios.
 */
export function handForHeight(heightM: number): HandDims {
  const k = (Number.isFinite(heightM) ? clamp(heightM, 1.2, 2.2) : REF_HEIGHT_M) / REF_HEIGHT_M;
  const v = (x: number, y: number, z: number): Vec3 => [x * k, y * k, z * k];
  const b = (p: number, m: number, d: number): [number, number, number] => [p * k, m * k, d * k];
  return {
    palmLen: 0.1 * k,
    palmHalf: 0.016 * k,
    fingerRadius: 0.0085 * k,
    fingers: {
      index: { mcp: v(0, 0.097, 0.03), bones: b(0.04, 0.023, 0.019) },
      middle: { mcp: v(0, 0.1, 0.009), bones: b(0.044, 0.027, 0.02) },
      ring: { mcp: v(0, 0.095, -0.011), bones: b(0.042, 0.026, 0.019) },
      pinky: { mcp: v(0, 0.087, -0.029), bones: b(0.033, 0.019, 0.018) },
    },
    thumb: { cmc: v(-0.008, 0.024, 0.024), bones: b(0.044, 0.031, 0.025), radius: 0.0095 * k },
  };
}

/** The palm's centre on its skin, in the hand frame. */
export function palmCentre(hand: HandDims): Vec3 {
  return [-hand.palmHalf, hand.palmLen / 2, 0];
}

/** Direction of a phalanx curled by `a` (in the finger's plane), and its pad side. */
const along = (a: number): Vec3 => [-Math.sin(a), Math.cos(a), 0];
const padSide = (a: number): Vec3 => [-Math.cos(a), -Math.sin(a), 0];

/** Joint points (knuckle to tip) and the pad of a finger, in the hand frame. */
function fingerChain(
  f: FingerDims,
  curl: [number, number, number],
  spread: number,
  r: number,
): { joints: Vec3[]; pad: Vec3 } {
  const q = rotX(spread);
  const joints: Vec3[] = [[...f.mcp]];
  let a = 0;
  for (let i = 0; i < 3; i++) {
    a += curl[i];
    joints.push(add(joints[i], rotate(q, scale(along(a), f.bones[i]))));
  }
  return { joints, pad: add(joints[3], rotate(q, scale(padSide(a), r))) };
}

/** The thumb's own frame: along +Z of the hand, pad toward +Y, then yaw and pitch. */
const THUMB_BASE: Quat = fromBasis([0, -1, 0], [0, 0, 1], [-1, 0, 0]);

function thumbChain(hand: HandDims, t: ThumbCurl): { joints: Vec3[]; pad: Vec3 } {
  const q = mul(mul(mul(THUMB_BASE, rotZ(t.yaw)), rotX(t.pitch)), rotY(t.roll));
  const joints: Vec3[] = [[...hand.thumb.cmc]];
  let a = 0;
  const curls = [t.cmc, t.mcp, t.ip];
  for (let i = 0; i < 3; i++) {
    a += curls[i];
    joints.push(add(joints[i], rotate(q, scale(along(a), hand.thumb.bones[i]))));
  }
  return { joints, pad: add(joints[3], rotate(q, scale(padSide(a), hand.thumb.radius))) };
}

/** The hand's contact points for a grip, in the hand frame. */
export interface HandPoints {
  palm: Vec3;
  /** Fingertip pads: the skin of each fingertip on its palm side. */
  pads: Record<Finger, Vec3>;
  thumbPad: Vec3;
  /** Joint points of every finger and the thumb, base to tip. */
  chains: Record<Finger | "thumb", Vec3[]>;
}

export function handPoints(hand: HandDims, curl: FingerCurl): HandPoints {
  const pads = {} as Record<Finger, Vec3>;
  const chains = {} as Record<Finger | "thumb", Vec3[]>;
  for (const f of FINGERS) {
    const c = fingerChain(hand.fingers[f], curl.fingers[f], curl.spread[f], hand.fingerRadius);
    pads[f] = c.pad;
    chains[f] = c.joints;
  }
  const t = thumbChain(hand, curl.thumb);
  chains.thumb = t.joints;
  return { palm: palmCentre(hand), pads, thumbPad: t.pad, chains };
}

/** Signed distance from a point (phone frame) to the phone's box: negative inside. */
function boxDistance(box: PhoneBox, x: Vec3): number {
  const q = [Math.abs(x[0]) - box.w / 2, Math.abs(x[1]) - box.h / 2, Math.abs(x[2]) - box.d / 2];
  const out = Math.hypot(Math.max(q[0], 0), Math.max(q[1], 0), Math.max(q[2], 0));
  return out + Math.min(Math.max(q[0], q[1], q[2]), 0);
}

/** Distance from a point (phone frame) to the long side face at `side` (±1). */
function edgeDistance(box: PhoneBox, x: Vec3, side: number): number {
  const dx = x[0] - (side * box.w) / 2;
  const dy = Math.max(0, Math.abs(x[1]) - box.h / 2);
  const dz = Math.max(0, Math.abs(x[2]) - box.d / 2);
  return Math.hypot(dx, dy, dz);
}

/** The phone's pose in the hand frame for a grip spec. */
function placePhone(hand: HandDims, box: PhoneBox, s: GripSpec): { p: Vec3; q: Quat } {
  // The hand's axes in the phone's frame: the palm faces the screen side through the back.
  const xh: Vec3 = [0, 0, -1];
  const yh: Vec3 = [s.edge * Math.cos(s.tilt), -s.edge * Math.sin(s.tilt), 0];
  const zh: Vec3 = [yh[1], -yh[0], 0]; // xh × yh
  const handInPhone = fromBasis(xh, yh, zh);
  const palm = palmCentre(hand);
  // Place the palm centre on the back face so that the middle knuckle sits `inset` short of
  // the wrapped edge, and at `along` of the height.
  const knuckle = rotate(handInPhone, sub(hand.fingers.middle.mcp, palm));
  const pc: Vec3 = [s.edge * (box.w / 2 - s.inset) - knuckle[0], s.along * box.h, -box.d / 2];
  const wrist = sub(pc, rotate(handInPhone, palm));
  const q = conj(handInPhone);
  return { p: rotate(q, scale(wrist, -1)), q };
}

/** Grid search, then refinement, over box-bounded parameters (deterministic). */
function minimise(
  lo: number[],
  hi: number[],
  steps: number[],
  cost: (x: number[], bound: number) => number,
): number[] {
  let best = lo.slice();
  let bestCost = Number.POSITIVE_INFINITY;
  const n = lo.length;
  const scan = (a: number[], b: number[], st: number[]) => {
    const idx = new Array(n).fill(0);
    const counts = a.map((v, i) => Math.max(1, Math.round((b[i] - v) / st[i]) + 1));
    for (;;) {
      const x = idx.map((k, i) => Math.min(b[i], a[i] + k * st[i]));
      const c = cost(x, bestCost);
      if (c < bestCost) {
        bestCost = c;
        best = x;
      }
      let i = 0;
      while (i < n && ++idx[i] >= counts[i]) idx[i++] = 0;
      if (i === n) break;
    }
  };
  scan(lo, hi, steps);
  // Refine: ±2 steps around the best, each round three times finer.
  let st = steps;
  for (let round = 0; round < 5; round++) {
    st = st.map((s) => s / 3);
    const c = best.slice();
    scan(
      c.map((v, i) => Math.max(lo[i], v - st[i] * 2)),
      c.map((v, i) => Math.min(hi[i], v + st[i] * 2)),
      st,
    );
  }
  return best;
}

/** How far a finger spreads sideways at its knuckle, and from its neighbour. */
const SPREAD_MAX = 20 * DEG;
const FAN_MAX = 12 * DEG;
const FAN_BACK = 2 * DEG;
/** Fitting order: each finger with the neighbour it fans from (the middle finger first). */
const FAN_ORDER: [Finger, Finger | null][] = [
  ["middle", null],
  ["index", "middle"],
  ["ring", "middle"],
  ["pinky", "ring"],
];
/** DIP flexion follows PIP flexion (the tendons couple them). */
const DIP_RATIO = 0.75;
/** Bones keep this much of their radius clear of the phone (the skin gives a little). */
const SKIN_GIVE = 0.001;

/** Fits the finger and thumb curls of grip `id` (or of spec `s`) to a hand and a phone. */
export function fitGrip(hand: HandDims, box: PhoneBox, id: GripId, s: GripSpec = GRIP_SPECS[baseGrip(id)]): FingerCurl {
  const base = baseGrip(id);
  if (base !== id) return turned(fitGrip(hand, box, base, s));
  const phone = placePhone(hand, box, s);
  const toPhone = (x: Vec3) => rotate(conj(phone.q), sub(x, phone.p));
  // How far a bone line enters the phone (with its radius), sampled along each bone.
  const intrusion = (joints: Vec3[], r: number) => {
    const local = joints.map(toPhone);
    let worst = 0;
    for (let i = 0; i + 1 < local.length; i++) {
      for (let k = 0; k <= 4; k++) {
        worst = Math.max(worst, r - SKIN_GIVE - boxDistance(box, lerp3(local[i], local[i + 1], k / 4)));
      }
    }
    return worst;
  };

  const fingers = {} as Record<Finger, [number, number, number]>;
  const spread = {} as Record<Finger, number>;
  // The middle finger first, then outward: each neighbour fans away from it (index toward the
  // thumb, ring and pinky away) by at most `FAN_MAX`, so the fingers never cross.
  for (const [f, next] of FAN_ORDER) {
    const dims = hand.fingers[f];
    const ref = next ? spread[next] : 0;
    const [sLo, sHi] = !next
      ? [-SPREAD_MAX / 2, SPREAD_MAX / 2]
      : f === "index"
        ? [ref - FAN_BACK, ref + FAN_MAX]
        : [ref - FAN_MAX, ref + FAN_BACK];
    const curlOf = (x: number[]): [number, number, number] => [x[0], x[1], Math.min(x[1] * DIP_RATIO, 80 * DEG)];
    // x = [MCP, PIP, spread]; a spread costs more than a curl (fingers rest together).
    const best = minimise(
      [-15 * DEG, 0, Math.max(-SPREAD_MAX, sLo)],
      [95 * DEG, 115 * DEG, Math.min(SPREAD_MAX, sHi)],
      [5 * DEG, 5 * DEG, 4 * DEG],
      (x, bound) => {
        const c = fingerChain(dims, curlOf(x), x[2], hand.fingerRadius);
        const miss = edgeDistance(box, toPhone(c.pad), s.edge) / 0.001;
        const base = miss * miss + 0.5 * (x[0] * x[0] + x[1] * x[1]) + 4 * x[2] * x[2];
        if (base >= bound) return base;
        const into = intrusion(c.joints, hand.fingerRadius) / 0.001;
        return base + 50 * into * into;
      },
    );
    fingers[f] = curlOf(best);
    spread[f] = best[2];
  }

  // x = [yaw, pitch, roll, MCP]; IP follows MCP.
  const thumbOf = (x: number[]): ThumbCurl => ({ yaw: x[0], pitch: x[1], roll: x[2], cmc: 0, mcp: x[3], ip: x[3] * 0.8 });
  const tb = minimise(
    [-60 * DEG, -20 * DEG, -90 * DEG, 0],
    [60 * DEG, 70 * DEG, 90 * DEG, 80 * DEG],
    [10 * DEG, 10 * DEG, 20 * DEG, 10 * DEG],
    (x, bound) => {
      const c = thumbChain(hand, thumbOf(x));
      const miss = edgeDistance(box, toPhone(c.pad), -s.edge) / 0.001;
      const base = miss * miss + 0.5 * (x[0] * x[0] + x[1] * x[1] + x[2] * x[2] + x[3] * x[3]);
      if (base >= bound) return base;
      const into = intrusion(c.joints, hand.thumb.radius) / 0.001;
      return base + 50 * into * into;
    },
  );
  return { phone, fingers, spread, thumb: thumbOf(tb) };
}

/** Every grip fitted to a hand and a phone. */
export function fitGrips(hand: HandDims, box: PhoneBox): Record<GripId, FingerCurl> {
  const portrait = fitGrip(hand, box, "portrait");
  const ear = fitGrip(hand, box, "ear");
  return { portrait, landscape: fitGrip(hand, box, "landscape"), ear, portraitTurned: turned(portrait), earTurned: turned(ear) };
}

/**
 * A grip with the phone turned end for end about its screen's normal: the box fills the same
 * space, so every finger stays where it is.
 */
function turned(c: FingerCurl): FingerCurl {
  return { ...c, phone: { p: [...c.phone.p], q: mul(c.phone.q, rotZ(Math.PI)) } };
}

let defaults: Record<GripId, FingerCurl> | null = null;

/**
 * The grips of a 1.75 m person's hand on the Xiaomi 14T Pro (the renderer refits per phone),
 * fitted on first use, not when the module loads.
 */
export function defaultGrips(): Record<GripId, FingerCurl> {
  defaults ??= fitGrips(handForHeight(REF_HEIGHT_M), XIAOMI_14T_PRO);
  return defaults;
}

/** A grip part way (`t` 0-1) from `a` to `b`: placement and every curl blended continuously. */
export function blendCurl(a: FingerCurl, b: FingerCurl, t: number): FingerCurl {
  const fingers = {} as Record<Finger, [number, number, number]>;
  const spread = {} as Record<Finger, number>;
  for (const f of FINGERS) {
    fingers[f] = [0, 1, 2].map((i) => lerp(a.fingers[f][i], b.fingers[f][i], t)) as [number, number, number];
    spread[f] = lerp(a.spread[f], b.spread[f], t);
  }
  const th = {} as ThumbCurl;
  for (const k of ["yaw", "pitch", "roll", "cmc", "mcp", "ip"] as const) th[k] = lerp(a.thumb[k], b.thumb[k], t);
  return { phone: { p: lerp3(a.phone.p, b.phone.p, t), q: slerp(a.phone.q, b.phone.q, t) }, fingers, spread, thumb: th };
}
