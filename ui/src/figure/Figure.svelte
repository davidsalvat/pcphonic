<script lang="ts">
  /* The live figure: fills its box (the window's drawing slot). Decorative for assistive tech:
     the position title over it already says where the phone is. Draws only while the window is
     visible and nothing covers it (`covered`: the settings page); the pose comes only then too
     (the bridge stops it when hidden). */
  import { untrack } from "svelte";
  import type { Bridge, PhoneShapeInfo } from "../bridge/types";
  import type { Wanted } from "./director";
  import { readPalette } from "./palette";
  import { phoneBox } from "./phone";
  import { Stage } from "./stage";

  let {
    bridge,
    scene,
    heightCm,
    covered = false,
  }: {
    bridge: Bridge;
    scene: Wanted;
    heightCm: number;
    /** An opaque page is over the figure: it does not draw. */
    covered?: boolean;
  } = $props();

  let host = $state<HTMLDivElement>();
  let stage = $state<Stage | null>(null);
  let shape = $state<PhoneShapeInfo | null>(null);
  /** Set by `start`: wakes or pauses the frame loop when `covered` changes. */
  let onCovered: ((on: boolean) => void) | null = null;

  $effect(() => {
    const c = covered;
    untrack(() => onCovered?.(c));
  });

  $effect(() => {
    const el = host;
    if (!el) return;
    return untrack(() => start(el));
  });

  $effect(() => {
    const s = stage;
    const want = scene;
    if (s) s.go(want, performance.now());
  });

  $effect(() => {
    const s = stage;
    const h = heightCm;
    const box = phoneBox(shape);
    if (s) s.setBody(h, box);
  });

  /** Builds the stage, wires the bridge and runs the frame loop; returns the cleanup. */
  function start(el: HTMLDivElement): () => void {
    const motion = window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
    const s = new Stage(el, { reducedMotion: motion?.matches ?? false, palette: readPalette(el) });
    const onMotion = () => {
      s.reducedMotion = motion?.matches ?? false;
    };
    motion?.addEventListener?.("change", onMotion);
    let alive = true;
    let hiddenUnder = untrack(() => covered);
    let raf = 0;
    let connected = false;
    let label: string | null = null;

    const loop = (now: number) => {
      raf = 0;
      if (!alive || hiddenUnder || document.visibilityState === "hidden") return;
      s.frame(now);
      raf = requestAnimationFrame(loop);
    };
    const wake = () => {
      if (!alive) return;
      if (hiddenUnder || document.visibilityState === "hidden") {
        if (raf) cancelAnimationFrame(raf);
        raf = 0;
        s.pause();
      } else if (!raf && s.loaded) {
        raf = requestAnimationFrame(loop);
      }
    };

    const refreshShape = () =>
      void bridge
        .phoneShape()
        .then((next) => {
          if (!alive) return;
          const nextLabel = next?.label ?? null;
          if (nextLabel !== label) {
            // Another phone: its pose starts over.
            if (label !== null) s.resetPose();
            label = nextLabel;
          }
          shape = next;
        })
        .catch(() => {});

    const stops = [
      bridge.onPose((p) => s.pose(p, performance.now())),
      bridge.onSnapshot((snap) => {
        s.talking = snap.speaking && !snap.muted;
        s.glow = snap.connection === "connected" ? 1 : 0.35;
        const now = snap.connection === "connected" || snap.connection === "unstable";
        if (now && !connected) refreshShape();
        // The session ended: whatever pose comes next is a new start.
        if (!now && connected) s.resetPose();
        connected = now;
      }),
    ];
    // Absent outside a real browser (component tests): the figure then never draws anyway.
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => s.resize());
    ro?.observe(el);
    document.addEventListener("visibilitychange", wake);
    onCovered = (on) => {
      hiddenUnder = on;
      wake();
    };

    void s
      .load()
      .then(() => {
        if (!alive) return;
        stage = s;
        s.setBody(heightCm, phoneBox(shape));
        s.go(scene, performance.now());
        wake();
      })
      .catch((e: unknown) => console.warn("figure: the person could not be loaded", e));

    return () => {
      alive = false;
      if (raf) cancelAnimationFrame(raf);
      document.removeEventListener("visibilitychange", wake);
      motion?.removeEventListener?.("change", onMotion);
      onCovered = null;
      ro?.disconnect();
      stops.forEach((stop) => stop());
      stage = null;
      s.dispose();
    };
  }
</script>

<div class="figure" bind:this={host} aria-hidden="true"></div>

<style>
  .figure {
    position: absolute;
    inset: 0;
  }

  .figure :global(canvas) {
    position: absolute;
    inset: 0;
  }
</style>
