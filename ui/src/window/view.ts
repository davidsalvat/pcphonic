import type { Numbers, Route, UiSnapshot } from "../bridge/types";

/** What the main window shows, decided from the snapshot alone (pure, tested). The phone's
    position is never shown: it only picks the voice profile. */
export interface WindowView {
  /** The one line, under the button, only when something needs the user. */
  lineKey: string | null;
  routeIcon: Route | null;
  bars: 0 | 1 | 2 | 3 | 4;
  /** live: the PC hears you (the voice fills the button green); muted: orange, slashed; idle:
      no phone; off: the PC side could not start, nothing to mute (it cannot be pressed). */
  mic: "live" | "muted" | "idle" | "off";
  /** 0..1, how much of the mic button the voice fills; 0 unless live. */
  level: number;
  /** The pairing code fills the window (no phone connected, a code open). */
  pairing: boolean;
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

function clamp01(x: number): number {
  return Number.isFinite(x) ? Math.min(1, Math.max(0, x)) : 0;
}

export function viewOf(s: UiSnapshot, showNumbers: boolean, extra: ViewExtra = {}): WindowView {
  const numbers = showNumbers ? s.numbers : null;
  const quiet = s.muted ? "muted" : "idle";

  if (extra.startErrorKey) {
    return {
      lineKey: extra.startErrorKey,
      routeIcon: null,
      bars: 0,
      mic: "off",
      level: 0,
      pairing: false,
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
    return { lineKey, routeIcon: null, bars: 0, mic: quiet, level: 0, pairing, numbers };
  }

  // 0 bars while connected: the round trip is not known yet (just connected), not a weak link.
  const weak = s.connection === "unstable" || s.bars === 1;
  // The advice depends on the route: "closer to the router" is wrong on a cable.
  const weakKey = s.route === "cable" ? "window.voiceMayCutCable" : "window.voiceMayCut";
  return {
    lineKey: weak ? weakKey : null,
    routeIcon: s.route,
    bars: s.bars,
    mic: s.muted ? "muted" : "live",
    level: s.muted ? 0 : clamp01(s.voiceLevel),
    pairing: false,
    numbers,
  };
}
