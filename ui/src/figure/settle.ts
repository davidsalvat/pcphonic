// A value applied when it stops changing: the first one at once, then each after `ms` without
// another (the height slider being dragged rebuilds the person once, when it stops).

export class SettleLater<T> {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private applied: { v: T } | null = null;

  constructor(
    private readonly ms: number,
    private readonly apply: (v: T) => void,
    private readonly same: (a: T, b: T) => boolean = Object.is,
  ) {}

  set(v: T): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    if (!this.applied) {
      this.applied = { v };
      this.apply(v);
      return;
    }
    if (this.same(this.applied.v, v)) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.applied = { v };
      this.apply(v);
    }, this.ms);
  }

  /** Drops what is waiting. */
  cancel(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }

  /** The next value applies at once (a new renderer has nothing applied). */
  reset(): void {
    this.cancel();
    this.applied = null;
  }
}
