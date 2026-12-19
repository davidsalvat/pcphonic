/** How long the mute the user asked for is shown before the snapshot wins again. */
export const MUTE_GRACE_MS = 1000;

export interface OptimisticMute {
  /** The user asked for `muted`: show it at once. */
  want(muted: boolean): void;
  /** A snapshot said `muted`: once it agrees, it is the truth again. */
  seen(muted: boolean): void;
  /** What the button shows, given the latest snapshot. */
  shown(snapshotMuted: boolean): boolean;
  dispose(): void;
}

/** The mute button flips at once, but never sticks: if the PC does not agree within
    `MUTE_GRACE_MS` (the command was lost or refused), the snapshot wins. `onChange` is called
    whenever what is shown may have changed. */
export function optimisticMute(onChange: () => void = () => {}): OptimisticMute {
  let wanted: boolean | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const clear = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
    if (wanted !== null) {
      wanted = null;
      onChange();
    }
  };

  return {
    want(muted) {
      if (timer !== null) clearTimeout(timer);
      wanted = muted;
      timer = setTimeout(clear, MUTE_GRACE_MS);
      onChange();
    },
    seen(muted) {
      if (wanted === muted) clear();
    },
    shown: (snapshotMuted) => wanted ?? snapshotMuted,
    dispose: () => {
      if (timer !== null) clearTimeout(timer);
      timer = null;
    },
  };
}
