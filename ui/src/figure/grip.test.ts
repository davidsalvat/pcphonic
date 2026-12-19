import { describe, expect, it } from "vitest";
import { rigForHeight, solveArm } from "./arm";
import { phonePoints, pushOut } from "./capsules";
import {
  FINGERS,
  type FingerCurl,
  fitGrip,
  GRIP_IDS,
  defaultGrips,
  handForHeight,
  type HandDims,
  handPoints,
  XIAOMI_14T_PRO,
} from "./grip";
import { conj, type Quat, rotate, type Vec3 } from "./orient";
import { type PhoneBox, phoneBox } from "./phone";
import { chooseReach, sceneGoal } from "./reach";

const MM = 0.001;
const DEG = Math.PI / 180;
const FALLBACK = phoneBox(null);

const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const len = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);

/** A hand-frame point in the phone's own frame. */
function inPhone(curl: FingerCurl, x: Vec3): Vec3 {
  return rotate(conj(curl.phone.q), sub(x, curl.phone.p));
}

/** Distance from `x` (phone frame) to the axis-aligned rectangle given by its ranges. */
function toRect(x: Vec3, ranges: [number, number][]): number {
  let s = 0;
  for (let k = 0; k < 3; k++) {
    const [lo, hi] = ranges[k];
    const d = x[k] < lo ? lo - x[k] : x[k] > hi ? x[k] - hi : 0;
    s += d * d;
  }
  return Math.sqrt(s);
}

/** Distance to the long side face at `side` (+1: +X edge, −1: −X edge). */
function toLongEdge(box: PhoneBox, x: Vec3, side: number): number {
  const xs = (side * box.w) / 2;
  return toRect(x, [
    [xs, xs],
    [-box.h / 2, box.h / 2],
    [-box.d / 2, box.d / 2],
  ]);
}

/** Signed distance from `x` (phone frame) to the phone's box (negative inside). */
function boxDistance(box: PhoneBox, x: Vec3): number {
  const q = [Math.abs(x[0]) - box.w / 2, Math.abs(x[1]) - box.h / 2, Math.abs(x[2]) - box.d / 2];
  const out = Math.hypot(Math.max(q[0], 0), Math.max(q[1], 0), Math.max(q[2], 0));
  return out + Math.min(Math.max(q[0], q[1], q[2]), 0);
}

function checkGrip(hand: HandDims, box: PhoneBox, curl: FingerCurl) {
  const pts = handPoints(hand, curl);
  const thumb = inPhone(curl, pts.thumbPad);
  const thumbSide = Math.sign(thumb[0]);
  // The thumb rests on one long edge…
  expect(toLongEdge(box, thumb, thumbSide)).toBeLessThan(4 * MM);
  // …the fingertips on the other one.
  for (const f of FINGERS) {
    expect(toLongEdge(box, inPhone(curl, pts.pads[f]), -thumbSide)).toBeLessThan(4 * MM);
  }
  // The palm on the back face (−Z, away from the screen).
  const palm = inPhone(curl, pts.palm);
  const back: [number, number][] = [
    [-box.w / 2, box.w / 2],
    [-box.h / 2, box.h / 2],
    [-box.d / 2, -box.d / 2],
  ];
  expect(toRect(palm, back)).toBeLessThan(6 * MM);
  // No finger runs through the phone (bones keep about their radius from it).
  for (const chain of Object.values(pts.chains)) {
    for (let i = 0; i + 1 < chain.length; i++) {
      for (let s = 0; s <= 8; s++) {
        const x = add(chain[i], [0, 1, 2].map((k) => ((chain[i + 1][k] - chain[i][k]) * s) / 8) as Vec3);
        expect(boxDistance(box, inPhone(curl, x))).toBeGreaterThan(hand.fingerRadius - 2.5 * MM);
      }
    }
  }
}

describe("grip", () => {
  it("grip_fingers_wrap_long_edges", () => {
    for (const box of [XIAOMI_14T_PRO, FALLBACK]) {
      for (const height of [175, 155, 195]) {
        const hand = handForHeight(height / 100);
        for (const id of GRIP_IDS) checkGrip(hand, box, fitGrip(hand, box, id));
      }
    }
    // The ready-made grips: the default hand on the Xiaomi 14T Pro.
    for (const id of GRIP_IDS) checkGrip(handForHeight(1.75), XIAOMI_14T_PRO, defaultGrips()[id]);
  });

  it("ear_grip_keeps_phone_on_head", () => {
    const rig = rigForHeight(175);
    const box = XIAOMI_14T_PRO;
    const goal = sceneGoal(rig, "ear");
    const head = rig.body.find((c) => c.bone === "head");
    expect(head).toBeDefined();
    if (!head) return;
    // The ear goal starts slightly inside the head; the collision moves it out.
    const push = pushOut(phonePoints(box), box, goal, rig.body, new Set());
    expect(push.clear).toBe(true);
    const p = add(goal.p, push.t);
    const q: Quat = goal.q;
    // Rests on the head: touching (within 2 mm), never inside, never floating.
    const dense: Vec3[] = [];
    for (let i = 0; i <= 20; i++) {
      for (let j = 0; j <= 20; j++) {
        dense.push([(i / 20 - 0.5) * box.w, (j / 20 - 0.5) * box.h, box.d / 2]);
      }
    }
    const gap = Math.min(...dense.map((v) => len(sub(add(p, rotate(q, v)), head.a)) - head.r));
    expect(gap).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThan(2 * MM);

    const plan = chooseReach(rig, { p, q }, undefined, ["ear"]);
    expect(plan.grip).toBe("ear");
    const pose = solveArm(rig, { p, q }, plan);
    expect(pose.residual).toBeLessThan(10 * DEG);
    expect(pose.gap).toBeLessThan(5 * MM);
    // The hand holds the phone from outside: palm and fingertips are not in the head.
    const pts = handPoints(rig.hand, rig.grips.ear);
    const world = (x: Vec3) => add(pose.wristP, rotate(pose.hand, x));
    for (const x of [pts.palm, ...Object.values(pts.pads), pts.thumbPad]) {
      expect(len(sub(world(x), head.a))).toBeGreaterThan(head.r);
    }
    expect(pose.elbowP[1]).toBeLessThan(rig.shoulder[1]);
  });
});
