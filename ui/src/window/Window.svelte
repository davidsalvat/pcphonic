<script lang="ts">
  /* The main window: the drawing fills it (Task 12 mounts the figure in the slot below), the
     words sit over it bottom left, one row of controls top right, the mic button bottom right.
     Everything it shows comes from `viewOf` (view.ts). */
  import { untrack, type Snippet } from "svelte";
  import { emptySnapshot, type Bridge, type UiSnapshot } from "../bridge/types";
  import { t } from "../lib/i18n";
  import { SETTINGS_ICON } from "./icons";
  import MicButton from "./MicButton.svelte";
  import Numbers from "./Numbers.svelte";
  import Pairing from "./Pairing.svelte";
  import RouteMenu from "./RouteMenu.svelte";
  import Title from "./Title.svelte";
  import { optimisticMute } from "./mute";
  import { viewOf, type WindowView } from "./view";

  let {
    bridge,
    showNumbers = false,
    onOpenSettings = () => {},
    figure,
  }: {
    bridge: Bridge;
    showNumbers?: boolean;
    onOpenSettings?: () => void;
    /** The drawing of the scene (Task 12); nothing but the background until then. */
    figure?: Snippet<[WindowView["scene"]]>;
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
    const next = view.mic !== "muted";
    mute.want(next);
    bridge.setMute(next);
  }
</script>

<div class="window">
  <div
    class="figure"
    class:lost={view.scene === "searching"}
    class:muted={view.mic === "muted"}
  >
    {#if view.scene !== "pairing"}
      {@render figure?.(view.scene)}
    {/if}
  </div>

  {#if view.scene === "pairing" && pairingUri}
    <Pairing uri={pairingUri} />
  {/if}

  {#if view.numbers}
    <Numbers numbers={view.numbers} />
  {/if}

  <Title
    titleKey={view.titleKey}
    lineKey={view.lineKey}
    backToAuto={view.backToAuto}
    onBackToAuto={() => bridge.setPosition("auto")}
  />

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

  <MicButton mic={view.mic} level={view.level} onToggle={toggleMute} />
</div>

<style>
  .window {
    position: relative;
    height: 100%;
    overflow: hidden;
    background: var(--bg);
  }

  .figure {
    position: absolute;
    inset: 0;
    transition:
      opacity 0.3s,
      filter 0.3s;
  }

  /* No phone: the drawing steps back. Not while the pairing code is the scene. */
  .figure.lost {
    opacity: 0.18;
  }

  .figure.muted {
    filter: saturate(0.35) brightness(0.85);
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
