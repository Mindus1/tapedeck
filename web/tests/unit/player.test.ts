// The player's pure helpers: keys, speeds, frames and what it hands to mpv. Run by Node itself: `pnpm test`.
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  castSource,
  fieldKeeps,
  fps,
  LIVE_EDGE,
  LIVE_SETTLE,
  LIVE_TARGET,
  LIVE_TARGET_MAX,
  liveRate,
  liveTargetAfterStall,
  liveTargetSettled,
  runtimeOffset,
  streamRuntime,
  frameStep,
  m3u,
  markNear,
  maxVolume,
  mpvCommand,
  mpvHandlerUrl,
  nextSpeed,
  pictureBehind,
  playingFrom,
  reachable,
  screenshotName,
  SHORTCUTS,
  shortcutFor,
  typesText,
  startOf,
  stepTo,
  volumeLevel,
  wheelSteps,
  withOpenEnd,
} from "../../app/_lib/player.ts";

test("the buffered range shown is the one playback is in, not Chromium's guesses or earlier seeks", () => {
  // after a seek to 1:00 of a video whose bitrate drops: really 60–82, guessed 361–524, left over 0–12
  const ranges: [number, number][] = [[0, 12], [60, 82], [361, 524]];
  assert.deepEqual(playingFrom(ranges, 80), [60, 82]);
  assert.deepEqual(playingFrom(ranges, 60), [60, 82]);
  assert.equal(playingFrom(ranges, 30), null);
  assert.equal(playingFrom([], 0), null);
  // where an HLS part starts, the audio and video buffers leave a hole hls.js plays over
  assert.deepEqual(playingFrom([[100, 130], [130.08, 190], [400, 420]], 120), [100, 190]);
  // hls.js buffers a running recording from its first segment's 0.1 s on, before playback has left 0
  assert.deepEqual(playingFrom([[0.1, 30.2]], 0), [0.1, 30.2]);
});

test("each key does one thing, Caps Lock aside, and Shift only matters with the arrows and H", () => {
  const keys = Object.values(SHORTCUTS).flat();
  assert.equal(new Set(keys).size, keys.length);
  assert.equal(shortcutFor(" ", false), "play");
  assert.equal(shortcutFor("K", true), "play");
  assert.equal(shortcutFor("ArrowLeft", false), "back5");
  assert.equal(shortcutFor("ArrowLeft", true), "back1");
  assert.equal(shortcutFor("?", true), "help");
  assert.equal(shortcutFor("}", true), "doubleSpeed");
  assert.equal(shortcutFor("7", false), "jump");
  assert.equal(shortcutFor("9", false), "quieter");
  assert.equal(shortcutFor("x", false), null);
  // Shift picks a letter's other shortcut where it has one
  assert.equal(shortcutFor("h", false), "nextHighlight");
  assert.equal(shortcutFor("H", true), "previousHighlight");
  assert.equal(shortcutFor("b", false), "bookmark");
});

test("a text field keeps every key, the volume slider only the ones that move it", () => {
  assert.deepEqual([" ", "f", "ArrowLeft"].map((key) => fieldKeeps(false, key)), [true, true, true]);
  assert.deepEqual([" ", "f", "m", "ArrowLeft", "ArrowUp", "Home"].map((key) => fieldKeeps(true, key)), [false, false, false, true, true, true]);
});

test("the mark near the pointer is the closest one within reach", () => {
  const marks = [{ at: 10 }, { at: 50 }];
  assert.equal(markNear(marks, 12, 3), 0);
  assert.equal(markNear(marks, 30, 3), -1);
  assert.equal(markNear(marks, 48, 3), 1);
  assert.equal(markNear([], 12, 3), -1);
});

test("a step between chapters or highlights goes on to the next, and back like a CD player", () => {
  const starts = [10, 50, 90];
  assert.equal(stepTo(starts, 50, 1), 90);
  assert.equal(stepTo(starts, 95, 1), undefined);
  assert.equal(stepTo(starts, 55, -1), 50);
  // just after a start, back goes to the one before
  assert.equal(stepTo(starts, 51, -1), 10);
  assert.equal(stepTo(starts, 5, -1), undefined);
});

