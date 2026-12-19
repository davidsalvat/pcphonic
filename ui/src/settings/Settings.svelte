<script lang="ts">
  /* Ajustes: a plain page over the window, rows on the background with hairline rules, every
     control right-aligned in one column. Only what the receiver backs today (spec §2, §3). */
  import { onDestroy, tick, untrack } from "svelte";
  import type { Writable } from "svelte/store";
  import type { Bridge, PhoneEntry, Position } from "../bridge/types";
  import { language, t } from "../lib/i18n";
  import Pairing from "../window/Pairing.svelte";
  import { holdToCompare } from "./hold";
  import {
    HEIGHT_MAX_CM,
    HEIGHT_MIN_CM,
    clampHeight,
    formatHeight,
    prefs as appPrefs,
    type Prefs,
  } from "./prefs";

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

  const POSITIONS: Position[] = ["ear", "hand", "table", "pocket", "far"];
  const POSITION_KEY: Record<Position, string> = {
    ear: "position.ear",
    hand: "position.hand",
    table: "position.table",
    pocket: "position.pocket",
    far: "position.far",
  };

  let phones = $state<PhoneEntry[]>([]);
  /** The phone whose "Quitar" waits for Sí / No. */
  let confirming = $state<string | null>(null);
  let expertsOpen = $state(false);
  /** The user asked for a code: the pairing view shows while one is open. */
  let pairingWanted = $state(false);
  let pairingUri = $state<string | null>(null);
  /** What the phone's sensors say now, the first fixed choice when "Elegir yo" is picked. */
  let sensed = $state<Position | null>(null);

  const p = $derived($prefs);
  const fixed = $derived(p.position !== "auto");

  $effect(() => {
    const b = bridge;
    return untrack(() => listen(b));
  });

  function listen(b: Bridge): () => void {
    let alive = true;
    const stops = [
      b.onSnapshot((s) => (sensed = s.position)),
      b.onPairing((uri) => {
        pairingUri = uri;
        if (uri === null && pairingWanted) {
          // Paired (or the code expired): back to the list, which may have a new phone.
          pairingWanted = false;
          void readPhones();
        }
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
      const list = await b.phones();
      if (alive) phones = list;
    }
  }

  function chooseAuto() {
    if (fixed) bridge.setPosition("auto");
  }

  function chooseYourself() {
    if (!fixed) bridge.setPosition(sensed ?? "hand");
  }

  function setHeight(e: Event) {
    const heightCm = clampHeight(Number((e.currentTarget as HTMLInputElement).value));
    prefs.update((x) => ({ ...x, heightCm }));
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
    bridge.forgetPhone(key);
    phones = await bridge.phones();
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
  <button type="button" class="back" onclick={onBack}>
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
      stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
      <path d="M15 6l-6 6 6 6" />
    </svg>
    {t("settings.back")}
  </button>

  <div class="scroll">
    <div class="col">
      <h2>{t("window.settings")}</h2>

      <div class="row">
        <span class="label" id="where">{t("settings.where")}</span>
        <div class="seg" role="radiogroup" aria-labelledby="where">
          <button type="button" role="radio" aria-checked={!fixed} class:on={!fixed} onclick={chooseAuto}>
            {t("settings.auto")}
          </button>
          <button type="button" role="radio" aria-checked={fixed} class:on={fixed} onclick={chooseYourself}>
            {t("settings.chooseYourself")}
          </button>
        </div>
      </div>
      {#if fixed}
        <div class="row sub">
          <div class="seg" role="radiogroup" aria-labelledby="where">
            {#each POSITIONS as pos (pos)}
              <button
                type="button"
                role="radio"
                aria-checked={p.position === pos}
                class:on={p.position === pos}
                onclick={() => bridge.setPosition(pos)}
              >
                {t(POSITION_KEY[pos])}
              </button>
            {/each}
          </div>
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

      <div class="row">
        <div class="label">
          <span id="height">{t("settings.height")}</span>
          <small>{t("settings.heightNote")}</small>
        </div>
        <div class="ctl">
          <output class="value" for="height-input">
            {t("settings.heightValue", { value: formatHeight(p.heightCm, language) })}
          </output>
          <input
            id="height-input"
            type="range"
            min={HEIGHT_MIN_CM}
            max={HEIGHT_MAX_CM}
            step="1"
            value={p.heightCm}
            aria-labelledby="height"
            aria-valuetext={t("settings.heightValue", { value: formatHeight(p.heightCm, language) })}
            oninput={setHeight}
          />
        </div>
      </div>

      <h3>{t("settings.phones")}</h3>
      {#each phones as phone (phone.key)}
        <div class="row">
          <span class="label">{phone.label}</span>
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
        <button type="button" class="text connect" onclick={connectAnother}>{t("settings.connectAnother")}</button>
      </div>

      <button
        type="button"
        class="experts"
        class:open={expertsOpen}
        aria-expanded={expertsOpen}
        aria-controls="experts"
        onclick={() => (expertsOpen = !expertsOpen)}
      >
        {t("settings.experts")}
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
          stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>
      {#if expertsOpen}
        <div id="experts">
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
      <button type="button" class="back" onclick={() => (pairingWanted = false)}>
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
  }

  .scroll {
    height: 100%;
    overflow: auto;
    padding: 64px 0 48px;
  }

  .col {
    width: min(620px, calc(100% - 64px));
    margin: 0 auto;
  }

  .back {
    position: absolute;
    top: 20px;
    left: 24px;
    z-index: 1;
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
    background: rgb(255 255 255 / 0.05);
  }

  h2 {
    margin-bottom: 18px;
    font-size: 34px;
    font-weight: 500;
    line-height: 1.1;
    letter-spacing: -0.02em;
  }

  /* Section labels: "Tus móviles" and the experts fold. */
  h3,
  .experts {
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

  /* The five positions: a second row under "Elegir yo", control in the same column. */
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

  /* Segmented control: a sunken track, the current choice raised. */
  .seg {
    display: flex;
    justify-self: end;
    height: 36px;
    padding: 3px;
    border-radius: 9px;
    background: var(--bg-sunken);
    box-shadow: inset 0 0 0 1px var(--line);
  }

  .seg button {
    height: 30px;
    padding: 0 14px;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--text-2);
    font-size: 13.5px;
    font-weight: 500;
    white-space: nowrap;
    cursor: pointer;
  }

  .seg button.on {
    background: var(--bg-raised);
    color: var(--text);
    box-shadow: inset 0 -2px 0 var(--accent);
  }

  .seg button:not(.on):hover {
    color: var(--text);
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
    background: var(--figure);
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

  .value {
    min-width: 52px;
    color: var(--text);
    font-size: 14px;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }

  input[type="range"] {
    width: 200px;
    margin: 0;
    accent-color: var(--accent);
  }

  .text {
    justify-self: start;
    /* Room for the focus ring without moving the text off the column edges. */
    margin: -4px -6px;
    padding: 4px 6px;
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

  .confirm {
    gap: 18px;
  }

  .confirm .ask {
    color: var(--text);
    font-size: 14px;
  }

  .experts {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0;
    border: 0;
    background: none;
    cursor: pointer;
  }

  .experts:hover {
    color: var(--text);
  }

  .experts svg {
    transition: transform 0.2s;
  }

  .experts.open svg {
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
  }

  @media (prefers-reduced-motion: reduce) {
    .toggle,
    .toggle::after,
    .experts svg {
      transition: none;
    }
  }
</style>
