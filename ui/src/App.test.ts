// @vitest-environment jsdom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, describe, expect, it } from "vitest";
import { fakeBridge, setBridge } from "./bridge";
import { t } from "./lib/i18n";
import App from "./App.svelte";

let app: ReturnType<typeof mount> | null = null;

afterEach(() => {
  if (app) unmount(app);
  app = null;
  document.body.innerHTML = "";
});

describe("App", () => {
  it("settings_open_on_volver_and_give_the_keyboard_back_to_the_settings_button", async () => {
    setBridge(fakeBridge([]));
    app = mount(App, { target: document.body });
    flushSync();
    const gear = document.querySelector<HTMLButtonElement>("[data-open-settings]")!;
    gear.focus();
    gear.click();
    flushSync();
    expect(document.activeElement?.textContent?.trim()).toBe(t("settings.back"));
    (document.activeElement as HTMLButtonElement).click();
    await new Promise((r) => setTimeout(r, 0));
    flushSync();
    expect(document.querySelector(".settings")).toBeNull();
    expect(document.activeElement).toBe(gear);
  });
});