test("speeds go in mpv's steps and stay where browsers keep the sound", () => {
  assert.equal(nextSpeed(1, "faster"), 1.1);
  assert.equal(nextSpeed(1.1, "slower"), 1);
  assert.equal(nextSpeed(3, "double"), 4);
  assert.equal(nextSpeed(0.3, "half"), 0.25);
  assert.equal(nextSpeed(2.5, "normal"), 1);
});

test("the volume stays within 0–130% in whole percents, or 100% without the boost, and the wheel makes a step a notch", () => {
  assert.equal(volumeLevel(1.333, maxVolume(true)), 1.3);
  assert.equal(volumeLevel(-0.05, maxVolume(true)), 0);
  assert.equal(volumeLevel(0.1 + 0.2, maxVolume(true)), 0.3);
  assert.equal(volumeLevel(1.05, maxVolume(false)), 1);
  assert.equal(volumeLevel(0.95, maxVolume(false)), 0.95);
  assert.deepEqual(wheelSteps(0, 100), { steps: 1, kept: 0 });
  assert.deepEqual(wheelSteps(0, -250), { steps: -2, kept: -50 });
  // a trackpad's small deltas add up
  assert.deepEqual(wheelSteps(90, 30), { steps: 1, kept: 20 });
  // a turn the other way starts over
  assert.equal(wheelSteps(90, -30).kept, -30);
});

test("a frame step lands in the middle of the next or previous frame", () => {
  assert.equal(fps("1080p60"), 60);
  assert.equal(fps("720p"), 30);
  assert.equal(fps(null), 30);
  assert.equal(frameStep(1, 30, 1), 31.5 / 30);
  assert.equal(frameStep(31.5 / 30, 30, -1), 30.5 / 30);
  assert.equal(frameStep(0, 30, -1), 0);
});

test("back from a hidden tab, only a picture behind its sound gets a seek", () => {
  assert.equal(pictureBehind(100, 99.7, 20_000), true);
  // in sync: a frame shows a little before the clock moves on, and that is no reason to stutter
  assert.equal(pictureBehind(100, 99.98, 20_000), false);
  assert.equal(pictureBehind(100, 99.9, 20_000), false);
  assert.equal(pictureBehind(100, 99.85, 500), true);
  // a browser that can't say: a seek only after long enough away
  assert.equal(pictureBehind(100, null, 30_000), true);
  assert.equal(pictureBehind(100, null, 2000), false);
});

test("the mpv command keeps a streamer's title away from the shell", () => {
  const source = {
    media: "http://nas:8080/api/play/abc/media",
    start: 61.9,
    title: 'Boss rush $(rm -rf ~) `x` "100%" !! ünïcode 🎉',
    subtitles: { url: "http://nas:8080/api/play/abc/subtitles.vtt", on: false },
  };
  assert.equal(
    mpvCommand(source),
    'mpv --start=61 --force-media-title="Boss rush (rm -rf ) x 100 ünïcode" --sub-file="http://nas:8080/api/play/abc/subtitles.vtt" --sub-visibility=no "http://nas:8080/api/play/abc/media"',
  );
  assert.equal(mpvCommand({ ...source, title: "Chill", subtitles: undefined }), 'mpv --start=61 --force-media-title="Chill" "http://nas:8080/api/play/abc/media"');
});

test("mpv-handler gets URL-safe base64 of the UTF-8 text, and subtitles only while they are on", () => {
  const decode = (b64: string) => new TextDecoder().decode(Uint8Array.from(atob(b64.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0)));
  const url = mpvHandlerUrl({ media: "http://nas/api/play/a?b", start: 5, title: "Größe ✓", subtitles: { url: "http://nas/s.vtt", on: true } });
  const [, media, query] = url.match(/^mpv-handler:\/\/play\/([\w-]+)\/\?(.*)$/)!;
  const params = new URLSearchParams(query);
  assert.deepEqual([decode(media), params.get("startat"), decode(params.get("v_title")!), decode(params.get("subfile")!)], ["http://nas/api/play/a?b", "5", "Größe ✓", "http://nas/s.vtt"]);
  assert.ok(!mpvHandlerUrl({ media: "m", start: 0, title: "t", subtitles: { url: "s", on: false } }).includes("subfile"));
});

