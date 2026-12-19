<script lang="ts">
  /* The microphone switch, bottom right. No ring around it: the button itself is green while
     Discord hears you, its fill brightening and growing (at most 5 %) with the voice; grey with
     a slashed mic when muted; grey without a slash while there is no phone. */
  import { t } from "../lib/i18n";
  import { MIC_ICON, MIC_SLASH } from "./icons";

  let {
    mic,
    level,
    onToggle,
  }: { mic: "live" | "muted" | "idle"; level: number; onToggle: () => void } = $props();
</script>

<button
  type="button"
  class="mic {mic}"
  style:--lvl={mic === "live" ? level.toFixed(2) : "0"}
  aria-label={t(mic === "muted" ? "window.unmute" : "window.mute")}
  aria-pressed={mic === "muted"}
  onclick={onToggle}
>
  <svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
    <path d={MIC_ICON} />
    {#if mic === "muted"}<path d={MIC_SLASH} />{/if}
  </svg>
</button>

<style>
  .mic {
    /* Dark green ink on the green fill (7:1 on --ok). */
    --on-ok: #0d2a1e;
    position: absolute;
    right: 36px;
    bottom: 36px;
    z-index: 6;
    width: 72px;
    height: 72px;
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    border-radius: 50%;
    cursor: pointer;
    background: var(--line);
    color: var(--text-2);
    transition:
      background 0.2s,
      color 0.2s,
      transform 0.1s linear,
      filter 0.1s linear;
  }

  .mic.live {
    background: var(--ok);
    color: var(--on-ok);
    transform: scale(calc(1 + var(--lvl) * 0.05));
    filter: brightness(calc(0.85 + var(--lvl) * 0.25));
  }

  .mic:active {
    transform: scale(0.95);
  }

  svg {
    display: block;
  }

  @media (prefers-reduced-motion: reduce) {
    .mic.live {
      transform: none;
      filter: none;
    }

    .mic {
      transition: none;
    }
  }
</style>
