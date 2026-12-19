<script lang="ts" generics="T extends string">
  /* A segmented control that is a real radio group: one tab stop (the checked option), arrows
     and Home/End move the choice, which applies at once. */
  import { tick } from "svelte";
  import { moveIndex } from "./segmented";

  let {
    options,
    value,
    onSelect,
    labelledby,
    label,
  }: {
    options: { value: T; label: string }[];
    value: T | null;
    onSelect: (value: T) => void;
    /** The id of the visible label, or `label` when the group has none. */
    labelledby?: string;
    label?: string;
  } = $props();

  let group = $state<HTMLElement>();
  const checked = $derived(options.findIndex((o) => o.value === value));
  /** The tab stop: the checked option, or the first when none is. */
  const stop = $derived(checked < 0 ? 0 : checked);

  async function onkeydown(e: KeyboardEvent) {
    const next = moveIndex(stop, e.key, options.length);
    if (next === null) return;
    e.preventDefault();
    onSelect(options[next].value);
    await tick();
    group?.querySelectorAll<HTMLButtonElement>("[role=radio]")[next]?.focus();
  }
</script>

<div
  class="seg"
  role="radiogroup"
  aria-labelledby={labelledby}
  aria-label={label}
  tabindex="-1"
  bind:this={group}
  {onkeydown}
>
  {#each options as o, i (o.value)}
    <button
      type="button"
      role="radio"
      aria-checked={i === checked}
      tabindex={i === stop ? 0 : -1}
      class:on={i === checked}
      onclick={() => onSelect(o.value)}
    >
      {o.label}
    </button>
  {/each}
</div>

<style>
  /* A sunken track, the current choice raised with an orange underline. */
  .seg {
    display: flex;
    justify-self: end;
    height: 36px;
    padding: 3px;
    border-radius: 9px;
    background: var(--bg-sunken);
    box-shadow: inset 0 0 0 1px var(--line);
  }

  button {
    height: 30px;
    padding: 0 14px;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--text-2);
    font-size: 13.5px;
    font-weight: 500;
    white-space: nowrap;
    cursor: pointer;
  }

  button.on {
    background: var(--bg-raised);
    color: var(--text);
    box-shadow: inset 0 -2px 0 var(--accent);
  }

  button:not(.on):hover {
    color: var(--text);
  }

  button:focus-visible {
    outline-offset: -2px;
  }
</style>
