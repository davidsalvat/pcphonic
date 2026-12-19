import { describe, expect, it } from "vitest";
import { phoneBox } from "./phone";

describe("phoneBox", () => {
  it("size_for_unknown_and_zero", () => {
    const fallback = { w: 0.075, h: 0.16, d: 0.0085 };
    expect(phoneBox(null)).toEqual(fallback);
    expect(phoneBox({ label: "x", widthMm: 0, heightMm: 0, depthMm: 0 })).toEqual(fallback);
    expect(phoneBox({ label: "x", widthMm: 75, heightMm: -1, depthMm: 8 })).toEqual(fallback);
    expect(phoneBox({ label: "x", widthMm: 75, heightMm: Number.NaN, depthMm: 8 })).toEqual(fallback);
  });

  it("known_model_converts_millimetres_to_metres", () => {
    const b = phoneBox({ label: "x", widthMm: 75.1, heightMm: 160.4, depthMm: 8.39 });
    expect(b.w).toBeCloseTo(0.0751, 9);
    expect(b.h).toBeCloseTo(0.1604, 9);
    expect(b.d).toBeCloseTo(0.00839, 9);
  });
});
