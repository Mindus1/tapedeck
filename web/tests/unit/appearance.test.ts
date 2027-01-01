// Whose settings a browser shows under Appearance, once the server said who is asking.
import assert from "node:assert/strict";
import { test } from "node:test";
import { settle } from "../../app/_lib/appearance.ts";

const dark = { theme: "dark" } as const;
const light = { theme: "light" } as const;
const german = { language: "de" } as const;
const nothing = { person: "ann", settings: null };

test("a person's from the server, whatever the browser has", () => {
  for (const owner of ["", "ann", "bob"]) assert.deepEqual(settle({ person: "ann", settings: dark }, light, owner, german), { show: dark, take: false });
});

test("the browser's own, while the server has none", () => {
  assert.deepEqual(settle(nothing, dark, "", {}), { show: dark, take: true });
  // her copy, after the server lost its own
  assert.deepEqual(settle(nothing, dark, "ann", {}), { show: dark, take: true });
  assert.deepEqual(settle(nothing, {}, "", {}), { show: {}, take: false });
});

test("nobody gets another person's", () => {
  assert.deepEqual(settle(nothing, dark, "bob", german), { show: {}, take: false });
});

test("the viewer password's are what the browser had before it was somebody's", () => {
  const viewer = { person: null, settings: null };
  assert.deepEqual(settle(viewer, dark, "", {}), { show: dark, take: false });
  assert.deepEqual(settle(viewer, dark, "ann", german), { show: german, take: false });
});
