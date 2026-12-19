import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { vi } from "vitest";
import { MUTE_GRACE_MS, optimisticMute } from "./mute";

describe("optimisticMute", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("shows_the_wish_at_once_until_the_snapshot_agrees", () => {
    const m = optimisticMute();
    expect(m.shown(false)).toBe(false);
    m.want(true);
    expect(m.shown(false)).toBe(true);
    m.seen(false); // an older snapshot, still not muted
    expect(m.shown(false)).toBe(true);
    m.seen(true);
    // Agreed: the snapshot rules again, so a later unmute from elsewhere shows.
    expect(m.shown(false)).toBe(false);
  });

  it("optimistic_mute_yields_to_snapshot", () => {
    let changes = 0;
    const m = optimisticMute(() => changes++);
    m.want(true);
    vi.advanceTimersByTime(MUTE_GRACE_MS - 1);
    expect(m.shown(false)).toBe(true);
    vi.advanceTimersByTime(1);
    // The PC never agreed (command lost or refused): the button shows the truth.
    expect(m.shown(false)).toBe(false);
    expect(changes).toBe(2);
  });

  it("a_new_wish_restarts_the_grace", () => {
    const m = optimisticMute();
    m.want(true);
    vi.advanceTimersByTime(MUTE_GRACE_MS - 100);
    m.want(false);
    vi.advanceTimersByTime(MUTE_GRACE_MS - 1);
    expect(m.shown(true)).toBe(false);
    vi.advanceTimersByTime(1);
    expect(m.shown(true)).toBe(true);
  });
});
