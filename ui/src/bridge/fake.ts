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
  /** Opens (a uri) or closes (null) the pairing code. */
  pairingUri?: string | null;
  /** A new hint, or null to take the last one back. */
  hint?: HintKey | null;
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
  const pairingListeners = new Set<(uri: string | null) => void>();
  const hintListeners = new Set<(h: HintKey | null) => void>();
  const calls: Call[] = [];
  let snapshot = emptySnapshot;
  let pairingUri = options.pairingUri ?? null;
  let hint = options.hint ?? null;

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
      if (step.pairingUri !== undefined) {
        const uri = step.pairingUri;
        pairingUri = uri;
        pairingListeners.forEach((cb) => cb(uri));
      }
      if (step.hint !== undefined) {
        const h = step.hint;
        hint = h;
        hintListeners.forEach((cb) => cb(h));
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
    pairingUri: async () => pairingUri,
    startError: async () => options.startError ?? null,
    hint: async () => hint,
    onStartError: () => () => {},
    onPairing(cb) {
      pairingListeners.add(cb);
      return () => pairingListeners.delete(cb);
    },
    onHint(cb) {
      hintListeners.add(cb);
      return () => hintListeners.delete(cb);
    },
  };
}
