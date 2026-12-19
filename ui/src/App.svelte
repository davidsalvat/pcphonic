<script lang="ts">
  import Logo from "./lib/Logo.svelte";
  import { t } from "./lib/i18n";
</script>

<main>
  <Logo size={96} />
  <h1>{t("app.name")}</h1>
</main>

<style>
  main {
    height: 100%;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 16px;
  }
</style>
