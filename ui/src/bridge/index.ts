import { fakeBridge } from "./fake";
import type { Bridge } from "./types";

export * from "./types";
export { fakeBridge } from "./fake";

let current: Bridge | null = null;

/** Task 6 installs the Tauri bridge at start-up; until then (and in a plain browser) a
    scripted fake keeps the page alive. */
export function setBridge(bridge: Bridge): void {
  current = bridge;
}

export function getBridge(): Bridge {
  current ??= fakeBridge([]);
  return current;
}
