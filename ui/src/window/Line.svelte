<script lang="ts">
  /* Under the mic button: one line, only when something needs the user (a hint, a start error, a
     weak connection). Its room is kept when it is empty, so the button never moves. */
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
    width: 100%;
    max-width: 32ch;
    /* Three lines of text. */
    min-height: calc(3 * 1.35em);
    font-size: 17px;
    text-align: center;
  }

  p {
    margin: 0;
    color: var(--text);
    font-weight: 500;
    line-height: 1.35;
    text-wrap: balance;
  }
</style>
