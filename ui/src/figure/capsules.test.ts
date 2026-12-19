import { describe, expect, it } from "vitest";
import {
  type BoneSample,
  type Capsule,
  ISLAND_BUMP_M,
  fitCapsules,
  phonePoints,
  pushOut,
  updateCapsules,
} from "./capsules";
import { fromAxisAngle, type Quat, rotate, type Vec3 } from "./orient";
import { phoneBox } from "./phone";

const IDENTITY: Quat = [1, 0, 0, 0];

const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const len = (v: Vec3) => Math.hypot(v[0], v[1], v[2]);

/** A sphere capsule (both ends at `c`). */
function sphere(bone: string, c: Vec3, r: number): Capsule {
  return { bone, a: [...c], b: [...c], r, aLocal: [...c], bLocal: [...c] };
}

/** World positions of the phone's sample points after moving the pose by `t`. */
function placed(points: Vec3[], p: Vec3, q: Quat, t: Vec3): Vec3[] {
  return points.map((v) => add(add(p, t), rotate(q, v)));
}

/** Smallest distance from any point to the sphere's surface (negative = inside). */
function clearance(points: Vec3[], c: Vec3, r: number): number {
  return Math.min(...points.map((v) => len(sub(v, c)) - r));
}

describe("fitCapsules", () => {
  it("fit_cylinder_of_points_gives_its_radius", () => {
    const vertices: Vec3[] = [];
    for (let i = 0; i < 20; i++) {
      for (let k = 0; k < 16; k++) {
        const ang = (k / 16) * 2 * Math.PI;
        vertices.push([0.05 * Math.cos(ang), 1 + 0.3 * (i / 19), 0.05 * Math.sin(ang)]);
      }
    }
    const bones: BoneSample[] = [{ name: "spine", head: [0, 1, 0], tail: [0, 1.3, 0], vertices }];
    const caps = fitCapsules(bones);
    expect(caps).toHaveLength(1);
    expect(caps[0].bone).toBe("spine");
    expect(Math.abs(caps[0].r - 0.05) / 0.05).toBeLessThan(0.05);
  });

  it("leaf_bone_gets_a_sphere_at_the_centroid", () => {
    const vertices: Vec3[] = [];
    for (let k = 0; k < 40; k++) {
      const u = Math.acos(1 - (2 * (k + 0.5)) / 40);
      const v = k * 2.399963;
      vertices.push([
        0.09 * Math.sin(u) * Math.cos(v),
        1.6 + 0.09 * Math.cos(u),
        0.09 * Math.sin(u) * Math.sin(v),
      ]);
    }
    const [cap] = fitCapsules([{ name: "head", head: [0, 1.5, 0], tail: null, vertices }]);
    expect(len(sub(cap.a, [0, 1.6, 0]))).toBeLessThan(0.005);
    expect(cap.a).toEqual(cap.b);
    expect(Math.abs(cap.r - 0.09)).toBeLessThan(0.0045);
  });

  it("bone_with_too_few_vertices_gets_no_capsule", () => {
    const vertices: Vec3[] = Array.from({ length: 7 }, (_, i) => [0.01 * i, 0, 0] as Vec3);
    expect(fitCapsules([{ name: "toe", head: [0, 0, 0], tail: [0.1, 0, 0], vertices }])).toEqual([]);
  });
});

describe("updateCapsules", () => {
  it("update_capsules_moves_rigidly", () => {
    const vertices: Vec3[] = [];
    for (let i = 0; i < 10; i++) {
      for (let k = 0; k < 8; k++) {
        const ang = (k / 8) * 2 * Math.PI;
        vertices.push([0.2 * (i / 9), 0.04 * Math.cos(ang), 0.04 * Math.sin(ang)]);
      }
    }
    const caps = fitCapsules([
      { name: "arm", head: [0, 0, 0], tail: [0.2, 0, 0], vertices, bindQ: IDENTITY },
    ]);
    const q = fromAxisAngle([0, 0, 1], Math.PI / 2);
    updateCapsules(caps, new Map([["arm", { p: [1, 1, 1] as Vec3, q }]]));
    expect(len(sub(caps[0].a, [1, 1, 1]))).toBeLessThan(1e-9);
    expect(len(sub(caps[0].b, [1, 1.2, 1]))).toBeLessThan(1e-9);
  });
});

