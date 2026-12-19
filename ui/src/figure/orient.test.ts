import { describe, expect, it } from "vitest";
import {
  deviceToScene,
  fromAxisAngle,
  mul,
  rotate,
  sceneToDevice,
  yawOf,
  type Quat,
  type Vec3,
} from "./orient";

const close = (a: readonly number[], b: readonly number[], eps = 1e-9) => {
  expect(a.length).toBe(b.length);
  a.forEach((v, i) => expect(Math.abs(v - b[i])).toBeLessThan(eps));
};

/** Deterministic pseudo-random generator (mulberry32) so failures reproduce. */
function rng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function randomUnitQuat(r: () => number): Quat {
  // Shoemake's uniform random rotation.
  const u1 = r();
  const u2 = r() * 2 * Math.PI;
  const u3 = r() * 2 * Math.PI;
  const a = Math.sqrt(1 - u1);
  const b = Math.sqrt(u1);
  return [b * Math.cos(u3), a * Math.sin(u2), a * Math.cos(u2), b * Math.sin(u3)];
}

const SCREEN: Vec3 = [0, 0, 1]; // device Z, out of the screen
const TOP: Vec3 = [0, 1, 0]; // device Y, toward the top edge

describe("deviceToScene", () => {
  it("identity_device_lies_flat_screen_up", () => {
    const s = deviceToScene([1, 0, 0, 0], 0);
    close(rotate(s, SCREEN), [0, 1, 0]);
  });

  it("upright_portrait_faces_user", () => {
    const upright = fromAxisAngle([1, 0, 0], Math.PI / 2);
    const s = deviceToScene(upright, 0);
    close(rotate(s, SCREEN), [0, 0, 1]);
    close(rotate(s, TOP), [0, 1, 0]);
  });

  it("yaw_rezero_removes_heading", () => {
    const r = rng(7);
    for (let i = 0; i < 200; i++) {
      const q = randomUnitQuat(r);
      const heading = yawOf(deviceToScene(q, 0));
      expect(Math.abs(yawOf(deviceToScene(q, heading)))).toBeLessThan(1e-6);
    }
    // A pure turn about world up ends facing the same way as no turn at all.
    const turned = fromAxisAngle([0, 0, 1], 1.2);
    const upright = mul(turned, fromAxisAngle([1, 0, 0], Math.PI / 2));
    const s = deviceToScene(upright, yawOf(deviceToScene(upright, 0)));
    close(rotate(s, SCREEN), [0, 0, 1]);
  });

  it("no_yaw_flag_ignores_yaw", () => {
    const tilt = fromAxisAngle([1, 0, 0], 0.4);
    const base = deviceToScene(tilt, 0, true);
    for (const heading of [-3, -1, 0.5, 2.9]) {
      const q = mul(fromAxisAngle([0, 0, 1], heading), tilt);
      // Whatever yawZero says, the sample's own heading is removed.
      close(deviceToScene(q, 0.7, true), base, 1e-9);
      expect(Math.abs(yawOf(deviceToScene(q, 0.7, true)))).toBeLessThan(1e-9);
    }
  });

  it("orientation_is_applied_as_is", () => {
    const r = rng(42);
    for (let i = 0; i < 200; i++) {
      const q = randomUnitQuat(r);
      const yawZero = (r() * 2 - 1) * Math.PI;
      close(sceneToDevice(deviceToScene(q, yawZero), yawZero), q, 1e-6);
    }
  });
});
