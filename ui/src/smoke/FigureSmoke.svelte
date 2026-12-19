<script lang="ts">
  /* Development smoke page for the figure alone (see figure.ts for the query strings). */
  import { onMount } from "svelte";
  import type { Position } from "../bridge/types";
  import type { FrameState } from "../figure/director";
  import { phoneBox } from "../figure/phone";
  import { readPalette } from "../figure/palette";
  import { Stage } from "../figure/stage";
  import { type PoseScript, scriptedPose } from "./figure";

  const params = new URLSearchParams(location.search);
  const spec = params.get("figure") ?? "hand";
  const live = params.has("live");
  const at = Number(params.get("at") ?? "1");
  const script = (params.get("pose") ?? "none") as PoseScript;
  const heightCm = Number(params.get("h") ?? "172");
  const [from, to] = spec.split("-") as [Position | "tour", Position | undefined];

  let host = $state<HTMLDivElement>();
  let readout = $state("");

  const FRAME = 1000 / 60;
  const TOUR: Position[] = ["hand", "ear", "hand", "table", "ear", "pocket", "hand", "far", "table", "pocket", "far", "hand"];

  onMount(() => {
    const el = host as HTMLDivElement;
    const stage = new Stage(el, { reducedMotion: params.has("reduced"), palette: readPalette(el) });
    stage.talking = !params.has("quiet");
    let scene: Position = from === "tour" ? "hand" : from;
    const feed = (t: number) => {
      const p = scriptedPose(script, scene, t);
      if (p) stage.pose(p, t);
    };
    let stop = false;

    void stage.load().then(() => {
      stage.setBody(heightCm, phoneBox(null));
      stage.zoom = Number(params.get("zoom") ?? "1");
      stage.xray = params.has("xray");
      stage.syncTiming = params.has("finish");
      stage.resize();
      if (params.has("bench")) {
        // Frame cost without requestAnimationFrame: every scene change in turn, each frame
        // drawn and waited for on the GPU (gl.finish), 60 Hz steps of scene time.
        stage.syncTiming = true;
        const times: number[] = [];
        const slow: string[] = [];
        let t = 0;
        stage.go(scene, t);
        for (const next of [...TOUR, ...TOUR]) {
          stage.go(next, t);
          const end = t + 5000;
          for (; t < end; t += FRAME) {
            feed(t);
            const a = performance.now();
            const fs = stage.frame(t);
            const ms = performance.now() - a;
            times.push(ms);
            if (ms > 4) slow.push(`${Math.round(t)}:${ms.toFixed(1)}:${fs?.scene}:${fs?.clip}:${fs?.arm.live.toFixed(2)}`);
          }
          scene = next;
        }
        const sorted = [...times].sort((a, b) => a - b);
        const avg = times.reduce((a, b) => a + b, 0) / times.length;
        const q = (f: number) => sorted[Math.floor(sorted.length * f)].toFixed(2);
        readout = `bench frames=${times.length} avg ${avg.toFixed(2)} ms, p95 ${q(0.95)} ms, p99 ${q(0.99)} ms, max ${sorted[sorted.length - 1].toFixed(2)} ms, over 4 ms ${times.filter((x) => x > 4).length} ${slow.join(" ")}`;
        document.title = "figure-ready";
        return;
      }
      if (!live) {
        // Fast-forward: settle, ask for the change, stop at the fraction asked.
        let t = 0;
        const settle = Number(params.get("settle") ?? "3000");
        stage.go(scene, t);
        // The largest step between two frames of the drawn elbow, wrist and phone (mm), over the
        // change and while settled: a jump or a shake of the limbs shows here.
        const steps = { elbow: 0, wrist: 0, phone: 0 };
        let before: ReturnType<typeof stage.probe> = null;
        let worst = "";
        let t1 = 0;
        // The drawn phone away from where the drawn hand holds it: the largest gap (mm) and the
        // longest run of frames with it over 5 mm (ms).
        const gap = { max: 0, run: 0, longest: 0 };
        const track = (s: FrameState | null) => {
          const now = stage.probe();
          if (now) {
            if (params.has("gaptrace") && now.holdGap > 0.005) worst += ` [${Math.round(t - t1)}ms gap=${(now.holdGap * 1000).toFixed(0)} live=${s?.arm.live.toFixed(2)} pt=${s?.arm.pathT.toFixed(2)}]`;
            gap.max = Math.max(gap.max, now.holdGap * 1000);
            gap.run = now.holdGap > 0.005 ? gap.run + FRAME : 0;
            gap.longest = Math.max(gap.longest, gap.run);
          }
          if (before && now && s?.personVisible && !s.cut) {
            for (const k of ["elbow", "wrist", "phone"] as const) {
              const d = Math.hypot(now[k][0] - before[k][0], now[k][1] - before[k][1], now[k][2] - before[k][2]);
              if (k === "wrist" && d * 1000 > Number(params.get("trace") || 40) && params.has("trace"))
                worst += ` [${Math.round(t - t1)}ms ${Math.round(d * 1000)}mm pt=${s.arm.pathT.toFixed(3)} ${s.arm.path?.from}>${s.arm.path?.to} body=${s.body} att=${s.phoneAttach} w=${s.arm.weight.toFixed(2)}]`;
              if (k === "wrist" && d * 1000 > steps.wrist && !params.has("trace"))
                worst = `@${Math.round(t - t1)}ms clip=${s.clip} w=${s.arm.weight.toFixed(2)} live=${s.arm.live.toFixed(2)} a=${s.personAlpha.toFixed(2)} att=${s.phoneAttach}`;
              steps[k] = Math.max(steps[k], d * 1000);
            }
          }
          before = now;
        };
        let last: FrameState | null = null;
        // While settled (after the first second) and over the change.
        for (; t < settle; t += FRAME) {
          feed(t);
          // `&pause`: the loop paused (Settings open) every 2 s; the next frame has no time.
          if (params.has("pause") && Math.round(t) % 2000 < FRAME) stage.pause();
          last = stage.frame(t, false);
          if (t >= 1000) track(last);
          else before = stage.probe();
        }
        if (to) {
          stage.go(to, t);
          t1 = t;
          const total = stage.director.transitionMs(scene, to);
          const end = t + (at >= 1 ? total + 600 : at * total);
          scene = to;
          for (; t < end; t += FRAME) {
            feed(t);
            last = stage.frame(t, false);
            track(last);
          }
        }
        feed(t);
        last = stage.frame(t);
        const mm = (x: number) => x.toFixed(1);
        readout = last
          ? `${last.scene} ${last.clip} attach=${last.phoneAttach} alpha=${last.personAlpha.toFixed(2)} pocket-hidden=${stage.pocketHidden.toFixed(2)} max-step-mm elbow=${mm(steps.elbow)} wrist=${mm(steps.wrist)} phone=${mm(steps.phone)} hold-gap-mm=${mm(gap.max)} over-5mm-ms=${Math.round(gap.longest)} ${worst}`
          : "";
        document.title = "figure-ready";
        return;
      }
      // Real time: frame times over the run.
      const times: number[] = [];
      const t0 = performance.now();
      let tourIndex = 0;
      stage.go(scene, t0);
      const loop = (now: number) => {
        if (stop) return;
        const rel = now - t0;
        if (from === "tour" && rel > (tourIndex + 1) * 5000) {
          tourIndex = (tourIndex + 1) % TOUR.length;
          scene = TOUR[tourIndex];
          stage.go(scene, now);
        } else if (to && rel > 3000 && scene !== to) {
          scene = to;
          stage.go(to, now);
        }
        const p = scriptedPose(script, scene, rel);
        if (p) stage.pose(p, now);
        const f = stage.frame(now);
        times.push(stage.frameMs);
        if (times.length > 600) times.shift();
        if (times.length % 30 === 0) {
          const sorted = [...times].sort((a, b) => a - b);
          const avg = times.reduce((a, b) => a + b, 0) / times.length;
          readout = `frame cpu avg ${avg.toFixed(2)} ms, p95 ${sorted[Math.floor(sorted.length * 0.95)].toFixed(2)} ms, max ${sorted[sorted.length - 1].toFixed(2)} ms — ${f?.scene} ${f?.clip}`;
        }
        requestAnimationFrame(loop);
      };
      requestAnimationFrame(loop);
    });
    return () => {
      stop = true;
      stage.dispose();
    };
  });
</script>

<div class="frame" bind:this={host}></div>
<p class="readout" data-readout>{readout}</p>

<style>
  .frame {
    position: relative;
    width: 960px;
    height: 640px;
    background: var(--bg);
    overflow: hidden;
  }

  .frame :global(canvas) {
    position: absolute;
    inset: 0;
  }

  .readout {
    margin: 8px 0 0;
    font: 12px monospace;
    color: var(--text-2);
  }
</style>
