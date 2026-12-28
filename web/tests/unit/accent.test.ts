// A picked accent color: read from what was typed, and turned into the accent tokens without breaking the contrast
// rules of docs/design.md in either theme.
import assert from "node:assert/strict";
import { test } from "node:test";
import { accentVars, NEIGHBORS, parseColor, ratio } from "../../app/_lib/accent.ts";
import { tokens } from "./tokens.ts";

test("reads hex and RGB", () => {
  assert.equal(parseColor("#7c3aed"), "#7c3aed");
  assert.equal(parseColor(" 7C3AED "), "#7c3aed");
  assert.equal(parseColor("#73e"), "#7733ee");
  assert.equal(parseColor("rgb(124, 58, 237)"), "#7c3aed");
  assert.equal(parseColor("124 58 237"), "#7c3aed");
  assert.equal(parseColor("violet"), null);
  assert.equal(parseColor("#12345"), null);
  assert.equal(parseColor("rgb(300, 0, 0)"), null);
});

test("a picked accent keeps the contrast rules in both themes", () => {
  for (const pick of ["#ffff00", "#d4d4d4", "#0000ff", "#ffffff", "#000000", "#ff0000", "#7c3aed", "#10b981"]) {
    const { vars } = accentVars(pick);
    for (const [theme, n, soft, text] of [
      ["light", NEIGHBORS.light, vars["--accent-soft-light"], vars["--accent-text-light"]],
      ["dark", NEIGHBORS.dark, vars["--accent-soft-dark"], vars["--accent-text-dark"]],
    ] as const) {
      const at = `${pick} (${theme})`;
      assert.ok(ratio("#ffffff", vars["--accent-pick"]) >= 4.5, `white on accent ${at}`);
      assert.ok(ratio("#ffffff", vars["--accent-hover-pick"]) >= 4.5, `white on hover ${at}`);
      for (const bg of [n.bg, n.surface]) assert.ok(ratio(vars["--accent-pick"], bg) >= 3, `accent on ${bg} ${at}`);
      for (const bg of [n.bg, n.surface, n.raised, soft]) assert.ok(ratio(text, bg) >= 4.5, `accent text on ${bg} ${at}`);
      assert.ok(ratio(n.muted, soft) >= 4.5, `muted on soft ${at}`);
    }
  }
});

test("a color that can't carry white text is moved, and says so", () => {
  // pure blue too: 2.2:1 on the dark page, too dark to be seen as a focus ring
  for (const pick of ["#ffff00", "#d4d4d4", "#ffffff", "#000000", "#0000ff"]) assert.equal(accentVars(pick).adjusted, true, pick);
  // the default violet stays as it is
  for (const pick of ["#2563eb", "#7c3aed"]) {
    const { vars, adjusted } = accentVars(pick);
    assert.deepEqual([vars["--accent-pick"], adjusted], [pick, false]);
  }
});

test("the neighbors it checks against are the tokens of globals.css", () => {
  for (const name of ["bg", "surface", "raised", "muted"] as const) assert.deepEqual([NEIGHBORS.light[name], NEIGHBORS.dark[name]], tokens.get(name), name);
});
