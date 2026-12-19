// The director: what the drawing shows from frame to frame, as plain data (no three.js, no DOM).
//
// Spec §7: the person is shown only while a hand is on the phone (hand, ear, pocket); the table
// shows the desk, the computer and the phone, and far the phone alone on a side table. Changes
// between scenes are human motion (reach, pick up, put down, pocket, stand, sit), never a fade;
// the one cross-fade is into or out of far, where there is no person to move.
//
// A change is a list of beats on a timeline (a reach, a key-pose path, a blend into the live
// pose, a camera move, standing up…). Every frame the beats that have started are applied in
// order to the state the change began from, so each property moves continuously from where the
// previous beat left it. A scene asked for during a change is taken up when it ends.
//
// The director also owns the phone's live orientation: the pose stream is predicted between
// samples (`Predictor`), its heading re-zeroed on the first sample and after every gap of more
// than a second, and forgotten when the phone or the session changes (`resetPose`).

import type { Position, PoseReading } from "../bridge/types";
import { deviceToScene, type Quat, type Vec3, yawOf } from "./orient";
import { Predictor } from "./predict";
import { keyPath, pathDuration, type Scene } from "./reach";

/** What the window asks to draw: a position, or no phone yet (pairing or searching). */
export type Wanted = Position | "pairing" | "searching";
/** The camera's framings: on the person at the desk, on the desk alone, on the side table. */
export type View = "person" | "table" | "far";
/** Where the phone is drawn. */
export type Attach = "hand" | "desk" | "sideTable" | "pocket";

/** The arm: how much of it is ours, and what drives our part. */
export interface ArmState {
  /** 0: the body clip's own arm; 1: ours (key poses and live IK). Blended per joint. */
  weight: number;
  /** The key-pose path ours follows, and how far along it (seconds); null: none. */
  path: { from: Scene; to: Scene } | null;
  pathT: number;
  /** 0: the path's pose at `pathT`; 1: the live IK holding the phone where it is. */
  live: number;
  /** The scene the live IK holds the phone in (hand or ear), or null. */
  scene: Scene | null;
}

export interface FrameState {
  /** The scene drawn or being moved to. */
  scene: Position;
  personVisible: boolean;
  /** 1 while a hand is on the phone. It only ramps (≤ 250 ms) while the camera brings the
      person in or out of the frame, never as the way a change is shown. */
  personAlpha: number;
  /**
   * What the figure is doing: "reach" while the arm reaches, carries or puts the phone down;
   * otherwise the body's clip.
   */
  clip: string;
  /** The body's animation clip (a loop, or a one-shot sit or stand). */
  body: string;
  /** Progress (0-1) through a one-shot `body` clip; null for a loop. */
  bodyProgress: number | null;
  phoneAttach: Attach;
  phoneVisible: boolean;
  /** True only during the cross-fade into or out of far. */
  cut: boolean;
  /** The whole drawing's opacity: below 1 only during that cross-fade. */
  cutAlpha: number;
  computerVisible: boolean;
  /** The desk corner, or the side table somewhere else at home. */
  room: "desk" | "nook";
  /** Camera framing, moving from `from` to `to` (`k` 0-1, eased). */
  view: { from: View; to: View; k: number };
  /** 0 seated, 1 standing (follows the sit and stand clips). */
  rise: number;
  standing: boolean;
  arm: ArmState;
  /** "sensor": draw the phone at `phoneQ` (the sensor's orientation, as-is); "rest": no pose. */
  phoneOrientation: "sensor" | "rest";
  phoneQ: Quat | null;
  /** Small shake offset to add to the phone's position (metres, scene). */
  shake: Vec3;
  /** The pose jumped (first sample, or after a gap): solve the arm afresh this frame. */
  snapped: boolean;
}

export interface DirectorOptions {
  /** Length of the key-pose path between two scenes (seconds). */
  pathSeconds: (from: Scene, to: Scene) => number;
  /** Lengths of the one-shot clips (seconds). */
  clipSeconds: { Sitting_Enter: number; Sitting_Exit: number };
  /** The heading the phone has in a scene at rest (`yawOf` of its rest orientation). */
  restYaw: (scene: Position) => number;
  /** Shorter changes (still by motion) and no shake. */
  reducedMotion: boolean;
}

