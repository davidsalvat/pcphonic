<script lang="ts">
  import { tick } from "svelte";
  import { get } from "svelte/store";
  import { getBridge } from "./bridge";
  import Settings from "./settings/Settings.svelte";
  import { prefs, pushPrefs, withPrefs } from "./settings/prefs";
  import type { WindowView } from "./window/view";
  import Window from "./window/Window.svelte";
  import Figure from "./figure/Figure.svelte";

  const raw = getBridge();
  // The PC side starts with its defaults: tell it what the user chose last time.
  pushPrefs(raw, get(prefs));
  const bridge = withPrefs(raw, prefs);

  let settingsOpen = $state(false);
  let under = $state<HTMLElement>();

  /** Back to the window, the keyboard where it left it: on the settings button. */
  async function closeSettings() {
    settingsOpen = false;
    await tick();
    under?.querySelector<HTMLElement>("[data-open-settings]")?.focus();
  }
</script>

{#snippet figure(scene: WindowView["scene"])}
  <Figure {bridge} {scene} heightCm={$prefs.heightCm} covered={settingsOpen} />
{/snippet}

<div class="app">
  <!-- The window stays mounted under the settings page (its drawing keeps its state); inert
       while covered, so the keyboard never reaches it. -->
  <div class="under" inert={settingsOpen} bind:this={under}>
    <Window {bridge} showNumbers={$prefs.showNumbers} onOpenSettings={() => (settingsOpen = true)} {figure} />
  </div>
  {#if settingsOpen}
    <Settings {bridge} {prefs} onBack={closeSettings} />
  {/if}
</div>

<style>
  .app,
  .under {
    position: relative;
    height: 100%;
  }
</style>
