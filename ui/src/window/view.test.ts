import { describe, expect, it } from "vitest";
import { t } from "../lib/i18n";
import { emptySnapshot, type Position, type UiSnapshot } from "../bridge/types";
import { viewOf } from "./view";

function snap(over: Partial<UiSnapshot> = {}): UiSnapshot {
  return {
    ...emptySnapshot,
    connection: "connected",
    position: "hand",
    route: "wifi",
    bars: 4,
    voiceLevel: 0.5,
    speaking: true,
    ...over,
  };
}

describe("viewOf", () => {
  it("connected_and_fine_has_no_sentence", () => {
    const v = viewOf(snap(), false);
    expect(v.lineKey).toBeNull();
    expect(v.actionKey).toBeNull();
    expect(v.titleKey).toBe("position.hand");
    expect(v.routeIcon).toBe("wifi");
    expect(v.bars).toBe(4);
    expect(v.mic).toBe("live");
    expect(v.level).toBe(0.5);
    expect(v.scene).toBe("hand");
    expect(v.backToAuto).toBe(false);
  });

  it("weak_route_says_voice_may_cut", () => {
    for (const bars of [0, 1] as const) {
      const v = viewOf(snap({ bars }), false);
      expect(v.lineKey).toBe("window.voiceMayCut");
      // No action until the diagnostic assistant exists: never a button that does nothing.
      expect(v.actionKey).toBeNull();
    }
    expect(viewOf(snap({ connection: "unstable", bars: 2 }), false).lineKey).toBe(
      "window.voiceMayCut",
    );
    expect(viewOf(snap({ bars: 2 }), false).lineKey).toBeNull();
  });

  it("weak_cable_says_check_the_cable", () => {
    // "Move closer to the router" is wrong advice on a cable.
    const v = viewOf(snap({ route: "cable", bars: 1 }), false);
    expect(v.lineKey).toBe("window.voiceMayCutCable");
    expect(viewOf(snap({ route: "cable", connection: "unstable", bars: 1 }), false).lineKey).toBe(
      "window.voiceMayCutCable",
    );
    expect(viewOf(snap({ route: "cable" }), false).lineKey).toBeNull();
  });

  it("searching_has_line_and_no_route_icon", () => {
    const v = viewOf({ ...emptySnapshot }, false);
    expect(v.lineKey).toBe("window.searching");
    expect(v.titleKey).toBeNull();
    expect(v.routeIcon).toBeNull();
    expect(v.bars).toBe(0);
    expect(v.scene).toBe("searching");
    expect(v.mic).toBe("idle");
    expect(v.level).toBe(0);
  });

  it("a_stopped_output_says_what_to_do", () => {
    const v = viewOf(snap({ connection: "problem" }), false);
    expect(v.lineKey).toBe("window.outputStopped");
    expect(v.titleKey).toBeNull();
    expect(v.routeIcon).toBeNull();
    expect(v.scene).toBe("searching");
  });

  it("pairing_code_is_the_scene_while_no_phone_is_connected", () => {
    const v = viewOf({ ...emptySnapshot }, false, { pairing: true });
    expect(v.scene).toBe("pairing");
    // The code and its one instruction say it all.
    expect(v.lineKey).toBeNull();
    expect(viewOf(snap(), false, { pairing: true }).scene).toBe("hand");
  });

  it("chosen_by_user_shows_back_to_auto", () => {
    expect(viewOf(snap({ chosenByUser: true, position: "table" }), false).backToAuto).toBe(true);
    expect(viewOf(snap({ chosenByUser: false }), false).backToAuto).toBe(false);
    expect(viewOf({ ...emptySnapshot, chosenByUser: true }, false).backToAuto).toBe(false);
  });

  it("numbers_only_when_enabled", () => {
    expect(viewOf(snap(), false).numbers).toBeNull();
    expect(viewOf(snap(), true).numbers).toEqual(emptySnapshot.numbers);
  });

  it("title_keys_for_each_position", () => {
    const expected: Record<Position, [string, string]> = {
      ear: ["position.ear", "En la oreja"],
      hand: ["position.hand", "En la mano"],
      table: ["position.table", "En la mesa"],
      pocket: ["position.pocket", "En el bolsillo"],
      far: ["position.far", "Lejos de ti"],
    };
    for (const [position, [key, spanish]] of Object.entries(expected)) {
      const v = viewOf(snap({ position: position as Position }), false);
      expect(v.titleKey).toBe(key);
      expect(t(v.titleKey ?? "")).toBe(spanish);
      expect(v.scene).toBe(position);
    }
  });

  it("muted_is_grey_and_still", () => {
    const v = viewOf(snap({ muted: true }), false);
    expect(v.mic).toBe("muted");
    expect(v.level).toBe(0);
    expect(viewOf({ ...emptySnapshot, muted: true }, false).mic).toBe("muted");
  });

  it("level_is_clamped", () => {
    expect(viewOf(snap({ voiceLevel: 3 }), false).level).toBe(1);
    expect(viewOf(snap({ voiceLevel: -1 }), false).level).toBe(0);
    expect(viewOf(snap({ voiceLevel: Number.NaN }), false).level).toBe(0);
  });

  it("start_error_wins", () => {
    const v = viewOf(snap(), false, {
      startErrorKey: "startError.cableMissing",
      hintKey: "hint.noPhoneYet",
      pairing: true,
    });
    expect(v.lineKey).toBe("startError.cableMissing");
    expect(v.titleKey).toBeNull();
    expect(v.scene).toBe("searching");
    expect(v.routeIcon).toBeNull();
    expect(v.mic).toBe("idle");
  });

  it("hint_only_while_searching", () => {
    const hintKey = "hint.firewallMaybe";
    expect(viewOf({ ...emptySnapshot }, false, { hintKey }).lineKey).toBe(hintKey);
    expect(viewOf({ ...emptySnapshot }, false, { hintKey, pairing: true }).lineKey).toBe(hintKey);
    expect(viewOf(snap(), false, { hintKey }).lineKey).toBeNull();
    expect(viewOf(snap({ connection: "problem" }), false, { hintKey }).lineKey).toBe(
      "window.outputStopped",
    );
  });
});
