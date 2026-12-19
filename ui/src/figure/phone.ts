import type { PhoneShapeInfo } from "../bridge/types";

/** Phone body in metres: width (device X), height (device Y), depth (device Z). */
export interface PhoneBox {
  w: number;
  h: number;
  d: number;
}

/** Drawn when the size is unknown: a typical phone. */
const FALLBACK: PhoneBox = { w: 0.075, h: 0.16, d: 0.0085 };

const valid = (mm: number) => Number.isFinite(mm) && mm > 0;

/**
 * The drawn phone's size. The PC already picks the model's real size or derives one from the
 * screen; this only converts millimetres to metres, and falls back when the size is missing.
 */
export function phoneBox(shape: PhoneShapeInfo | null): PhoneBox {
  if (!shape || !valid(shape.widthMm) || !valid(shape.heightMm) || !valid(shape.depthMm)) {
    return { ...FALLBACK };
  }
  return { w: shape.widthMm / 1000, h: shape.heightMm / 1000, d: shape.depthMm / 1000 };
}
