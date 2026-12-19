// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DEFAULT_PALETTE, readPalette } from "./palette";

describe("palette", () => {
  it("reads_the_tokens_and_falls_back_to_the_defaults", () => {
    const el = document.createElement("div");
    el.style.setProperty("--accent", "#123456");
    document.body.appendChild(el);
    const p = readPalette(el);
    expect(p.accent).toBe("#123456");
    expect(p.skin).toBe(DEFAULT_PALETTE.skin);
    el.remove();
  });

  it("the_defaults_are_the_tokens", () => {
    const css = readFileSync(join(__dirname, "../styles/tokens.css"), "utf8");
    const token = (name: string) => css.match(new RegExp(`${name}:\\s*(#[0-9a-fA-F]{6})`))?.[1]?.toLowerCase();
    expect(token("--figure")).toBe(DEFAULT_PALETTE.line);
    expect(token("--accent")).toBe(DEFAULT_PALETTE.accent);
    expect(token("--figure-fill")).toBe(DEFAULT_PALETTE.fill);
    expect(token("--figure-fill-2")).toBe(DEFAULT_PALETTE.fill2);
    expect(token("--figure-skin")).toBe(DEFAULT_PALETTE.skin);
    expect(token("--figure-screen")).toBe(DEFAULT_PALETTE.screen);
    expect(token("--figure-shadow")).toBe(DEFAULT_PALETTE.shadow);
  });
});
