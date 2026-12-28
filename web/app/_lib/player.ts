// The player's pure side: its keys, volume and speed steps, frame steps and what it hands to mpv. Imports nothing but
// types, so `node --test` loads it as it is.

// The keys of each shortcut, as KeyboardEvent.key with letters in lowercase; mpv's where they don't clash with
// the browser's habits. One table for the keyboard and the help that lists it.
export const SHORTCUTS = {
  play: [" ", "k", "p"],
  back5: ["ArrowLeft"],
  forward5: ["ArrowRight"],
  back1: ["Shift+ArrowLeft"],
  forward1: ["Shift+ArrowRight"],
  forward60: ["ArrowUp"],
  back60: ["ArrowDown"],
  back10: ["j"],
  forward10: ["l"],
  quieter: ["9"],
  louder: ["0"],
  mute: ["m"],
  slower: ["["],
  faster: ["]"],
  halfSpeed: ["{"],
  doubleSpeed: ["}"],
  normalSpeed: ["Backspace"],
  frameBack: [","],
  frameForward: ["."],
  previousChapter: ["PageUp"],
  nextChapter: ["PageDown"],
  nextHighlight: ["h"],
  previousHighlight: ["Shift+h"],
  fullscreen: ["f"],
  theater: ["t"],
  leave: ["Escape"],
  subtitles: ["v", "c"],
  screenshot: ["s"],
  clip: ["a"],
  bookmark: ["b"],
  start: ["Home"],
  end: ["End"],
  jump: ["1", "2", "3", "4", "5", "6", "7", "8"],
  help: ["?"],
} as const;

export type Shortcut = keyof typeof SHORTCUTS;

const BY_KEY = new Map<string, Shortcut>(
  Object.entries(SHORTCUTS).flatMap(([name, keys]) => keys.map((key): [string, Shortcut] => [key, name as Shortcut])),
);

const SLIDER_KEYS = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"];

// Whether the focused field keeps a key to itself: whatever is typed into it, and on a slider (the volume) only the
// keys that move it, so Space or F still reach the player after the volume was set.
export function fieldKeeps(slider: boolean, key: string): boolean {
  return !slider || SLIDER_KEYS.includes(key);
}

// What a key press does. Shift counts with the arrows and with a letter that has a shortcut of its own with it; with
// any other key it only makes the character (? and {).
export function shortcutFor(key: string, shift: boolean): Shortcut | null {
  const name = key.length === 1 ? key.toLowerCase() : key;
  const shifted = shift && (key.length === 1 || key.startsWith("Arrow")) ? BY_KEY.get(`Shift+${name}`) : undefined;
  return shifted ?? BY_KEY.get(name) ?? null;
}

// Whether a key (as SHORTCUTS writes it) is one that types a character, Space included.
export const typesText = (key: string) => key.replace("Shift+", "").length === 1;

// Where a step between `starts` (chapters, highlights) goes from `at`: on to the next one, or back to the one before;
// back from just after a start goes to the one before that, as on a CD player.
export const stepTo = (starts: number[], at: number, direction: 1 | -1) =>
  direction < 0 ? starts.filter((s) => s < at - 2).at(-1) : starts.find((s) => s > at + 0.5);

// The mark closest to `at` and at most `within` seconds away, or -1.
export function markNear(marks: { at: number }[], at: number, within: number) {
  let best = -1;
  marks.forEach((m, i) => {
    if (Math.abs(m.at - at) <= within && (best < 0 || Math.abs(m.at - at) < Math.abs(marks[best].at - at))) best = i;
  });
  return best;
}

export type SpeedStep = "slower" | "faster" | "half" | "double" | "normal";
const FACTOR = { slower: 1 / 1.1, faster: 1.1, half: 0.5, double: 2 };

// mpv's steps, kept to 0.25–4×, where browsers still play the sound.
export const nextSpeed = (speed: number, step: SpeedStep) =>
  step === "normal" ? 1 : Math.min(4, Math.max(0.25, Math.round(speed * FACTOR[step] * 100) / 100));

