import { describe, expect, it } from "vitest";
import type { Position, PoseReading } from "../bridge/types";
import { Director, type DirectorOptions, type FrameState } from "./director";

const SCENES: Position[] = ["ear", "hand", "table", "pocket", "far"];
const FRAME_MS = 1000 / 60;

/** Fixed path and clip lengths: the director's timing without solving any key pose. */
const OPTIONS: Partial<DirectorOptions> = {
  pathSeconds: () => 1,
  clipSeconds: { Sitting_Enter: 1.5, Sitting_Exit: 1.6 },
};

function director(options: Partial<DirectorOptions> = {}): Director {
  return new Director({ ...OPTIONS, ...options });
}

/** Ticks every frame from `from` to `to` (ms), returning each frame's state. */
function run(d: Director, from: number, to: number, pose: () => PoseReading | null = () => null): FrameState[] {
  const out: FrameState[] = [];
  for (let t = from; t <= to; t += FRAME_MS) out.push(d.tick(t, pose()));
  return out;
}

/** A director settled in `scene`, and the time it is settled at. */
function settledIn(scene: Position, options: Partial<DirectorOptions> = {}): [Director, number] {
  const d = director(options);
  d.go(scene, 0);
  run(d, 0, 100);
  return [d, 100];
}

const reading = (seq: number, quat: PoseReading["quat"], noYaw = false): PoseReading => ({
  seq,
  quat,
  motion: 0,
  near: false,
  noYaw,
  ageUs: 0,
});

