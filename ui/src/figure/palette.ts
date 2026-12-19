// The drawing's colours, read from the design tokens (src/styles/tokens.css) where the figure
// is mounted; the defaults are the same values, for pages without the tokens.

export interface Palette {
  /** The lines (`--figure`). */
  line: string;
  /** The phone and its glow (`--accent`). */
  accent: string;
  /** Furniture and the room (`--figure-fill`, `--figure-fill-2` for tops and seats). */
  fill: string;
  fill2: string;
  /** The person (`--figure-skin`). */
  skin: string;
  /** The computer's screen (`--figure-screen`). */
  screen: string;
  /** The soft shadows under the furniture (`--figure-shadow`, drawn faint). */
  shadow: string;
}

export const DEFAULT_PALETTE: Readonly<Palette> = {
  line: "#c9d6e3",
  accent: "#f28a3c",
  fill: "#24354a",
  fill2: "#2c3f56",
  skin: "#2a3d54",
  screen: "#1e2d3f",
  shadow: "#000000",
};

const TOKENS: Record<keyof Palette, string> = {
  line: "--figure",
  accent: "--accent",
  fill: "--figure-fill",
  fill2: "--figure-fill-2",
  skin: "--figure-skin",
  screen: "--figure-screen",
  shadow: "--figure-shadow",
};

/** The palette as the tokens set it on `el` (each missing one: its default). */
export function readPalette(el: Element): Palette {
  const style = getComputedStyle(el);
  const out = { ...DEFAULT_PALETTE };
  for (const k of Object.keys(TOKENS) as (keyof Palette)[]) {
    const v = style.getPropertyValue(TOKENS[k]).trim();
    if (v) out[k] = v;
  }
  return out;
}
