<script lang="ts">
  /* The main window, minimal: the mic button centred (the voice fills it), the route bars and
     the settings button top right, one line under the button only when something needs the
     user. With no phone, the pairing code. Everything it shows comes from `viewOf` (view.ts). */
  import { untrack } from "svelte";
  import { emptySnapshot, type Bridge, type UiSnapshot } from "../bridge/types";
  import { t } from "../lib/i18n";
  import { SETTINGS_ICON } from "./icons";
  import MicButton from "./MicButton.svelte";
  import Numbers from "./Numbers.svelte";
  import Pairing from "./Pairing.svelte";
  import RouteMenu from "./RouteMenu.svelte";
  import Line from "./Line.svelte";
  import { optimisticMute } from "./mute";
  import { viewOf } from "./view";

  let {
    bridge,
    showNumbers = false,
    onOpenSettings = () => {},
  }: {
    bridge: Bridge;
    showNumbers?: boolean;
    onOpenSettings?: () => void;
  } = $props();

  let snapshot = $state<UiSnapshot>(emptySnapshot);
  let startErrorKey = $state<string | null>(null);
  let hintKey = $state<string | null>(null);
  let pairingUri = $state<string | null>(null);
  /** The mute the user just asked for, shown at once until the snapshot agrees (or 1 s passes). */
  let muteTick = $state(0);
  const mute = optimisticMute(() => muteTick++);
  $effect(() => () => mute.dispose());

  $effect(() => {
    const b = bridge;
    return untrack(() => listen(b));
  });

  /** Subscribes to everything the window shows; returns the cleanup. */
  function listen(b: Bridge): () => void {
    let alive = true;
    const refreshHint = () =>
      void b.hint().then((h) => {
        if (alive) hintKey = h?.key ?? null;
      });

    const stops = [
      b.onSnapshot((s) => {
        snapshot = s;
        mute.seen(s.muted);
      }),
      b.onStartError((e) => (startErrorKey = e.key)),
      b.onHint((h) => (hintKey = h?.key ?? null)),
      b.onPairing((uri) => {
        pairingUri = uri;
        // Showing a code clears a stale "no network" hint on the PC side: ask again.
        refreshHint();
      }),
    ];
    // The start error is usually said before the window listens: the query is the real path.
    void b.startError().then((e) => {
      if (alive && e) startErrorKey = e.key;
    });
    void b.pairingUri().then((uri) => {
      if (alive) pairingUri = uri;
    });
    refreshHint();

    return () => {
      alive = false;
      stops.forEach((stop) => stop());
    };
  }

  const view = $derived.by(() => {
    void muteTick;
    const shown = { ...snapshot, muted: mute.shown(snapshot.muted) };
    return viewOf(shown, showNumbers, {
      startErrorKey,
      hintKey,
      pairing: pairingUri !== null,
    });
  });

  function toggleMute() {
    // Nothing runs to mute (the PC side could not start).
    if (view.mic === "off") return;
    const next = view.mic !== "muted";
    mute.want(next);
    bridge.setMute(next);
  }
</script>

<div class="window">
  {#if view.numbers}
    <Numbers numbers={view.numbers} />
  {/if}

  <!-- The centre: the mic button (or, with no phone, the pairing code) and under it the one
       line, in a fixed place so nothing jumps when it comes and goes. -->
  <div class="stage">
    {#if view.pairing && pairingUri}
      <Pairing uri={pairingUri} />
    {:else}
      <MicButton mic={view.mic} level={view.level} onToggle={toggleMute} />
    {/if}
    <Line lineKey={view.lineKey} />
  </div>

  <div class="top">
    <RouteMenu active={view.routeIcon} bars={view.bars} />
    <span class="sep" aria-hidden="true"></span>
    <button
      type="button"
      class="ctl"
      data-open-settings
      aria-label={t("window.settings")}
      onclick={onOpenSettings}
    >
      <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor"
        stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
        focusable="false">
        <path d={SETTINGS_ICON} />
      </svg>
    </button>
  </div>

</div>

<style>
  .window {
    position: relative;
    height: 100%;
    overflow: hidden;
    background: var(--bg);
    /* The button and the code size themselves to the window (cqmin). */
    container-type: size;
  }

  /* Clear of the top row; the button sits a little above the middle, the line under it. */
  .stage {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 24px;
    padding: 64px 24px 24px;
  }

  /* Top right: every control 36 px high on one centre line. */
  .top {
    position: absolute;
    top: 20px;
    right: 24px;
    z-index: 6;
    display: flex;
    align-items: center;
    gap: 2px;
  }

  .sep {
    width: 1px;
    height: 18px;
    margin: 0 4px;
    background: var(--line);
  }

  .ctl {
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    border-radius: 8px;
    background: none;
    color: var(--text-2);
    cursor: pointer;
  }

  .ctl:hover {
    color: var(--text);
    background: var(--hover);
  }

  .ctl svg {
    display: block;
  }
</style>
