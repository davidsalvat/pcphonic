import { describe, expect, it } from "vitest";
import { moveIndex } from "./segmented";

describe("moveIndex", () => {
  it("arrows_move_and_wrap", () => {
    expect(moveIndex(0, "ArrowRight", 5)).toBe(1);
    expect(moveIndex(0, "ArrowDown", 5)).toBe(1);
    expect(moveIndex(4, "ArrowRight", 5)).toBe(0);
    expect(moveIndex(0, "ArrowLeft", 5)).toBe(4);
    expect(moveIndex(2, "ArrowUp", 5)).toBe(1);
  });

  it("home_and_end_jump", () => {
    expect(moveIndex(3, "Home", 5)).toBe(0);
    expect(moveIndex(1, "End", 5)).toBe(4);
  });

  it("other_keys_do_nothing", () => {
    expect(moveIndex(1, "a", 5)).toBeNull();
    expect(moveIndex(1, "Tab", 5)).toBeNull();
    expect(moveIndex(0, "ArrowRight", 0)).toBeNull();
  });
});
