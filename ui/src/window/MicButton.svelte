<script lang="ts">
  /* The microphone switch, the window's centrepiece. At rest it is the raised blue-grey with a
     ring; while the PC hears you the voice fills it green from the bottom up (the level's calm
     ballistics come from the PC side); muted it is full orange with a slashed mic; off (the PC
     side could not start) it cannot be pressed. The icon is drawn twice: once for the resting
     part and once, clipped to the filled part, in the colour that reads on the fill. A toggle
     button: its name stays "Silenciar" and aria-pressed says whether it is muted. */
  import { t } from "../lib/i18n";
  import type { WindowView } from "./view";
  import { MIC_ICON, MIC_SLASH } from "./icons";

  let {
    mic,
    level,
    onToggle,
  }: { mic: WindowView["mic"]; level: number; onToggle: () => void } = $props();

  /** How much of the button is filled, 0..1. */
  const fill = $derived(mic === "muted" ? "1" : mic === "live" ? level.toFixed(2) : "0");
</script>

{#snippet icon()}
  <svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
    <path d={MIC_ICON} />
    {#if mic === "muted"}<path d={MIC_SLASH} />{/if}
  </svg>
{/snippet}

<button
  type="button"
  class="mic {mic}"
  style:--fill={fill}
  aria-label={t("window.mute")}
  aria-pressed={mic === "muted"}
  disabled={mic === "off"}
  onclick={onToggle}
>
  <span class="fill" aria-hidden="true"></span>
  {@render icon()}
  <span class="over" aria-hidden="true">{@render icon()}</span>
</button>

<style>
  .mic {
    position: relative;
    flex: none;
    /* About 170 px at the default window size, read from across the desk. */
    width: clamp(140px, 40cqmin, 220px);
    height: clamp(140px, 40cqmin, 220px);
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    border-radius: 50%;
    overflow: hidden;
    /* Its own layer, so the round clip holds while the fill moves. */
    isolation: isolate;
    cursor: pointer;
    background: var(--bg-raised);
    color: var(--text-2);
    transition: transform 0.1s linear;
  }

  .mic.live {
    color: var(--text);
  }

  /* The ring, over the fill, so the edge stays the same at any level. */
  .mic::after {
    content: "";
    position: absolute;
    inset: 0;
    z-index: 1;
    border-radius: 50%;
    box-shadow: inset 0 0 0 2px var(--ring);
    pointer-events: none;
  }

  .mic.muted::after {
    box-shadow: none;
  }

  .mic:active:not(:disabled) {
    transform: scale(0.95);
  }

  .mic:disabled {
    cursor: default;
  }

  .fill,
  .over {
    position: absolute;
    inset: 0;
  }

  .fill {
    background: var(--ok);
    transform-origin: bottom;
    transform: scaleY(var(--fill));
    transition:
      transform 0.1s linear,
      background 0.2s;
  }

  .mic.muted .fill {
    background: var(--accent);
  }

  /* The icon over the filled part only. */
  .over {
    display: grid;
    place-items: center;
    color: var(--on-ok);
    clip-path: inset(calc((1 - var(--fill)) * 100%) 0 0 0);
    transition: clip-path 0.1s linear;
  }

  .mic.muted .over {
    color: var(--on-accent);
  }

  svg {
    position: relative;
    display: block;
    width: 30%;
    height: auto;
  }

  @media (prefers-reduced-motion: reduce) {
    .mic,
    .fill,
    .over {
      transition: none;
    }
  }
</style>
