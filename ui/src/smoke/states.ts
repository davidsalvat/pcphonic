// Every state the main window can be in, scripted with the fake bridge (dev smoke page only).
import { fakeBridge, type FakeBridge, type Step } from "../bridge/fake";
import type { UiSnapshot } from "../bridge/types";
import type { Prefs } from "../settings/prefs";

export interface SmokeState {
  id: string;
  showNumbers?: boolean;
  make(): FakeBridge;
  /** Show the settings page over the window, starting from these prefs; `act` then clicks
      through to the state (after the phone list has been read). */
  settings?: { prefs?: Partial<Prefs>; act?: (page: HTMLElement) => void };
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
  {
    id: "pairing-firewall",
    make: () => fakeBridge([], { pairingUri: DEMO_URI, hint: { key: "hint.firewallMaybe" } }),
  },
  { id: "live", make: () => fakeBridge(talking(connected)) },
  { id: "live-low", make: () => fakeBridge(at0({ ...connected, voiceLevel: 0.2 })) },
  { id: "live-high", make: () => fakeBridge(at0({ ...connected, voiceLevel: 0.85 })) },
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
  ...settingsStates(),
];

function settingsStates(): SmokeState[] {
  const one = [{ key: "a", label: "Xiaomi 14T Pro" }];
  const two = [...one, { key: "b", label: "Pixel 8" }];
  const click = (page: HTMLElement, selector: string) => page.querySelector<HTMLElement>(selector)?.click();
  const advanced = (page: HTMLElement) => {
    click(page, ".advanced");
    // Bring the fold into view (the page scrolls at the window size).
    setTimeout(() => page.querySelector(".scroll")?.scrollTo(0, 9999), 0);
  };
  return [
    { id: "settings-auto", settings: {}, make: () => fakeBridge(at0(connected), { phones: one }) },
    {
      id: "settings-choose",
      settings: { prefs: { position: "table" } },
      make: () => fakeBridge(at0({ ...connected, position: "table", chosenByUser: true }), { phones: one }),
    },
    { id: "settings-two-phones", settings: {}, make: () => fakeBridge(at0(connected), { phones: two }) },
    {
      // Scrolled to the phones: both "Quitar" and "Conectar otro móvil" on the column edges.
      id: "settings-phones",
      settings: { act: (page) => page.querySelector(".scroll")?.scrollTo(0, 9999) },
      make: () => fakeBridge(at0(connected), { phones: two }),
    },
    {
      id: "settings-confirm",
      settings: { act: (page) => click(page, "[data-remove=a]") },
      make: () => fakeBridge(at0(connected), { phones: two }),
    },
    {
      // A name too long for its line: one line with an ellipsis, also while confirming.
      id: "settings-confirm-long",
      settings: { act: (page) => click(page, "[data-remove=long]") },
      make: () =>
        fakeBridge(at0(connected), {
          phones: [{ key: "long", label: "Xiaomi 14T Pro de la habitación del fondo a la derecha" }, ...two],
        }),
    },
    {
      id: "settings-advanced",
      settings: { prefs: { showNumbers: true }, act: advanced },
      make: () => fakeBridge(at0(connected), { phones: one }),
    },
    {
      id: "settings-pairing",
      settings: { act: (page) => click(page, ".connect") },
      make: () => fakeBridge([{ atMs: 300, pairingUri: DEMO_URI }], { phones: one }),
    },
  ];
}
