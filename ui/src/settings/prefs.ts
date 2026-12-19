// What the user sets in Ajustes, kept on this PC only (localStorage). The receiver forgets the
// position choice and the noise removal when the app restarts, so they live here too and are
// told to the PC on startup: the page and the receiver always agree.
import { writable, type Writable } from "svelte/store";
import type { Bridge, Position, PositionChoice } from "../bridge/types";

export interface Prefs {
  showNumbers: boolean;
  denoise: boolean;
  position: PositionChoice;
}

export const PREFS_KEY = "pcphonic.prefs.v1";

export const DEFAULT_PREFS: Readonly<Prefs> = Object.freeze({
  showNumbers: false,
  denoise: true,
  position: "auto",
});

const POSITIONS: readonly Position[] = ["ear", "hand", "table", "far"];

/** The subset of `Storage` the prefs use (tests pass a map). */
export interface KeyValue {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function isChoice(v: unknown): v is PositionChoice {
  return v === "auto" || POSITIONS.includes(v as Position);
}

/** Saved prefs, field by field: a missing or broken field takes its default. */
export function parsePrefs(raw: string | null): Prefs {
  let saved: unknown = null;
  try {
    saved = raw ? JSON.parse(raw) : null;
  } catch {
    saved = null;
  }
  const o = saved && typeof saved === "object" && !Array.isArray(saved) ? (saved as Record<string, unknown>) : {};
  return {
    showNumbers: typeof o.showNumbers === "boolean" ? o.showNumbers : DEFAULT_PREFS.showNumbers,
    denoise: typeof o.denoise === "boolean" ? o.denoise : DEFAULT_PREFS.denoise,
    position: isChoice(o.position) ? o.position : DEFAULT_PREFS.position,
  };
}

/** A store of the prefs that saves every change. A storage that refuses only loses the save. */
export function createPrefs(storage: KeyValue | null): Writable<Prefs> {
  let raw: string | null = null;
  try {
    raw = storage?.getItem(PREFS_KEY) ?? null;
  } catch {
    raw = null;
  }
  const store = writable<Prefs>(parsePrefs(raw));
  store.subscribe((p) => {
    try {
      storage?.setItem(PREFS_KEY, JSON.stringify(p));
    } catch {
      // Private mode or a full disk: the setting still applies until the app closes.
    }
  });
  return store;
}

/** The same bridge, but a position or noise-removal choice made anywhere (settings, "Volver a
    automático") is also remembered in `prefs`. */
export function withPrefs(bridge: Bridge, prefs: Writable<Prefs>): Bridge {
  return {
    ...bridge,
    setPosition(choice) {
      prefs.update((p) => ({ ...p, position: choice }));
      bridge.setPosition(choice);
    },
    setDenoise(on) {
      prefs.update((p) => ({ ...p, denoise: on }));
      bridge.setDenoise(on);
    },
  };
}

/** Tells a freshly started PC side the saved choices. */
export function pushPrefs(bridge: Bridge, p: Prefs): void {
  bridge.setPosition(p.position);
  bridge.setDenoise(p.denoise);
}

/** The app's prefs (memory only where there is no localStorage, as in unit tests). */
export const prefs = createPrefs(typeof window === "undefined" ? null : window.localStorage);
