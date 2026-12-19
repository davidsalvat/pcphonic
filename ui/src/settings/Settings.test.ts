// @vitest-environment jsdom
import { flushSync, mount, unmount } from "svelte";
import { get, writable } from "svelte/store";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeBridge, type FakeBridge, type FakeOptions, type Step } from "../bridge/fake";
import { t } from "../lib/i18n";
import { DEFAULT_PREFS, withPrefs, type Prefs } from "./prefs";
import Settings from "./Settings.svelte";

// Scripted bridge steps fire when a test moves the clock, never on the runner's own timing.
const wait = (ms: number) => vi.advanceTimersByTimeAsync(ms);
beforeEach(() => vi.useFakeTimers());
const settle = async () => {
  await wait(5);
  flushSync();
};
let app: ReturnType<typeof mount> | null = null;

afterEach(() => {
  if (app) unmount(app);
  app = null;
  vi.useRealTimers();
  document.body.innerHTML = "";
});

function open(raw: FakeBridge, initial: Partial<Prefs> = {}) {
  const prefs = writable<Prefs>({ ...DEFAULT_PREFS, ...initial });
  app = mount(Settings, { target: document.body, props: { bridge: withPrefs(raw, prefs), prefs } });
  flushSync();
  return prefs;
}

function setup(script: Step[] = [], options: FakeOptions = {}, initial: Partial<Prefs> = {}) {
  const raw = fakeBridge(script, options);
  const prefs = open(raw, initial);
  return { raw, prefs };
}

const byText = (text: string) =>
  [...document.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === text)!;
const fire = (el: Element, type: string, init: Record<string, unknown> = {}) => {
  const e = new Event(type, { bubbles: true, cancelable: true });
  Object.assign(e, init);
  el.dispatchEvent(e);
  flushSync();
};
/** jsdom does not reflect `inert` as an attribute when Svelte sets the property. */
const isInert = (el: Element | null) => !!el && (el.hasAttribute("inert") || (el as HTMLElement & { inert?: boolean }).inert === true);
const compareCalls = (raw: FakeBridge) => raw.calls.filter((c) => c.name === "compare").map((c) => c.args[0]);

async function holdButton(raw: FakeBridge) {
  byText(t("settings.advanced")).click();
  flushSync();
  return byText(t("settings.compareHold"));
}

