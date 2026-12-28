// Picking several items of a list: one at a time, or a range with Shift. Run by Node itself: `pnpm test`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { kept, toggled } from "../../app/_lib/selection.ts";

const shown = ["a", "b", "c", "d", "e", "f"];
const sorted = (set: Set<string>) => [...set].sort();

test("a click picks an item or lets it go", () => {
  assert.deepEqual(sorted(toggled(new Set(), shown, "c", null, false)), ["c"]);
  assert.deepEqual(sorted(toggled(new Set(["c", "d"]), shown, "c", "c", false)), ["d"]);
});

test("Shift picks the range from the last item clicked, either way", () => {
  assert.deepEqual(sorted(toggled(new Set(["b"]), shown, "e", "b", true)), ["b", "c", "d", "e"]);
  assert.deepEqual(sorted(toggled(new Set(["e"]), shown, "b", "e", true)), ["b", "c", "d", "e"]);
  // what was picked before stays
  assert.deepEqual(sorted(toggled(new Set(["a", "e"]), shown, "c", "e", true)), ["a", "c", "d", "e"]);
  // without an item clicked before, or one no longer shown, it is a click
  assert.deepEqual(sorted(toggled(new Set(), shown, "d", null, true)), ["d"]);
  assert.deepEqual(sorted(toggled(new Set(), shown, "d", "z", true)), ["d"]);
});

test("only what is shown stays picked", () => {
  assert.deepEqual(sorted(kept(new Set(["a", "c", "z"]), shown)), ["a", "c"]);
  assert.deepEqual(sorted(kept(new Set(["a"]), [])), []);
});
