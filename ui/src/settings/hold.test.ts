import { describe, expect, it } from "vitest";
import { holdToCompare } from "./hold";

describe("holdToCompare", () => {
  it("press_sends_on_once_and_release_sends_off_once", () => {
    const sent: boolean[] = [];
    const hold = holdToCompare((on) => sent.push(on));
    hold.press();
    hold.press(); // key repeat
    expect(hold.held).toBe(true);
    hold.release();
    hold.release(); // pointerup then pointerleave
    expect(hold.held).toBe(false);
    expect(sent).toEqual([true, false]);
  });

  it("release_without_press_sends_nothing", () => {
    const sent: boolean[] = [];
    holdToCompare((on) => sent.push(on)).release();
    expect(sent).toEqual([]);
  });
});
