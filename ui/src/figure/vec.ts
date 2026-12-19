// Small vector and rotation helpers for the arm, hand and reach modules (plain arrays).

import { conj, mul, normalize, type Quat, rotate, type Vec3 } from "./orient";

export const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
export const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
export const scale = (a: Vec3, s: number): Vec3 => [a[0] * s, a[1] * s, a[2] * s];
export const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
export const cross = (a: Vec3, b: Vec3): Vec3 => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];
export const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);
export const clamp = (x: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, x));
export const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
export const lerp3 = (a: Vec3, b: Vec3, t: number): Vec3 => [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)];

/** `a / |a|`, or `fallback` when `a` is (nearly) zero. */
export function unit(a: Vec3, fallback: Vec3 = [0, 1, 0]): Vec3 {
  const l = len(a);
  return l > 1e-12 ? scale(a, 1 / l) : [...fallback];
}

/** An angle wrapped to (−π, π]. */
export function wrapAngle(a: number): number {
  const w = Math.atan2(Math.sin(a), Math.cos(a));
  return w === -Math.PI ? Math.PI : w;
}

/** `a` plus the multiple of 2π that brings it nearest to `ref`. */
export function nearAngle(a: number, ref: number): number {
  return a + 2 * Math.PI * Math.round((ref - a) / (2 * Math.PI));
}

/** The rotation whose matrix has columns `x`, `y`, `z` (an orthonormal right-handed basis). */
export function fromBasis(x: Vec3, y: Vec3, z: Vec3): Quat {
  const [m00, m10, m20] = x;
  const [m01, m11, m21] = y;
  const [m02, m12, m22] = z;
  const tr = m00 + m11 + m22;
  let q: Quat;
  if (tr > 0) {
    const s = 0.5 / Math.sqrt(tr + 1);
    q = [0.25 / s, (m21 - m12) * s, (m02 - m20) * s, (m10 - m01) * s];
  } else if (m00 > m11 && m00 > m22) {
    const s = 2 * Math.sqrt(1 + m00 - m11 - m22);
    q = [(m21 - m12) / s, 0.25 * s, (m01 + m10) / s, (m02 + m20) / s];
  } else if (m11 > m22) {
    const s = 2 * Math.sqrt(1 + m11 - m00 - m22);
    q = [(m02 - m20) / s, (m01 + m10) / s, 0.25 * s, (m12 + m21) / s];
  } else {
    const s = 2 * Math.sqrt(1 + m22 - m00 - m11);
    q = [(m10 - m01) / s, (m02 + m20) / s, (m12 + m21) / s, 0.25 * s];
  }
  return normalize(q);
}

/** The shortest rotation taking the unit `a` onto the unit `b` (undefined only for b = −a). */
export function fromTo(a: Vec3, b: Vec3): Quat {
  const c = cross(a, b);
  return normalize([1 + dot(a, b), c[0], c[1], c[2]]);
}

/** Rotations about the local axes. */
export const rotX = (a: number): Quat => [Math.cos(a / 2), Math.sin(a / 2), 0, 0];
export const rotY = (a: number): Quat => [Math.cos(a / 2), 0, Math.sin(a / 2), 0];
export const rotZ = (a: number): Quat => [Math.cos(a / 2), 0, 0, Math.sin(a / 2)];

/** The angle (radians, 0-π) of the rotation taking `a` to `b`. */
export function quatAngle(a: Quat, b: Quat): number {
  const d = Math.abs(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]);
  return 2 * Math.acos(Math.min(1, d));
}

/** The rotation vector (axis × angle, angle in [0, π]) of a unit quaternion. */
export function logQuat(q: Quat): Vec3 {
  const s = q[0] < 0 ? -1 : 1;
  const v: Vec3 = [q[1] * s, q[2] * s, q[3] * s];
  const n = len(v);
  if (n < 1e-12) return scale(v, 2);
  return scale(v, (2 * Math.atan2(n, q[0] * s)) / n);
}

/** Spherical interpolation from `a` (t = 0) to `b` (t = 1), the short way. */
export function slerp(a: Quat, b: Quat, t: number): Quat {
  let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
  const bb: Quat = d < 0 ? [-b[0], -b[1], -b[2], -b[3]] : b;
  d = Math.abs(d);
  if (d > 0.9995) {
    return normalize([lerp(a[0], bb[0], t), lerp(a[1], bb[1], t), lerp(a[2], bb[2], t), lerp(a[3], bb[3], t)]);
  }
  const th = Math.acos(d);
  const sa = Math.sin((1 - t) * th) / Math.sin(th);
  const sb = Math.sin(t * th) / Math.sin(th);
  return normalize([
    sa * a[0] + sb * bb[0],
    sa * a[1] + sb * bb[1],
    sa * a[2] + sb * bb[2],
    sa * a[3] + sb * bb[3],
  ]);
}

/** A frame `(p, q)` applied to a local point. */
export const apply = (p: Vec3, q: Quat, x: Vec3): Vec3 => add(p, rotate(q, x));
/** The local coordinates of a world point in the frame `(p, q)`. */
export const toLocal = (p: Vec3, q: Quat, x: Vec3): Vec3 => rotate(conj(q), sub(x, p));

export { conj, mul, normalize, rotate };
