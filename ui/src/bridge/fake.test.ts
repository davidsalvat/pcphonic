import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeBridge } from "./fake";
import type { UiSnapshot } from "./types";

describe("fakeBridge", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("replays_steps_in_time_and_merges_snapshots", () => {
    const bridge = fakeBridge([
      { atMs: 100, snapshot: { connection: "connected" } },
      { atMs: 200, snapshot: { muted: true } },
    ]);
    const seen: UiSnapshot[] = [];
    bridge.onSnapshot((s) => seen.push(s));
    expect(seen.at(-1)?.connection).toBe("searching");
    vi.advanceTimersByTime(250);
    expect(seen.at(-1)).toMatchObject({ connection: "connected", muted: true });
  });

  it("records_commands", () => {
    const bridge = fakeBridge([]);
    bridge.setMute(true);
    bridge.setPosition("ear");
    expect(bridge.calls).toEqual([
      { name: "setMute", args: [true] },
      { name: "setPosition", args: ["ear"] },
    ]);
  });
});

describe("fakeBridge pairing and hints", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("scripted_pairing_and_hints_are_announced_and_remembered", async () => {
    const bridge = fakeBridge(
      [
        { atMs: 100, pairingUri: null },
        { atMs: 200, hint: { key: "hint.noPhoneYet" } },
      ],
      { pairingUri: "https://pcphonic.app/p#x" },
    );
    const uris: (string | null)[] = [];
    bridge.onPairing((u) => uris.push(u));
    bridge.onHint(() => uris.push("hint"));
    await expect(bridge.pairingUri()).resolves.toBe("https://pcphonic.app/p#x");
    vi.advanceTimersByTime(250);
    expect(uris).toEqual([null, "hint"]);
    await expect(bridge.pairingUri()).resolves.toBeNull();
    await expect(bridge.hint()).resolves.toEqual({ key: "hint.noPhoneYet" });
  });
});
