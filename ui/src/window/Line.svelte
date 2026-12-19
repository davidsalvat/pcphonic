<script lang="ts">
  /* Bottom left: one line, only when something needs the user (a hint, a start error, a weak
     connection). Nothing at all when everything is fine. */
  import { t } from "../lib/i18n";

  let { lineKey }: { lineKey: string | null } = $props();
</script>

<div class="say" aria-live="polite">
  {#if lineKey}
    <p>{t(lineKey)}</p>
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

  p {
    margin: 0;
    max-width: 420px;
    color: var(--text);
    font-size: 22px;
    font-weight: 500;
    line-height: 1.25;
    letter-spacing: -0.3px;
  }
</style>
