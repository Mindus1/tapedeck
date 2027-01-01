// Component tests of the pure helpers, run by Node itself: `pnpm test`.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CleanupEntry, Gap, Plan } from "../../app/_lib/api.ts";
import type { Locale } from "../../app/_lib/i18n.ts";
import {
  chatKeys,
  cleanupReason,
  clipOutside,
  clock,
  dayLabel,
  periodLabel,
  diskNames,
  failureSummary,
  describePlan,
  duration,
  inVideo,
  isVodLink,
  lengthSecs,
  loginTarget,
  movedTo,
  nearest,
  parseTakeout,
  previewBackground,
  previewMoments,
  previewSpot,
  serverText,
  sheetOrder,
  size,
  usd,
  timeOfDay,
  transcodeText,
  usualStep,
  viewerLine,
  viewerSpot,
} from "../../app/_lib/format.ts";

// English, with the placeholders filled in, as the UI shows it
const t = (text: string, vars: Record<string, string | number> = {}) => text.replace(/\{(\w+)\}/g, (_, k) => String(vars[k]));

test("the rule that lets a recording go tonight is said with its number, one of it too", () => {
  const says = (why: CleanupEntry["why"], limit: number, lang: Locale = "en-GB") => cleanupReason({ why, limit }, t, lang);
  assert.deepEqual([says("keep_days", 30), says("keep_days", 1)], ["Older than 30 days", "Older than 1 day"]);
  assert.deepEqual([says("watched_days", 14), says("watched_days", 1)], ["Watched over 14 days ago", "Watched over 1 day ago"]);
  assert.deepEqual([says("keep_last", 10), says("keep_last", 1)], ["Not among the newest 10", "Not the newest"]);
  assert.deepEqual([says("max_gb", 1500.5), says("max_gb", 1500.5, "de")], ["Over the limit of 1,500.5 GB", "Over the limit of 1.500,5 GB"]);
});

test("today and yesterday are lowercase inside a sentence, other days keep their capital", () => {
  const noon = new Date().setHours(12, 0, 0, 0) / 1000; // a day back from noon is yesterday even across a DST change
  const label = (daysAgo: number, midSentence: boolean) => dayLabel(noon - daysAgo * 86_400, t, "en-GB", midSentence);
  assert.deepEqual([label(0, false), label(0, true), label(1, true)], ["Today", "today", "yesterday"]);
  assert.match(label(3, true), /^[A-Z]/);
});

test("the Library's headings are today, yesterday, the last week, then months, with the year once it's another one", () => {
  const noon = new Date().setHours(12, 0, 0, 0) / 1000;
  const label = (daysAgo: number) => periodLabel(noon - daysAgo * 86_400, t, "en-GB");
  assert.deepEqual(label(0), { day: true, label: "Today" });
  assert.deepEqual(label(1), { day: true, label: "Yesterday" });
  for (const days of [2, 6]) assert.deepEqual(label(days), { day: false, label: "Last 7 days" });
  const week = new Date((noon - 7 * 86_400) * 1000);
  const lastYear = week.getFullYear() < new Date().getFullYear();
  assert.deepEqual(label(7), { day: false, label: week.toLocaleDateString("en-GB", { month: "long", year: lastYear ? "numeric" : undefined }) });
  assert.deepEqual(periodLabel(new Date(2020, 10, 8).getTime() / 1000, t, "en-GB"), { day: false, label: "November 2020" });
});

test("a time of day is the short form of the UI's language", () => {
  const at = new Date(2026, 10, 8, 21, 10).getTime() / 1000;
  assert.equal(timeOfDay(at, "en-GB"), "21:10");
  assert.equal(timeOfDay(at, "de"), "21:10");
});

