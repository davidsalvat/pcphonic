import {
  emptySnapshot,
  type Bridge,
  type PhoneEntry,
  type PhoneShapeInfo,
  type PoseReading,
  type StartError,
  type HintKey,
  type UiSnapshot,
} from "./types";

/** One timed step of a scripted session. `snapshot` is merged over the current one. */
export interface Step {
  atMs: number;
  snapshot?: Partial<UiSnapshot>;
  pose?: PoseReading;
}

export interface Call {
  name: string;
  args: unknown[];
}

export interface FakeOptions {
  phones?: PhoneEntry[];
  shape?: PhoneShapeInfo | null;
  pairingUri?: string | null;
  startError?: StartError | null;
  hint?: HintKey | null;
}

export interface FakeBridge extends Bridge {
  /** Every command call, in order. */
  calls: Call[];
  /** Cancels the steps that have not happened yet. */
  dispose(): void;
}

/** A bridge that replays `script` with timers, for tests and the smoke page. */
export function fakeBridge(script: Step[], options: FakeOptions = {}): FakeBridge {
  const snapshotListeners = new Set<(s: UiSnapshot) => void>();
  const poseListeners = new Set<(p: PoseReading) => void>();
  const calls: Call[] = [];
  let snapshot = emptySnapshot;

  const timers = script.map((step) =>
    setTimeout(() => {
      if (step.snapshot) {
        snapshot = { ...snapshot, ...step.snapshot };
        snapshotListeners.forEach((cb) => cb(snapshot));
      }
      if (step.pose) {
        const pose = step.pose;
        poseListeners.forEach((cb) => cb(pose));
      }
    }, step.atMs),
  );

  const record =
    (name: string) =>
    (...args: unknown[]) => {
      calls.push({ name, args });
    };

  return {
    calls,
    dispose: () => timers.forEach(clearTimeout),
    onSnapshot(cb) {
      snapshotListeners.add(cb);
      cb(snapshot);
      return () => snapshotListeners.delete(cb);
    },
    onPose(cb) {
      poseListeners.add(cb);
      return () => poseListeners.delete(cb);
    },
    setMute: record("setMute"),
    setPosition: record("setPosition"),
    setDenoise: record("setDenoise"),
    compare: record("compare"),
    openPairing: record("openPairing"),
    forgetPhone: record("forgetPhone"),
    phones: async () => options.phones ?? [],
    phoneShape: async () => options.shape ?? null,
    pairingUri: async () => options.pairingUri ?? null,
    startError: async () => options.startError ?? null,
    hint: async () => options.hint ?? null,
    onStartError: () => () => {},
  };
}