describe("Settings", () => {
  it("choose_yourself_reveals_the_four_positions_and_fixes_the_sensed_one", async () => {
    const { raw, prefs } = setup([{ atMs: 0, snapshot: { connection: "connected", position: "table" } }]);
    await settle();
    expect(document.body.textContent).not.toContain(t("position.ear"));
    byText(t("settings.chooseYourself")).click();
    flushSync();
    expect(raw.calls).toEqual([{ name: "setPosition", args: ["table"] }]);
    expect(get(prefs).position).toBe("table");
    for (const k of ["ear", "hand", "table", "far"]) {
      expect(byText(t(`position.${k}`))).toBeTruthy();
    }
    byText(t("position.ear")).click();
    byText(t("settings.auto")).click();
    flushSync();
    expect(raw.calls.slice(1)).toEqual([
      { name: "setPosition", args: ["ear"] },
      { name: "setPosition", args: ["auto"] },
    ]);
    expect(document.body.textContent).not.toContain(t("position.ear"));
  });

  it("noise_removal_toggles_and_is_remembered", () => {
    const { raw, prefs } = setup();
    const toggle = document.querySelector<HTMLButtonElement>("[role=switch]")!;
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    toggle.click();
    flushSync();
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(raw.calls).toEqual([{ name: "setDenoise", args: [false] }]);
    expect(get(prefs).denoise).toBe(false);
  });

  it("remove_asks_inline_then_forgets_and_rereads", async () => {
    const phones = [
      { key: "a", label: "Xiaomi 14T Pro" },
      { key: "b", label: "Pixel 8" },
    ];
    const raw = fakeBridge([], { phones });
    let reads = 0;
    const bridge = {
      ...raw,
      phones: async () => {
        reads++;
        return reads === 1 ? phones : phones.slice(1);
      },
    };
    const prefs = writable<Prefs>({ ...DEFAULT_PREFS });
    app = mount(Settings, { target: document.body, props: { bridge, prefs } });
    await settle();
    expect(document.body.textContent).toContain("Pixel 8");
    const quitar = document.querySelector<HTMLButtonElement>('[data-remove="a"]')!;
    expect(quitar.getAttribute("aria-label")).toBe(t("settings.removeNamed", { name: "Xiaomi 14T Pro" }));
    quitar.click();
    await settle();
    expect(document.body.textContent).toContain(t("settings.removeAsk"));
    // Keyboard first: the safe answer has the focus, Escape backs out.
    expect(document.activeElement?.textContent?.trim()).toBe(t("settings.no"));
    fire(document.activeElement!, "keydown", { key: "Escape" });
    await settle();
    expect(document.body.textContent).not.toContain(t("settings.removeAsk"));
    expect(document.activeElement).toBe(document.querySelector('[data-remove="a"]'));
    expect(raw.calls).toEqual([]);

    document.querySelector<HTMLButtonElement>('[data-remove="a"]')!.click();
    await settle();
    byText(t("settings.yes")).click();
    await settle();
    expect(raw.calls).toEqual([{ name: "forgetPhone", args: ["a"] }]);
    expect(reads).toBe(2);
    expect(document.body.textContent).not.toContain("Xiaomi");
  });

  it("connect_another_shows_the_code_until_it_closes", async () => {
    const { raw } = setup([
      { atMs: 10, pairingUri: "https://pcphonic.app/p#x" },
      { atMs: 30, pairingUri: null },
    ]);
    byText(t("settings.connectAnother")).click();
    expect(raw.calls).toEqual([{ name: "openPairing", args: [] }]);
    await wait(15);
    flushSync();
    expect(document.querySelector("svg[role=img]")).not.toBeNull();
    expect(document.body.textContent).toContain(t("pairing.scan"));
    await wait(25);
    flushSync();
    expect(document.querySelector("svg[role=img]")).toBeNull();
  });

  it("an_open_code_is_not_shown_unless_asked_for", async () => {
    setup([], { pairingUri: "https://pcphonic.app/p#x" });
    await settle();
    expect(document.querySelector("svg[role=img]")).toBeNull();
  });

  it("advanced_options_are_folded_and_show_numbers_is_a_pref", () => {
    const { prefs } = setup();
    expect(document.body.textContent).not.toContain(t("settings.showNumbers"));
    const fold = byText(t("settings.advanced"));
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    fold.click();
    flushSync();
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    const sw = document.querySelector<HTMLButtonElement>('[aria-labelledby="numbers"]')!;
    sw.click();
    flushSync();
    expect(get(prefs).showNumbers).toBe(true);
  });

  it("compare_is_on_only_while_held", async () => {
    const { raw } = setup();
    const btn = await holdButton(raw);
    fire(btn, "pointerdown", { button: 0 });
    expect(btn.getAttribute("aria-pressed")).toBe("true");
    fire(btn, "pointerup");
    fire(btn, "pointerleave");
    expect(compareCalls(raw)).toEqual([true, false]);
    expect(btn.getAttribute("aria-pressed")).toBe("false");
  });

  it("compare_never_sticks_on", async () => {
    for (const letGo of ["pointercancel", "pointerleave", "blur"]) {
      const { raw } = setup();
      const btn = await holdButton(raw);
      fire(btn, "pointerdown", { button: 0 });
      fire(btn, letGo);
      expect(compareCalls(raw), letGo).toEqual([true, false]);
      unmount(app!);
      app = null;
      document.body.innerHTML = "";
    }
  });

  it("compare_lets_go_when_the_window_loses_focus", async () => {
    const { raw } = setup();
    const btn = await holdButton(raw);
    fire(btn, "pointerdown", { button: 0 });
    window.dispatchEvent(new Event("blur"));
    flushSync();
    expect(compareCalls(raw)).toEqual([true, false]);
  });

  it("compare_lets_go_when_the_page_closes", async () => {
    const { raw } = setup();
    const btn = await holdButton(raw);
    fire(btn, "pointerdown", { button: 0 });
    unmount(app!);
    app = null;
    expect(compareCalls(raw)).toEqual([true, false]);
  });

  it("compare_holds_with_space_or_enter", async () => {
    const { raw } = setup();
    const btn = await holdButton(raw);
    for (const key of [" ", "Enter"]) {
      fire(btn, "keydown", { key });
      fire(btn, "keydown", { key }); // auto-repeat
      fire(btn, "keyup", { key });
    }
    fire(btn, "keydown", { key: "a" });
    expect(compareCalls(raw)).toEqual([true, false, true, false]);
  });

  it("other_mouse_buttons_do_not_compare", async () => {
    const { raw } = setup();
    const btn = await holdButton(raw);
    fire(btn, "pointerdown", { button: 2 });
    expect(compareCalls(raw)).toEqual([]);
  });

  it("segmented_arrow_keys_move_the_choice", async () => {
    const { raw } = setup([{ atMs: 0, snapshot: { connection: "connected", position: "table" } }]);
    await settle();
    const group = document.querySelector<HTMLElement>("[role=radiogroup][aria-labelledby=where]")!;
    const radios = () => [...group.querySelectorAll<HTMLButtonElement>("[role=radio]")];
    // One tab stop per group, on the checked option.
    expect(radios().map((r) => r.tabIndex)).toEqual([0, -1]);
    radios()[0].focus();
    fire(radios()[0], "keydown", { key: "ArrowRight" });
    await settle();
    expect(raw.calls).toEqual([{ name: "setPosition", args: ["table"] }]);
    expect(document.activeElement).toBe(radios()[1]);
    expect(radios().map((r) => r.tabIndex)).toEqual([-1, 0]);

    const four = document.querySelector<HTMLElement>(`[role=radiogroup][aria-label="${t("settings.whichPosition")}"]`)!;
    expect(four.getAttribute("aria-labelledby")).toBeNull();
    const fourRadios = () => [...four.querySelectorAll<HTMLButtonElement>("[role=radio]")];
    expect(fourRadios().map((r) => r.tabIndex)).toEqual([-1, -1, 0, -1]);
    for (const key of ["End", "Home", "ArrowLeft", "ArrowUp", "ArrowDown"]) {
      fire(document.activeElement === radios()[1] ? fourRadios()[2] : document.activeElement!, "keydown", { key });
      await settle();
    }
    expect(raw.calls.slice(1).map((c) => c.args[0])).toEqual(["far", "ear", "far", "table", "far"]);
    expect(document.activeElement).toBe(fourRadios()[3]);
    fire(fourRadios()[3], "keydown", { key: "a" });
    expect(raw.calls).toHaveLength(6);

    // Left from "Elegir yo" goes back to automatic.
    fire(radios()[1], "keydown", { key: "ArrowLeft" });
    await settle();
    expect(raw.calls.at(-1)).toEqual({ name: "setPosition", args: ["auto"] });
  });

  it("opening_puts_the_keyboard_on_volver", () => {
    setup();
    expect(document.activeElement?.textContent?.trim()).toBe(t("settings.back"));
  });

  it("a_phone_paired_after_volver_still_shows_up", async () => {
    let paired = false;
    const raw = fakeBridge([
      { atMs: 10, pairingUri: "https://pcphonic.app/p#x" },
      { atMs: 30, pairingUri: null },
    ]);
    const bridge = {
      ...raw,
      phones: async () => (paired ? [{ key: "n", label: "Pixel 8" }] : []),
    };
    app = mount(Settings, { target: document.body, props: { bridge, prefs: writable<Prefs>({ ...DEFAULT_PREFS }) } });
    flushSync();
    byText(t("settings.connectAnother")).click();
    await wait(15);
    flushSync();
    // The code covers the page: nothing under it takes the keyboard.
    expect(isInert(document.querySelector(".scroll"))).toBe(true);
    const backs = [...document.querySelectorAll<HTMLButtonElement>("button.back")];
    expect(isInert(backs[0])).toBe(true);
    backs[1].click(); // "Volver" on the code layer
    flushSync();
    expect(isInert(document.querySelector(".scroll"))).toBe(false);
    paired = true;
    await wait(25);
    await settle();
    expect(document.body.textContent).toContain("Pixel 8");
  });

  it("failures_keep_the_last_list_and_remove_rereads", async () => {
    const raw = fakeBridge([]);
    let reads = 0;
    const bridge = {
      ...raw,
      phones: async () => {
        reads++;
        if (reads === 1) return [{ key: "a", label: "Xiaomi 14T Pro" }];
        throw new Error("down");
      },
      forgetPhone: () => {
        throw new Error("down");
      },
    };
    app = mount(Settings, { target: document.body, props: { bridge, prefs: writable<Prefs>({ ...DEFAULT_PREFS }) } });
    await settle();
    document.querySelector<HTMLButtonElement>('[data-remove="a"]')!.click();
    await settle();
    byText(t("settings.yes")).click();
    await settle();
    expect(reads).toBe(2);
    expect(document.body.textContent).toContain("Xiaomi 14T Pro");
  });

  it("the_code_layer_takes_the_keyboard_and_gives_it_back", async () => {
    setup([{ atMs: 10, pairingUri: "https://pcphonic.app/p#x" }]);
    const connect = byText(t("settings.connectAnother"));
    connect.focus();
    connect.click();
    await wait(15);
    await settle();
    const layerBack = document.querySelector<HTMLButtonElement>(".pairing button.back")!;
    expect(document.activeElement).toBe(layerBack);
    layerBack.click();
    await settle();
    expect(document.activeElement).toBe(byText(t("settings.connectAnother")));
  });

  /* Final review (the user cares about this alignment): a text button's 4 px of room for the
     focus ring is taken back on every side, so its ink sits on the column edge like every
     other control: "Quitar" on the right edge, "Conectar otro móvil" and "No" likewise. */
  it("text_buttons_sit_on_the_column_edge", async () => {
    setup([], { phones: [{ key: "a", label: "Xiaomi 14T Pro" }] });
    await settle();
    const margins = (el: Element) => {
      const s = getComputedStyle(el);
      return [s.marginTop, s.marginRight, s.marginBottom, s.marginLeft];
    };
    const paddings = (el: Element) => {
      const s = getComputedStyle(el);
      return [s.paddingTop, s.paddingRight, s.paddingBottom, s.paddingLeft];
    };
    const quitar = document.querySelector('[data-remove="a"]')!;
    const connect = byText(t("settings.connectAnother"));
    for (const b of [quitar, connect]) {
      expect(paddings(b)).toEqual(["4px", "4px", "4px", "4px"]);
      expect(margins(b)).toEqual(["-4px", "-4px", "-4px", "-4px"]);
    }
    (quitar as HTMLButtonElement).click();
    await settle();
    const yes = byText(t("settings.yes"));
    const no = byText(t("settings.no"));
    // "No" ends the row on the edge; the gap between Sí and No stays as it was (22 px of ink).
    expect(margins(no)[1]).toBe("-4px");
    const gap = parseFloat(getComputedStyle(no.parentElement!).columnGap);
    const between = parseFloat(margins(yes)[1]) + 4 + gap + parseFloat(margins(no)[3]) + 4;
    expect(between).toBe(22);
  });

  /** The component's own style rules (Svelte adds its scoping class) whose selector matches. */
  const rules = (re: RegExp) =>
    [...document.styleSheets]
      .flatMap((s) => [...s.cssRules])
      .filter((r): r is CSSStyleRule => r instanceof CSSStyleRule && re.test(r.selectorText));

  /* Known defect: the text buttons' focus ring was drawn on their padded box, which reaches
     4 px past the column so the ink can sit on the edge, and stuck out 4 px. The ink stays on
     the edge; the ring is drawn 4 px inside that box, so it hugs the ink and overhangs the
     column by its own 2 px only (the gutter has room; only on keyboard focus). An underline
     was tried and read as "chosen" (the segmented control's mark). "‹ Volver" keeps its
     ring on its own box (the header strip's room), not 2 px outside it. */
  it("text_button_focus_ring_hugs_the_ink", () => {
    setup();
    const text = rules(/^\.text(\.svelte-[\w-]+)?:focus-visible$/);
    expect(text).toHaveLength(1);
    const s = text[0].style;
    expect(s.getPropertyValue("outline-style")).not.toBe("none");
    expect(s.getPropertyValue("outline-offset")).toBe("-4px");
    expect(s.getPropertyValue("text-decoration-line")).toBe("");
    const back = rules(/^\.back(\.svelte-[\w-]+)?:focus-visible$/);
    expect(back).toHaveLength(1);
    expect(back[0].style.getPropertyValue("outline-offset")).toBe("-2px");
  });

  /* Known defect: at the narrowest window the phone's name wrapped to two lines next to the
     confirmation. Names keep to one line (an ellipsis when too long); a narrow column puts the
     question and Sí / No under the name (checked on screenshots: jsdom has no layout). */
  it("phone_names_keep_to_one_line", async () => {
    const long = "Xiaomi 14T Pro de la habitación del fondo a la derecha";
    setup([], { phones: [{ key: "a", label: long }] });
    await settle();
    const name = [...document.querySelectorAll(".label")].find((e) => e.textContent === long)!;
    const s = getComputedStyle(name);
    expect([s.whiteSpace, s.overflow, s.textOverflow]).toEqual(["nowrap", "hidden", "ellipsis"]);
    // The full name stays available where it is cut.
    expect(name.getAttribute("title")).toBe(long);
    (document.querySelector('[data-remove="a"]') as HTMLButtonElement).click();
    await settle();
    expect(document.querySelector(".row.confirming")).not.toBeNull();
  });

  it("advanced_fold_points_at_its_region_only_when_open", () => {
    setup();
    const fold = byText(t("settings.advanced"));
    expect(fold.hasAttribute("aria-controls")).toBe(false);
    fold.click();
    flushSync();
    expect(fold.getAttribute("aria-controls")).toBe("advanced");
    expect(document.getElementById("advanced")).not.toBeNull();
  });
});
