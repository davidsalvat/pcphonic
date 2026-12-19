import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SettleLater } from "./settle";

describe("settle later", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("the_first_value_applies_at_once", () => {
    const seen: number[] = [];
    const s = new SettleLater<number>(250, (v) => seen.push(v));
    s.set(170);
    expect(seen).toEqual([170]);
  });

  it("a_dragged_slider_applies_once_when_it_stops", () => {
    const seen: number[] = [];
    const s = new SettleLater<number>(250, (v) => seen.push(v));
    s.set(170);
    for (let h = 171; h <= 190; h++) {
      s.set(h);
      vi.advanceTimersByTime(40);
    }
    expect(seen).toEqual([170]);
    vi.advanceTimersByTime(250);
    expect(seen).toEqual([170, 190]);
  });

  it("the_same_value_again_does_nothing", () => {
    const seen: number[] = [];
    const s = new SettleLater<number>(250, (v) => seen.push(v));
    s.set(170);
    s.set(171);
    s.set(170);
    vi.advanceTimersByTime(1000);
    expect(seen).toEqual([170]);
  });

  it("cancel_drops_the_pending_value", () => {
    const seen: number[] = [];
    const s = new SettleLater<number>(250, (v) => seen.push(v));
    s.set(170);
    s.set(180);
    s.cancel();
    vi.advanceTimersByTime(1000);
    expect(seen).toEqual([170]);
  });
});