const DEG = Math.PI / 180;

/** Rest headings of the default scenes (see reach.ts `sceneGoal`). */
export function defaultRestYaw(scene: Position): number {
  switch (scene) {
    case "hand":
      // Upright, the screen turned to the eyes (up and to the left of the phone).
      return Math.atan2(-0.16, 0.26);
    case "ear":
      // Screen against the right ear: facing −X.
      return -Math.PI / 2;
    case "pocket":
      return 0;
    default:
      // Flat on the desk, top turned 15° away: the bottom edge's heading.
      return 15 * DEG;
  }
}

let defaultPaths: Map<string, number> | null = null;

/** Key-path lengths of the default person (solved once, on first use). */
function defaultPathSeconds(from: Scene, to: Scene): number {
  defaultPaths ??= new Map();
  const key = `${from}>${to}`;
  let s = defaultPaths.get(key);
  if (s === undefined) {
    s = pathDuration(keyPath(from, to));
    defaultPaths.set(key, s);
  }
  return s;
}

const DEFAULTS: DirectorOptions = {
  pathSeconds: defaultPathSeconds,
  clipSeconds: { Sitting_Enter: 1.6, Sitting_Exit: 1.6 },
  restYaw: defaultRestYaw,
  reducedMotion: false,
};

/** Beat lengths (ms) at normal speed; reduced motion halves them. */
const MS = {
  /** The person comes into or leaves the frame (alpha), well inside 250 ms. */
  appear: 200,
  /** The camera between the person and the desk close-up. */
  camera: 900,
  /** The arm from the clip's own pose to the first key (reaching for the phone), and back. */
  reach: 500,
  release: 450,
  /** From the live pose to a path's first key, and from its last key into the live pose. */
  unblend: 250,
  blend: 300,
  /** The whole cross-fade into or out of far. */
  cut: 700,
};

type Look = Omit<FrameState, "phoneOrientation" | "phoneQ" | "shake" | "snapped" | "clip" | "body" | "bodyProgress"> & {
  /** "reach" or a one-shot clip, set by beats; null: the base loop. */
  action: string | null;
  actionProgress: number | null;
};

type Beat =
  | { kind: "appear" | "vanish"; at: number; ms: number }
  | { kind: "camera"; at: number; ms: number; to: View }
  | { kind: "weight"; at: number; ms: number; to: 0 | 1; path: { from: Scene; to: Scene }; end: "start" | "end" }
  | { kind: "path"; at: number; ms: number; from: Scene; to: Scene }
  | { kind: "live"; at: number; ms: number; to: 0 | 1; path: { from: Scene; to: Scene }; end: "start" | "end"; scene: Scene }
  | { kind: "attach"; at: number; to: Attach }
  | { kind: "clip"; at: number; ms: number; clip: "Sitting_Enter" | "Sitting_Exit" }
  | { kind: "cut"; at: number; ms: number; to: Look };

const clamp01 = (x: number) => (x <= 0 ? 0 : x >= 1 ? 1 : x);
const smooth = (x: number) => {
  const t = clamp01(x);
  return t * t * (3 - 2 * t);
};

/** The settled look of a scene. */
function settled(scene: Position | "searching"): Look {
  const base: Look = {
    scene: scene === "searching" ? "table" : scene,
    personVisible: false,
    personAlpha: 0,
    action: null,
    actionProgress: null,
    phoneAttach: "desk",
    phoneVisible: scene !== "searching",
    cut: false,
    cutAlpha: 1,
    computerVisible: true,
    room: "desk",
    view: { from: "table", to: "table", k: 1 },
    rise: 0,
    standing: false,
    arm: { weight: 0, path: null, pathT: 0, live: 0, scene: null },
  };
  switch (scene) {
    case "hand":
    case "ear":
      return {
        ...base,
        personVisible: true,
        personAlpha: 1,
        phoneAttach: "hand",
        view: { from: "person", to: "person", k: 1 },
        arm: { weight: 1, path: { from: scene, to: scene }, pathT: 0, live: 1, scene },
      };
    case "pocket":
      return {
        ...base,
        personVisible: true,
        personAlpha: 1,
        phoneAttach: "pocket",
        view: { from: "person", to: "person", k: 1 },
        rise: 1,
        standing: true,
      };
    case "far":
      return {
        ...base,
        phoneAttach: "sideTable",
        computerVisible: false,
        room: "nook",
        view: { from: "far", to: "far", k: 1 },
      };
    default:
      return base;
  }
}

