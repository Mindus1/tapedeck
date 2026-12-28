import assert from "node:assert/strict";
import { test } from "node:test";
import { busiestHour, captured, heatLevel, ordered, periodDate, ticks } from "../../app/_lib/stats.ts";

test("captured is the videos' share of the streams' time", () => {
  assert.equal(captured(3540, 60), 0.9833333333333333);
  assert.equal(captured(3600, 0), 1);
  assert.equal(captured(0, 0), null);
});

test("a value axis runs in round steps to at least the largest value", () => {
  assert.deepEqual(ticks(37), [0, 10, 20, 30, 40]);
  assert.deepEqual(ticks(40), [0, 10, 20, 30, 40]);
  assert.deepEqual(ticks(7.5), [0, 2, 4, 6, 8]);
  assert.deepEqual(ticks(1840), [0, 500, 1000, 1500, 2000]);
  assert.deepEqual(ticks(0.4), [0, 0.5, 1]);
  assert.deepEqual(ticks(0), [0, 0.5, 1]);
});

test("a period's key is its first day in this browser's time", () => {
  assert.deepEqual([periodDate("2026-11-08").getMonth(), periodDate("2026-11-08").getDate()], [10, 8]);
  assert.deepEqual([periodDate("2026-01").getFullYear(), periodDate("2026-01").getMonth(), periodDate("2026-01").getDate()], [2026, 0, 1]);
});

test("an hour of the week is drawn by its share of the busiest one", () => {
  assert.deepEqual([0, 1, 900, 1800, 2700, 3600].map((s) => heatLevel(s, 3600)), [0, 1, 1, 2, 3, 4]);
  assert.equal(heatLevel(0, 0), 0);
  const hours = Array<number>(168).fill(0);
  assert.equal(busiestHour(hours), null);
  hours[4 * 24 + 20] = 7200; // Friday 20:00
  hours[3] = 60;
  assert.deepEqual(busiestHour(hours), [4, 20]);
});

test("channels are ordered by what is asked for", () => {
  const channel = (login: string, seconds: number, bytes: number, recordings: number) => ({ login, display_name: login, profile_image_url: null, seconds, bytes, recordings, watched: 0 });
  const channels = [channel("a", 300, 10, 1), channel("b", 200, 30, 5), channel("c", 100, 20, 5)];
  assert.deepEqual(ordered(channels, "bytes").map((c) => c.login), ["b", "c", "a"]);
  assert.deepEqual(ordered(channels, "recordings").map((c) => c.login), ["b", "c", "a"]);
  assert.deepEqual(ordered(channels, "seconds").map((c) => c.login), ["a", "b", "c"]);
});
