// The color tokens of globals.css against the contrast rules in docs/design.md, in both themes: text 4.5:1 on the
// surfaces it is used on, shapes that carry a state 3:1.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ratio } from "../../app/_lib/accent.ts";
import { tokens } from "./tokens.ts";

tokens.set("white", ["#ffffff", "#ffffff"]);

// what is drawn, on what it is drawn
const TEXT: [string, string[]][] = [
  ["fg", ["bg", "surface", "raised"]],
  ["fg-2", ["bg", "surface", "raised"]],
  ["muted", ["bg", "surface", "raised", "accent-soft", "warn-soft"]],
  ["accent-text", ["bg", "surface", "raised", "accent-soft"]],
  ["ok", ["surface", "ok-soft"]],
  ["warn", ["surface", "warn-soft"]],
  ["danger", ["surface", "danger-soft"]],
  ["white", ["accent", "accent-hover", "live"]],
];
// a toggle that's off and a select's arrow; the accent as the focus ring and a toggle that's on
const SHAPES: [string, string[]][] = [
  ["control", ["bg", "surface", "raised"]],
  ["accent", ["bg", "surface"]],
];

function failures(pairs: [string, string[]][], minimum: number) {
  return pairs.flatMap(([fg, backgrounds]) =>
    backgrounds.flatMap((bg) =>
      (["light", "dark"] as const).flatMap((theme, i) => {
        const [a, b] = [tokens.get(fg)?.[i], tokens.get(bg)?.[i]];
        assert.ok(a && b, `no token ${a ? bg : fg}`);
        const r = ratio(a, b);
        return r < minimum ? [`${fg} on ${bg} (${theme}): ${r.toFixed(2)}`] : [];
      }),
    ),
  );
}

test("text keeps 4.5:1 on the surfaces it is used on", () => {
  assert.deepEqual(failures(TEXT, 4.5), []);
});

test("shapes that carry a state keep 3:1", () => {
  assert.deepEqual(failures(SHAPES, 3), []);
});
