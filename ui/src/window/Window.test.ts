// @vitest-environment jsdom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeBridge } from "../bridge/fake";
import { t } from "../lib/i18n";
import Window from "./Window.svelte";

// Scripted bridge steps fire when a test moves the clock, never on the runner's own timing.
const wait = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const tick = () => wait(0);
beforeEach(() => vi.useFakeTimers());
let app: ReturnType<typeof mount> | null = null;

afterEach(() => {
  if (app) unmount(app);
  app = null;
  vi.useRealTimers();
  document.body.innerHTML = "";
});

function open(bridge: ReturnType<typeof fakeBridge>, showNumbers = false) {
  app = mount(Window, { target: document.body, props: { bridge, showNumbers } });
  flushSync();
}

describe("Window", () => {
  it("mute_toggles_at_once_and_tells_the_pc", async () => {
    const bridge = fakeBridge([{ atMs: 0, snapshot: { connection: "connected", position: "ear", route: "wifi", bars: 4 } }]);
    open(bridge);
    await wait(5);
    flushSync();
    const mic = document.querySelector<HTMLButtonElement>("button.mic")!;
    expect(mic.classList.contains("live")).toBe(true);
    mic.click();
    flushSync();
    expect(mic.classList.contains("muted")).toBe(true);
    expect(mic.getAttribute("aria-pressed")).toBe("true");
    expect(bridge.calls).toEqual([{ name: "setMute", args: [true] }]);
  });

  it("start_error_is_queried_on_mount_and_shown", async () => {
    open(fakeBridge([], { startError: { key: "startError.alreadyOpen" } }));
    await tick();
    flushSync();
    expect(document.body.textContent).toContain(t("startError.alreadyOpen"));
  });

  it("the_mic_cannot_be_pressed_while_the_pc_side_could_not_start", async () => {
    const bridge = fakeBridge([], { startError: { key: "startError.other" } });
    open(bridge);
    await tick();
    flushSync();
    const mic = document.querySelector<HTMLButtonElement>("button.mic")!;
    expect(mic.disabled).toBe(true);
    mic.click();
    flushSync();
    expect(mic.classList.contains("muted")).toBe(false);
    expect(bridge.calls).toEqual([]);
  });

  it("pairing_code_is_drawn_when_one_is_open", async () => {
    open(fakeBridge([], { pairingUri: "https://pcphonic.app/p#x" }));
    await tick();
    flushSync();
    expect(document.querySelector("svg[role=img] path")?.getAttribute("d")).toMatch(/^M\d/);
    // Standard dark-on-light, quiet zone included: every scanner reads it.
    const code = document.querySelector("svg[role=img]")!;
    const light = code.querySelector("rect")!;
    expect(light.getAttribute("fill")).toBe("var(--text)");
    expect(code.querySelector("path")?.getAttribute("fill")).toBe("var(--bg)");
    const [x, y, w] = ["x", "y", "width"].map((k) => Number(light.getAttribute(k)));
    expect([x, y]).toEqual([-4, -4]);
    expect(code.getAttribute("viewBox")).toBe(`-4 -4 ${w} ${w}`);
    expect(document.body.textContent).toContain(t("pairing.scan"));
  });

  it("route_menu_lists_the_active_route_and_closes_on_escape", async () => {
    const bridge = fakeBridge([{ atMs: 0, snapshot: { connection: "connected", position: "hand", route: "cable", bars: 4 } }]);
    open(bridge);
    await wait(5);
    flushSync();
    const route = document.querySelector<HTMLButtonElement>("button[aria-haspopup]")!;
    route.click();
    flushSync();
    const items = [...document.querySelectorAll("li")];
    expect(items.map((li) => li.textContent?.trim())).toEqual([t("route.cable")]);
    expect(items[0].classList.contains("on")).toBe(true);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    flushSync();
    expect(document.querySelectorAll("li")).toHaveLength(0);
  });

});

describe("Window hints", () => {
  it("a_hint_taken_back_leaves_the_window", async () => {
    open(fakeBridge([{ atMs: 5, hint: null }], { hint: { key: "hint.firewallMaybe" } }));
    await tick();
    flushSync();
    expect(document.body.textContent).toContain(t("hint.firewallMaybe"));
    await wait(10);
    flushSync();
    expect(document.body.textContent).not.toContain(t("hint.firewallMaybe"));
  });
});

describe("Window layout", () => {
  it("the_mic_button_is_the_centre_and_the_line_sits_under_it", async () => {
    open(fakeBridge([], { hint: { key: "hint.noPhoneYet" } }));
    await tick();
    flushSync();
    const stage = document.querySelector(".stage")!;
    const [first, second] = [...stage.children];
    expect(first.matches("button.mic")).toBe(true);
    expect(second.textContent).toContain(t("hint.noPhoneYet"));
  });

  it("the_pairing_code_takes_the_buttons_place", async () => {
    open(fakeBridge([], { pairingUri: "https://pcphonic.app/p#x", hint: { key: "hint.noPhoneYet" } }));
    await tick();
    flushSync();
    // No phone: nothing to mute, the code is what matters.
    expect(document.querySelector("button.mic")).toBeNull();
    const stage = document.querySelector(".stage")!;
    expect(stage.querySelector("svg[role=img]")).not.toBeNull();
    expect(stage.textContent).toContain(t("hint.noPhoneYet"));
  });
});