test("tells a link to a past stream from a link to a channel", () => {
  for (const link of [
    "https://www.twitch.tv/videos/2923224397",
    "twitch.tv/videos/2923224397?t=1h2m",
    " http://m.twitch.tv/videos/1/ ",
    "https://kick.com/xqc/videos/b054e4a9-f252-4a42-95b9-deeaf14ecc9b",
    "www.kick.com/xQc/videos/B054E4A9-F252-4A42-95B9-DEEAF14ECC9B#x",
  ])
    assert.ok(isVodLink(link), link);
  for (const link of [
    "https://www.twitch.tv/vexaplays",
    "https://www.twitch.tv/vexaplays/videos",
    "https://twitch.tv.evil.com/videos/1",
    "https://www.twitch.tv/videos/12ab",
    "https://kick.com/xqc",
    "https://kick.com/xqc/videos/not-a-uuid",
    "vexaplays",
    "",
  ])
    assert.ok(!isVodLink(link), link);
});

test("each of several disks with recordings is called by the folders on it, as short as tells them apart", () => {
  const disk = (...folders: string[]) => ({ kind: "download", folders });
  const archive = { kind: "archive", folders: ["/mnt/archive"] };
  assert.deepEqual(diskNames([disk("/recordings", "/recordings/YouTube/"), disk("D:\\Aufnahmen\\Kick"), archive]), [
    "recordings, YouTube",
    "Kick",
    null,
  ]);
  // two disks with a folder of the same name: the folder above it says which
  assert.deepEqual(diskNames([disk("/mnt/disk1/tapedeck"), disk("/mnt/disk2/tapedeck")]), ["disk1/tapedeck", "disk2/tapedeck"]);
  // the only disk with recordings needs no name
  assert.deepEqual(diskNames([disk("/recordings"), archive]), [null, null]);
});

test("a failed recording says why in a sentence, a failed VOD download in the server's own", () => {
  assert.equal(failureSummary("ffmpeg remux failed: No space left on device", t), "Converting to MP4 failed. The recorded parts are kept.");
  // after a note of the capture's
  assert.equal(
    failureSummary("the capture was restarted\n\nffmpeg remux failed: the video isn't on the disk: Access is denied", t),
    "Converting to MP4 failed. The recorded parts are kept.",
  );
  assert.equal(failureSummary("the capture was restarted\n\nConverting was stopped; the parts are kept", t), "Converting was stopped; the parts are kept");
  assert.equal(failureSummary("The download was stopped: the disk is almost full", t), "The download was stopped: the disk is almost full");
  assert.equal(failureSummary("The VOD download failed: error: Unable to open URL", t), "The VOD download failed: error: Unable to open URL");
  assert.equal(failureSummary("exit code 1", t), "The recording stopped with an error");
  assert.equal(failureSummary(null, t), "The recording stopped with an error");
});

test("finds the sample nearest to a moment", () => {
  const points: [number, number][] = [[0, 10], [60, 30], [120, 20]];
  assert.deepEqual([nearest(points, -5), nearest(points, 80), nearest(points, 500)], [[0, 10], [60, 30], [120, 20]]);
});

test("finds a moment of the stream in the video, which leaves out unfilled gaps", () => {
  const gaps: Gap[] = [
    { from: -60, to: 0, cause: "head", held: null, filled: false, at: 0 }, // before the recording: not in it either way
    { from: 100, to: 200, cause: "interrupted", held: null, filled: false, at: 100 },
    { from: 300, to: 400, cause: "interrupted", held: null, filled: true, at: 200 },
  ];
  assert.deepEqual([50, 150, 500].map((secs) => inVideo(secs, gaps)), [50, 100, 400]);
});

test("finds a moment of the video again once gaps before it were filled in", () => {
  const gap = (from: number, to: number, at: number, filled = false): Gap => ({ from, to, cause: "interrupted", held: null, filled, at });
  const before = { started_at: 1000, gaps: [gap(-60, 0, 0), gap(100, 200, 100), gap(300, 400, 200)] };
  // the missed start is there now, which moved the recording's start, and the first of the two cuts
  const now = { started_at: 940, gaps: [gap(0, 60, 0, true), gap(160, 260, 160, true), gap(360, 460, 360)] };
  assert.deepEqual([50, 150, 250].map((secs) => movedTo(secs, before, now)), [110, 310, 410]);
  assert.deepEqual([50.25, 100, 250].map((secs) => movedTo(secs, before, before)), [50.25, 100, 250]);
});

