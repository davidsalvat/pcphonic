// Shared by the figure tests: a seeded PRNG, random orientations and the joint-limit check.
import { expect } from "vitest";
import { type ArmPose, type JointAngles, LIMITS } from "./arm";
import { normalize, type Quat } from "./orient";

/** Floating-point slack on the limits (radians). */
const EPS = 1e-9;

/** Deterministic PRNG (mulberry32): every sweep is reproducible. */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** A uniformly random unit quaternion (Shoemake). */
export function randomQuat(r: () => number): Quat {
  const [u1, u2, u3] = [r(), r(), r()];
  const a = Math.sqrt(1 - u1);
  const b = Math.sqrt(u1);
  return normalize([
    a * Math.sin(2 * Math.PI * u2),
    a * Math.cos(2 * Math.PI * u2),
    b * Math.sin(2 * Math.PI * u3),
    b * Math.cos(2 * Math.PI * u3),
  ]);
}

/** Every joint angle within the plan's limits (wrist, forearm, elbow, shoulder cone). */
export function expectWithinLimits(pose: ArmPose | JointAngles) {
  expect(Math.abs(pose.flex)).toBeLessThanOrEqual(LIMITS.flex + EPS);
  expect(Math.abs(pose.dev)).toBeLessThanOrEqual(LIMITS.dev + EPS);
  expect(Math.abs(pose.twist)).toBeLessThanOrEqual(LIMITS.twist + EPS);
  expect(pose.elbow).toBeGreaterThanOrEqual(-EPS);
  expect(pose.elbow).toBeLessThanOrEqual(LIMITS.elbow + EPS);
  expect(pose.elev).toBeLessThanOrEqual(LIMITS.elev + EPS);
}
