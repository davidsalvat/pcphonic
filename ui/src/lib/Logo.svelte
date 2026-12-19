<script lang="ts">
  /* The PCphonic logo on a 100 grid: an orange disc (the microphone button) with a phone-shaped
     hole, and a green arc (the connection) concentric with the disc. "mono" is one colour
     (currentColor) with the hole cut out, for the tray and light backgrounds. */
  let { variant = "color", size = 64 }: { variant?: "color" | "mono"; size?: number } = $props();

  const DISC = "M16 50a31 31 0 1 0 62 0a31 31 0 1 0-62 0Z";
  const HOLE = "M44 31h6a5.5 5.5 0 0 1 5.5 5.5v27a5.5 5.5 0 0 1-5.5 5.5h-6a5.5 5.5 0 0 1-5.5-5.5v-27A5.5 5.5 0 0 1 44 31Z";
  const ARC = "M70.49 15.18A42 42 0 0 1 70.49 84.82";
</script>

<svg width={size} height={size} viewBox="0 0 100 100" aria-hidden="true" focusable="false">
  {#if variant === "mono"}
    <path d="{DISC}{HOLE}" fill="currentColor" fill-rule="evenodd" />
    <path d={ARC} fill="none" stroke="currentColor" stroke-width="7.5" stroke-linecap="round" />
  {:else}
    <circle cx="47" cy="50" r="31" fill="#F28A3C" />
    <rect x="38.5" y="31" width="17" height="38" rx="5.5" fill="var(--bg)" />
    <path d={ARC} fill="none" stroke="#3CCB8F" stroke-width="7.5" stroke-linecap="round" />
  {/if}
</svg>
