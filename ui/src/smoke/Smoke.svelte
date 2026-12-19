<script lang="ts">
  /* Development smoke page: the main window in every state, driven by the fake bridge.
     /smoke.html?state=<id> shows one; add &bare for just the window (screenshots), and &size=WxH
     to draw it at that size top left (headless Chrome will not make a window that small). */
  import { DEFAULT_PREFS, createPrefs, withPrefs } from "../settings/prefs";
  import Settings from "../settings/Settings.svelte";
  import Window from "../window/Window.svelte";
  import { STATES } from "./states";

  const params = new URLSearchParams(location.search);
  const bare = params.has("bare");
  const size = /^(\d+)x(\d+)$/.exec(params.get("size") ?? "");
  const current = STATES.find((s) => s.id === params.get("state")) ?? STATES[0];
  // Prefs in memory only: the smoke page never touches the app's saved settings.
  const prefs = createPrefs(null);
  prefs.set({ ...DEFAULT_PREFS, showNumbers: current.showNumbers ?? false, ...current.settings?.prefs });
  const bridge = withPrefs(current.make(), prefs);

  let screenEl = $state<HTMLElement>();
  $effect(() => {
    const act = current.settings?.act;
    const el = screenEl;
    if (!act || !el) return;
    const timer = setTimeout(() => act(el), 50);
    return () => clearTimeout(timer);
  });
</script>

{#snippet screen()}
  <div
    class="screen"
    style:width={size ? `${size[1]}px` : null}
    style:height={size ? `${size[2]}px` : null}
    bind:this={screenEl}
  >
    <Window {bridge} showNumbers={$prefs.showNumbers} />
    {#if current.settings}
      <Settings {bridge} {prefs} />
    {/if}
  </div>
{/snippet}

{#if bare}
  {@render screen()}
{:else}
  <div class="page">
    <nav>
      {#each STATES as s (s.id)}
        <a href="?state={s.id}" class:on={s.id === current.id}>{s.id}</a>
      {/each}
    </nav>
    <div class="frame">
      {@render screen()}
    </div>
  </div>
{/if}

<style>
  .screen {
    position: relative;
    height: 100%;
  }

  .page {
    min-height: 100%;
    padding: 20px;
    background: #0e141c;
  }

  nav {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 16px;
    font-size: 13px;
  }

  a {
    padding: 4px 10px;
    border: 1px solid var(--line);
    border-radius: 6px;
    color: var(--text-2);
    text-decoration: none;
  }

  a.on {
    border-color: var(--accent);
    color: var(--text);
  }

  .frame {
    width: 420px;
    height: 480px;
    border-radius: 8px;
    overflow: hidden;
    box-shadow: 0 0 0 1px #233142;
  }
</style>
