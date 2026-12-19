import { describe, expect, it } from "vitest";
import { emptySnapshot, type UiSnapshot } from "../bridge/types";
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
    expect(v.routeIcon).toBe("wifi");
    expect(v.bars).toBe(4);
    expect(v.mic).toBe("live");
    expect(v.level).toBe(0.5);
    expect(v.pairing).toBe(false);
  });

  it("the_position_is_never_shown", () => {
    // It only picks the voice profile now: no title, whatever the phone's position or who chose it.
    for (const position of ["ear", "hand", "table", "far", null] as const) {
      for (const chosenByUser of [false, true]) {
        const v = viewOf(snap({ position, chosenByUser }), false);
        expect(v.lineKey).toBeNull();
        expect(Object.keys(v).sort()).toEqual(
          ["bars", "level", "lineKey", "mic", "numbers", "pairing", "routeIcon"].sort(),
        );
      }
    }
  });

  it("weak_route_says_voice_may_cut", () => {
    expect(viewOf(snap({ bars: 1 }), false).lineKey).toBe("window.voiceMayCut");
    expect(viewOf(snap({ connection: "unstable", bars: 2 }), false).lineKey).toBe(
      "window.voiceMayCut",
    );
    expect(viewOf(snap({ bars: 2 }), false).lineKey).toBeNull();
  });

  /* Review I1: connected with 0 bars means the round trip is not known yet (the first moments
     after connecting): neutral bars and no "voice may cut" warning on a link that may be fine. */
  it("connected_before_the_round_trip_is_known_is_neutral", () => {
    for (const route of ["wifi", "cable"] as const) {
      const v = viewOf(snap({ bars: 0, route }), false);
      expect(v.lineKey).toBeNull();
      expect(v.bars).toBe(0);
      expect(v.routeIcon).toBe(route);
    }
    // Unstable still warns, whatever the bars.
    expect(viewOf(snap({ connection: "unstable", bars: 0 }), false).lineKey).toBe("window.voiceMayCut");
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
    expect(v.routeIcon).toBeNull();
    expect(v.bars).toBe(0);
    expect(v.pairing).toBe(false);
    expect(v.mic).toBe("idle");
    expect(v.level).toBe(0);
  });

  it("a_stopped_output_says_what_to_do", () => {
    const v = viewOf(snap({ connection: "problem" }), false);
    expect(v.lineKey).toBe("window.outputStopped");
    expect(v.routeIcon).toBeNull();
    expect(v.pairing).toBe(false);
  });

  it("pairing_code_shows_while_no_phone_is_connected", () => {
    const v = viewOf({ ...emptySnapshot }, false, { pairing: true });
    expect(v.pairing).toBe(true);
    // The code and its one instruction say it all.
    expect(v.lineKey).toBeNull();
    expect(viewOf(snap(), false, { pairing: true }).pairing).toBe(false);
  });

  it("numbers_only_when_enabled", () => {
    expect(viewOf(snap(), false).numbers).toBeNull();
    expect(viewOf(snap(), true).numbers).toEqual(emptySnapshot.numbers);
  });

  it("muted_has_no_level", () => {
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
    expect(v.pairing).toBe(false);
    expect(v.routeIcon).toBeNull();
    // Nothing to mute: the button is off (a press would only flash orange and snap back).
    expect(v.mic).toBe("off");
    expect(viewOf(snap({ muted: true }), false, { startErrorKey: "startError.other" }).mic).toBe("off");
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
