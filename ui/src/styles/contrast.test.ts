import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const css = readFileSync(join(__dirname, "tokens.css"), "utf8");

function token(name: string): string {
  const m = new RegExp(`--${name}:\\s*(#[0-9a-fA-F]{6})\\b`).exec(css);
  if (!m) throw new Error(`token --${name} not found in tokens.css`);
  return m[1];
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

describe("contrast", () => {
  it("text_pairs_meet_aa", () => {
    for (const fg of ["text", "text-2"]) {
      for (const bg of ["bg", "bg-raised"]) {
        const r = ratio(token(fg), token(bg));
        expect(r, `--${fg} on --${bg}`).toBeGreaterThanOrEqual(4.5);
      }
    }
    expect(ratio(token("on-accent"), token("accent"))).toBeGreaterThanOrEqual(4.5);
    expect(ratio(token("on-ok"), token("ok"))).toBeGreaterThanOrEqual(4.5);
  });

  it("mic_icon_reads_on_every_fill", () => {
    // MicButton: resting (--bg-raised; --text live, --text-2 without a phone), the voice's
    // green fill (--on-ok) and muted orange (--on-accent). Icons need 3:1.
    const pairs: [string, string][] = [
      ["text", "bg-raised"],
      ["text-2", "bg-raised"],
      ["on-ok", "ok"],
      ["on-accent", "accent"],
    ];
    for (const [fg, bg] of pairs) {
      expect(ratio(token(fg), token(bg)), `--${fg} on --${bg}`).toBeGreaterThanOrEqual(3);
    }
  });

  it("focus_marks_stand_out_from_the_background", () => {
    // Focus rings and the text buttons' focus underline are --accent on the page (3:1).
    expect(ratio(token("accent"), token("bg"))).toBeGreaterThanOrEqual(3);
  });

  it("mic_ring_stands_out_from_the_background", () => {
    // The resting button's edge is what says "this is a control": 3:1 (WCAG 1.4.11).
    expect(ratio(token("ring"), token("bg"))).toBeGreaterThanOrEqual(3);
  });
});
