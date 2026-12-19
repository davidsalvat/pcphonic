<script lang="ts">
  /* The expert view ("Mostrar números"): delay, loss, jitter and drift over the drawing, top
     left. The only place in the window where numbers and units appear. */
  import type { Numbers } from "../bridge/types";
  import { t } from "../lib/i18n";

  let { numbers }: { numbers: Numbers } = $props();

  function fmt(value: number | null, digits: number, unitKey: string): string {
    if (value === null || !Number.isFinite(value)) return t("advanced.numbers.unknown");
    return t(unitKey, { value: value.toFixed(digits) });
  }

  const rows = $derived([
    { label: "advanced.numbers.delay", value: fmt(numbers.delayMs, 0, "advanced.numbers.ms") },
    { label: "advanced.numbers.loss", value: fmt(numbers.lossPct, 1, "advanced.numbers.pct") },
    { label: "advanced.numbers.jitter", value: fmt(numbers.jitterMs, 1, "advanced.numbers.ms") },
    { label: "advanced.numbers.drift", value: fmt(numbers.driftPpm, 0, "advanced.numbers.ppm") },
  ]);
</script>

<dl class="numbers">
  {#each rows as row (row.label)}
    <dt>{t(row.label)}</dt>
    <dd>{row.value}</dd>
  {/each}
</dl>

<style>
  .numbers {
    position: absolute;
    top: 22px;
    left: 44px;
    z-index: 4;
    display: grid;
    grid-template-columns: auto auto;
    column-gap: 16px;
    row-gap: 4px;
    margin: 0;
    font-size: 13px;
    pointer-events: none;
  }

  dt {
    color: var(--text-2);
  }

  dd {
    margin: 0;
    color: var(--text);
    font-weight: 500;
    font-variant-numeric: tabular-nums;
    text-align: right;
  }
</style>
