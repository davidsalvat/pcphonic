// Mirrors the Rust types in apps/desktop/src/receiver.rs and pose.rs (serde camelCase, enums
// lowercase). The Rust code is the truth: change both together.

export type Connection = "searching" | "connected" | "unstable" | "problem";
export type Position = "ear" | "hand" | "table" | "pocket" | "far";
export type Route = "wifi" | "cable";
/** `auto`: from the phone's sensors; otherwise the position the user fixed. */
export type PositionChoice = "auto" | Position;

export interface Numbers {
  /** null: not known yet. */
  delayMs: number | null;
  lossPct: number;
  jitterMs: number | null;
  driftPpm: number | null;
}

export interface UiSnapshot {
  connection: Connection;
  muted: boolean;
  /** null: no phone, or no voice processing. */
  position: Position | null;
  chosenByUser: boolean;
  /** 0..1 */
  voiceLevel: number;
  speaking: boolean;
  route: Route | null;
  /** 0..4 */
  bars: 0 | 1 | 2 | 3 | 4;
  numbers: Numbers;
}

export interface PoseReading {
  seq: number;
  /** Unit quaternion [w, x, y, z]. */
  quat: [number, number, number, number];
  /** 0 (still) .. 1 */
  motion: number;
  near: boolean;
  noYaw: boolean;
  ageUs: number;
}

export interface PhoneShapeInfo {
  label: string;
  widthMm: number;
  heightMm: number;
  depthMm: number;
}

export interface PhoneEntry {
  /** Opaque key to forget the phone. */
  key: string;
  label: string;
}

export type Unsubscribe = () => void;

export interface HintKey {
  key: "hint.noNetwork" | "hint.firewallMaybe" | "hint.noPhoneYet";
}

export interface StartError {
  key: "startError.cableMissing" | "startError.alreadyOpen" | "startError.other";
}

export interface Bridge {
  onSnapshot(cb: (s: UiSnapshot) => void): Unsubscribe;
  onPose(cb: (p: PoseReading) => void): Unsubscribe;
  setMute(on: boolean): void;
  setPosition(choice: PositionChoice): void;
  setDenoise(on: boolean): void;
  compare(on: boolean): void;
  openPairing(): void;
  forgetPhone(key: string): void;
  phones(): Promise<PhoneEntry[]>;
  phoneShape(): Promise<PhoneShapeInfo | null>;
  /** The pairing code to draw as a QR, or null while none is open. */
  pairingUri(): Promise<string | null>;
  /** Why the PC side could not start (an i18n key under `startError.`), or null. */
  startError(): Promise<StartError | null>;
  /** The last hint the PC side gave (an i18n key under `hint.`), or null; the `hint` event
      says new ones as they come. */
  hint(): Promise<HintKey | null>;
  onStartError(cb: (e: StartError) => void): Unsubscribe;
  /** A pairing code opened (its uri) or closed (null). Never log the uri. */
  onPairing(cb: (uri: string | null) => void): Unsubscribe;
  /** A new hint from the PC side, or null when the last one no longer applies. */
  onHint(cb: (h: HintKey | null) => void): Unsubscribe;
}

export const emptySnapshot: UiSnapshot = {
  connection: "searching",
  muted: false,
  position: null,
  chosenByUser: false,
  voiceLevel: 0,
  speaking: false,
  route: null,
  bars: 0,
  numbers: { delayMs: null, lossPct: 0, jitterMs: null, driftPpm: null },
};
