// Dev only: scripted pose streams and transitions for the figure smoke page.
//
//   /smoke.html?figure=<from>-<to>&at=<0..1>[&pose=<script>][&h=<cm>]
//     settles in <from>, asks for <to>, fast-forwards frame by frame (60 Hz) to that fraction of
//     the change, draws that one frame and sets document.title to "figure-ready".
//   /smoke.html?figure=<scene>[&pose=<script>]&live
//     runs in real time (requestAnimationFrame) and shows frame times.
//   /smoke.html?figure=tour&live: every scene in turn, with a pose stream.
//
// Pose scripts: none (no stream), tilt, roll (a 180° roll and back), shake (bursts), gap (a 1.5 s
// gap, then a new heading: the drawing snaps), mixed.

import type { Position, PoseReading } from "../bridge/types";
import { type Quat, sceneToDevice } from "../figure/orient";
import { mul, rotX, rotY, rotZ } from "../figure/vec";

export type PoseScript = "none" | "tilt" | "roll" | "shake" | "gap" | "mixed";

const DEG = Math.PI / 180;

/** Rough rest orientations of the scenes (scene frame), for the scripted phone. */
const REST: Record<Position, Quat> = {
  // The screen toward the person (+Z), the top tipped away, as when reading it.
  hand: rotX(-40 * DEG),
  // Screen to the right ear (−X), the top tipped back toward the crown.
  ear: mul(rotX(55 * DEG), rotY(-Math.PI / 2)),
  // Flat, screen up.
  table: rotX(-Math.PI / 2),
  far: rotX(-Math.PI / 2),
  pocket: rotX(Math.PI),
};

/**
 * The reading at `tMs` of a script for `scene`, or null when the stream is silent. `seq` counts
 * the samples (30 Hz).
 */
export function scriptedPose(script: PoseScript, scene: Position, tMs: number): PoseReading | null {
  if (script === "none") return null;
  const s = tMs / 1000;
  let q = REST[scene];
  let motion = 0;
  let heading = 0;
  const tilt = () => mul(rotX(20 * DEG * Math.sin(s * 2.1)), rotZ(15 * DEG * Math.sin(s * 1.3)));
  switch (script) {
    case "tilt":
      q = mul(q, tilt());
      break;
    case "roll": {
      // 0 → 180° → 0 about the screen normal over 6 s, then a pause.
      const c = s % 8;
      const a = c < 3 ? (c / 3) * Math.PI : c < 6 ? ((6 - c) / 3) * Math.PI : 0;
      q = mul(q, rotZ(a));
      break;
    }
    case "shake":
      motion = s % 3 < 1 ? 1 : 0;
      q = mul(q, rotX(3 * DEG * Math.sin(s * 40)));
      break;
    case "gap": {
      const c = s % 5;
      if (c > 2 && c < 3.5) return null;
      heading = Math.floor(s / 5) % 2 ? 70 * DEG : 0;
      q = mul(q, tilt());
      break;
    }
    case "mixed": {
      const c = s % 12;
      // Continuous throughout (a real phone never jumps): tilts fading in and out, a half roll,
      // a shake burst while rolling back.
      const tilted = (k: number) => mul(rotX(20 * DEG * k * Math.sin(s * 2.1)), rotZ(15 * DEG * k * Math.sin(s * 1.3)));
      if (c < 4) q = mul(q, tilted(Math.sin((Math.PI * c) / 4)));
      else if (c < 8) q = mul(q, rotZ(((c - 4) / 4) * Math.PI));
      else {
        motion = c < 10 ? 1 : 0;
        q = mul(q, rotZ(((12 - c) / 4) * Math.PI));
      }
      break;
    }
  }
  // A heading the phone does not know about: the PC re-zeroes it.
  const device = sceneToDevice(mul(rotY(heading + 0.6), q), 0);
  return { seq: Math.floor(tMs / 33.3) & 0xffff, quat: device, motion, near: false, noYaw: false, ageUs: 0 };
}

/** Every scene change, for the transition shots. */
export const TRANSITIONS: Array<[Position, Position]> = (() => {
  const scenes: Position[] = ["hand", "ear", "table", "pocket", "far"];
  const out: Array<[Position, Position]> = [];
  for (const a of scenes) for (const b of scenes) if (a !== b) out.push([a, b]);
  return out;
})();
