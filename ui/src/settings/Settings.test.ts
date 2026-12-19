// @vitest-environment jsdom
import { flushSync, mount, unmount } from "svelte";
import { get, writable } from "svelte/store";
import { afterEach, describe, expect, it } from "vitest";
import { fakeBridge, type FakeBridge, type FakeOptions, type Step } from "../bridge/fake";
import { language, t } from "../lib/i18n";
import { DEFAULT_PREFS, formatHeight, withPrefs, type Prefs } from "./prefs";
import Settings from "./Settings.svelte";

const settle = async () => {
  await new Promise((r) => setTimeout(r, 5));
  flushSync();
};
let app: ReturnType<typeof mount> | null = null;

afterEach(() => {
  if (app) unmount(app);
  app = null;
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
  byText(t("settings.experts")).click();
  flushSync();
  return byText(t("settings.compareHold"));
}

describe("Settings", () => {
  it("choose_yourself_reveals_the_five_positions_and_fixes_the_sensed_one", async () => {
    const { raw, prefs } = setup([{ atMs: 0, snapshot: { connection: "connected", position: "table" } }]);
    await settle();
    expect(document.body.textContent).not.toContain(t("position.ear"));
    byText(t("settings.chooseYourself")).click();
    flushSync();
    expect(raw.calls).toEqual([{ name: "setPosition", args: ["table"] }]);
    expect(get(prefs).position).toBe("table");
    for (const k of ["ear", "hand", "table", "pocket", "far"]) {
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

  // jsdom speaks en-US: the Spanish "1,72" is pinned in prefs.test.ts.
  const metres = (cm: number) => t("settings.heightValue", { value: formatHeight(cm, language) });

  it("height_slider_shows_metres_and_saves", () => {
    const { prefs } = setup();
    expect(document.querySelector("output")?.textContent?.trim()).toBe(metres(172));
    const range = document.querySelector<HTMLInputElement>("input[type=range]")!;
    range.value = "185";
    fire(range, "input");
    expect(get(prefs).heightCm).toBe(185);
    expect(document.querySelector("output")?.textContent?.trim()).toBe(metres(185));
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
    await new Promise((r) => setTimeout(r, 15));
    flushSync();
    expect(document.querySelector("svg[role=img]")).not.toBeNull();
    expect(document.body.textContent).toContain(t("pairing.scan"));
    await new Promise((r) => setTimeout(r, 25));
    flushSync();
    expect(document.querySelector("svg[role=img]")).toBeNull();
  });

  it("an_open_code_is_not_shown_unless_asked_for", async () => {
    setup([], { pairingUri: "https://pcphonic.app/p#x" });
    await settle();
    expect(document.querySelector("svg[role=img]")).toBeNull();
  });

  it("experts_are_folded_and_show_numbers_is_a_pref", () => {
    const { prefs } = setup();
    expect(document.body.textContent).not.toContain(t("settings.showNumbers"));
    const fold = byText(t("settings.experts"));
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

    const five = document.querySelector<HTMLElement>(`[role=radiogroup][aria-label="${t("settings.whichPosition")}"]`)!;
    expect(five.getAttribute("aria-labelledby")).toBeNull();
    const fiveRadios = () => [...five.querySelectorAll<HTMLButtonElement>("[role=radio]")];
    expect(fiveRadios().map((r) => r.tabIndex)).toEqual([-1, -1, 0, -1, -1]);
    for (const key of ["End", "Home", "ArrowLeft", "ArrowUp", "ArrowDown"]) {
      fire(document.activeElement === radios()[1] ? fiveRadios()[2] : document.activeElement!, "keydown", { key });
      await settle();
    }
    expect(raw.calls.slice(1).map((c) => c.args[0])).toEqual(["far", "ear", "far", "pocket", "far"]);
    expect(document.activeElement).toBe(fiveRadios()[4]);
    fire(fiveRadios()[4], "keydown", { key: "a" });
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
    await new Promise((r) => setTimeout(r, 15));
    flushSync();
    // The code covers the page: nothing under it takes the keyboard.
    expect(isInert(document.querySelector(".scroll"))).toBe(true);
    const backs = [...document.querySelectorAll<HTMLButtonElement>("button.back")];
    expect(isInert(backs[0])).toBe(true);
    backs[1].click(); // "Volver" on the code layer
    flushSync();
    expect(isInert(document.querySelector(".scroll"))).toBe(false);
    paired = true;
    await new Promise((r) => setTimeout(r, 25));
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

  it("experts_fold_points_at_its_region_only_when_open", () => {
    setup();
    const fold = byText(t("settings.experts"));
    expect(fold.hasAttribute("aria-controls")).toBe(false);
    fold.click();
    flushSync();
    expect(fold.getAttribute("aria-controls")).toBe("experts");
    expect(document.getElementById("experts")).not.toBeNull();
  });
});
