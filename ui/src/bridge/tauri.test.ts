// @vitest-environment jsdom
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import { afterEach, describe, expect, it } from "vitest";
import { emptySnapshot, type HintKey, type UiSnapshot } from "./types";
import { tauriBridge } from "./tauri";

interface Seen {
  cmd: string;
  args: unknown;
}

function recordIPC(answers: Record<string, unknown> = {}): Seen[] {
  const seen: Seen[] = [];
  mockIPC(
    (cmd, args) => {
      seen.push({ cmd, args });
      return answers[cmd] ?? null;
    },
    { shouldMockEvents: true },
  );
  return seen;
}

const tick = () => new Promise((r) => setTimeout(r, 0));

describe("tauriBridge", () => {
  afterEach(() => clearMocks());

  it("commands_use_the_rust_names_and_arguments", async () => {
    const seen = recordIPC();
    const bridge = tauriBridge();
    bridge.setMute(true);
    bridge.setPosition("auto");
    bridge.setPosition("pocket");
    bridge.setDenoise(false);
    bridge.compare(true);
    bridge.openPairing();
    bridge.forgetPhone("ab12");
    await tick();
    expect(seen.map((s) => [s.cmd, s.args])).toEqual([
      ["set_mute", { on: true }],
      ["set_position", { choice: "auto" }],
      ["set_position", { choice: "pocket" }],
      ["set_denoise", { on: false }],
      ["compare", { down: true }],
      ["open_pairing", {}],
      ["forget_phone", { key: "ab12" }],
    ]);
  });

  it("queries_return_what_rust_answers", async () => {
    recordIPC({
      phones: [{ key: "ab12", label: "Mi móvil" }],
      pairing_uri: "https://pcphonic.app/p#x",
    });
    const bridge = tauriBridge();
    await expect(bridge.phones()).resolves.toEqual([{ key: "ab12", label: "Mi móvil" }]);
    await expect(bridge.pairingUri()).resolves.toBe("https://pcphonic.app/p#x");
    await expect(bridge.phoneShape()).resolves.toBeNull();
  });

  it("snapshot_events_reach_listeners_until_unsubscribed", async () => {
    recordIPC();
    const bridge = tauriBridge();
    const got: UiSnapshot[] = [];
    const stop = bridge.onSnapshot((s) => got.push(s));
    await tick();
    await emit("snapshot", { ...emptySnapshot, muted: true });
    expect(got.map((s) => s.muted)).toEqual([true]);
    stop();
    await emit("snapshot", emptySnapshot);
    expect(got).toHaveLength(1);
  });

  it("pose_subscribes_once_with_a_channel", async () => {
    const seen = recordIPC();
    const bridge = tauriBridge();
    bridge.onPose(() => {});
    bridge.onPose(() => {});
    await tick();
    const subs = seen.filter((s) => s.cmd === "subscribe_pose");
    expect(subs).toHaveLength(1);
    expect((subs[0].args as { channel: unknown }).channel).toBeDefined();
  });
});

describe("tauriBridge start error", () => {
  afterEach(() => clearMocks());

  it("start_error_is_queried_and_announced", async () => {
    recordIPC({ start_error: { key: "startError.alreadyOpen" } });
    const bridge = tauriBridge();
    await expect(bridge.startError()).resolves.toEqual({ key: "startError.alreadyOpen" });
    const got: string[] = [];
    bridge.onStartError((e) => got.push(e.key));
    await tick();
    await emit("startError", { key: "startError.cableMissing" });
    expect(got).toEqual(["startError.cableMissing"]);
  });
});

describe("tauriBridge hint", () => {
  afterEach(() => clearMocks());

  it("last_hint_can_be_asked_for", async () => {
    recordIPC({ hint: { key: "hint.noPhoneYet" } });
    await expect(tauriBridge().hint()).resolves.toEqual({ key: "hint.noPhoneYet" });
  });
});

describe("tauriBridge pairing and hint events", () => {
  afterEach(() => clearMocks());

  it("pairing_and_hint_events_reach_listeners", async () => {
    recordIPC();
    const bridge = tauriBridge();
    const uris: (string | null)[] = [];
    const hints: (HintKey | null)[] = [];
    bridge.onPairing((uri) => uris.push(uri));
    bridge.onHint((h) => hints.push(h));
    await tick();
    await emit("pairing", { uri: "https://pcphonic.app/p#x" });
    await emit("pairing", { uri: null });
    await emit("hint", "hint.firewallMaybe");
    // Taken back: it no longer applies.
    await emit("hint", null);
    expect(uris).toEqual(["https://pcphonic.app/p#x", null]);
    expect(hints).toEqual([{ key: "hint.firewallMaybe" }, null]);
  });
});