describe("director", () => {
  it("table_and_far_hide_the_person", () => {
    for (const from of SCENES) {
      for (const to of ["table", "far"] as const) {
        const [d, t0] = settledIn(from);
        d.go(to, t0);
        const frames = run(d, t0, t0 + 20_000);
        const last = frames[frames.length - 1];
        expect(d.settled, `${from} → ${to}`).toBe(true);
        expect(last.personVisible, `${from} → ${to}`).toBe(false);
        expect(last.personAlpha).toBe(0);
      }
    }
  });

  it("far_hides_the_computer", () => {
    for (const from of SCENES) {
      const [d, t0] = settledIn(from);
      d.go("far", t0);
      const last = run(d, t0, t0 + 20_000).pop() as FrameState;
      expect(last.computerVisible, from).toBe(false);
      expect(last.phoneAttach).toBe("sideTable");
    }
    for (const scene of ["ear", "hand", "table", "pocket"] as const) {
      const [d] = settledIn(scene);
      expect(d.tick(200, null).computerVisible, scene).toBe(true);
    }
  });

  it("hand_to_ear_never_fades", () => {
    for (const [from, to] of [
      ["hand", "ear"],
      ["ear", "hand"],
    ] as const) {
      const [d, t0] = settledIn(from);
      d.go(to, t0);
      const frames = run(d, t0, t0 + 10_000);
      expect(d.settled).toBe(true);
      for (const f of frames) {
        expect(f.personAlpha).toBe(1);
        expect(f.personVisible).toBe(true);
        expect(f.cut).toBe(false);
        expect(f.cutAlpha).toBe(1);
        expect(f.phoneAttach).toBe("hand");
      }
      // The arm went the authored way, not straight: a key path ran between the two scenes.
      expect(frames.some((f) => f.arm.path?.from === from && f.arm.path?.to === to && f.arm.live < 1)).toBe(true);
    }
  });

  it("table_to_hand_shows_person_by_motion", () => {
    for (const to of ["hand", "ear", "pocket"] as const) {
      const [d, t0] = settledIn("table");
      expect(d.tick(t0, null).personVisible).toBe(false);
      d.go(to, t0);
      const frames = run(d, t0, t0 + 250);
      const last = frames[frames.length - 1];
      expect(last.personAlpha, to).toBe(1);
      expect(last.personVisible).toBe(true);
      expect(last.cut).toBe(false);
      // Reaching for the phone on the desk, seated: the arm is ours, not the idle clip's.
      expect(last.clip).toBe("reach");
      expect(last.clip).not.toMatch(/Idle/);
      expect(last.standing).toBe(false);
      expect(last.arm.weight).toBeGreaterThan(0);
      expect(last.arm.path?.from).toBe("table");
      // Shown by the camera coming back to the person, never by a cross-fade of the drawing.
      for (const f of frames) expect(f.cutAlpha).toBe(1);
      expect(frames.some((f) => f.view.to === "person" && f.view.k > 0)).toBe(true);
    }
  });

  it("pocket_attaches_to_pocket_bone", () => {
    for (const from of ["hand", "ear", "table"] as const) {
      const [d, t0] = settledIn(from);
      d.go("pocket", t0);
      const frames = run(d, t0, t0 + 20_000);
      const last = frames[frames.length - 1];
      expect(last.standing, from).toBe(true);
      expect(last.phoneAttach).toBe("pocket");
      expect(last.personVisible).toBe(true);
      // The phone goes into the pocket seated, then the person stands with it there.
      const standing = frames.filter((f) => f.rise > 0);
      expect(standing.length).toBeGreaterThan(0);
      for (const f of standing) expect(f.phoneAttach).toBe("pocket");
      expect(frames.some((f) => f.clip === "Sitting_Exit")).toBe(true);
    }
    // And back: seated before the hand goes to the pocket.
    const [d, t0] = settledIn("pocket");
    d.go("hand", t0);
    const frames = run(d, t0, t0 + 20_000);
    const firstOut = frames.findIndex((f) => f.phoneAttach !== "pocket");
    expect(firstOut).toBeGreaterThan(0);
    expect(frames[firstOut].rise).toBe(0);
    expect(frames[frames.length - 1].phoneAttach).toBe("hand");
  });

  it("only_far_scene_change_cuts", () => {
    for (const from of SCENES) {
      for (const to of SCENES) {
        if (from === to) continue;
        const [d, t0] = settledIn(from);
        d.go(to, t0);
        const frames = run(d, t0, t0 + 20_000);
        const cuts = frames.some((f) => f.cut);
        const fades = frames.some((f) => f.cutAlpha < 1);
        const far = from === "far" || to === "far";
        expect(cuts, `${from} → ${to}`).toBe(far);
        expect(fades, `${from} → ${to}`).toBe(far);
        expect(frames[frames.length - 1].cut).toBe(false);
      }
    }
  });

  it("no_pose_shows_position_only", () => {
    const d = director();
    let t = 0;
    d.go("searching", t);
    run(d, t, (t += 100));
    for (const scene of ["hand", "ear", "table", "pocket", "far", "hand"] as const) {
      d.go(scene, t);
      const frames = run(d, t, (t += 20_000));
      for (const f of frames) {
        expect(f.phoneOrientation).toBe("rest");
        expect(f.phoneQ).toBeNull();
        expect(f.shake).toEqual([0, 0, 0]);
      }
      const last = frames[frames.length - 1];
      expect(last.scene).toBe(scene);
      if (scene === "hand" || scene === "ear") {
        expect(last.arm.scene).toBe(scene);
        expect(last.arm.live).toBe(1);
      }
    }
  });

  // ---- beyond the brief's seven ---------------------------------------------------------

  it("first_scene_snaps_and_searching_keeps_the_scene", () => {
    const d = director();
    d.go("searching", 0);
    const s = d.tick(0, null);
    expect(s.phoneVisible).toBe(false);
    expect(s.personVisible).toBe(false);
    d.go("ear", 10);
    const e = d.tick(10, null);
    expect(d.settled).toBe(true);
    expect(e.scene).toBe("ear");
    expect(e.phoneVisible).toBe(true);
    expect(e.arm.live).toBe(1);
    // Losing the phone keeps the last drawing (the window dims it).
    d.go("searching", 20);
    expect(d.tick(20, null).scene).toBe("ear");
    d.go("pairing", 30);
    expect(d.tick(30, null).scene).toBe("ear");
  });

  it("a_change_during_a_transition_waits_for_it", () => {
    const [d, t0] = settledIn("hand");
    d.go("ear", t0);
    run(d, t0, t0 + 200);
    d.go("table", t0 + 200);
    const frames = run(d, t0 + 200, t0 + 20_000);
    expect(frames[0].scene).toBe("ear");
    expect(frames[frames.length - 1].scene).toBe("table");
    expect(d.settled).toBe(true);
  });

  it("reduced_motion_is_shorter_but_still_moves", () => {
    const time = (reducedMotion: boolean) => {
      const [d, t0] = settledIn("table", { reducedMotion });
      d.go("ear", t0);
      const frames = run(d, t0, t0 + 20_000);
      expect(frames.some((f) => f.arm.path !== null && f.arm.pathT > 0)).toBe(true);
      for (const f of frames) expect(f.cutAlpha).toBe(1);
      return d.transitionMs("table", "ear");
    };
    expect(time(true)).toBeLessThan(time(false));
    expect(time(true)).toBeGreaterThan(0);
  });

  it("standing_with_the_phone_pocketed_keeps_the_arms_down", () => {
    const [d, t0] = settledIn("pocket");
    d.talking = true;
    // Talking while standing: the arms hang (the talking clip gestures as if holding the phone).
    expect(d.tick(t0 + 16, null).body).toBe("Idle_Loop");
    d.go("hand", t0 + 16);
    const frames = run(d, t0 + 16, t0 + 20_000);
    expect(frames[frames.length - 1].body).toBe("Sitting_Talking_Loop");
  });

  it("reduced_motion_can_change_while_running", () => {
    const [d, t0] = settledIn("hand");
    const full = d.transitionMs("hand", "table");
    d.reducedMotion = true;
    expect(d.transitionMs("hand", "table")).toBeLessThan(full);
    d.go("far", t0);
    expect(d.tick(t0 + 16, null).scene).toBe("far");
    d.reducedMotion = false;
    expect(d.transitionMs("hand", "table")).toBe(full);
  });

  it("reduced_motion_changes_to_far_at_once", () => {
    const [d, t0] = settledIn("hand", { reducedMotion: true });
    d.go("far", t0);
    const first = d.tick(t0 + 16, null);
    expect(first.scene).toBe("far");
    expect(first.cutAlpha).toBe(1);
    expect(d.settled).toBe(true);
  });

  it("first_pose_zeroes_the_heading_and_snaps", () => {
    const [d, t0] = settledIn("hand");
    // Screen up, top toward world +Y: lying flat. Any heading becomes the scene's own.
    const flat = reading(1, [1, 0, 0, 0]);
    const s = d.tick(t0, flat);
    expect(s.phoneOrientation).toBe("sensor");
    expect(s.snapped).toBe(true);
    expect(d.tick(t0 + 16, flat).snapped).toBe(false);
    // A new phone or session: forgotten, the next sample snaps again.
    d.resetPose();
    expect(d.tick(t0 + 32, null).phoneOrientation).toBe("rest");
    const again = reading(7, [1, 0, 0, 0]);
    expect(d.tick(t0 + 48, again).snapped).toBe(true);
  });

  it("a_gap_over_a_second_snaps_again", () => {
    const [d, t0] = settledIn("hand");
    d.tick(t0, reading(1, [1, 0, 0, 0]));
    d.tick(t0 + 33, reading(2, [1, 0, 0, 0]));
    expect(d.tick(t0 + 66, reading(3, [1, 0, 0, 0])).snapped).toBe(false);
    expect(d.tick(t0 + 1500, reading(4, [1, 0, 0, 0])).snapped).toBe(true);
  });

  it("heading_is_zeroed_to_the_scene", () => {
    // Upright, screen toward world −Y: in the hand scene it faces the person (heading 0).
    const upright = reading(1, [Math.SQRT1_2, Math.SQRT1_2, 0, 0]);
    const [d, t0] = settledIn("hand");
    const q = d.tick(t0, upright).phoneQ as [number, number, number, number];
    // The screen normal (device +Z) turns to the person's eyes: back (+Z) and to their left.
    const n = rotate(q, [0, 0, 1]);
    expect(Math.atan2(n[0], n[2])).toBeCloseTo(Math.atan2(-0.16, 0.26), 6);
    // At the ear the same reading is turned to face the head (−X).
    const [e, t1] = settledIn("ear");
    const qe = e.tick(t1, reading(1, [Math.SQRT1_2, Math.SQRT1_2, 0, 0])).phoneQ as [number, number, number, number];
    expect(rotate(qe, [0, 0, 1])[0]).toBeLessThan(-0.99);
  });
});

function rotate(q: [number, number, number, number], v: [number, number, number]): [number, number, number] {
  const [w, x, y, z] = q;
  const [vx, vy, vz] = v;
  const tx = 2 * (y * vz - z * vy);
  const ty = 2 * (z * vx - x * vz);
  const tz = 2 * (x * vy - y * vx);
  return [vx + w * tx + (y * tz - z * ty), vy + w * ty + (z * tx - x * tz), vz + w * tz + (x * ty - y * tx)];
}
