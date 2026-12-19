import { get } from "svelte/store";
import { describe, expect, it } from "vitest";
import { fakeBridge } from "../bridge/fake";
import {
  DEFAULT_PREFS,
  PREFS_KEY,
  clampHeight,
  createPrefs,
  formatHeight,
  parsePrefs,
  pushPrefs,
  withPrefs,
  type KeyValue,
} from "./prefs";

function memory(initial?: string): KeyValue & { data: Map<string, string> } {
  const data = new Map<string, string>();
  if (initial !== undefined) data.set(PREFS_KEY, initial);
  return {
    data,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
  };
}

describe("prefs", () => {
  it("height_defaults_to_172", () => {
    expect(DEFAULT_PREFS.heightCm).toBe(172);
    expect(parsePrefs(null).heightCm).toBe(172);
    expect(get(createPrefs(memory())).heightCm).toBe(172);
  });

  it("height_is_clamped_140_205", () => {
    expect(clampHeight(100)).toBe(140);
    expect(clampHeight(140)).toBe(140);
    expect(clampHeight(205)).toBe(205);
    expect(clampHeight(300)).toBe(205);
    expect(clampHeight(172.4)).toBe(172);
    expect(clampHeight(Number.NaN)).toBe(172);
    expect(clampHeight(Number.POSITIVE_INFINITY)).toBe(172);
    expect(parsePrefs(JSON.stringify({ heightCm: 99 })).heightCm).toBe(140);
  });

  it("a_saved_pocket_choice_goes_back_to_auto", () => {
    // "En el bolsillo" was a choice while the window drew the phone; it is not any more.
    expect(parsePrefs(JSON.stringify({ position: "pocket" })).position).toBe("auto");
  });

  it("corrupt_prefs_fall_back_to_defaults", () => {
    for (const raw of ["{not json", "null", "[]", "5", '"x"', ""]) {
      expect(parsePrefs(raw), raw).toEqual(DEFAULT_PREFS);
    }
    // Field by field: what is good is kept, the rest falls back.
    expect(parsePrefs(JSON.stringify({ heightCm: 180 }))).toEqual({ ...DEFAULT_PREFS, heightCm: 180 });
    expect(
      parsePrefs(JSON.stringify({ heightCm: "tall", showNumbers: "yes", denoise: 0, position: "moon" })),
    ).toEqual(DEFAULT_PREFS);
    expect(parsePrefs(JSON.stringify({ showNumbers: true, denoise: false, position: "ear" }))).toEqual({
      ...DEFAULT_PREFS,
      showNumbers: true,
      denoise: false,
      position: "ear",
    });
  });

  it("defaults_are_auto_and_noise_removal_on", () => {
    expect(DEFAULT_PREFS).toEqual({ heightCm: 172, showNumbers: false, denoise: true, position: "auto" });
  });

  it("changes_are_saved_under_the_v1_key", () => {
    const storage = memory();
    const prefs = createPrefs(storage);
    prefs.update((p) => ({ ...p, heightCm: 181, showNumbers: true }));
    expect(JSON.parse(storage.data.get("pcphonic.prefs.v1")!)).toEqual({
      ...DEFAULT_PREFS,
      heightCm: 181,
      showNumbers: true,
    });
    expect(get(createPrefs(storage)).heightCm).toBe(181);
  });

  it("a_storage_that_refuses_writes_does_not_break_the_page", () => {
    const prefs = createPrefs({
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("full");
      },
    });
    expect(get(prefs)).toEqual(DEFAULT_PREFS);
    prefs.update((p) => ({ ...p, showNumbers: true }));
    expect(get(prefs).showNumbers).toBe(true);
  });

  it("height_shows_in_metres_for_the_language", () => {
    expect(formatHeight(172, "es")).toBe("1,72");
    expect(formatHeight(140, "es")).toBe("1,40");
    expect(formatHeight(205, "en")).toBe("2.05");
  });

  it("position_and_noise_choices_are_remembered_wherever_they_are_made", () => {
    const prefs = createPrefs(memory());
    const raw = fakeBridge([]);
    const bridge = withPrefs(raw, prefs);
    bridge.setPosition("ear");
    bridge.setDenoise(false);
    expect(get(prefs).position).toBe("ear");
    expect(get(prefs).denoise).toBe(false);
    bridge.setPosition("auto");
    expect(get(prefs).position).toBe("auto");
    expect(raw.calls).toEqual([
      { name: "setPosition", args: ["ear"] },
      { name: "setDenoise", args: [false] },
      { name: "setPosition", args: ["auto"] },
    ]);
  });

  it("startup_tells_the_pc_the_saved_choices", () => {
    const raw = fakeBridge([]);
    pushPrefs(raw, { ...DEFAULT_PREFS, position: "table", denoise: false });
    expect(raw.calls).toEqual([
      { name: "setPosition", args: ["table"] },
      { name: "setDenoise", args: [false] },
    ]);
  });
});
