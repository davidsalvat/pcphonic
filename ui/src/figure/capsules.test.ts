import { describe, expect, it } from "vitest";
import {
  type BoneSample,
  type Capsule,
  ISLAND_BUMP_M,
  type Push,
  RETRY_FRAMES,
  RETRY_MAX_FRAMES,
  SKIN_M,
  fitCapsules,
  phonePoints,
  pushOut,
  updateCapsules,
} from "./capsules";
import { fromAxisAngle, mul, type Quat, rotate, type Vec3 } from "./orient";
import { type PhoneBox, phoneBox } from "./phone";

const IDENTITY: Quat = [1, 0, 0, 0];
/** Contact evaluations allowed for a wedged call with a warm start, and a hopeless one. */
const WARM_WEDGE_MAX = 300;
const NO_EXIT_MAX = 10;

const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const len = (v: Vec3) => Math.hypot(v[0], v[1], v[2]);

function cap(bone: string, a: Vec3, b: Vec3, r: number): Capsule {
  return { bone, a: [...a], b: [...b], r, aLocal: [...a], bLocal: [...b] };
}

/** A sphere capsule (both ends at `c`). */
const sphere = (bone: string, c: Vec3, r: number) => cap(bone, c, c, r);

/** World positions of the phone's sample points after moving the pose by `t`. */
function placed(points: Vec3[], p: Vec3, q: Quat, t: Vec3): Vec3[] {
  return points.map((v) => add(add(p, t), rotate(q, v)));
}

/** Smallest distance from any point to the sphere's surface (negative = inside). */
function clearance(points: Vec3[], c: Vec3, r: number): number {
  return Math.min(...points.map((v) => len(sub(v, c)) - r));
}

function segDist(x: Vec3, a: Vec3, b: Vec3): number {
  const ab = sub(b, a);
  const l2 = ab[0] ** 2 + ab[1] ** 2 + ab[2] ** 2;
  let t = l2 > 0 ? ((x[0] - a[0]) * ab[0] + (x[1] - a[1]) * ab[1] + (x[2] - a[2]) * ab[2]) / l2 : 0;
  t = Math.max(0, Math.min(1, t));
  return len(sub(x, [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t]));
}

/** A dense grid over the whole surface of the phone's box, in its own frame. */
function denseBox(box: PhoneBox, n = 24): Vec3[] {
  const out: Vec3[] = [];
  const h = [box.w / 2, box.h / 2, box.d / 2];
  for (let axis = 0; axis < 3; axis++) {
    const [u, v] = [(axis + 1) % 3, (axis + 2) % 3];
    for (const side of [-1, 1]) {
      for (let i = 0; i <= n; i++) {
        for (let j = 0; j <= n; j++) {
          const p: Vec3 = [0, 0, 0];
          p[axis] = side * h[axis];
          p[u] = -h[u] + (2 * h[u] * i) / n;
          p[v] = -h[v] + (2 * h[v] * j) / n;
          out.push(p);
        }
      }
    }
  }
  return out;
}

/** Smallest distance from the phone (dense surface grid and sample points) to any capsule. */
function residual(points: Vec3[], p: Vec3, q: Quat, t: Vec3, caps: Capsule[]): number {
  let worst = Number.POSITIVE_INFINITY;
  for (const w of placed(points, p, q, t)) {
    for (const c of caps) worst = Math.min(worst, segDist(w, c.a, c.b) - c.r);
  }
  return worst;
}

describe("fitCapsules", () => {
  it("fit_cylinder_of_points_gives_its_radius", () => {
    // Radii spread over 0.04-0.06: the fit must be their 72nd percentile.
    const vertices: Vec3[] = [];
    const radii: number[] = [];
    for (let i = 0; i < 20; i++) {
      for (let k = 0; k < 16; k++) {
        const ang = (k / 16) * 2 * Math.PI;
        const r = 0.04 + (0.02 * (((i * 16 + k) * 37) % 101)) / 100;
        radii.push(r);
        vertices.push([r * Math.cos(ang), 1 + 0.3 * (i / 19), r * Math.sin(ang)]);
      }
    }
    radii.sort((a, b) => a - b);
    const at = (radii.length - 1) * 0.72;
    const lo = Math.floor(at);
    const p72 = radii[lo] + (radii[lo + 1] - radii[lo]) * (at - lo);
    const bones: BoneSample[] = [
      { name: "spine", head: [0, 1, 0], tail: [0, 1.3, 0], vertices, bindQ: IDENTITY },
    ];
    const caps = fitCapsules(bones);
    expect(caps).toHaveLength(1);
    expect(caps[0].bone).toBe("spine");
    expect(Math.abs(caps[0].r - p72)).toBeLessThan(1e-12);
    expect(Math.abs(caps[0].r - 0.05) / 0.05).toBeLessThan(0.2);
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
    const [c] = fitCapsules([
      { name: "head", head: [0, 1.5, 0], tail: null, vertices, bindQ: IDENTITY },
    ]);
    expect(len(sub(c.a, [0, 1.6, 0]))).toBeLessThan(0.005);
    expect(c.a).toEqual(c.b);
    expect(Math.abs(c.r - 0.09)).toBeLessThan(0.0045);
  });

  it("bone_with_too_few_vertices_gets_no_capsule", () => {
    const vertices: Vec3[] = Array.from({ length: 7 }, (_, i) => [0.01 * i, 0, 0] as Vec3);
    const bone = { name: "toe", head: [0, 0, 0] as Vec3, tail: [0.1, 0, 0] as Vec3, vertices };
    expect(fitCapsules([{ ...bone, bindQ: IDENTITY }])).toEqual([]);
  });
});

