// Development only (arm.html): draws the arm solver's poses as flat shapes in a few orthographic
// views, to judge by eye whether a reach and a grip look natural. Not part of the app build.
//
//   /arm.html?scene=ear            the canonical goal of a scene (hand, ear, table, pocket)
//   /arm.html?path=table-ear       a key-pose path, sampled (ghosts) and its end
//   /arm.html?grip=portrait        a grip close up, in the phone's frame
//   /arm.html?roll=1               the hand goal rolled 0-180° about the screen normal
//   /arm.html?pocket=1             the phone in the trouser pocket, close up with the thigh

import { type ArmPose, armFromAngles, type ArmRig, type Goal, rigForHeight, solveArm } from "../figure/arm";
import { FINGERS, type FingerCurl, type GripId, handPoints } from "../figure/grip";
import { fromAxisAngle, mul, type Quat, rotate, type Vec3 } from "../figure/orient";
import { chooseReach, followReach, gripsFor, keyPath, pathDuration, samplePath, type Scene, sceneGoal } from "../figure/reach";

const canvas = document.getElementById("c") as HTMLCanvasElement;
const ctx = canvas.getContext("2d") as CanvasRenderingContext2D;
const params = new URLSearchParams(location.search);

const FIGURE = "#C9D6E3";
const ACCENT = "#F28A3C";
const BODY = "rgba(201,214,227,0.18)";
const ARM = "rgba(201,214,227,0.85)";

type Prim =
  | { kind: "seg"; a: Vec3; b: Vec3; r: number; color: string }
  | { kind: "poly"; pts: Vec3[]; color: string; stroke?: string };

interface View {
  title: string;
  yaw: number; // degrees, camera orbit about +Y from behind the person (+Z)
  pitch: number; // degrees, camera raised
  centre: Vec3;
  scale: number; // pixels per metre
}

const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];

function camera(v: View): (p: Vec3) => Vec3 {
  const ry = fromAxisAngle([0, 1, 0], (-v.yaw * Math.PI) / 180);
  const rx = fromAxisAngle([1, 0, 0], (v.pitch * Math.PI) / 180);
  const q = mul(rx, ry);
  return (p) => rotate(q, [p[0] - v.centre[0], p[1] - v.centre[1], p[2] - v.centre[2]]);
}

function drawView(prims: Prim[], v: View, x0: number, y0: number, w: number, h: number) {
  const cam = camera(v);
  const px = (c: Vec3): [number, number] => [x0 + w / 2 + c[0] * v.scale, y0 + h / 2 - c[1] * v.scale];
  ctx.save();
  ctx.beginPath();
  ctx.rect(x0, y0, w, h);
  ctx.clip();
  ctx.fillStyle = "#16202B";
  ctx.fillRect(x0, y0, w, h);
  const items = prims.map((p) => {
    const pts = p.kind === "seg" ? [cam(p.a), cam(p.b)] : p.pts.map(cam);
    const z = pts.reduce((s, c) => s + c[2], 0) / pts.length;
    return { p, pts, z };
  });
  items.sort((a, b) => a.z - b.z);
  for (const { p, pts } of items) {
    if (p.kind === "seg") {
      const [a, b] = [px(pts[0]), px(pts[1])];
      ctx.strokeStyle = p.color;
      ctx.lineCap = "round";
      ctx.lineWidth = Math.max(1, 2 * p.r * v.scale);
      ctx.beginPath();
      if (Math.hypot(a[0] - b[0], a[1] - b[1]) < 0.5) {
        ctx.fillStyle = p.color;
        ctx.arc(a[0], a[1], ctx.lineWidth / 2, 0, 2 * Math.PI);
        ctx.fill();
      } else {
        ctx.moveTo(...a);
        ctx.lineTo(...b);
        ctx.stroke();
      }
    } else {
      ctx.fillStyle = p.color;
      ctx.beginPath();
      pts.forEach((c, i) => (i ? ctx.lineTo(...px(c)) : ctx.moveTo(...px(c))));
      ctx.closePath();
      ctx.fill();
      if (p.stroke) {
        ctx.strokeStyle = p.stroke;
        ctx.lineWidth = 1;
        ctx.stroke();
      }
    }
  }
  ctx.fillStyle = "#9FB0C3";
  ctx.font = "13px system-ui";
  ctx.fillText(v.title, x0 + 8, y0 + 18);
  ctx.restore();
}

