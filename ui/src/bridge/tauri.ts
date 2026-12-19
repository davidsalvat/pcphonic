import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Bridge,
  PhoneEntry,
  PhoneShapeInfo,
  PoseReading,
  PositionChoice,
  StartError,
  HintKey,
  UiSnapshot,
  Unsubscribe,
} from "./types";

/** Subscribes to a Tauri event; the returned function works even before `listen` resolves. */
function subscribe<T>(event: string, cb: (payload: T) => void): Unsubscribe {
  let stopped = false;
  let unlisten: UnlistenFn | null = null;
  void listen<T>(event, (e) => cb(e.payload)).then((fn) => {
    if (stopped) fn();
    else unlisten = fn;
  });
  return () => {
    stopped = true;
    unlisten?.();
  };
}

/** Fire-and-forget command: a failure is a bug, never something to show the user. */
function send(cmd: string, args?: Record<string, unknown>): void {
  invoke(cmd, args).catch((e: unknown) => console.warn(`${cmd} failed`, e));
}

/** The bridge over the PCphonic app (apps/pc/src/main.rs): commands, the `snapshot` event at
    10 Hz, and the pose through one Channel at up to 30 Hz. */
export function tauriBridge(): Bridge {
  const poseListeners = new Set<(p: PoseReading) => void>();
  let poseChannel: Channel<PoseReading> | null = null;

  return {
    onSnapshot: (cb: (s: UiSnapshot) => void) => subscribe<UiSnapshot>("snapshot", cb),
    onPose(cb: (p: PoseReading) => void): Unsubscribe {
      poseListeners.add(cb);
      if (!poseChannel) {
        poseChannel = new Channel<PoseReading>((p) => poseListeners.forEach((l) => l(p)));
        send("subscribe_pose", { channel: poseChannel });
      }
      return () => poseListeners.delete(cb);
    },
    setMute: (on: boolean) => send("set_mute", { on }),
    setPosition: (choice: PositionChoice) => send("set_position", { choice }),
    setDenoise: (on: boolean) => send("set_denoise", { on }),
    compare: (on: boolean) => send("compare", { down: on }),
    openPairing: () => send("open_pairing"),
    forgetPhone: (key: string) => send("forget_phone", { key }),
    phones: () => invoke<PhoneEntry[]>("phones"),
    phoneShape: () => invoke<PhoneShapeInfo | null>("phone_shape"),
    pairingUri: () => invoke<string | null>("pairing_uri"),
    startError: () => invoke<StartError | null>("start_error"),
    hint: () => invoke<HintKey | null>("hint"),
    onStartError: (cb: (e: StartError) => void) => subscribe<StartError>("startError", cb),
    // apps/pc/src/bridge.rs: `pairing` carries `{ uri }`, `hint` the bare key (null: taken back).
    onPairing: (cb: (uri: string | null) => void) =>
      subscribe<{ uri: string | null }>("pairing", (p) => cb(p.uri)),
    onHint: (cb: (h: HintKey | null) => void) =>
      subscribe<HintKey["key"] | null>("hint", (key) => cb(key ? { key } : null)),
  };
}