describe("updateCapsules", () => {
  function armVertices(): Vec3[] {
    const vertices: Vec3[] = [];
    for (let i = 0; i < 10; i++) {
      for (let k = 0; k < 8; k++) {
        const ang = (k / 8) * 2 * Math.PI;
        vertices.push([0.1 + 0.2 * (i / 9), 0.5 + 0.04 * Math.cos(ang), 0.04 * Math.sin(ang)]);
      }
    }
    return vertices;
  }
  const head: Vec3 = [0.1, 0.5, 0];
  const tail: Vec3 = [0.3, 0.5, 0];

  it("update_capsules_moves_rigidly", () => {
    const caps = fitCapsules([{ name: "arm", head, tail, vertices: armVertices(), bindQ: IDENTITY }]);
    const q = fromAxisAngle([0, 0, 1], Math.PI / 2);
    updateCapsules(caps, new Map([["arm", { p: [1, 1, 1] as Vec3, q }]]));
    expect(len(sub(caps[0].a, [1, 1, 1]))).toBeLessThan(1e-9);
    expect(len(sub(caps[0].b, [1, 1.2, 1]))).toBeLessThan(1e-9);
  });

  it("bind_pose_transform_keeps_the_capsule_in_place", () => {
    const bindQ = fromAxisAngle([0.6, 0, 0.8], 1.1);
    const caps = fitCapsules([{ name: "arm", head, tail, vertices: armVertices(), bindQ }]);
    const [a, b] = [[...caps[0].a] as Vec3, [...caps[0].b] as Vec3];
    updateCapsules(caps, new Map([["arm", { p: head, q: bindQ }]]));
    expect(len(sub(caps[0].a, a))).toBeLessThan(1e-12);
    expect(len(sub(caps[0].b, b))).toBeLessThan(1e-12);
  });

  it("rotated_bone_moves_its_capsule_from_the_bind_pose", () => {
    const bindQ = fromAxisAngle([0, 1, 0], 0.4);
    const caps = fitCapsules([{ name: "arm", head, tail, vertices: armVertices(), bindQ }]);
    // Turn the bone 90° about +Z (around its head) and move its head to (0, 1, 0).
    const r = fromAxisAngle([0, 0, 1], Math.PI / 2);
    updateCapsules(caps, new Map([["arm", { p: [0, 1, 0] as Vec3, q: mul(r, bindQ) }]]));
    expect(len(sub(caps[0].a, [0, 1, 0]))).toBeLessThan(1e-12);
    expect(len(sub(caps[0].b, [0, 1.2, 0]))).toBeLessThan(1e-12);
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
    // The camera island: upper area, top-left seen from the back (+X with the screen at +Z).
    const island = pts.filter((v) => v[2] < -box.d / 2 - eps);
    expect(island).toHaveLength(4);
    for (const v of island) {
      expect(v[1]).toBeGreaterThan(0);
      expect(v[0]).toBeGreaterThan(0);
    }
  });
});