/** The six faces of the phone's box. */
function phoneFaces(rig: ArmRig, p: Vec3, q: Quat, color = ACCENT): Prim[] {
  const b = rig.phone;
  const c = (i: number, j: number, k: number) => add(p, rotate(q, [(i * b.w) / 2, (j * b.h) / 2, (k * b.d) / 2]));
  const faces: Vec3[][] = [];
  for (const s of [-1, 1]) {
    faces.push([c(s, -1, -1), c(s, 1, -1), c(s, 1, 1), c(s, -1, 1)]);
    faces.push([c(-1, s, -1), c(1, s, -1), c(1, s, 1), c(-1, s, 1)]);
    faces.push([c(-1, -1, s), c(1, -1, s), c(1, 1, s), c(-1, 1, s)]);
  }
  const prims: Prim[] = faces.map((pts) => ({ kind: "poly", pts, color, stroke: "#2A1405" }));
  // The screen, darker, so its side is visible.
  const screen = [c(-0.9, -0.94, 1.01), c(0.9, -0.94, 1.01), c(0.9, 0.94, 1.01), c(-0.9, 0.94, 1.01)];
  prims.push({ kind: "poly", pts: screen, color: "#2A1405" });
  return prims;
}

function handPrims(rig: ArmRig, wrist: Vec3, hand: Quat, curl: FingerCurl, color = FIGURE): Prim[] {
  const h = rig.hand;
  const w = (x: Vec3) => add(wrist, rotate(hand, x));
  const pts = handPoints(h, curl);
  const prims: Prim[] = [];
  const t = h.palmHalf * 0.8;
  const palm: Vec3[] = [
    [0, 0, 0.028],
    h.fingers.index.mcp,
    h.fingers.pinky.mcp,
    [0, 0.005, -0.025],
  ];
  for (const s of [-1, 1]) {
    prims.push({ kind: "poly", pts: palm.map((p) => w([s * t, p[1], p[2]])), color, stroke: "#33455B" });
  }
  for (const chain of Object.values(pts.chains)) {
    for (let i = 0; i + 1 < chain.length; i++) {
      prims.push({ kind: "seg", a: w(chain[i]), b: w(chain[i + 1]), r: h.fingerRadius * 0.9, color });
    }
  }
  return prims;
}

function bodyPrims(rig: ArmRig): Prim[] {
  return rig.body.map((c) => ({ kind: "seg" as const, a: c.a, b: c.b, r: c.r, color: BODY }));
}

function armPrims(rig: ArmRig, pose: ArmPose, color = ARM): Prim[] {
  return [
    { kind: "seg", a: rig.shoulder, b: pose.elbowP, r: 0.045, color },
    { kind: "seg", a: pose.elbowP, b: pose.wristP, r: 0.034, color },
  ];
}

function desk(rig: ArmRig): Prim[] {
  const y = rig.deskY;
  return [
    {
      kind: "poly",
      pts: [
        [-0.6, y, -0.25],
        [0.6, y, -0.25],
        [0.6, y, -0.9],
        [-0.6, y, -0.9],
      ],
      color: "rgba(159,176,195,0.12)",
    },
  ];
}

const VIEWS = (centre: Vec3, scale: number): View[] => [
  { title: "behind, 3/4", yaw: 35, pitch: 15, centre, scale },
  { title: "right side", yaw: 90, pitch: 0, centre, scale },
  { title: "front", yaw: 180, pitch: 5, centre, scale },
  { title: "top", yaw: 0, pitch: 90, centre, scale },
];

function render(prims: Prim[], views: View[], caption: string) {
  const cols = views.length;
  const w = 420;
  const h = 460;
  canvas.width = w * cols;
  canvas.height = h + 40;
  ctx.fillStyle = "#1B2532";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  views.forEach((v, i) => drawView(prims, v, i * w + 2, 2, w - 4, h - 4));
  ctx.fillStyle = "#E6ECF2";
  ctx.font = "14px system-ui";
  ctx.fillText(caption, 10, h + 26);
}

const D = 180 / Math.PI;
const fmt = (p: ArmPose) =>
  `elev ${(p.elev * D).toFixed(0)}° azim ${(p.azim * D).toFixed(0)}° elbow ${(p.elbow * D).toFixed(0)}° ` +
  `twist ${(p.twist * D).toFixed(0)}° flex ${(p.flex * D).toFixed(0)}° dev ${(p.dev * D).toFixed(0)}° ` +
  `residual ${(p.residual * D).toFixed(1)}° gap ${(p.gap * 1000).toFixed(1)} mm`;

function scenePrims(rig: ArmRig, goal: Goal, pose: ArmPose, grip: GripId): Prim[] {
  return [
    ...bodyPrims(rig),
    ...desk(rig),
    ...armPrims(rig, pose),
    ...phoneFaces(rig, goal.p, goal.q),
    ...handPrims(rig, pose.wristP, pose.hand, rig.grips[grip]),
  ];
}