test("formats lengths, clock times and sizes", () => {
  assert.deepEqual([duration(42), duration(125), duration(3600), duration(5400)], ["42s", "2m 5s", "1h", "1h 30m"]);
  assert.deepEqual([clock(5), clock(65), clock(3725)], ["0:05", "1:05", "1:02:05"]);
  assert.deepEqual([size(512, "en-GB"), size(1536, "en-GB"), size(5 * 1024 ** 3, "en-GB")], ["512\u00a0B", "1.5\u00a0KB", "5.0\u00a0GB"]); // never broken apart
  // in the reader's way of writing numbers, and a four-digit number without a separator, as beside a unit
  assert.deepEqual([size(1536, "de"), size(1000.5 * 1024, "de")], ["1,5\u00a0KB", "1000,5\u00a0KB"]);
  assert.deepEqual([usd(0.25, "en-GB"), usd(0.25, "de").replace("\u00a0", " "), usd(0.0125, "en-GB", 3)], ["$0.25", "0,25 $", "$0.013"]);
});

test("says what a transcode changed, the resolution only where it did", () => {
  const tc = (original_resolution: string | null) => ({ encoder: "libx265", args: "-crf 26", original_bytes: 5 * 1024 ** 3, original_resolution });
  const now: { bytes: number; resolution: string | null } = { bytes: 1024 ** 3, resolution: "1080p30" };
  const text = (before: string | null, after = now) => transcodeText(tc(before), after, t, "en-GB").replaceAll("\u00a0", " ");
  assert.equal(text("1080p60"), "Transcoded with libx265 (-crf 26): 1080p60 \u2192 1080p30 \u00b7 5.0 GB \u2192 1.0 GB");
  assert.equal(text("1080p30"), "Transcoded with libx265 (-crf 26): 5.0 GB \u2192 1.0 GB");
  assert.equal(text(null), "Transcoded with libx265 (-crf 26): 5.0 GB \u2192 1.0 GB"); // from before it was kept
  assert.equal(text("1080p60", { ...now, resolution: null }), "Transcoded with libx265 (-crf 26): 5.0 GB \u2192 1.0 GB");
});

test("reads a Google Takeout subscriptions file in any language", () => {
  const csv = [
    "Kanal-ID,Kanal-URL,Kanaltitel",
    "UCSJ4gkVC6NrvII8umztf0Ow,http://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow,Lofi Girl",
    'UC1DCedRgGHBdm81E1llLhOQ,http://www.youtube.com/channel/UC1DCedRgGHBdm81E1llLhOQ,"Pekora, ""usagi"""',
    "",
  ].join("\r\n");
  assert.deepEqual(parseTakeout(csv), [
    { login: "yt:UCSJ4gkVC6NrvII8umztf0Ow", name: "Lofi Girl" },
    { login: "yt:UC1DCedRgGHBdm81E1llLhOQ", name: 'Pekora, "usagi"' },
  ]);
  assert.deepEqual(parseTakeout("not,a,takeout"), []);
});

test("describes recording plans", () => {
  const plan = (p: Partial<Plan>): Plan => ({ dates: [], weekly: null, monthly: null, ...p });
  assert.equal(describePlan(plan({ weekly: { weekdays: [4, 1], every: 1, start: "2026-11-02" } }), t, "en-GB"), "Every Mon, Thu");
  assert.equal(
    describePlan(plan({ weekly: { weekdays: [6], every: 2, start: "2026-11-02" }, monthly: { weekdays: [6], nth: [-1, 1] }, announced: true }), t, "en-GB"),
    "Every 2 weeks: Sat · 1st, last Sat of the month · Announced streams",
  );
  assert.equal(describePlan(plan({ dates: ["2026-11-03", "2026-11-01"] }), t, "en-GB"), "1 Nov, 3 Nov");
  assert.equal(describePlan(plan({ dates: ["2026-11-01", "2026-11-02", "2026-11-03", "2026-11-04"] }), t, "en-GB"), "4 dates");
});