describe("pushOut", () => {
  const box = phoneBox(null);
  const pts = phonePoints(box);
  const dense = [...denseBox(box), ...pts];

  it("push_out_of_sphere_is_minimal", () => {
    // Phone standing on its bottom edge, half of its height inside the sphere.
    const c: Vec3 = [0, 0, 0];
    const r = 0.1;
    const q = fromAxisAngle([1, 0, 0], Math.PI / 2); // device +Y → scene +Z
    const p: Vec3 = [0, 0, r];
    const { t, clear } = pushOut(pts, box, { p, q }, [sphere("chest", c, r)], new Set());
    expect(clear).toBe(true);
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
    const caps = [sphere("chest", [0, 0, 0], 0.1)];
    const { t, clear } = pushOut(pts, box, pose, caps, new Set());
    expect(pose).toEqual(before);
    expect(t).toHaveLength(3);
    expect(len(t)).toBeGreaterThan(0);
    expect(clear).toBe(true);
    // The pushed phone, same orientation, is outside.
    expect(residual(dense, pose.p, q, t, caps)).toBeGreaterThanOrEqual(0);
  });

  it("excluded_bones_do_not_push", () => {
    const hand = sphere("hand_r", [0, 0, 0], 0.05);
    const out = pushOut(pts, box, { p: [0, 0, 0], q: IDENTITY }, [hand], new Set(["hand_r"]));
    expect(out).toEqual({ t: [0, 0, 0], clear: true });
  });

  it("no_contact_returns_zero", () => {
    const head = [sphere("head", [0, 0, 0], 0.09)];
    const out = pushOut(pts, box, { p: [1, 0, 0], q: IDENTITY }, head, new Set());
    expect(out).toEqual({ t: [0, 0, 0], clear: true });
  });

  it("ear_target_rests_on_head", () => {
    const c: Vec3 = [0, 1.6, 0];
    const r = 0.09;
    // Screen (+Z) toward the head, the phone's centre 1 cm inside the head's surface.
    const q = fromAxisAngle([0, 1, 0], -Math.PI / 2); // device +Z → scene −X
    const p: Vec3 = [c[0] + r - 0.01, c[1], c[2]];
    const { t, clear } = pushOut(pts, box, { p, q }, [sphere("head", c, r)], new Set());
    expect(clear).toBe(true);
    const gap = clearance(placed(dense, p, q, t), c, r);
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThanOrEqual(0.002);
  });

  it("degenerate_input_is_bounded", () => {
    const big = [sphere("a", [0, 0, 0], 1)];
    const nan = pushOut(pts, box, { p: [Number.NaN, 0, 0], q: IDENTITY }, big, new Set());
    expect(nan).toEqual({ t: [0, 0, 0], clear: false });
    const huge = pushOut(pts, box, { p: [0, 0, 0], q: IDENTITY }, [sphere("a", [0, 0, 0], 50)], new Set());
    expect(len(huge.t)).toBeLessThanOrEqual(0.5 + 1e-12);
    expect(huge.clear).toBe(false);
  });

  it("arm_on_the_phone_axis_exits_sideways", () => {
    // An arm along the phone's width, through its centre (and 0.1 µm off it).
    const arm = [cap("arm", [-0.3, 0, 0], [0.3, 0, 0], 0.04)];
    for (const y of [0, 1e-7]) {
      const p: Vec3 = [0, y, 0];
      const { t, clear } = pushOut(pts, box, { p, q: IDENTITY }, arm, new Set());
      expect(clear).toBe(true);
      expect(Math.abs(t[0])).toBeLessThan(1e-9); // never slides along the arm
      expect(len(t)).toBeLessThanOrEqual(0.04 + box.d / 2 + ISLAND_BUMP_M + SKIN_M + 1e-6);
      expect(residual(dense, p, IDENTITY, t, arm)).toBeGreaterThanOrEqual(0);
    }
  });

  it("torso_through_the_phone_exits_sideways", () => {
    const torso = [cap("torso", [0, 1.0, 0], [0, 1.4, 0], 0.15)];
    const p: Vec3 = [0, 1.2, 0];
    const { t, clear } = pushOut(pts, box, { p, q: IDENTITY }, torso, new Set());
    expect(clear).toBe(true);
    expect(Math.abs(t[1])).toBeLessThan(1e-9); // not out of the end cap
    expect(len(t)).toBeLessThanOrEqual(0.15 + box.d / 2 + ISLAND_BUMP_M + SKIN_M + 1e-6);
    expect(residual(dense, p, IDENTITY, t, torso)).toBeGreaterThanOrEqual(0);
  });

  it("wedge_between_two_capsules_gets_out", () => {
    // Torso and upper arm touching (no gap); the phone wedged in the armpit.
    const torso = cap("torso", [0, 1.0, 0], [0, 1.4, 0], 0.15);
    const arm = cap("arm", [0.2, 1.05, 0], [0.2, 1.35, 0], 0.05);
    const p: Vec3 = [0.15, 1.2, 0];
    for (const q of [fromAxisAngle([0, 1, 0], Math.PI / 2), IDENTITY]) {
      const { t, clear } = pushOut(pts, box, { p, q }, [torso, arm], new Set());
      expect(clear).toBe(true);
      expect(len(t)).toBeLessThanOrEqual(0.5);
      expect(residual(dense, p, q, t, [torso, arm])).toBeGreaterThanOrEqual(-SKIN_M);
    }
  });

  it("thin_forearm_across_the_screen_pushes", () => {
    // A forearm through the lower screen, perpendicular to it, between the sample points.
    const fore = [cap("fore", [0, -0.04, -0.2], [0, -0.04, 0.2], 0.035)];
    const p: Vec3 = [0, 0, 0];
    const { t, clear } = pushOut(pts, box, { p, q: IDENTITY }, fore, new Set());
    expect(len(t)).toBeGreaterThan(0);
    expect(clear).toBe(true);
    expect(residual(dense, p, IDENTITY, t, fore)).toBeGreaterThanOrEqual(0);
  });

  const torso = cap("torso", [0, 1.0, 0], [0, 1.4, 0], 0.15);
  const arm = cap("arm", [0.2, 1.05, 0], [0.2, 1.35, 0], 0.05);

  /** Frame `k` of an edge-on phone sliding slowly through the armpit wedge with a wobble. */
  function wedgeFrame(k: number): { p: Vec3; q: Quat } {
    const x = 0.13 + (0.04 * k) / 200;
    const ang = Math.PI / 2 + 0.2 * Math.sin(k / 20);
    return { p: [x, 1.2, (0.0005 * k) / 200], q: fromAxisAngle([0, 1, 0], ang) };
  }

  it("wedge_motion_is_continuous", () => {
    let prev: Vec3 | null = null;
    let prefer: Push | undefined;
    let maxJump = 0;
    for (let k = 0; k <= 200; k++) {
      const pose = wedgeFrame(k);
      const out = pushOut(pts, box, pose, [torso, arm], new Set(), prefer);
      expect(out.clear).toBe(true);
      const at = add(pose.p, out.t);
      if (prev) maxJump = Math.max(maxJump, len(sub(at, prev)));
      prev = at;
      prefer = out;
    }
    expect(maxJump).toBeLessThanOrEqual(0.01);
  });

  it("wedged_call_with_prefer_is_cheap", () => {
    const pose = wedgeFrame(100);
    const cold = { evaluations: 0 };
    const first = pushOut(pts, box, pose, [torso, arm], new Set(), undefined, cold);
    const warm = { evaluations: 0 };
    const out = pushOut(pts, box, pose, [torso, arm], new Set(), first, warm);
    expect(out.clear).toBe(true);
    expect(warm.evaluations).toBeLessThanOrEqual(WARM_WEDGE_MAX);
    expect(warm.evaluations).toBeLessThan(cold.evaluations / 4);
  });

  it("no_way_out_is_cheap_with_prefer", () => {
    const big = [cap("big", [0, 1.0, 0], [0, 1.4, 0], 0.6)];
    const pose = { p: [0, 1.2, 0] as Vec3, q: IDENTITY };
    const first = pushOut(pts, box, pose, big, new Set());
    expect(first.clear).toBe(false);
    const stats = { evaluations: 0 };
    const out = pushOut(pts, box, pose, big, new Set(), first, stats);
    expect(out.clear).toBe(false);
    expect(len(out.t)).toBeLessThanOrEqual(0.5 + 1e-12);
    expect(stats.evaluations).toBeLessThanOrEqual(NO_EXIT_MAX);
  });

  it("prefer_blocked_by_a_new_capsule_finds_the_other_side", () => {
    const pose = { p: [0.15, 1.2, 0] as Vec3, q: fromAxisAngle([0, 1, 0], Math.PI / 2) };
    const first = pushOut(pts, box, pose, [torso, arm], new Set());
    expect(first.clear).toBe(true);
    const side = Math.sign(first.t[2]);
    // Sudden: a forearm lands across the previous way out.
    const fore = cap("fore", [0, 1.2, side * 0.12], [0.3, 1.2, side * 0.12], 0.05);
    const caps = [torso, arm, fore];
    const blocked = pushOut(pts, box, pose, caps, new Set(), first);
    expect(blocked.clear).toBe(true);
    expect(blocked.t[2] * side).toBeLessThan(0);
    expect(residual(dense, pose.p, pose.q, blocked.t, caps)).toBeGreaterThanOrEqual(-SKIN_M);
    // Gradual: the forearm swings in over 20 frames; no frame is left inside.
    let out = first;
    for (let k = 0; k <= 120; k++) {
      const z = side * (0.4 - 0.28 * Math.min(1, k / 20));
      const swing = cap("fore", [0, 1.2, z], [0.3, 1.2, z], 0.05);
      out = pushOut(pts, box, pose, [torso, arm, swing], new Set(), out);
      expect(out.clear).toBe(true);
    }
  });

  it("stale_no_exit_recovers_when_an_exit_appears", () => {
    const pose = { p: [0.15, 1.2, 0] as Vec3, q: fromAxisAngle([0, 1, 0], Math.PI / 2) };
    const big = [cap("big", [0, 1.0, 0], [0, 1.4, 0], 0.7)];
    let out = pushOut(pts, box, pose, big, new Set());
    out = pushOut(pts, box, pose, big, new Set(), out);
    expect(out.clear).toBe(false);
    // The big capsule is gone; only the wedge remains (the natural push cannot solve it).
    let frames = 0;
    while (!out.clear && frames <= RETRY_FRAMES + 1) {
      out = pushOut(pts, box, pose, [torso, arm], new Set(), out);
      frames++;
    }
    expect(out.clear).toBe(true);
    expect(residual(dense, pose.p, pose.q, out.t, [torso, arm])).toBeGreaterThanOrEqual(-SKIN_M);
    // A fresh way out, not one dragged along the stale direction.
    const fresh = pushOut(pts, box, pose, [torso, arm], new Set());
    expect(len(out.t)).toBeLessThanOrEqual(len(fresh.t) + 0.02);
  });

  it("wedge_side_switches_when_much_shorter", () => {
    // The phone slides toward its exit side, so that side keeps getting longer; once the
    // other side is clearly shorter, the push switches to it.
    const q = fromAxisAngle([0, 1, 0], Math.PI / 2);
    let out = pushOut(pts, box, { p: [0.15, 1.2, 0], q }, [torso, arm], new Set());
    const side = Math.sign(out.t[2]);
    for (let k = 1; k <= 60; k++) {
      const pose = { p: [0.15, 1.2, -side * 0.002 * k] as Vec3, q };
      out = pushOut(pts, box, pose, [torso, arm], new Set(), out);
      expect(out.clear).toBe(true);
    }
    const fresh = pushOut(pts, box, { p: [0.15, 1.2, -side * 0.12], q }, [torso, arm], new Set());
    expect(len(out.t)).toBeLessThanOrEqual(Math.max(len(fresh.t) + 0.02, len(fresh.t) / 0.7) + 1e-9);
  });

  it("no_exit_search_backs_off", () => {
    // A hopeless phone (no way out at all) searches again after 10 calls, then 20, 40, 80, and
    // from then on every 120: the costly search fades out while it stays hopeless.
    const big = [cap("big", [0, 1.0, 0], [0, 1.4, 0], 0.7)];
    const pose = { p: [0.15, 1.2, 0] as Vec3, q: IDENTITY };
    let out = pushOut(pts, box, pose, big, new Set());
    expect(out).toMatchObject({ clear: false, retryIn: RETRY_FRAMES });
    const searched: number[] = [];
    for (let call = 1; call <= 400; call++) {
      const stats = { evaluations: 0 };
      out = pushOut(pts, box, pose, big, new Set(), out, stats);
      expect(out.clear).toBe(false);
      if (stats.evaluations > NO_EXIT_MAX) searched.push(call);
    }
    const gaps = searched.map((c, i) => c - (i ? searched[i - 1] : 0) - 1);
    expect(gaps).toEqual([10, 20, 40, 80, RETRY_MAX_FRAMES, RETRY_MAX_FRAMES]);
    expect(RETRY_MAX_FRAMES).toBe(120);
  });

  it("back_off_starts_over_once_clear", () => {
    // Out of the hopeless spot and back in: the first retry is again 10 calls away.
    const big = [cap("big", [0, 1.0, 0], [0, 1.4, 0], 0.7)];
    const pose = { p: [0.15, 1.2, 0] as Vec3, q: IDENTITY };
    let out = pushOut(pts, box, pose, big, new Set());
    for (let call = 0; call < 40; call++) out = pushOut(pts, box, pose, big, new Set(), out);
    out = pushOut(pts, box, { p: [3, 1.2, 0], q: IDENTITY }, big, new Set(), out);
    expect(out.clear).toBe(true);
    out = pushOut(pts, box, pose, big, new Set(), out);
    expect(out).toMatchObject({ clear: false, retryIn: RETRY_FRAMES });
  });
});
