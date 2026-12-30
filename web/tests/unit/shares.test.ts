import assert from "node:assert/strict";
import { test } from "node:test";
import { askEvery, boxesWith, endsAt, localInput, SHARE_BOXES } from "../../app/_lib/shares.ts";

test("a link offers only the boxes its recording has something for", () => {
  const nothing = { chapters: [], titles: [], viewers: [], gaps: [], transcript: false, summary: null };
  const quiet = { counts: [0, 0], highlights: [] };
  assert.deepEqual(boxesWith(nothing, quiet, 0, false), []);
  const chapter = { start: 0, end: 1, title: "a" };
  const all = {
    chapters: [chapter],
    titles: [],
    viewers: [[0, 1], [60, 2]] as [number, number][],
    gaps: [{ from: 1, to: 2, at: 1, cause: "offline" as const, held: null, filled: false }],
    transcript: true,
    summary: { summary: "a", moments: [] },
  };
  const loud = { counts: [0, 3], highlights: [{ at: 1, from: 2, to: 3, strength: 4 }] };
  assert.deepEqual(boxesWith(all, loud, 1, false), [...SHARE_BOXES]);
  // the summary, the clips and the subtitles are the whole recording's
  assert.deepEqual(boxesWith(all, loud, 1, true), ["chat", "highlights", "chapters", "viewers", "gaps", "transcript"]);
  // one title has nothing to jump between
  assert.deepEqual(boxesWith({ ...nothing, titles: [chapter] }, quiet, 0, false), []);
  assert.deepEqual(boxesWith({ ...nothing, titles: [chapter, chapter] }, quiet, 0, false), ["chapters"]);
  // what a link has from when its recording was still running stays its own, also with nothing in it yet
  assert.deepEqual(boxesWith(nothing, quiet, 0, false, ["transcript", "chat"]), ["chat", "transcript"]);
  assert.deepEqual(boxesWith(nothing, quiet, 0, true, ["summary"]), []);
});

test("a link's page asks again as long as something is still to come", () => {
  const saved = { status: "done" as const, clip: null, items: [{ status: "done" as const }], boxes: [...SHARE_BOXES], transcript: true, subtitles: true, summary: { summary: "a", moments: [] } };
  assert.equal(askEvery(saved), 0);
  for (const status of ["recording", "processing"] as const) assert.equal(askEvery({ ...saved, status }), 5_000);
  assert.equal(askEvery({ ...saved, status: "failed", items: [{ status: "failed" }] }), 30_000);
  assert.equal(askEvery({ ...saved, items: [{ status: "done" }, { status: "recording" }] }), 30_000);
  // a transcript or summary that was chosen, of the whole recording only
  assert.equal(askEvery({ ...saved, summary: null }), 30_000);
  assert.equal(askEvery({ ...saved, transcript: false, subtitles: false, summary: null, boxes: ["chat"] }), 0);
  assert.equal(askEvery({ ...saved, summary: null, clip: { name: "" } }), 0);
});

test("a link ends after some days, at a picked time or never", () => {
  assert.equal(endsAt("7", "", 1000.5), 1000 + 7 * 86_400);
  assert.equal(endsAt("never", "2027-01-01T10:00", 1000), null);
  const picked = Math.floor(new Date(2027, 5, 1, 10, 30).getTime() / 1000);
  assert.equal(localInput(picked), "2027-06-01T10:30");
  assert.equal(endsAt("until", localInput(picked + 20), 1000), picked);
});
