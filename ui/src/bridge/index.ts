import { isTauri } from "@tauri-apps/api/core";
import { fakeBridge } from "./fake";
import { tauriBridge } from "./tauri";
import type { Bridge } from "./types";

export * from "./types";
export { fakeBridge } from "./fake";
export { tauriBridge } from "./tauri";

let current: Bridge | null = null;

/** Replaces the bridge (tests, the smoke page). */
export function setBridge(bridge: Bridge): void {
  current = bridge;
}

/** Inside the PCphonic app, the bridge over its commands and events; in a plain browser, a
    scripted fake keeps the page alive. */
export function getBridge(): Bridge {
  current ??= isTauri() ? tauriBridge() : fakeBridge([]);
  return current;
}
