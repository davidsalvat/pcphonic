<script lang="ts">
  /* Ajustes: a plain page over the window, rows on the background with hairline rules, every
     control right-aligned in one column. Only what the receiver backs today (spec §2, §3). */
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import type { Writable } from "svelte/store";
  import type { Bridge, PhoneEntry, Position } from "../bridge/types";
  import { t } from "../lib/i18n";
  import Pairing from "../window/Pairing.svelte";
  import { holdToCompare } from "./hold";
  import Segmented from "./Segmented.svelte";
  import { prefs as appPrefs, type Prefs } from "./prefs";

  let {
    bridge,
    prefs = appPrefs,
    onBack = () => {},
  }: {
    /** The app's bridge wrapped by `withPrefs`, so position and noise choices are remembered. */
    bridge: Bridge;
    prefs?: Writable<Prefs>;
    onBack?: () => void;
  } = $props();

  const POSITIONS: Position[] = ["ear", "hand", "table", "far"];
  const POSITION_KEY: Record<Position, string> = {
    ear: "position.ear",
    hand: "position.hand",
    table: "position.table",
    far: "position.far",
  };

  let phones = $state<PhoneEntry[]>([]);
  /** The phone whose "Quitar" waits for Sí / No. */
  let confirming = $state<string | null>(null);
  let advancedOpen = $state(false);
  /** The user asked for a code: the pairing view shows while one is open. */
  let pairingWanted = $state(false);
  let pairingUri = $state<string | null>(null);
  /** What the phone's sensors say now, the first fixed choice when "Elegir yo" is picked. */
  let sensed = $state<Position | null>(null);

  const p = $derived($prefs);
  const fixed = $derived(p.position !== "auto");
  const modes = $derived([
    { value: "auto" as const, label: t("settings.auto") },
    { value: "fixed" as const, label: t("settings.chooseYourself") },
  ]);
  const positions = $derived(POSITIONS.map((pos) => ({ value: pos, label: t(POSITION_KEY[pos]) })));
  /** The pairing layer covers the page: nothing under it takes focus. */
  const covered = $derived(pairingWanted && pairingUri !== null);

  let backButton = $state<HTMLButtonElement>();
  onMount(() => backButton?.focus());

  /* The code layer takes the keyboard when it opens (its "Volver"; the code itself has no
     control) and gives it back to "Conectar otro móvil" when it closes, however it closes. */
  let layerBack = $state<HTMLButtonElement>();
  let connectButton = $state<HTMLButtonElement>();
  let wasCovered = false;
  $effect(() => {
    const now = covered;
    if (now) layerBack?.focus();
    else if (wasCovered) connectButton?.focus();
    wasCovered = now;
  });

  $effect(() => {
    const b = bridge;
    return untrack(() => listen(b));
  });

  function listen(b: Bridge): () => void {
    let alive = true;
    const stops = [
      b.onSnapshot((s) => (sensed = s.position)),
      b.onPairing((uri) => {
        const closed = uri === null && pairingUri !== null;
        pairingUri = uri;
        if (uri === null) pairingWanted = false;
        // Paired (or the code expired), even after "Volver": the list may have a new phone.
        if (closed) void readPhones();
      }),
    ];
    void b.pairingUri().then((uri) => {
      if (alive) pairingUri = uri;
    });
    void readPhones();
    return () => {
      alive = false;
      stops.forEach((stop) => stop());
    };

    async function readPhones() {
      const list = await safePhones(b);
      if (alive && list) phones = list;
    }
  }

  /** The phone list, or null when the PC side could not say (the last list stays). */
  async function safePhones(b: Bridge): Promise<PhoneEntry[] | null> {
    try {
      return await b.phones();
    } catch {
      return null;
    }
  }

  function chooseMode(mode: "auto" | "fixed") {
    if (mode === "auto" && fixed) bridge.setPosition("auto");
    if (mode === "fixed" && !fixed) bridge.setPosition(sensed ?? "hand");
  }

  async function askRemove(key: string) {
    confirming = key;
    await tick();
    document.querySelector<HTMLButtonElement>(`[data-confirm="${CSS.escape(key)}"] .no`)?.focus();
  }

  async function cancelRemove(key: string) {
    confirming = null;
    await tick();
    document.querySelector<HTMLButtonElement>(`[data-remove="${CSS.escape(key)}"]`)?.focus();
  }

  async function remove(key: string) {
    confirming = null;
    try {
      bridge.forgetPhone(key);
    } catch {
      // Re-read anyway: the list says whether it went.
    }
    const list = await safePhones(bridge);
    if (list) phones = list;
  }

  function connectAnother() {
    pairingWanted = true;
    bridge.openPairing();
  }

  /* Comparar: on while held, and off on every way of letting go, so it never sticks on. */
  const hold = holdToCompare((on) => bridge.compare(on));
  let holding = $state(false);
  const press = () => {
    hold.press();
    holding = true;
  };
  const release = () => {
    hold.release();
    holding = false;
  };
  const isHoldKey = (e: KeyboardEvent) => e.key === " " || e.key === "Enter";
  $effect(() => {
    window.addEventListener("blur", release);
    return () => window.removeEventListener("blur", release);
  });
  onDestroy(release);
