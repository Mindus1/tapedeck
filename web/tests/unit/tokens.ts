// The color tokens of globals.css, each in the light and the dark theme.
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../../app/globals.css", import.meta.url), "utf8");
// --name: light-dark(#light, #dark); or one value for both; a value may be the fallback of a picked one (var(--x, #hex))
const color = String.raw`(?:var\(--[\w-]+,\s*)?(#[0-9a-f]{6})\)?`;
export const tokens = new Map(
  [...css.matchAll(new RegExp(String.raw`--([\w-]+):\s*(?:light-dark\(${color},\s*${color}\)|${color});`, "gi"))].map(
    ([, name, light, dark, both]) => [name, [light ?? both, dark ?? both]],
  ),
);