describe("phonePoints", () => {
  it("phone_points_are_thirty_inside_the_box", () => {
    const box = phoneBox(null);
    const pts = phonePoints(box);
    expect(pts).toHaveLength(30);
    const eps = 1e-12;
    for (const [x, y, z] of pts) {
      expect(Math.abs(x)).toBeLessThanOrEqual(box.w / 2 + eps);
      expect(Math.abs(y)).toBeLessThanOrEqual(box.h / 2 + eps);
      expect(z).toBeLessThanOrEqual(box.d / 2 + eps);
      expect(z).toBeGreaterThanOrEqual(-box.d / 2 - ISLAND_BUMP_M - eps);
    }
    const island = pts.filter((v) => v[2] < -box.d / 2 - eps);
    expect(island).toHaveLength(4);
    for (const v of island) expect(v[1]).toBeGreaterThan(0);
  });
});

describe("pushOut", () => {
  const box = phoneBox(null);
  const pts = phonePoints(box);

  it("push_out_of_sphere_is_minimal", () => {
    // Phone standing on its bottom edge, half of its height inside the sphere.
    const c: Vec3 = [0, 0, 0];
    const r = 0.1;
    const q = fromAxisAngle([1, 0, 0], Math.PI / 2); // device +Y → scene +Z
    const p: Vec3 = [0, 0, r];
    const t = pushOut(pts, { p, q }, [sphere("chest", c, r)], new Set());
    expect(Math.abs(t[0])).toBeLessThan(1e-9);
    expect(Math.abs(t[1])).toBeLessThan(1e-9);
    expect(Math.abs(t[2] - box.h / 2)).toBeLessThanOrEqual(0.001);
    const gap = clearance(placed(pts, p, q, t), c, r);
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(0.001);
  });

  it("push_never_rotates", () => {
    const q = fromAxisAngle([0.6, 0.8, 0], 0.7);
    const pose = { p: [0.05, 0.02, 0.03] as Vec3, q };
    const before = { p: [...pose.p], q: [...pose.q] };
    const t = pushOut(pts, pose, [sphere("chest", [0, 0, 0], 0.1)], new Set());
    expect(pose).toEqual(before);
    expect(t).toHaveLength(3);
    expect(len(t)).toBeGreaterThan(0);
    // The pushed phone, same orientation, is outside.
    expect(clearance(placed(pts, pose.p, q, t), [0, 0, 0], 0.1)).toBeGreaterThanOrEqual(0);
  });

  it("excluded_bones_do_not_push", () => {
    const hand = sphere("hand_r", [0, 0, 0], 0.05);
    const t = pushOut(pts, { p: [0, 0, 0], q: IDENTITY }, [hand], new Set(["hand_r"]));
    expect(t).toEqual([0, 0, 0]);
  });

  it("no_contact_returns_zero", () => {
    const t = pushOut(pts, { p: [1, 0, 0], q: IDENTITY }, [sphere("head", [0, 0, 0], 0.09)], new Set());
    expect(t).toEqual([0, 0, 0]);
  });

  it("ear_target_rests_on_head", () => {
    const c: Vec3 = [0, 1.6, 0];
    const r = 0.09;
    // Screen (+Z) toward the head, the phone's centre 1 cm inside the head's surface.
    const q = fromAxisAngle([0, 1, 0], -Math.PI / 2); // device +Z → scene −X
    const p: Vec3 = [c[0] + r - 0.01, c[1], c[2]];
    const t = pushOut(pts, { p, q }, [sphere("head", c, r)], new Set());
    const gap = clearance(placed(pts, p, q, t), c, r);
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(0.002);
  });

  it("degenerate_input_is_bounded", () => {
    const nan = pushOut(pts, { p: [Number.NaN, 0, 0], q: IDENTITY }, [sphere("a", [0, 0, 0], 1)], new Set());
    expect(nan).toEqual([0, 0, 0]);
    const huge = pushOut(pts, { p: [0, 0, 0], q: IDENTITY }, [sphere("a", [0, 0, 0], 50)], new Set());
    expect(len(huge)).toBeLessThanOrEqual(0.5 + 1e-12);
  });
});
