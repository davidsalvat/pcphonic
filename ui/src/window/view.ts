import type { Numbers, Position, Route, UiSnapshot } from "../bridge/types";

/** What the main window shows, decided from the snapshot alone (pure, tested). */
export interface WindowView {
  /** The big position title, bottom left; null when there is no position to say. */
  titleKey: string | null;
  /** The one line under it, only when something needs the user. */
  lineKey: string | null;
  /** The one action under the line. Always null for now: the diagnostic assistant that "Ver
      qué pasa" would open is a later phase, and the window never shows a button that does
      nothing. */
  actionKey: string | null;
  /** "Volver a automático" under the title, when the user fixed the position by hand. */
  backToAuto: boolean;
  routeIcon: Route | null;
  bars: 0 | 1 | 2 | 3 | 4;
  /** live: Discord hears you (green); muted: grey and slashed; idle: grey, no phone. */
  mic: "live" | "muted" | "idle";
  /** 0..1, drives the mic button's brightness and scale; 0 unless live. */
  level: number;
  scene: Position | "pairing" | "searching";
  numbers: Numbers | null;
}

export interface ViewExtra {
  /** Why the PC side could not start (`startError.*`): wins over everything else. */
  startErrorKey?: string | null;
  /** The last hint from the PC side (`hint.*`): shown only while searching, as it can be stale. */
  hintKey?: string | null;
  /** A pairing code is open on the PC. */
  pairing?: boolean;
}

/** A literal map (not a template string) so the i18n coverage test sees every key. */
const POSITION_KEY = {
  ear: "position.ear",
  hand: "position.hand",
  table: "position.table",
  pocket: "position.pocket",
  far: "position.far",
} as const satisfies Record<Position, string>;

/** The scene of a connected phone whose position is not known yet. */
const DEFAULT_SCENE: Position = "hand";

function clamp01(x: number): number {
  return Number.isFinite(x) ? Math.min(1, Math.max(0, x)) : 0;
}

export function viewOf(s: UiSnapshot, showNumbers: boolean, extra: ViewExtra = {}): WindowView {
  const numbers = showNumbers ? s.numbers : null;
  const quiet = s.muted ? "muted" : "idle";

  if (extra.startErrorKey) {
    return {
      titleKey: null,
      lineKey: extra.startErrorKey,
      actionKey: null,
      backToAuto: false,
      routeIcon: null,
      bars: 0,
      mic: quiet,
      level: 0,
      scene: "searching",
      numbers,
    };
  }

  const connected = s.connection === "connected" || s.connection === "unstable";
  if (!connected) {
    const searching = s.connection === "searching";
    const pairing = searching && extra.pairing === true;
    let lineKey: string | null;
    if (!searching) lineKey = "window.outputStopped";
    else if (extra.hintKey) lineKey = extra.hintKey;
    else lineKey = pairing ? null : "window.searching";
    return {
      titleKey: null,
      lineKey,
      actionKey: null,
      backToAuto: false,
      routeIcon: null,
      bars: 0,
      mic: quiet,
      level: 0,
      scene: pairing ? "pairing" : "searching",
      numbers,
    };
  }

  const weak = s.connection === "unstable" || s.bars <= 1;
  // The advice depends on the route: "closer to the router" is wrong on a cable.
  const weakKey = s.route === "cable" ? "window.voiceMayCutCable" : "window.voiceMayCut";
  return {
    titleKey: s.position ? POSITION_KEY[s.position] : null,
    lineKey: weak ? weakKey : null,
    actionKey: null,
    backToAuto: s.chosenByUser,
    routeIcon: s.route,
    bars: s.bars,
    mic: s.muted ? "muted" : "live",
    level: s.muted ? 0 : clamp01(s.voiceLevel),
    scene: s.position ?? DEFAULT_SCENE,
    numbers,
  };
}
