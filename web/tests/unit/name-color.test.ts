// A name's color in the chat: kept, or picked for a name without one, and readable in both themes on whatever the
// chat panel draws it on.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ratio, toLch } from "../../app/_lib/accent.ts";
import { CHAT_BACKGROUNDS, nameColor, PALETTE, paletteIndex } from "../../app/_lib/name-color.ts";
import { tokens } from "./tokens.ts";

const readableIn = (c: { light: string; dark: string }, at: string) => {
  for (const bg of CHAT_BACKGROUNDS.light) assert.ok(ratio(c.light, bg) >= 4.5, `${at} (light) on ${bg}: ${c.light}`);
  for (const bg of CHAT_BACKGROUNDS.dark) assert.ok(ratio(c.dark, bg) >= 4.5, `${at} (dark) on ${bg}: ${c.dark}`);
};

// distance in OKLab, where 0.02 is about as little as one notices
const distance = (a: string, b: string) => {
  const [x, y] = [toLch(a), toLch(b)];
  return Math.hypot(x.l - y.l, x.c * Math.cos(x.h) - y.c * Math.cos(y.h), x.c * Math.sin(x.h) - y.c * Math.sin(y.h));
};

test("a color that is readable in a theme stays as it is there", () => {
  assert.equal(nameColor("#1D4ED8", "ann", 1).light, "#1d4ed8");
  assert.equal(nameColor("#FCD34D", "ann", 1).dark, "#fcd34d");
});

test("a color sent with the message is moved in lightness until it is readable, keeping its hue", () => {
  // Twitch's dark blue on the dark theme, Kick's light green on the light one, white and black
  for (const sent of ["#0000ff", "#53fc18", "#ffffff", "#000000", "#ff0000", "#00ff7f"]) {
    readableIn(nameColor(sent, "ann", 1), sent);
  }
  const blue = nameColor("#0000ff", "ann", 1).dark;
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(blue.slice(i, i + 2), 16));
  assert.ok(b > r && b > g, `still blue: ${blue}`);
});

test("the palette is readable in both themes as it is, and no two of its colors run together", () => {
  for (const theme of ["light", "dark"] as const) {
    const colors = PALETTE[theme];
    assert.equal(new Set(colors).size, 24);
    for (const c of colors) for (const bg of CHAT_BACKGROUNDS[theme]) assert.ok(ratio(c, bg) >= 4.5, `${c} (${theme}) on ${bg}`);
    for (const [i, a] of colors.entries()) {
      for (const b of colors.slice(i + 1)) assert.ok(distance(a, b) >= 0.035, `${a} and ${b} (${theme}): ${distance(a, b).toFixed(3)}`);
    }
  }
});

test("the first 24 people of a recording get 24 colors, each far from the one before", () => {
  const first = Array.from({ length: 24 }, (_, slot) => nameColor("", `@viewer${slot}`, 7, slot));
  assert.equal(new Set(first.map((c) => c.light)).size, 24);
  for (const [slot, c] of first.entries()) if (slot > 0) assert.ok(distance(c.light, first[slot - 1].light) >= 0.12, `slot ${slot}`);
  assert.deepEqual(nameColor("", "@viewer24", 7, 24), first[0]); // the 25th repeats the first
  assert.equal(paletteIndex(1), 7);
});

test("without a number from the server a name keeps one color throughout a recording", () => {
  assert.deepEqual(nameColor("", "@viewer1", 7), nameColor("", "@viewer1", 7));
  assert.deepEqual(nameColor("", "Ann", 7), nameColor("", "ann", 7));
  const recordings = new Set(Array.from({ length: 20 }, (_, i) => nameColor("", "@viewer1", i).light));
  assert.ok(recordings.size > 1, "another recording, another color");
});

test("the backgrounds it checks against are the tokens of globals.css", () => {
  ["surface", "raised", "ok-soft", "warn-soft", "accent-soft"].forEach((name, i) => {
    assert.deepEqual([CHAT_BACKGROUNDS.light[i], CHAT_BACKGROUNDS.dark[i]], tokens.get(name), name);
  });
});