test("a device cast to gets the play link's address, which only a network address reaches", () => {
  assert.equal(castSource("http://nas:8080", "abc", false), "http://nas:8080/api/play/abc/media");
  assert.equal(castSource("http://nas:8080", "abc", true), "http://nas:8080/api/play/abc/live.m3u8");
  for (const host of ["localhost", "127.0.0.1", "::1", "[::1]", "app.localhost", "127.0.1.1", "127.255.255.254", "0.0.0.0"])
    assert.equal(reachable(host), false, host);
  for (const host of ["nas", "192.168.1.5", "10.0.0.0", "127.example.com", "notlocalhost", "tapedeck.example.com"]) assert.equal(reachable(host), true, host);
});

test("a playlist and a screenshot are named after the recording", () => {
  assert.equal(m3u("Two\nlines", "http://nas/m"), "#EXTM3U\n#EXTINF:-1,Two lines\nhttp://nas/m\n");
  assert.equal(screenshotName("/rec/Vexa/Vexa_2026-11-08.mp4", "1:02:03"), "Vexa_2026-11-08_1-02-03.png");
  assert.equal(screenshotName("C:\\rec\\a.ts", "0:05"), "a_0-05.png");
  assert.equal(screenshotName(null, "0:05"), "tapedeck_0-05.png");
});

test("a live recording catches up a little when it lags, and leaves the archive alone", () => {
  assert.equal(liveRate(2.6, 2, 1), 1.05);
  assert.equal(liveRate(2.1, 2, 1.05), 1.05); // close, but not there yet: it keeps going
  assert.equal(liveRate(2.1, 2, 1), 1);
  assert.equal(liveRate(2, 2, 1.05), 1);
  assert.equal(liveRate(LIVE_EDGE + 1, 2, 1.05), 1); // watching what was recorded
});

test("the live target backs off where playback runs out, and comes closer once it doesn't", () => {
  assert.equal(liveTargetAfterStall(LIVE_TARGET), LIVE_TARGET + 1);
  assert.equal(liveTargetAfterStall(LIVE_TARGET_MAX), LIVE_TARGET_MAX);
  assert.equal(liveTargetSettled(4, LIVE_SETTLE + 1), 3);
  assert.equal(liveTargetSettled(4, LIVE_SETTLE - 1), 4); // not yet
  assert.equal(liveTargetSettled(2.5, LIVE_SETTLE + 1), LIVE_TARGET); // never closer than it starts
  assert.equal(liveTargetSettled(LIVE_TARGET, LIVE_SETTLE + 1), LIVE_TARGET);
});

test("the keys that type something can be told from those that don't", () => {
  for (const key of [" ", "k", "Shift+h", "?", "9"]) assert.ok(typesText(key), key);
  for (const key of ["ArrowLeft", "Shift+ArrowLeft", "Home", "Escape", "Backspace"]) assert.ok(!typesText(key), key);
});

test("an address's ?t= is a moment a video can have", () => {
  assert.equal(startOf(null), null);
  assert.deepEqual(["0", "90", "4.5", "-30", "Infinity", "soon", ""].map(startOf), [0, 90, 4.5, 0, 0, 0, 0]);
});

test("a running recording's last chapter has no end yet", () => {
  const chapters = [{ start: 0, end: 300, title: "Just Chatting" }, { start: 300, end: 420, title: "Valheim" }];
  assert.deepEqual(withOpenEnd(chapters), [chapters[0], { start: 300, end: Infinity, title: "Valheim" }]);
  assert.deepEqual(withOpenEnd([]), []);
});

test("the live clock runs with the video: its offset is taken once, and again after a gap", () => {
  // joined 600 s into the stream, with 590 s of video recorded
  const offset = runtimeOffset(null, 1000, 590, 400);
  assert.equal(offset, 10);
  assert.equal(streamRuntime(588, offset), 598);
  // new video comes in parts and segments while the wall clock ticks on its own: the clock doesn't jump with either
  assert.equal(runtimeOffset(offset, 1000.9, 590.3, 400), offset);
  assert.equal(runtimeOffset(offset, 1003, 596, 400), offset);
  // the stream went on after a minute without video: the wall clock moved on, the video's time didn't
  assert.equal(runtimeOffset(offset, 1070, 600, 400), 70);
  assert.equal(streamRuntime(0, -5), 0); // nothing runs before the stream's start
});
