// The accent color a user picks (Settings › Appearance), turned into the accent tokens of globals.css. Each keeps the
// contrast rules of docs/design.md in both themes: what can't is moved in lightness (OKLCH), keeping its hue.

// The custom properties set on <html>; globals.css builds --accent, --accent-hover, --accent-soft and --accent-text from
// them, falling back to the violet when there are none.
export const ACCENT_VARS = [
  "--accent-pick",
  "--accent-hover-pick",
  "--accent-soft-light",
  "--accent-soft-dark",
  "--accent-text-light",
  "--accent-text-dark",
] as const;
export type AccentVars = Record<(typeof ACCENT_VARS)[number], string>;

// what the accent is drawn on or next to, as globals.css has them (a unit test keeps the two the same)
export const NEIGHBORS = {
  light: { bg: "#fafafa", surface: "#ffffff", raised: "#f4f4f5", muted: "#52525b" },
  dark: { bg: "#09090b", surface: "#111113", raised: "#1c1c20", muted: "#a1a1aa" },
};
const WHITE = "#ffffff";

// "#7c3aed", "7c3aed", "#73e", "rgb(124, 58, 237)" or "124 58 237"; null for anything else
export function parseColor(text: string): string | null {
  const s = text.trim().toLowerCase();
  const hex = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/.exec(s)?.[1];
  if (hex) return `#${hex.length === 3 ? [...hex].map((c) => c + c).join("") : hex}`;
  const rgb = /^(?:rgb\()?\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*[, ]\s*(\d{1,3})\s*\)?$/.exec(s);
  if (!rgb) return null;
  const channels = rgb.slice(1).map(Number);
  return channels.every((c) => c <= 255) ? toHex(channels.map((c) => c / 255)) : null;
}

const linear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const gamma = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
const channels = (hex: string) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
const toHex = (rgb: number[]) =>
  `#${rgb.map((c) => Math.round(Math.min(1, Math.max(0, c)) * 255).toString(16).padStart(2, "0")).join("")}`;

export function luminance(hex: string) {
  const [r, g, b] = channels(hex).map(linear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function ratio(a: string, b: string) {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

export type Lch = { l: number; c: number; h: number };

// Björn Ottosson's OKLab, as lightness, chroma and hue
export function toLch(hex: string): Lch {
  const [r, g, b] = channels(hex).map(linear);
  const [l, m, s] = [
    0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b,
    0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b,
    0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b,
  ].map(Math.cbrt);
  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return { l: L, c: Math.hypot(A, B), h: Math.atan2(B, A) };
}

function linearRgb({ l: L, c, h }: Lch) {
  const [A, B] = [c * Math.cos(h), c * Math.sin(h)];
  const [l, m, s] = [L + 0.3963377774 * A + 0.2158037573 * B, L - 0.1055613458 * A - 0.0638541728 * B, L - 0.0894841775 * A - 1.291485548 * B].map(
    (x) => x ** 3,
  );
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

// the color, with as much of its chroma as sRGB has at that lightness and hue
export function fromLch(lch: Lch) {
  const inGamut = (c: number) => linearRgb({ ...lch, c }).every((x) => x >= -1e-4 && x <= 1 + 1e-4);
  let [lo, hi] = [0, lch.c];
  if (!inGamut(hi)) for (let i = 0; i < 20; i++) [lo, hi] = inGamut((lo + hi) / 2) ? [(lo + hi) / 2, hi] : [lo, (lo + hi) / 2];
  else lo = hi;
  return toHex(linearRgb({ ...lch, c: lo }).map(gamma));
}

// the first color from `from` on, a step of lightness at a time, that passes `ok`
function walk(from: Lch, step: number, ok: (hex: string) => boolean) {
  let hex = fromLch(from);
  for (let l = from.l; !ok(hex) && l >= 0 && l <= 1; l += step) hex = fromLch({ ...from, l: Math.min(1, Math.max(0, l)) });
  return hex;
}

const passes = (hex: string, on: string[], minimum: number) => on.every((bg) => ratio(hex, bg) >= minimum);

// `hex` as it is if it keeps `minimum` against each of `on` (all light or all dark), else moved in lightness, keeping its
// hue, until it does: darker on light backgrounds, lighter on dark ones
export function readable(hex: string, on: string[], minimum: number) {
  if (passes(hex, on, minimum)) return hex;
  return walk(toLch(hex), luminance(on[0]) > 0.18 ? -0.005 : 0.005, (c) => passes(c, on, minimum));
}

export function accentVars(pick: string): { vars: AccentVars; adjusted: boolean } {
  const { light, dark } = NEIGHBORS;
  const lch = toLch(pick);
  // white text on it, and seen as a shape (focus ring, a toggle that's on) on the pages of both themes
  const fits = (hex: string) => ratio(WHITE, hex) >= 4.5 && passes(hex, [light.bg, light.surface, dark.bg, dark.surface], 3);
  const accent = fits(pick) ? pick : walk(lch, luminance(pick) > 0.15 ? -0.005 : 0.005, fits);
  const own = toLch(accent);
  const softLight = walk({ ...own, l: 0.94, c: Math.min(own.c, 0.04) }, 0.005, (hex) => passes(hex, [light.muted], 4.5));
  const softDark = walk({ ...own, l: 0.25, c: Math.min(own.c, 0.05) }, -0.005, (hex) => passes(hex, [dark.muted], 4.5));
  return {
    vars: {
      "--accent-pick": accent,
      "--accent-hover-pick": fromLch({ ...own, l: Math.max(0, own.l - 0.05) }),
      "--accent-soft-light": softLight,
      "--accent-soft-dark": softDark,
      "--accent-text-light": walk(own, -0.005, (hex) => passes(hex, [light.bg, light.surface, light.raised, softLight], 4.5)),
      "--accent-text-dark": walk({ ...own, l: Math.max(own.l, 0.75) }, 0.005, (hex) =>
        passes(hex, [dark.bg, dark.surface, dark.raised, softDark], 4.5),
      ),
    },
    adjusted: accent !== pick,
  };
}