const copyLook = (l: Look): Look => ({ ...l, view: { ...l.view }, arm: { ...l.arm } });

export class Director {
  private readonly opt: DirectorOptions;
  private wantReduced: boolean | null = null;
  /** The scene settled in (or being left), and the one wanted. */
  private at: Position | "searching" | null = null;
  private want: Position | "searching" | null = null;
  private look: Look = settled("searching");
  private change: { from: Look; to: Position; beats: Beat[]; startMs: number; ms: number } | null = null;
  /** Whether the speaker is talking (seated or standing talking loops). */
  talking = false;

  private readonly predictor = new Predictor();
  private lastPose: PoseReading | null = null;
  private hasSample = false;
  private epoch = -1;
  private yawZero = 0;

  constructor(options: Partial<DirectorOptions> = {}) {
    this.opt = { ...DEFAULTS, ...options, clipSeconds: { ...DEFAULTS.clipSeconds, ...options.clipSeconds } };
  }

  /** The lengths of the sit and stand clips (seconds), once the person is loaded. */
  setClipSeconds(s: DirectorOptions["clipSeconds"]): void {
    this.opt.clipSeconds = { ...s };
  }

  /**
   * The person's prefers-reduced-motion changed. A change under way finishes as planned; the
   * next one follows the new setting.
   */
  set reducedMotion(on: boolean) {
    this.wantReduced = on;
    if (!this.change) this.opt.reducedMotion = on;
  }

  /** No change under way. */
  get settled(): boolean {
    return this.change === null && this.want === this.at;
  }

  /** Asks for a scene. The first one is shown at once; pairing and searching keep the drawing. */
  go(scene: Wanted, nowMs: number): void {
    if (scene === "pairing" || scene === "searching") {
      if (this.at === null) {
        this.at = this.want = "searching";
        this.look = settled("searching");
      }
      return;
    }
    if (this.at === null || this.at === "searching") {
      // Nothing was drawn yet (or only the empty desk): show the scene as it is.
      this.at = this.want = scene;
      this.look = settled(scene);
      this.change = null;
      return;
    }
    this.want = scene;
    if (!this.change) this.begin(nowMs);
  }

  /** A pose reading as it arrives (the newest; older and repeated ones are ignored). */
  pose(reading: PoseReading, nowMs: number): void {
    if (reading === this.lastPose) return;
    this.lastPose = reading;
    this.predictor.push(reading, nowMs);
    this.hasSample = true;
  }

  /** Another phone or a new session: the pose is forgotten; the next sample snaps. */
  resetPose(): void {
    this.predictor.reset();
    this.lastPose = null;
    this.hasSample = false;
  }

  /** How long a change between two settled scenes takes (ms). */
  transitionMs(from: Position, to: Position): number {
    const beats = this.plan(from, to);
    return beats.reduce((m, b) => Math.max(m, b.at + ("ms" in b ? b.ms : 0)), 0);
  }

