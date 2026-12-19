// Every state the main window can be in, scripted with the fake bridge (dev smoke page only).
import { fakeBridge, type FakeBridge, type Step } from "../bridge/fake";
import type { UiSnapshot } from "../bridge/types";

export interface SmokeState {
  id: string;
  showNumbers?: boolean;
  make(): FakeBridge;
}

/** A made-up pairing link: the real one carries a fingerprint and a single-use token. */
const DEMO_URI = "https://pcphonic.app/p#v1.demo-only-not-a-real-code-0123456789abcdef";

const connected: Partial<UiSnapshot> = {
  connection: "connected",
  position: "hand",
  route: "wifi",
  bars: 4,
  speaking: true,
};

/** A voice that comes and goes, at the snapshot's 10 Hz, for two minutes. */
function talking(base: Partial<UiSnapshot>): Step[] {
  const steps: Step[] = [{ atMs: 0, snapshot: base }];
  for (let i = 1; i < 1200; i++) {
    const s = i / 10;
    const level = 0.35 + 0.65 * Math.abs(Math.sin(s * 3.2) * Math.sin(s * 5.3));
    steps.push({ atMs: i * 100, snapshot: { voiceLevel: level } });
  }
  return steps;
}

const at0 = (snapshot: Partial<UiSnapshot>): Step[] => [{ atMs: 0, snapshot }];

export const STATES: SmokeState[] = [
  { id: "searching", make: () => fakeBridge([]) },
  { id: "searching-hint", make: () => fakeBridge([], { hint: { key: "hint.firewallMaybe" } }) },
  { id: "pairing", make: () => fakeBridge([], { pairingUri: DEMO_URI }) },
  {
    id: "pairing-hint",
    make: () => fakeBridge([], { pairingUri: DEMO_URI, hint: { key: "hint.noPhoneYet" } }),
  },
  ...(["ear", "hand", "table", "pocket", "far"] as const).map((position) => ({
    id: position,
    make: () => fakeBridge(talking({ ...connected, position })),
  })),
  { id: "cable", make: () => fakeBridge(talking({ ...connected, route: "cable" })) },
  { id: "silent", make: () => fakeBridge(at0({ ...connected, speaking: false, voiceLevel: 0 })) },
  { id: "unstable", make: () => fakeBridge(talking({ ...connected, connection: "unstable", bars: 1 })) },
  { id: "weak", make: () => fakeBridge(talking({ ...connected, bars: 1 })) },
  {
    id: "weak-cable",
    make: () => fakeBridge(talking({ ...connected, route: "cable", bars: 1 })),
  },
  { id: "fair", make: () => fakeBridge(talking({ ...connected, bars: 2 })) },
  { id: "muted", make: () => fakeBridge(at0({ ...connected, muted: true })) },
  { id: "problem", make: () => fakeBridge(at0({ ...connected, connection: "problem", bars: 0 })) },
  {
    id: "start-error",
    make: () => fakeBridge([], { startError: { key: "startError.cableMissing" } }),
  },
  {
    id: "chosen",
    make: () => fakeBridge(talking({ ...connected, position: "table", chosenByUser: true })),
  },
  {
    id: "numbers",
    showNumbers: true,
    make: () =>
      fakeBridge(
        talking({
          ...connected,
          numbers: { delayMs: 48, lossPct: 0.4, jitterMs: 3.2, driftPpm: -12 },
        }),
      ),
  },
];
