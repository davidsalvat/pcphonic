// @vitest-environment jsdom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, describe, expect, it } from "vitest";
import { t } from "../lib/i18n";
import MicButton from "./MicButton.svelte";

let app: ReturnType<typeof mount> | null = null;

afterEach(() => {
  if (app) unmount(app);
  app = null;
  document.body.innerHTML = "";
});

function button(mic: "live" | "muted" | "idle" | "off", level: number): HTMLButtonElement {
  app = mount(MicButton, { target: document.body, props: { mic, level, onToggle: () => {} } });
  flushSync();
  return document.querySelector<HTMLButtonElement>("button.mic")!;
}

/** How much of the button is filled (the `--fill` it draws with). */
const fill = (b: HTMLButtonElement) => b.style.getPropertyValue("--fill");

describe("MicButton", () => {
  it("the_voice_fills_it_from_the_bottom_while_live", () => {
    const b = button("live", 0.4);
    expect(fill(b)).toBe("0.40");
    // A fill layer under the icon, and the icon again over the filled part (its own colour, so
    // it reads on both the resting and the filled background).
    expect(b.querySelector(".fill")).not.toBeNull();
    expect(b.querySelectorAll("svg")).toHaveLength(2);
    expect(b.getAttribute("aria-pressed")).toBe("false");
  });

  it("muted_is_full_and_unmistakable", () => {
    const b = button("muted", 0.4);
    expect(b.classList.contains("muted")).toBe(true);
    expect(fill(b)).toBe("1");
    expect(b.getAttribute("aria-pressed")).toBe("true");
    // The slash in both copies of the icon.
    expect(b.querySelectorAll("svg path")).toHaveLength(4);
  });

  it("idle_is_empty", () => {
    expect(fill(button("idle", 0.9))).toBe("0");
  });

  it("off_is_empty_and_cannot_be_pressed", () => {
    const b = button("off", 0.9);
    expect(fill(b)).toBe("0");
    expect(b.disabled).toBe(true);
  });

  it("its_name_stays_put_and_the_pressed_state_says_muted", () => {
    // A toggle button: a fixed name, and aria-pressed tells whether it is on (muted).
    for (const mic of ["live", "muted", "idle"] as const) {
      const b = button(mic, 0.4);
      expect(b.getAttribute("aria-label"), mic).toBe(t("window.mute"));
      expect(b.getAttribute("aria-pressed"), mic).toBe(String(mic === "muted"));
      unmount(app!);
      app = null;
    }
  });
});