  /** The state of the frame at `nowMs`. `pose` is the newest reading, or null with no stream. */
  tick(nowMs: number, pose: PoseReading | null): FrameState {
    if (pose) this.pose(pose, nowMs);
    if (this.change && nowMs - this.change.startMs >= this.change.ms) {
      this.at = this.change.to;
      this.look = settled(this.change.to);
      this.change = null;
      if (this.want !== this.at) this.begin(nowMs);
    }
    if (this.change) this.look = this.evaluate(nowMs);

    const l = this.look;
    let action = l.action;
    let progress = l.actionProgress;
    // Standing (the phone pocketed) the arms hang even while talking: the talking clip lifts
    // the hands as if holding a phone.
    const base = l.standing
      ? "Idle_Loop"
      : this.talking
        ? "Sitting_Talking_Loop"
        : "Sitting_Idle_Loop";
    const body = action && action !== "reach" ? action : base;
    if (action === "reach") progress = null;
    if (!action) progress = null;
    action ??= base;

    let phoneOrientation: "sensor" | "rest" = "rest";
    let phoneQ: Quat | null = null;
    let shake: Vec3 = [0, 0, 0];
    let snapped = false;
    if (pose && this.hasSample) {
      const at = this.predictor.at(nowMs, this.opt.reducedMotion);
      if (this.predictor.epoch !== this.epoch) {
        this.epoch = this.predictor.epoch;
        snapped = true;
        // This reading's heading becomes the scene's: the phone appears where it rests there.
        this.yawZero = yawOf(deviceToScene(at.q, 0)) - this.opt.restYaw(l.scene);
      }
      phoneOrientation = "sensor";
      phoneQ = deviceToScene(at.q, this.yawZero, pose.noYaw);
      shake = at.shake;
    }

    return {
      scene: l.scene,
      personVisible: l.personAlpha > 0 && l.room === "desk",
      personAlpha: l.personAlpha,
      clip: action,
      body,
      bodyProgress: progress,
      phoneAttach: l.phoneAttach,
      phoneVisible: l.phoneVisible,
      cut: l.cut,
      cutAlpha: l.cutAlpha,
      computerVisible: l.computerVisible,
      room: l.room,
      view: { ...l.view },
      rise: l.rise,
      standing: l.standing,
      arm: { ...l.arm, path: l.arm.path ? { ...l.arm.path } : null },
      phoneOrientation,
      phoneQ,
      shake,
      snapped,
    };
  }

  private begin(nowMs: number): void {
    const from = this.at;
    const to = this.want;
    if (from === null || from === "searching" || to === null || to === "searching" || from === to) return;
    if (this.wantReduced !== null) this.opt.reducedMotion = this.wantReduced;
    const beats = this.plan(from, to);
    const ms = beats.reduce((m, b) => Math.max(m, b.at + ("ms" in b ? b.ms : 0)), 0);
    this.change = { from: settled(from), to, beats, startMs: nowMs, ms };
  }

  /** The beats of a change between two settled scenes. */
  private plan(from: Position, to: Position): Beat[] {
    const k = this.opt.reducedMotion ? 0.5 : 1;
    const ms = (x: number) => x * k;
    const pathMs = (a: Scene, b: Scene) => ms(1000 * this.opt.pathSeconds(a, b));
    const beats: Beat[] = [];
    let t = 0;
    const push = (b: Beat, advance: boolean) => {
      beats.push(b);
      if (advance && "ms" in b) t = b.at + b.ms;
    };

    if (from === "far" || to === "far") {
      // Reduced motion: an instant change (no cross-fade).
      push({ kind: "cut", at: 0, ms: this.opt.reducedMotion ? 0 : ms(MS.cut), to: settled(to) }, true);
      return beats;
    }

    const held = (s: Position) => s === "hand" || s === "ear";
    const path = { from: from as Scene, to: to as Scene };

    // 1. Get the hand on the phone, at the path's first key.
    if (from === "table") {
      // The camera comes back to the person, who is already reaching for the phone on the desk.
      push({ kind: "appear", at: 0, ms: ms(MS.appear) }, false);
      push({ kind: "camera", at: 0, ms: ms(MS.camera), to: "person" }, false);
      push({ kind: "weight", at: 0, ms: ms(MS.reach), to: 1, path, end: "start" }, true);
      push({ kind: "attach", at: t, to: "hand" }, false);
    } else if (from === "pocket") {
      push({ kind: "clip", at: 0, ms: ms(1000 * this.opt.clipSeconds.Sitting_Enter), clip: "Sitting_Enter" }, true);
      push({ kind: "weight", at: t, ms: ms(MS.reach), to: 1, path, end: "start" }, true);
      push({ kind: "attach", at: t, to: "hand" }, false);
    } else if (held(from)) {
      push({ kind: "live", at: 0, ms: ms(MS.unblend), to: 0, path, end: "start", scene: from }, true);
    }

    // 2. The authored way between the two scenes.
    push({ kind: "path", at: t, ms: pathMs(path.from, path.to), from: path.from, to: path.to }, true);

    // 3. Let go, or hold it where it is.
    if (held(to)) {
      push({ kind: "live", at: t, ms: ms(MS.blend), to: 1, path, end: "end", scene: to }, true);
    } else {
      push({ kind: "attach", at: t, to: to === "table" ? "desk" : "pocket" }, false);
      push({ kind: "weight", at: t, ms: ms(MS.release), to: 0, path, end: "end" }, true);
      if (to === "table") {
        // The camera goes to the desk; the person is out of the frame by the time it is there.
        const cam = ms(MS.camera);
        push({ kind: "camera", at: t, ms: cam, to: "table" }, false);
        push({ kind: "vanish", at: t + cam - ms(MS.appear), ms: ms(MS.appear) }, false);
        t += cam;
      } else {
        push({ kind: "clip", at: t, ms: ms(1000 * this.opt.clipSeconds.Sitting_Exit), clip: "Sitting_Exit" }, true);
      }
    }
    return beats;
  }