test("reads the server's activity and error texts back into their templates, to translate them", () => {
  const marked = (text: string, vars: Record<string, string | number> = {}) => `[${t(text, vars)}]`;
  assert.deepEqual(
    [
      "Vexa: recording failed. error: 403: Forbidden",
      "Vexa: recording failed. No data recorded",
      "Lo: Fi: \"Live: 24/7 (radio)\" is no longer available on YouTube; this recording is the only copy",
      "3 recordings moved to the archive folder",
      "1 recording couldn't be moved to the archive folder: No space left on device (os error 28)",
      "Vexa went live, recording started",
      "Other sites can't be twins",
      "yt-dlp can't record this address",
      "Example News is a finished video, not a live stream: saved once, schedule removed",
      "Example News looks like a finished video: saved, and nothing more is recorded until its site goes offline",
      "Example News: the stream is over but its site still shows it, so nothing more is recorded until it goes offline",
      "yt-dlp was still busy after 120 s",
      "Something new",
    ].map((text) => serverText(text, marked)),
    [
      "[Vexa: recording failed. error: 403: Forbidden]",
      "[Vexa: recording failed. [No data recorded]]",
      "[Lo: Fi: \"Live: 24/7 (radio)\" is no longer available on YouTube; this recording is the only copy]",
      "[3 recordings moved to the archive folder]",
      "[1 recording couldn't be moved to the archive folder: No space left on device (os error 28)]",
      "[Vexa went live, recording started]",
      "[Other sites can't be twins]",
      "[yt-dlp can't record this address]",
      "[Example News is a finished video, not a live stream: saved once, schedule removed]",
      "[Example News looks like a finished video: saved, and nothing more is recorded until its site goes offline]",
      "[Example News: the stream is over but its site still shows it, so nothing more is recorded until it goes offline]",
      "[yt-dlp was still busy after 120 s]",
      "Something new",
    ],
  );
});

test("a number in a server's text has the reader's decimal point", () => {
  const german = (text: string, vars?: Record<string, string | number>) => (text === "." ? "," : t(text, vars));
  assert.equal(serverText("Vexa: transcoded with hevc_qsv (-q 1.5), 6.4 GB saved", german), "Vexa: transcoded with hevc_qsv (-q 1.5), 6,4 GB saved");
  assert.equal(serverText("The cut file is 59.6 s long instead of 60.0 s; the original stays", german), "The cut file is 59,6 s long instead of 60,0 s; the original stays");
});

test("a stream counts from when it went live, a video only what it has", () => {
  // went live 30 min before the recording began, recorded 20 min with a 2 min gap
  const late = { started_at: 1800, stream_started_at: 0, missing: 120 };
  assert.deepEqual([lengthSecs(late, 3000, false), lengthSecs(late, 3000, true)], [3000, 1080]);
  // without a start to trust, the stream counts from the recording's start
  assert.equal(lengthSecs({ ...late, stream_started_at: null }, 3000, false), 1200);
  assert.equal(lengthSecs(late, 1000, true), 0);
  // nothing captured since 2700: the video so far ends there, the stream goes on
  const idle = { ...late, live: { idle_since: 2700 } };
  assert.deepEqual([lengthSecs(idle, 3000, false), lengthSecs(idle, 3000, true)], [3000, 780]);
  assert.equal(lengthSecs({ ...late, live: { idle_since: null } }, 3000, true), 1080);
});

test("a clip is outside a video that was cut before its end or after its start", () => {
  const video = { started_at: 1000, ended_at: 1120, stream_started_at: 0, missing: 20 }; // 100 s
  const outside = (start: number, end: number) => clipOutside({ start, end }, video);
  assert.deepEqual([outside(0, 100), outside(90, 101.5), outside(-0.5, 10), outside(-30, -15), outside(90, 110)], [false, false, true, true, true]);
  assert.equal(clipOutside({ start: 90, end: 110 }, { ...video, ended_at: null }), false);
});

test("the viewer line is dashed across a stretch without counts", () => {
  // a count a minute, then none for ten minutes
  const line = viewerLine([[0, 10], [60, 20], [120, 20], [720, 10], [780, 20]], 1000);
  assert.equal(line.solid, "M0,22L6,4L12,4M72,22L78,4");
  assert.equal(line.dashed, "M12,4L72,22");
  assert.deepEqual(viewerLine([[0, 5], [60, 5]], 60), { solid: "M0,4L100,4", dashed: "" });
  // two steps, one of them an hour: the shorter one is the usual
  assert.equal(viewerLine([[0, 5], [60, 5], [3600, 5]], 3600).dashed, "M1.6666666666666667,4L100,4");
  assert.equal(usualStep([[0, 1], [0, 2], [0, 3], [60, 4]]), 60, "samples in the same second don't count");
});

