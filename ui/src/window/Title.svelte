<script lang="ts">
  /* Bottom left, over the drawing: the position title, and under it a line only when something
     needs the user. With no title (no phone yet, an error) the line stands alone, larger. */
  import { t } from "../lib/i18n";

  let {
    titleKey,
    lineKey,
    backToAuto,
    onBackToAuto,
  }: {
    titleKey: string | null;
    lineKey: string | null;
    backToAuto: boolean;
    onBackToAuto: () => void;
  } = $props();
</script>

<div class="say" aria-live="polite">
  {#if titleKey}
    <h1>{t(titleKey)}</h1>
  {/if}
  {#if lineKey}
    <p class:lead={!titleKey}>{t(lineKey)}</p>
  {/if}
  {#if backToAuto}
    <button type="button" class="auto" onclick={onBackToAuto}>{t("window.backToAuto")}</button>
  {/if}
</div>

<style>
  .say {
    position: absolute;
    left: 44px;
    bottom: 40px;
    z-index: 4;
    max-width: 460px;
    pointer-events: none;
  }

  h1 {
    font-size: 54px;
    font-weight: 600;
    line-height: 1.02;
    letter-spacing: -1.4px;
  }

  p {
    margin: 10px 0 0;
    max-width: 380px;
    color: var(--text-2);
    font-size: 16px;
  }

  /* The line alone, without a title above it. */
  p.lead {
    margin: 0;
    max-width: 420px;
    color: var(--text);
    font-size: 22px;
    font-weight: 500;
    line-height: 1.25;
    letter-spacing: -0.3px;
  }

  .auto {
    pointer-events: auto;
    margin-top: 14px;
    padding: 0;
    border: 0;
    border-bottom: 1px solid currentColor;
    background: none;
    color: var(--accent);
    font-size: 15px;
    font-weight: 500;
    cursor: pointer;
  }
</style>