// The most the player plays at: 130%, or 100% where the viewer turned that off under Appearance.
export const maxVolume = (boost: boolean) => (boost ? 1.3 : 1);

// A volume as the slider and the steps set it: 0 to `max`, in whole percents.
export const volumeLevel = (volume: number, max: number) => Math.round(Math.min(max, Math.max(0, volume)) * 100) / 100;

// The volume steps a turn of the wheel by `pixels` makes, one per notch (about 100 px), and what it keeps towards the
// next: a trackpad's many small deltas add up to the same, and a turn the other way starts over.
export function wheelSteps(kept: number, pixels: number) {
  const total = (Math.sign(pixels) === Math.sign(kept) ? kept : 0) + pixels;
  const steps = Math.trunc(total / 100);
  return { steps, kept: total - steps * 100 };
}

// Frames per second of a resolution like "1080p60"; 30 where it doesn't say.
export const fps = (resolution: string | null) => Number(resolution?.match(/p(\d+)$/)?.[1]) || 30;

// The middle of the frame next to the one at `secs`, so a seek lands on that frame whatever the rounding.
export const frameStep = (secs: number, perSecond: number, direction: 1 | -1) =>
  Math.max(0, (Math.floor(secs * perSecond + 1e-6) + direction + 0.5) / perSecond);

// Whether a video that went on playing in a hidden tab needs a seek to where its sound is (`currentTime`) once the tab
// is back: Chromium turns a hidden tab's video track off and, back, decodes from the last keyframe, which a heavy file
// may never catch up from. `frameTime` is the media time of a frame shown since; null where the browser can't say
// (no requestVideoFrameCallback), and then only a tab hidden long enough to have lost its picture gets the seek.
export const pictureBehind = (currentTime: number, frameTime: number | null, hiddenMs: number) =>
  frameTime == null ? hiddenMs > 5000 : currentTime - frameTime > 0.1;