test("puts the viewer marker on the nearest count, or within a gap on the pointer", () => {
  const viewers: [number, number][] = [[0, 10], [60, 20], [130, 30], [500, 40]];
  const gaps = [{ from: 100, to: 450, cause: "interrupted", held: null, filled: false, at: 100 }] as Gap[];
  assert.deepEqual(viewerSpot(viewers, gaps, 70), { gap: undefined, sample: [60, 20], at: 60 }, "outside a gap, counts within it don't count");
  assert.deepEqual(viewerSpot(viewers, gaps, 120), { gap: gaps[0], sample: [130, 30], at: 120 });
  assert.deepEqual(viewerSpot(viewers, gaps, 300), { gap: gaps[0], sample: null, at: 300 }, "no count about then");
  assert.equal(viewerSpot([[0, 5]], [], 0).at, undefined, "no graph, no marker");
});

test("finds a frame on the preview sheets: one every 10 s, 100 to a sheet", () => {
  assert.deepEqual(previewSpot(0), { sheet: 1, col: 0, row: 0 });
  assert.deepEqual(previewSpot(125), { sheet: 1, col: 2, row: 1 });
  assert.deepEqual(previewSpot(1005), { sheet: 2, col: 0, row: 0 });
  // the last column and row sit at the sheet's far edge, whatever the box's size
  // the URL carries when the sheets were made, so a sheet made again isn't taken from the cache
  assert.deepEqual(previewBackground("/history/7", 1700000000, 1990), {
    backgroundImage: "url(/api/history/7/previews/2?v=1700000000)",
    backgroundSize: "1000% 1000%",
    backgroundPosition: "100% 100%",
  });
});

test("preview sheets load nearest first", () => {
  assert.deepEqual(sheetOrder(3, 5), [3, 2, 4, 1, 5]);
  assert.deepEqual(sheetOrder(1, 3), [1, 2, 3]);
  assert.deepEqual(sheetOrder(9, 2), [2, 1]); // a position past the sheets made so far starts at the last one
  assert.deepEqual(sheetOrder(1, 0), []);
});

test("each line of a chat has a key of its own, also when someone writes twice in the same second", () => {
  const line = (t: number, user: string) => ({ t, user });
  const keys = chatKeys([line(5000, "oslo"), line(5000, "oslo"), line(5000, "emi"), line(6000, "oslo"), line(5000, "1:oslo")]);
  assert.equal(new Set(keys).size, 5);
  // a line keeps its key as others come after it
  assert.deepEqual(chatKeys([line(5000, "oslo"), line(5000, "oslo")]), keys.slice(0, 2));
});

test("spreads a card's preview over the video, as far as its sheets go", () => {
  assert.deepEqual(previewMoments(800, 1, 4), [100, 300, 500, 700]);
  // six hours, but only the first two sheets are made yet
  assert.deepEqual(previewMoments(21600, 2, 2), [500, 1500]);
});

test("the login only sends the browser on to a page of this app", () => {
  const origin = "http://192.168.1.5:8080";
  assert.equal(loginTarget("/library?q=x#top", origin), "/library?q=x#top");
  assert.equal(loginTarget(null, origin), "/");
  // a browser reads `/\host` and `/<tab>/host` as another site
  const elsewhere = ["//evil.example", "/\\evil.example", "/\t/evil.example", "https://evil.example/", "javascript:alert(1)", "http://[x"];
  // and so it does what is left of these once their dots are resolved, or without this app's address
  elsewhere.push("/.//evil.example/x", "/a/..//evil.example", `${origin}//evil.example`);
  // nor back to the login, which sends on whoever is logged in
  elsewhere.push("/login", "/login?next=%2Flogin", "/login.html");
  for (const next of elsewhere) {
    assert.equal(loginTarget(next, origin), "/", next);
  }
});
