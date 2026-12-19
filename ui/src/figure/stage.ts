// The figure on a page: the director (what to show) and the renderer (how), one frame at a time.
// `Figure.svelte` drives it with requestAnimationFrame while the window is visible; the smoke
// page drives it frame by frame for screenshots at exact moments of a change.

import type { PoseReading } from "../bridge/types";
import { defaultRestYaw, Director, type FrameState, type Wanted } from "./director";
import type { PhoneBox } from "./phone";
import { FigureRenderer } from "./render";

/** The person model, served next to the app (public/figure). */
export const PERSON_URL = "./figure/person.glb";

export interface StageOptions {
  reducedMotion: boolean;
  /** The line colour (`--figure`). */
  lineColour: string;
}

export class Stage {
  readonly director: Director;
  private renderer: FigureRenderer | null = null;
  private readonly host: HTMLElement;
  private latest: PoseReading | null = null;
  private lastMs: number | null = null;
  private body: { heightCm: number; box: PhoneBox } | null = null;
  /** The link's strength for the phone's glow (1 good, lower when unstable). */
  glow = 1;
  /** The last frame drawn (for the smoke page and tests). */
  lastFrame: FrameState | null = null;

  private readonly lineColour: string;

  constructor(host: HTMLElement, options: StageOptions) {
    this.host = host;
    this.lineColour = options.lineColour;
    this.director = new Director({
      reducedMotion: options.reducedMotion,
      pathSeconds: (a, b) => this.renderer?.pathSeconds(a, b) ?? 1,
      restYaw: (s) => this.renderer?.restYaw(s) ?? defaultRestYaw(s),
    });
  }

  /** Loads the person; until then frames draw nothing. */
  async load(url = PERSON_URL): Promise<void> {
    const r = await FigureRenderer.create(url, this.lineColour);
    this.renderer = r;
    // The director's sit and stand take as long as the clips.
    this.director.setClipSeconds({ Sitting_Enter: r.clipLength("Sitting_Enter"), Sitting_Exit: r.clipLength("Sitting_Exit") });
    if (this.body) r.setBody(this.body.heightCm, this.body.box);
    this.host.appendChild(r.canvas);
    this.resize();
  }

  get loaded(): boolean {
    return this.renderer !== null;
  }

  /** The person's height and the phone's size (rebuilds the person when either changes). */
  setBody(heightCm: number, box: PhoneBox): void {
    this.body = { heightCm, box };
    this.renderer?.setBody(heightCm, box);
  }

  go(scene: Wanted, nowMs: number): void {
    this.director.go(scene, nowMs);
  }

  /** A pose reading as it arrives. */
  pose(reading: PoseReading, nowMs: number): void {
    this.latest = reading;
    this.director.pose(reading, nowMs);
  }

  /** Another phone or session: the pose is forgotten. */
  resetPose(): void {
    this.latest = null;
    this.director.resetPose();
  }

  set talking(on: boolean) {
    this.director.talking = on;
  }

  /** Draws the frame at `nowMs` (`draw` false: everything but the draw calls). */
  frame(nowMs: number, draw = true): FrameState | null {
    const dt = this.lastMs === null ? 0 : (nowMs - this.lastMs) / 1000;
    this.lastMs = nowMs;
    const state = this.director.tick(nowMs, this.latest);
    this.lastFrame = state;
    this.renderer?.render(state, nowMs, dt, this.glow, draw);
    return state;
  }

  /** The renderer's last frame time (ms of CPU), for the smoke page. */
  get frameMs(): number {
    return this.renderer?.info.frameMs ?? 0;
  }

  /** Dev only: magnify around the phone (smoke page). */
  set zoom(z: number) {
    if (this.renderer) this.renderer.zoom = z;
  }

  /** Share of the pocketed phone's length inside the leg (smoke page). */
  get pocketHidden(): number {
    return this.renderer?.pocketHidden ?? 0;
  }

  /** Dev only (smoke page): the drawn elbow, wrist and phone; GPU-synchronous timing. */
  probe(): { elbow: [number, number, number]; wrist: [number, number, number]; phone: [number, number, number] } | null {
    return this.renderer?.probe() ?? null;
  }

  set syncTiming(on: boolean) {
    if (this.renderer) this.renderer.syncTiming = on;
  }

  /** Dev only: see through the person (smoke page). */
  set xray(on: boolean) {
    if (this.renderer) this.renderer.xray = on;
  }

  /** Forgets the time of the last frame (after the loop paused): no catch-up jump. */
  pause(): void {
    this.lastMs = null;
  }

  resize(): void {
    this.renderer?.resize(this.host.clientWidth, this.host.clientHeight);
  }

  dispose(): void {
    this.renderer?.canvas.remove();
    this.renderer?.dispose();
    this.renderer = null;
  }
}