</script>

<section class="settings">
  <div class="bar" aria-hidden="true"></div>
  <button type="button" class="back" inert={covered} bind:this={backButton} onclick={onBack}>
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
      <path d="M15 6l-6 6 6 6" />
    </svg>
    {t("settings.back")}
  </button>

  <div class="scroll" inert={covered}>
    <div class="col">
      <h2>{t("window.settings")}</h2>

      <div class="row where">
        <span class="label" id="where">{t("settings.where")}</span>
        <Segmented
          options={modes}
          value={fixed ? "fixed" : "auto"}
          onSelect={chooseMode}
          labelledby="where"
        />
      </div>
      {#if fixed}
        <div class="row sub">
          <Segmented
            options={positions}
            value={fixed ? (p.position as Position) : null}
            onSelect={(pos) => bridge.setPosition(pos)}
            label={t("settings.whichPosition")}
          />
        </div>
      {/if}

      <div class="row">
        <span class="label" id="denoise">{t("settings.denoise")}</span>
        <button
          type="button"
          class="toggle"
          role="switch"
          aria-checked={p.denoise}
          aria-labelledby="denoise"
          onclick={() => bridge.setDenoise(!p.denoise)}
        ></button>
      </div>

      <h3>{t("settings.phones")}</h3>
      {#each phones as phone (phone.key)}
        <div class="row" class:confirming={confirming === phone.key}>
          <span class="label name" title={phone.label}>{phone.label}</span>
          {#if confirming === phone.key}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div
              class="ctl confirm"
              data-confirm={phone.key}
              onkeydown={(e) => e.key === "Escape" && cancelRemove(phone.key)}
            >
              <span class="ask">{t("settings.removeAsk")}</span>
              <button type="button" class="text" onclick={() => remove(phone.key)}>{t("settings.yes")}</button>
              <button type="button" class="text no" onclick={() => cancelRemove(phone.key)}>
                {t("settings.no")}
              </button>
            </div>
          {:else}
            <button
              type="button"
              class="text"
              data-remove={phone.key}
              aria-label={t("settings.removeNamed", { name: phone.label })}
              onclick={() => askRemove(phone.key)}
            >
              {t("settings.remove")}
            </button>
          {/if}
        </div>
      {/each}
      <div class="row">
        <button type="button" class="text connect" bind:this={connectButton} onclick={connectAnother}>{t("settings.connectAnother")}</button>
      </div>

      <button
        type="button"
        class="advanced"
        class:open={advancedOpen}
        aria-expanded={advancedOpen}
        aria-controls={advancedOpen ? "advanced" : undefined}
        onclick={() => (advancedOpen = !advancedOpen)}
      >
        {t("settings.advanced")}
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>
      {#if advancedOpen}
        <div id="advanced">
          <div class="row">
            <span class="label" id="numbers">{t("settings.showNumbers")}</span>
            <button
              type="button"
              class="toggle"
              role="switch"
              aria-checked={p.showNumbers}
              aria-labelledby="numbers"
              onclick={() => prefs.update((x) => ({ ...x, showNumbers: !x.showNumbers }))}
            ></button>
          </div>
          <div class="row">
            <div class="label">
              <span>{t("settings.compare")}</span>
              <small>{t("settings.compareNote")}</small>
            </div>
            <button
              type="button"
              class="hold"
              class:held={holding}
              aria-pressed={holding}
              onpointerdown={(e) => e.button === 0 && press()}
              onpointerup={release}
              onpointercancel={release}
              onpointerleave={release}
              onblur={release}
              onkeydown={(e) => {
                if (!isHoldKey(e)) return;
                e.preventDefault();
                press();
              }}
              onkeyup={(e) => {
                if (!isHoldKey(e)) return;
                e.preventDefault();
                release();
              }}
            >
              {t("settings.compareHold")}
            </button>
          </div>
        </div>
      {/if}
    </div>
  </div>

  {#if pairingWanted && pairingUri}
    <div class="pairing">
      <button type="button" class="back" bind:this={layerBack} onclick={() => (pairingWanted = false)}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
          <path d="M15 6l-6 6 6 6" />
        </svg>
        {t("settings.back")}
      </button>
      <Pairing uri={pairingUri} />
    </div>
  {/if}
</section>

<style>
  .settings {
    position: absolute;
    inset: 0;
    z-index: 8;
    background: var(--bg);
    container-type: size;
    /* The column's width (cqw: the page's, whatever the scrollbar), and where the back
       chevron's ink starts in its button: 8 px of padding plus 8/24 of the 16 px icon. */
    --col-w: min(620px, calc(100cqw - 64px));
    --ink: calc(8px + 16px / 3);
  }

  /* The header strip behind "‹ Volver": the page scrolls under it, never through it. Over the
     column (and the button's room left of it), clear of the scrollbar; plain --bg. */
  .bar {
    position: absolute;
    top: 0;
    left: calc((100% - var(--col-w)) / 2 - var(--ink));
    z-index: 1;
    width: calc(var(--col-w) + var(--ink));
    height: 64px;
    background: var(--bg);
  }

  .scroll {
    height: 100%;
    overflow: auto;
    padding: 64px 0 48px;
    /* The scrollbar's room on both sides: the column stays centred on the page (cqw is the
       page's width), so "‹ Volver" above it lines up whether the page scrolls or not. */
    scrollbar-gutter: stable both-edges;
  }

  .col {
    width: var(--col-w);
    margin: 0 auto;
  }

  /* "‹ Volver": the chevron's ink on the column's left edge, under it "Ajustes"; over the
     header strip. */
  .back {
    position: absolute;
    top: 20px;
    left: calc((100% - var(--col-w)) / 2 - var(--ink));
    z-index: 2;
    height: 36px;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 12px 0 8px;
    border: 0;
    border-radius: 8px;
    background: none;
    color: var(--text-2);
    font-size: 14px;
    font-weight: 500;
    cursor: pointer;
  }

  .back:hover {
    color: var(--text);
    background: var(--hover);
  }

  /* The ring on the button's own box (where its hover background is), not outside it. */
  .back:focus-visible {
    outline-offset: -2px;
  }

  h2 {
    margin-bottom: 18px;
    font-size: 34px;
    font-weight: 500;
    line-height: 1.1;
    letter-spacing: -0.02em;
  }

  /* Section labels: "Tus móviles" and the advanced fold. */
  h3,
  .advanced {
    margin: 34px 0 2px;
    color: var(--text-2);
    font-size: 12px;
    font-weight: 500;
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }

  /* Label left, control right, one column for every control; hairline under each row. */
  .row {
    display: grid;
    grid-template-columns: 1fr auto;
    column-gap: 32px;
    align-items: center;
    min-height: 68px;
    padding: 12px 0;
    border-bottom: 1px solid var(--line);
  }

  /* The four positions: a second row under "Elegir yo", control in the same column. */
  .row.sub {
    grid-template-columns: 1fr;
    justify-items: end;
    min-height: 0;
    padding-top: 0;
    margin-top: -1px;
  }

  .row:has(+ .row.sub) {
    border-bottom-color: transparent;
  }

  .label {
    min-width: 0;
    font-weight: 500;
  }

  /* A phone's name keeps to one line, cut with an ellipsis when it is too long. */
  .name {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .label small {
    display: block;
    color: var(--text-2);
    font-size: 13.5px;
    font-weight: 400;
  }

  .ctl {
    display: flex;
    align-items: center;
    gap: 12px;
    justify-self: end;
    height: 36px;
  }

  .toggle {
    position: relative;
    flex: none;
    justify-self: end;
    width: 40px;
    height: 22px;
    padding: 0;
    border: 0;
    border-radius: 11px;
    background: var(--line);
    cursor: pointer;
    transition: background 0.15s;
  }

  .toggle::after {
    content: "";
    position: absolute;
    top: 3px;
    left: 3px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--text-2);
    transition:
      left 0.15s,
      background 0.15s;
  }

  .toggle[aria-checked="true"] {
    background: var(--ok);
  }

  .toggle[aria-checked="true"]::after {
    left: 21px;
    background: var(--text);
  }

  .text {
    justify-self: start;
    /* A larger hit area and room for the focus mark, taken back on every side: the ink sits
       on the column edge like every other control. */
    margin: -4px;
    padding: 4px;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--accent);
    font-size: 14px;
    font-weight: 500;
    cursor: pointer;
  }

  .row > .text:last-child:not(:first-child) {
    justify-self: end;
  }

  .text:hover {
    text-decoration: underline;
  }

  /* The focus mark is a thick underline under the ink (after :hover, so it wins): a ring
     around the button would reach past the column, where the ink already touches its edge. */
  .text:focus-visible {
    outline-style: none;
    text-decoration-line: underline;
    text-decoration-thickness: 2px;
    text-underline-offset: 4px;
  }

  /* Ink to ink: 18 px from the question to "Sí", 22 px from "Sí" to "No" ("No" keeps its
     left room; its right edge is the column's). */
  .confirm {
    gap: 18px;
  }

  .confirm .no {
    margin-left: 0;
  }

  .confirm .ask {
    color: var(--text);
    font-size: 14px;
  }

  .advanced {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0;
    border: 0;
    background: none;
    cursor: pointer;
  }

  .advanced:hover {
    color: var(--text);
  }

  .advanced svg {
    transition: transform 0.2s;
  }

  .advanced.open svg {
    transform: rotate(180deg);
  }

  .hold {
    justify-self: end;
    height: 36px;
    padding: 0 16px;
    border: 0;
    border-radius: 8px;
    background: none;
    box-shadow: inset 0 0 0 1px var(--line);
    color: var(--text);
    font-size: 13.5px;
    font-weight: 500;
    cursor: pointer;
    touch-action: none;
  }

  .hold.held {
    background: var(--accent);
    box-shadow: none;
    color: var(--on-accent);
  }

  .pairing {
    position: absolute;
    inset: 0;
    z-index: 2;
    background: var(--bg);
    display: grid;
    place-items: center;
    padding: 64px 24px 24px;
  }

  /* A narrow window (the default is 420 px wide): the position choice goes under its label,
     and the four positions in two rows. */
  @container (max-width: 520px) {
    /* Every user of the column width: the container cannot restyle itself. */
    .bar,
    .col,
    .back {
      --col-w: calc(100cqw - 48px);
    }

    h2 {
      font-size: 28px;
    }

    .row.where {
      grid-template-columns: 1fr;
      row-gap: 10px;
    }

    .row.where :global(.seg) {
      justify-self: start;
    }

    /* Removing a phone: the question and Sí / No go under its name, so the name keeps its
       line; their ink starts on the column's left edge, like the position choice. */
    .row.confirming {
      grid-template-columns: 1fr;
      row-gap: 6px;
    }

    .row.confirming .confirm {
      justify-self: start;
    }

    .row.sub :global(.seg) {
      justify-self: start;
      display: grid;
      grid-template-columns: 1fr 1fr;
      height: auto;
      row-gap: 2px;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .toggle,
    .toggle::after,
    .advanced svg {
      transition: none;
    }
  }
</style>