// A title that is safe inside double quotes in any shell: no $( ), backticks, ! or %, nothing to escape.
const safeTitle = (title: string) =>
  title
    .replace(/[^\p{L}\p{N}\p{M} .,:;'()[\]#+&@?_/-]/gu, "")
    .replace(/ +/g, " ")
    .trim();

export type MpvSource = { media: string; start: number; title: string; subtitles?: { url: string; on: boolean } };

export function mpvCommand({ media, start, title, subtitles }: MpvSource) {
  const args = ["mpv", `--start=${Math.floor(start)}`, `--force-media-title="${safeTitle(title)}"`];
  if (subtitles) args.push(`--sub-file="${subtitles.url}"`, ...(subtitles.on ? [] : ["--sub-visibility=no"]));
  return [...args, `"${media}"`].join(" ");
}

// URL-safe base64 of the UTF-8 text, without padding, as mpv-handler decodes it.
const base64url = (text: string) =>
  btoa(String.fromCharCode(...new TextEncoder().encode(text)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

// A link for mpv-handler (github.com/akiirui/mpv-handler), as its src/protocol.rs parses it. It has no flag
// for hidden subtitles, so they only come along while they are on.
export const mpvHandlerUrl = ({ media, start, title, subtitles }: MpvSource) =>
  `mpv-handler://play/${base64url(media)}/?startat=${Math.floor(start)}&v_title=${base64url(title)}` +
  (subtitles?.on ? `&subfile=${base64url(subtitles.url)}` : "");

// The address a device cast to fetches the recording at: a play link's, which needs no login.
export const castSource = (origin: string, token: string, live: boolean) => `${origin}/api/play/${token}/${live ? "live.m3u8" : "media"}`;

// Whether another device can reach Tapedeck at the address this page has: never at this computer's own.
export const reachable = (hostname: string) => !/^((.+\.)?localhost|127(\.\d+){3}|0\.0\.0\.0|\[?::1\]?)$/.test(hostname);

// A playlist for players that take no mpv flags (VLC, IINA, Kodi).
export const m3u = (title: string, url: string) => `#EXTM3U\n#EXTINF:-1,${title.replace(/[\r\n]+/g, " ")}\n${url}\n`;

// Of the video's buffered ranges, the one it plays from. Chromium adds ranges it guesses from byte positions at a
// constant bitrate and keeps those of earlier seeks; neither plays without waiting. Where an HLS part starts, the
// audio and video buffers can leave a hole of a fraction of a second that hls.js plays over: that counts as one, as
// does the bit before a running recording's first segment, where it waits at 0 to start.
export function playingFrom(ranges: [number, number][], at: number) {
  const joined: [number, number][] = [];
  for (const [start, end] of ranges) {
    const last = joined.at(-1);
    if (last && start - last[1] < 0.5) last[1] = Math.max(last[1], end);
    else joined.push([start, end]);
  }
  return joined.find(([start, end]) => start - 0.5 <= at && at <= end) ?? null;
}

// How far behind its newest video a running recording plays live: the server's PART-HOLD-BACK at first, a second
// more each time playback ran out there (video that comes in bursts, like YouTube's segments), up to LIVE_TARGET_MAX,
// and a second less after LIVE_SETTLE without running out.
export const LIVE_TARGET = 2;
export const LIVE_TARGET_MAX = 8;
export const LIVE_SETTLE = 30_000;
// up to this far behind counts as live; further back is watching what was recorded
export const LIVE_EDGE = 12;

// After running out at the live edge it plays a second further back, and after LIVE_SETTLE without, a second closer.
export const liveTargetAfterStall = (target: number) => Math.min(target + 1, LIVE_TARGET_MAX);
export const liveTargetSettled = (target: number, sinceStall: number) =>
  sinceStall > LIVE_SETTLE && target > LIVE_TARGET ? Math.max(LIVE_TARGET, target - 1) : target;

// The speed while live at normal speed: a little faster while it lags behind its target, normal once it's close or
// far back; in between it keeps what it has, so it doesn't flip with every frame.
export function liveRate(latency: number, target: number, rate: number) {
  if (latency >= LIVE_EDGE || latency < target + 0.05) return 1;
  return latency > target + 0.25 ? 1.05 : rate;
}

// What the live clock adds to the video's time for how long the stream has run, the newest video (`edge`) being about
// `now`. Taken once and kept, so the clock runs with the video: new video comes in steps and the wall clock ticks on
// its own, and a fresh offset each time would make the clock jump back and forth. Taken again once it is further off than
// live reaches: the stream went on after a gap, which moved the wall clock but not the video's time.
export const runtimeOffset = (kept: number | null, now: number, edge: number, streamStart: number) => {
  const fresh = now - edge - streamStart;
  return kept == null || Math.abs(fresh - kept) > LIVE_EDGE ? fresh : kept;
};

// How long the stream has run at the frame on screen.
export const streamRuntime = (time: number, offset: number) => Math.max(0, time + offset);

// A running recording's last chapter (or title) has no end yet: the server cuts it at the time it answers, and
// playback goes on past that until the page asks again.
export const withOpenEnd = <C extends { end: number }>(chapters: C[]) =>
  chapters.map((c, i) => (i === chapters.length - 1 ? { ...c, end: Infinity } : c));

// Where the watch page's ?t= starts the video, in seconds; null without one.
export const startOf = (t: string | null) => {
  const secs = Number(t);
  return t == null ? null : Number.isFinite(secs) ? Math.max(0, secs) : 0;
};

// A recording's file name without its folder and extension, to name what is saved from it.
export const fileStem = (file: string | null) => file?.split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") || "tapedeck";

// "Stream_2026-11-08_20-00-00_1-02-03.png": the recording's file name and the position, as `clock` writes it.
export const screenshotName = (file: string | null, position: string) => `${fileStem(file)}_${position.replaceAll(":", "-")}.png`;
