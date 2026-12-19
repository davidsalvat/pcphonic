<script lang="ts">
  /* Development smoke page: the main window in every state, driven by the fake bridge.
     /smoke.html?state=<id> shows one; add &bare for just the window (screenshots). */
  import Window from "../window/Window.svelte";
  import { STATES } from "./states";

  const params = new URLSearchParams(location.search);
  const bare = params.has("bare");
  const current = STATES.find((s) => s.id === params.get("state")) ?? STATES[0];
  const bridge = current.make();
</script>

{#if bare}
  <Window {bridge} showNumbers={current.showNumbers ?? false} />
{:else}
  <div class="page">
    <nav>
      {#each STATES as s (s.id)}
        <a href="?state={s.id}" class:on={s.id === current.id}>{s.id}</a>
      {/each}
    </nav>
    <div class="frame">
      <Window {bridge} showNumbers={current.showNumbers ?? false} />
    </div>
  </div>
{/if}

<style>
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
    width: 960px;
    height: 640px;
    border-radius: 8px;
    overflow: hidden;
    box-shadow: 0 0 0 1px #233142;
  }
</style>