  /** The look `nowMs` into the current change. */
  private evaluate(nowMs: number): Look {
    const c = this.change as NonNullable<Director["change"]>;
    const tau = nowMs - c.startMs;
    let l = copyLook(c.from);
    l.scene = c.to;
    for (const b of c.beats) {
      if (tau < b.at) continue;
      const p = "ms" in b ? (b.ms > 0 ? clamp01((tau - b.at) / b.ms) : 1) : 1;
      const running = "ms" in b && tau < b.at + b.ms;
      switch (b.kind) {
        case "appear":
          l.personAlpha = Math.max(l.personAlpha, p);
          break;
        case "vanish":
          l.personAlpha = Math.min(l.personAlpha, 1 - p);
          break;
        case "camera":
          l.view = { from: l.view.to, to: b.to, k: smooth(p) };
          break;
        case "weight":
          l.arm.path = { ...b.path };
          l.arm.pathT = b.end === "start" ? 0 : this.pathEnd(b.path);
          l.arm.live = 0;
          l.arm.scene = null;
          l.arm.weight = b.to === 1 ? Math.max(l.arm.weight, smooth(p)) : Math.min(l.arm.weight, 1 - smooth(p));
          if (running) l.action = "reach";
          break;
        case "path":
          l.arm.path = { from: b.from, to: b.to };
          l.arm.pathT = (b.ms > 0 ? p * b.ms : 0) / 1000 / (this.opt.reducedMotion ? 0.5 : 1);
          l.arm.weight = 1;
          l.arm.live = 0;
          l.arm.scene = null;
          l.action = running ? "reach" : null;
          break;
        case "live":
          l.arm.path = { ...b.path };
          l.arm.pathT = b.end === "start" ? 0 : this.pathEnd(b.path);
          l.arm.weight = 1;
          l.arm.scene = b.scene;
          l.arm.live = b.to === 1 ? smooth(p) : 1 - smooth(p);
          if (running && b.to === 0) l.action = "reach";
          if (!running && b.to === 1) l.action = null;
          break;
        case "attach":
          l.phoneAttach = b.to;
          break;
        case "clip":
          l.action = running ? b.clip : null;
          l.actionProgress = running ? p : null;
          l.rise = b.clip === "Sitting_Exit" ? smooth(p) : 1 - smooth(p);
          l.standing = b.clip === "Sitting_Exit" ? p >= 1 : p < 1 && l.standing;
          if (b.clip === "Sitting_Enter") l.standing = false;
          break;
        case "cut": {
          l.cut = running;
          l.cutAlpha = running ? Math.abs(1 - 2 * p) : 1;
          if (p >= 0.5) {
            const keep = { cut: l.cut, cutAlpha: l.cutAlpha };
            l = { ...copyLook(b.to), ...keep };
          }
          break;
        }
      }
    }
    l.personVisible = l.personAlpha > 0 && l.room === "desk";
    return l;
  }

  /** The path's length in path seconds (what `pathT` counts). */
  private pathEnd(path: { from: Scene; to: Scene }): number {
    return this.opt.pathSeconds(path.from, path.to);
  }
}
