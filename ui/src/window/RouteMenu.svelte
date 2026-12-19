<script lang="ts">
  /* The active route as its icon and four bars, no words. Clicking folds out the routes
     available now, the active one marked. Today the PC knows only the active route, so the list
     has that one; it takes more as the transport learns them. */
  import type { Route } from "../bridge/types";
  import { t } from "../lib/i18n";
  import { ROUTE_ICON } from "./icons";

  type Bars = 0 | 1 | 2 | 3 | 4;

  let { active, bars }: { active: Route | null; bars: Bars } = $props();

  /** The routes the menu lists, active first. */
  const routes = $derived<{ route: Route; bars: Bars }[]>(active ? [{ route: active, bars }] : []);

  const ROUTE_NAME = { wifi: "route.wifi", cable: "route.cable" } as const satisfies Record<Route, string>;
  const HEIGHTS = [5, 8, 11, 14];

  let open = $state(false);
  let root: HTMLDivElement;

  $effect(() => {
    if (!active) open = false;
  });

  function colour(n: Bars): string {
    return n >= 3 ? "var(--ok)" : n === 2 ? "var(--warn)" : "var(--bad)";
  }

  function onWindowClick(e: MouseEvent) {
    if (open && !root.contains(e.target as Node)) open = false;
  }

  function onKey(e: KeyboardEvent) {
    if (open && e.key === "Escape") open = false;
  }
</script>

<svelte:window onclick={onWindowClick} onkeydown={onKey} />

{#snippet barsOf(n: Bars)}
  <span class="bars" aria-hidden="true">
    {#each HEIGHTS as h, i (i)}
      <i style:height="{h}px" style:background={i < n ? colour(n) : "var(--line)"}></i>
    {/each}
  </span>
{/snippet}

{#snippet icon(route: Route)}
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"
    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
    <path d={ROUTE_ICON[route]} />
  </svg>
{/snippet}

<div class="route" bind:this={root}>
  <button
    type="button"
    class="ctl"
    aria-label={t("window.route")}
    aria-expanded={open}
    aria-haspopup="true"
    disabled={!active}
    onclick={() => (open = !open)}
  >
    {#if active}{@render icon(active)}{/if}
    {@render barsOf(bars)}
  </button>

  {#if open}
    <ul class="menu">
      {#each routes as r (r.route)}
        <li class:on={r.route === active}>
          {@render icon(r.route)}
          <span class="name">{t(ROUTE_NAME[r.route])}</span>
          <i class="dot" aria-hidden="true"></i>
          {@render barsOf(r.bars)}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .route {
    position: relative;
  }

  .ctl {
    height: 36px;
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0 10px;
    border: 0;
    border-radius: 8px;
    background: none;
    color: var(--text-2);
    cursor: pointer;
  }

  .ctl:hover:not(:disabled),
  .ctl[aria-expanded="true"] {
    color: var(--text);
    background: rgb(255 255 255 / 0.05);
  }

  .ctl:disabled {
    cursor: default;
  }

  svg {
    display: block;
    flex: none;
  }

  .bars {
    display: flex;
    align-items: flex-end;
    gap: 2.5px;
    height: 14px;
  }

  .bars i {
    display: block;
    width: 3.5px;
    border-radius: 1px;
  }

  .menu {
    position: absolute;
    top: 42px;
    right: 0;
    width: 240px;
    margin: 0;
    padding: 6px 0;
    list-style: none;
    background: var(--bg-raised);
    border-top: 2px solid var(--accent);
    box-shadow: 0 20px 40px -10px rgb(0 0 0 / 0.6);
  }

  li {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 44px;
    padding: 0 16px;
    color: var(--text-2);
  }

  li.on {
    color: var(--text);
  }

  .name {
    flex: 1;
    font-size: 14px;
  }

  .dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--ok);
    visibility: hidden;
  }

  li.on .dot {
    visibility: visible;
  }
</style>
