// The Now page's sections in the order a viewer gave them, against the sections there are.
import assert from "node:assert/strict";
import { test } from "node:test";
import { arrange, move, NOW_SECTIONS } from "../../app/_lib/now-layout.ts";

test("the default order until the viewer arranges it", () => {
  assert.deepEqual(arrange(null), { order: [...NOW_SECTIONS], hidden: [] });
  assert.deepEqual(arrange({ order: [], hidden: [] }), { order: [...NOW_SECTIONS], hidden: [] });
});

test("the viewer's order, without unknown names, with the sections they haven't placed after it", () => {
  const { order, hidden } = arrange({ order: ["continue", "gone", "recording", "continue"], hidden: ["recent", "gone"] });
  assert.deepEqual(order, ["continue", "recording", "next", "recent"]);
  assert.deepEqual(hidden, ["recent"]);
});

test("moves a section one place, and not past either end", () => {
  const order = [...NOW_SECTIONS];
  assert.deepEqual(move(order, "continue", -1), ["recording", "continue", "next", "recent"]);
  assert.deepEqual(move(order, "recording", 1), ["next", "recording", "continue", "recent"]);
  assert.equal(move(order, "recording", -1), order);
  assert.equal(move(order, "recent", 1), order);
});