function main() {
  const rig = rigForHeight(175);
  const scene = params.get("scene") as Scene | null;
  const path = params.get("path");
  const grip = params.get("grip") as GripId | null;
  const centre: Vec3 = [0.1, 0.95, -0.15];
  if (params.get("pocket")) {
    // The thigh drawn see-through, so the part of the phone inside the trousers shows.
    const goal = sceneGoal(rig, "pocket");
    const thigh = rig.body.filter((c) => c.bone.startsWith("thigh") || c.bone === "pelvis");
    const prims: Prim[] = [
      ...phoneFaces(rig, goal.p, goal.q, "rgba(242,138,60,0.9)"),
      ...thigh.map((c) => ({ kind: "seg" as const, a: c.a, b: c.b, r: c.r, color: "rgba(159,176,195,0.35)" })),
    ];
    render(prims, VIEWS(goal.p, 1400), "pocket: phone along the thigh, top edge out of the opening");
  } else if (scene) {
    const goal = sceneGoal(rig, scene);
    const plan = chooseReach(rig, goal, undefined, gripsFor(scene));
    const pose = solveArm(rig, goal, plan);
    render(scenePrims(rig, goal, pose, plan.grip), VIEWS(centre, 520), `${scene} (${plan.grip}): ${fmt(pose)}`);
  } else if (path) {
    const [from, to] = path.split("-") as [Scene, Scene];
    const keys = keyPath(from, to, rig);
    const T = pathDuration(keys);
    const prims: Prim[] = [...bodyPrims(rig), ...desk(rig)];
    // Thin skeleton ghosts every 1/16 of the way, the wrist's trail, and both ends solid.
    let last: Vec3 | null = null;
    for (let i = 0; i <= 64; i++) {
      const pose = armFromAngles(rig, samplePath(keys, (T * i) / 64));
      if (last) prims.push({ kind: "seg", a: last, b: pose.wristP, r: 0.003, color: "#34C98B" });
      last = pose.wristP;
      if (i % 4 === 0) {
        const ghost = `rgba(242,138,60,${0.35 + (0.5 * i) / 64})`;
        prims.push({ kind: "seg", a: rig.shoulder, b: pose.elbowP, r: 0.006, color: ghost });
        prims.push({ kind: "seg", a: pose.elbowP, b: pose.wristP, r: 0.005, color: ghost });
      }
      if (i === 0 || i === 64) {
        prims.push(...armPrims(rig, pose, "rgba(201,214,227,0.55)"));
        prims.push(...handPrims(rig, pose.wristP, pose.hand, rig.grips.portrait));
      }
    }
    render(prims, VIEWS(centre, 520), `path ${from} → ${to}: ${keys.length} keys, ${T.toFixed(2)} s`);
  } else if (grip) {
    const curl = rig.grips[grip];
    // The phone at the origin, upright, screen toward the viewer of the "front" view.
    const qPhone: Quat = [1, 0, 0, 0];
    const qHand = mul(qPhone, [curl.phone.q[0], -curl.phone.q[1], -curl.phone.q[2], -curl.phone.q[3]]);
    const wrist = rotate(qHand, [-curl.phone.p[0], -curl.phone.p[1], -curl.phone.p[2]]);
    const prims = [...phoneFaces(rig, [0, 0, 0], qPhone, "rgba(242,138,60,0.75)"), ...handPrims(rig, wrist, qHand, curl)];
    const c: Vec3 = [0, -0.02, 0];
    const views: View[] = [
      { title: "screen side", yaw: 0, pitch: 0, centre: c, scale: 1700 },
      { title: "back of the phone", yaw: 180, pitch: 0, centre: c, scale: 1700 },
      { title: "from the -X edge", yaw: -90, pitch: 0, centre: c, scale: 1700 },
      { title: "3/4 from behind", yaw: -35, pitch: 25, centre: c, scale: 1700 },
    ];
    const sp = FINGERS.map((f) => `${f} ${curl.fingers[f].map((a) => (a * D).toFixed(0)).join("/")} s${(curl.spread[f] * D).toFixed(0)}`);
    render(prims, views, `${grip}: ${sp.join("  ")}`);
  } else if (params.get("roll")) {
    const start = sceneGoal(rig, "hand");
    const target = chooseReach(rig, start, undefined, gripsFor("hand"));
    let plan = target;
    let prev: ArmPose | undefined;
    const prims: Prim[] = [...bodyPrims(rig)];
    for (let i = 0; i <= 120; i++) {
      const q = mul(start.q, fromAxisAngle([0, 0, 1], (Math.PI * i) / 120));
      plan = followReach(rig, plan, target, 1 / 60);
      const pose = solveArm(rig, { p: start.p, q }, plan, prev);
      prev = pose;
      if (i % 30 === 0) {
        const col = `rgba(242,138,60,${0.3 + (0.6 * i) / 120})`;
        prims.push(...armPrims(rig, pose, col), ...handPrims(rig, pose.wristP, pose.hand, rig.grips[plan.grip], col));
        prims.push(...phoneFaces(rig, start.p, q, col));
      }
    }
    render(prims, VIEWS(centre, 520), `roll 0-180° about the screen normal: last ${prev ? fmt(prev) : ""}`);
  }
  document.title = "ready";
}

main();
