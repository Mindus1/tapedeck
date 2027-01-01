import type { Announced, ChatMessage, CleanupEntry, Gap, HistoryEntry, Plan, Transcode, Usual } from "./api";
import type { Locale, T } from "./i18n";

export function duration(secs: number) {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = Math.floor(secs % 60);
  if (h) return m ? `${h}h ${m}m` : `${h}h`;
  if (m) return s ? `${m}m ${s}s` : `${m}m`;
  return `${s}s`;
}

// A recording's length up to `end`: the stream's from when it went live (where known), or with `recorded`
// what the video has.
export const lengthSecs = (
  h: { started_at: number; stream_started_at: number | null; missing: number; live?: { idle_since: number | null } | null },
  end: number,
  recorded: boolean,
) =>
  // a running recording's video ends where its last part did while nothing is captured; the stream goes on
  Math.max(0, recorded ? Math.min(end, h.live?.idle_since ?? end) - h.started_at - h.missing : end - (h.stream_started_at ?? h.started_at));

// Whether a recording trimmed or split since a clip was cut no longer has the clip's range.
export const clipOutside = (
  c: { start: number; end: number },
  h: { started_at: number; ended_at: number | null; stream_started_at: number | null; missing: number },
) =>
  // the length is counted in whole seconds and can differ from the file's by a little
  c.start < 0 || (h.ended_at != null && c.end > lengthSecs(h, h.ended_at, true) + 2);

// A position in a video: "41:05", "1:02:14".
export function clock(secs: number) {
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = String(Math.floor(secs % 60)).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

// The sample nearest to `at` seconds, of `[seconds, value]` samples.
export const nearest = (points: [number, number][], at: number) =>
  points.reduce((best, p) => (Math.abs(p[0] - at) < Math.abs(best[0] - at) ? p : best));

// The usual time between two samples: their median step (the lower of two), leaving out those in the same second.
export function usualStep(points: [number, number][]) {
  const steps = points
    .slice(1)
    .map(([secs], i) => secs - points[i][0])
    .filter((step) => step > 0)
    .sort((a, b) => a - b);
  return steps[Math.floor((steps.length - 1) / 2)] ?? 0;
}

// The viewer graph's line, as SVG paths in a 100×40 box: solid from sample to sample, dashed across a stretch without
// any (two samples further apart than three of the usual steps: a gap that kept no counts, the server down).
export function viewerLine(points: [number, number][], end: number) {
  const peak = Math.max(1, ...points.map(([, n]) => n));
  const xy = ([secs, n]: [number, number]) => `${(secs / end) * 100},${40 - (n / peak) * 36}`;
  const usual = usualStep(points);
  let solid = "";
  let dashed = "";
  points.forEach((p, i) => {
    const apart = i > 0 && p[0] - points[i - 1][0] > 3 * usual;
    if (apart) dashed += `M${xy(points[i - 1])}L${xy(p)}`;
    solid += `${i === 0 || apart ? "M" : "L"}${xy(p)}`;
  });
  return { solid, dashed };
}

// Where the viewer graph's marker goes for the pointer at `secs`: within a gap it follows the pointer, with a count taken
// there about then if there is one; elsewhere it goes to the nearest count outside the gaps (none without a graph).
export function viewerSpot(viewers: [number, number][], gaps: Gap[], secs: number) {
  const gap = gaps.find((g) => secs >= g.from && secs < g.to);
  const inside = (s: number, g: Gap) => s > g.from && s < g.to;
  const counted = gap ? viewers.filter(([s]) => inside(s, gap)) : viewers.length > 1 ? viewers.filter(([s]) => !gaps.some((g) => inside(s, g))) : [];
  const closest = counted.length > 0 ? nearest(counted, secs) : null;
  const sample = closest && (!gap || Math.abs(closest[0] - secs) <= usualStep(viewers)) ? closest : null;
  return { gap, sample, at: gap ? secs : sample?.[0] };
}

// A React key for each line of a chat: its time and name, and which one of that person's lines in that moment it is. Kick
// gives whole seconds, in which people write twice, and React leaves copies of rows that share a key behind in the list.
export function chatKeys(lines: Pick<ChatMessage, "t" | "user">[]) {
  const seen = new Map<string, number>();
  return lines.map(({ t, user }) => {
    const line = `${t}:${user}`;
    const nth = seen.get(line) ?? 0;
    seen.set(line, nth + 1);
    return `${nth}:${line}`;
  });
}

// The sprite sheets library.rs makes: a frame every 10 s, 10×10 frames per sheet. A frame is 160×90, or 320×180 with
// large previews (`previews_hq`); the page places it in percent and shows it in a box of `width` × `height` either way.
export const PREVIEW = { every: 10, tiles: 10, width: 160, height: 90 };

// Where the frame at `secs` of the video is: its sheet (from 1), and its column and row on it.
export function previewSpot(secs: number) {
  const frame = Math.max(0, Math.floor(secs / PREVIEW.every));
  const perSheet = PREVIEW.tiles * PREVIEW.tiles;
  return { sheet: Math.floor(frame / perSheet) + 1, col: frame % PREVIEW.tiles, row: Math.floor((frame % perSheet) / PREVIEW.tiles) };
}

// A preview sheet's address. `from` is the recording's or the share link's path in the API, `version` the entry's
// `previews_at`, so sheets made again aren't taken from the cache.
export const previewUrl = (from: string, version: number, sheet: number) => `/api${from}/previews/${sheet}?v=${version}`;

// The frame at `secs` as a background that fills a box of any size.
export function previewBackground(from: string, version: number, secs: number) {
  const { sheet, col, row } = previewSpot(secs);
  const last = PREVIEW.tiles - 1;
  return {
    backgroundImage: `url(${previewUrl(from, version, sheet)})`,
    backgroundSize: `${PREVIEW.tiles * 100}% ${PREVIEW.tiles * 100}%`,
    backgroundPosition: `${(col / last) * 100}% ${(row / last) * 100}%`,
  };
}

// Sheets 1 to `count`, the one at `near` first, then outward on both sides, the earlier one first.
export function sheetOrder(near: number, count: number) {
  const first = Math.min(near, count);
  const order = count > 0 ? [first] : [];
  for (let step = 1; order.length < count; step++) {
    if (first - step >= 1) order.push(first - step);
    if (first + step <= count) order.push(first + step);
  }
  return order;
}

// `count` moments spread over a video `secs` long, as far as its preview `sheets` go: the middle of `count` equal stretches.
export function previewMoments(secs: number, sheets: number, count: number) {
  const end = Math.min(secs, sheets * PREVIEW.tiles * PREVIEW.tiles * PREVIEW.every);
  return Array.from({ length: count }, (_, i) => ((i + 0.5) / count) * end);
}

// Where `secs` from the start of the recording is in its video, which leaves out the gaps that weren't filled
// (capture::video_offset); a missed start lies before the recording, at negative times.
export const inVideo = (secs: number, gaps: Gap[]) =>
  secs - gaps.reduce((sum, g) => sum + (g.filled ? 0 : Math.max(0, Math.min(g.to, secs) - Math.max(g.from, 0))), 0);

// Where the moment that second `secs` of a recording's video showed is in its video now that gaps were filled in.
type Timed = { started_at: number; gaps: Gap[] };
export function movedTo(secs: number, before: Timed, now: Timed) {
  const cut = before.gaps.reduce((sum, g) => sum + (g.filled || g.at > secs ? 0 : Math.max(0, g.to - Math.max(g.from, 0))), 0);
  return inVideo(before.started_at - now.started_at + secs + cut, now.gaps);
}

export function size(bytes: number, lang: Locale) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (bytes >= 1024 && i < units.length - 1) {
    bytes /= 1024;
    i++;
  }
  const digits = i ? 1 : 0;
  // no line break between the number and its unit
  return `${bytes.toLocaleString(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false })}\u00a0${units[i]}`;
}

// An amount spent on an AI service, in dollars as it is billed, written the reader's way ("$0.25", "0,25 $").
export const usd = (amount: number, lang: Locale, digits = 2) =>
  amount.toLocaleString(lang, { style: "currency", currency: "USD", currencyDisplay: "narrowSymbol", minimumFractionDigits: digits, maximumFractionDigits: digits });

// What a transcode that replaced the file did: with what, and the size before and after. The resolution only where
// it changed (e.g. -fpsmax); it is unknown before transcodes from earlier versions.
export function transcodeText(tc: Transcode, now: Pick<HistoryEntry, "bytes" | "resolution">, t: T, lang: Locale) {
  const before = tc.original_resolution;
  const resolution = before && now.resolution && before !== now.resolution && `${before} \u2192 ${now.resolution}`;
  const bytes = now.bytes == null ? size(tc.original_bytes, lang) : `${size(tc.original_bytes, lang)} \u2192 ${size(now.bytes, lang)}`;
  const change = [resolution, bytes].filter(Boolean).join(" \u00b7 ");
  return t("Transcoded with {encoder} ({args}): {change}", { encoder: tc.encoder, args: tc.args, change });
}

// Why tonight's cleanup takes a recording.
export function cleanupReason({ why, limit }: Pick<CleanupEntry, "why" | "limit">, t: T, lang: Locale) {
  const one = limit === 1;
  if (why === "keep_days") return one ? t("Older than 1 day") : t("Older than {n} days", { n: limit });
  if (why === "watched_days") return one ? t("Watched over 1 day ago") : t("Watched over {n} days ago", { n: limit });
  if (why === "keep_last") return one ? t("Not the newest") : t("Not among the newest {n}", { n: limit });
  return t("Over the limit of {n} GB", { n: limit.toLocaleString(lang) });
}

export const dateTime = (unix: number, lang: Locale) =>
  new Date(unix * 1000).toLocaleString(lang, { dateStyle: "medium", timeStyle: "short" });

const startOfDay = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();

// Whole days from then to today in this browser's time.
const daysSince = (d: Date) => Math.round((startOfDay(new Date()) - startOfDay(d)) / 86_400_000);
const yearUnlessThis = (d: Date) => (d.getFullYear() === new Date().getFullYear() ? undefined : "numeric");

// "Today", "Yesterday", "Tuesday" within the last week, else "29 Oct" (with the year if not this year).
// `midSentence`: "today", "yesterday", for a date inside a sentence ("in the trash since today, 01:39").
export function dayLabel(unix: number, t: T, lang: Locale, midSentence = false) {
  const d = new Date(unix * 1000);
  const days = daysSince(d);
  if (days === 0) return midSentence ? t("today") : t("Today");
  if (days === 1) return midSentence ? t("yesterday") : t("Yesterday");
  if (days > 1 && days < 7) return d.toLocaleDateString(lang, { weekday: "long" });
  return d.toLocaleDateString(lang, { day: "numeric", month: "short", year: yearUnlessThis(d) });
}

// The heading a recording stands under in the Library: "Today", "Yesterday", "Last 7 days", then its month ("November",
// with the year if not this year), so a few recordings a week don't each take a row of their own. `day`: it is one day.
export function periodLabel(unix: number, t: T, lang: Locale) {
  const d = new Date(unix * 1000);
  const days = daysSince(d);
  if (days < 2) return { day: true, label: dayLabel(unix, t, lang) };
  return { day: false, label: days < 7 ? t("Last 7 days") : d.toLocaleDateString(lang, { month: "long", year: yearUnlessThis(d) }) };
}

// "21:10", or "9:10 PM" where the language writes it so.
export const timeOfDay = (unix: number, lang: Locale) => new Date(unix * 1000).toLocaleTimeString(lang, { timeStyle: "short" });

// "Yesterday, 21:10"; the full date goes in a title attribute (dateTime).
export const relativeDate = (unix: number, t: T, lang: Locale, midSentence = false) =>
  `${dayLabel(unix, t, lang, midSentence)}, ${timeOfDay(unix, lang)}`;

// Whether a text is a link to a past stream (a VOD) on Twitch or Kick, which is downloaded, not scheduled. The server
// reads the link again and takes only its id. A YouTube video link is one only if the video has ended, which the
// channel search tells.
export const isVodLink = (text: string) =>
  /^\s*(https?:\/\/)?((www|m)\.)?twitch\.tv\/videos\/\d+\/?([?#]\S*)?\s*$/i.test(text) ||
  /^\s*(https?:\/\/)?(www\.)?kick\.com\/[^/?#\s]+\/videos\/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\/?([?#]\S*)?\s*$/i.test(text);

// What to call each disk when recordings land on several: the folders on it by their last part ("twitch, kick"), or by
// their last two where two disks would read the same ("disk1/tapedeck", "disk2/tapedeck"). null for a disk that needs
// no name: the only one with recordings, and the archive's.
// ponytail: folders that agree in their last two parts still read the same; the whole path if that ever comes up
export function diskNames(disks: { kind: string; folders: string[] }[]) {
  const named = (parts: number) =>
    disks.map((d) => d.folders.map((f) => f.split(/[\\/]/).filter(Boolean).slice(-parts).join("/")).join(", "));
  const short = named(1);
  const names = new Set(short).size === short.length ? short : named(2);
  const several = disks.filter((d) => d.kind === "download").length > 1;
  return disks.map((d, i) => (several && d.kind === "download" ? names[i] : null));
}

// One plain sentence for a failed recording; the raw log stays available behind a toggle.
export function failureSummary(error: string | null, t: T) {
  const e = error ?? "";
  if (e.includes("No data recorded")) return t("Nothing was recorded. The stream may have ended right away.");
  if (e.includes("The recording's folder can't be found")) return t("The recording's folder can't be found. Is its drive connected?");
  if (e.includes("Failed to start streamlink")) return t("streamlink couldn't start. Is it installed?");
  if (e.includes("Failed to start ffmpeg")) return t("ffmpeg couldn't start. The recorded parts are kept.");
  if (e.includes("remux failed")) return t("Converting to MP4 failed. The recorded parts are kept.");
  // a note of the capture's can stand before these
  if (e.includes("Converting was stopped")) return t("Converting was stopped; the parts are kept");
  if (e.includes("too little room for the MP4")) return t("Not converting: the disk has too little room for the MP4; the parts are kept");
  if (e.includes("No output file after restart")) return t("The file was missing after a server restart.");
  if (e.includes("No playable streams")) return t("The stream offered nothing playable.");
  if (/\b40[13]\b/.test(e)) return t("The stream was refused. It may be for subscribers or members only, or region-locked.");
  // a failed VOD download says why in a sentence of its own
  return knownServerText(e, t) ?? t("The recording stopped with an error");
}

// What the server writes to the activity log (the `s.activity(…)` calls in backend/src) and the errors users run into,
// so they can show translated; a text matching none (from another version) shows as it is.
// ponytail: mirrors the Rust format strings by hand; a changed server text shows in English until it is changed here too
const SERVER_TEXTS = [
  "{from} raided {name}: recording {name}'s stream",
  "{name}: a {time} stream was thrown away, shorter than the channel's minimum",
  "{name}: {time} of gaps filled in from the VOD",
  "{name}: recording saved",
  "Logins from {address} locked for 10 minutes after too many wrong passwords",
  "{name}: recording failed. {reason}",
  "{name}: recording failed",
  "No data recorded",
  "The recording's folder can't be found. Is its drive connected?",
  "{name}: current stream recorded, schedule removed",
  "{name}: next stream recorded, schedule removed",
  "{name}: offline for 5 minutes, recording again",
  "{name}: recording restarted after an interruption",
  '{name}: paused, title contains "{word}"',
  '{name}: resumed, title no longer contains "{word}"',
  "{name} went live, recording started {time} later",
  "{name}: recording started",
  "{name} went live, recording started",
  "{name}: \"{title}\" is for channel members only; add a member's cookies in Settings › YouTube to record it",
  "{name}: not recording, the disk is almost full",
  "{name}: recording, but less than 20 GB are free",
  "{name}: recording to {folder}, where the earlier recordings are missing. Is its drive connected?",
  "{name}: cleanup moved 1 recording to the trash",
  "{name}: cleanup moved {n} recordings to the trash",
  "1 recording moved to the archive folder",
  "{n} recordings moved to the archive folder",
  "1 recording couldn't be moved to the archive folder: {reason}",
  "{n} recordings couldn't be moved to the archive folder: {reason}",
  "{name}: moved to the archive folder",
  "Moved 1 recording to the current folders",
  "Moved {n} recordings to the current folders",
  "{name}: moved 1 recording to the current folders",
  "{name}: moved {n} recordings to the current folders",
  "{name}: couldn't move to the archive folder: {reason}",
  "A clip is being cut from the recording",
  "{name}: transcoding wouldn't make it smaller, kept the original",
  // the arguments since v0.1.9; first, so the older text's {encoder} doesn't take them in
  "{name}: transcoded with {encoder} ({args}), {size} saved",
  "{name}: transcoded with {encoder}, {size} saved",
  "{name}: the file is damaged. Its page offers to download it again from the VOD.",
  "{name}: the file is damaged.",
  "{name}: downloaded again from the VOD",
  "{name}: \"{title}\" is no longer available on YouTube; this recording is the only copy",
  "{name}: the start of the stream fetched from YouTube ({time})",
  "{name}: a gap fetched from YouTube ({time})",
  "Not recording {name}: the recording limit ({n}) is reached",
  "Stopped recording {name} for a channel with a higher priority",
  "{name}: the stream ended before a recording slot was free, schedule removed",
  "{name}: the stream ended without a recording, schedule removed",
  "{name}: recording can't start, trying again at each poll. {reason}",
  "{name}: recording goes on, a slot is free",
  "Trimmed {name}: removed the first {time}",
  "Trimmed {name}: removed the last {time}",
  "Split {name} at {time}",
  "Updated {tool} from {old} to {new}",
  "{name} is a finished video, not a live stream: saved once, schedule removed",
  "{name} looks like a finished video: saved, and nothing more is recorded until its site goes offline",
  "{name}: the stream is over but its site still shows it, so nothing more is recorded until it goes offline",
  "1 channel isn't recorded any more: its service isn't installed",
  "{n} channels aren't recorded any more: their service isn't installed",
  "{name} has an update to {version}. New: {changes}",
  "{name} has an update to {version}",
  "{name} stays at {before}, as the update to {version} doesn't work: {reason}",
  "It gave no answer about {channel}",
  "Tapedeck stopped while it was being tried",
  "Remembered the key of {catalog}: {key}",
  "{catalog} has a new key, signed with the one before: {key}",
  "{catalog} has another key, which isn't signed with the one before. Nothing is installed from it until you accept the new key under Settings › Extensions.",
  "{catalog} has no key any more. Nothing is installed from it until you accept that under Settings › Extensions.",
  // errors
  "Can't reach the server. Try again in a moment.",
  "Cannot use the root folder {path}: {error}",
  "Cannot create download path: {error}",
  "Cannot create the previews folder: {error}",
  "Cannot create the archive folder: {error}",
  "Cannot create the recording's folder: {error}",
  "Cannot open {path}: {error}",
  "That is no link to a VOD. Tapedeck takes twitch.tv/videos/…, kick.com/…/videos/… and links to YouTube videos",
  "That YouTube video is no past live stream",
  "That stream is for channel members only. Add cookies.txt under Settings to download it.",
  "Failed to start yt-dlp: {error}",
  "The VOD download failed: yt-dlp left no video",
  "A recording's files couldn't be moved to the trash",
  "Cutting the download failed: {reason}",
  "{service} has no VOD with this id (any more)",
  "This stream is still live. Its VOD can be downloaded once it has ended.",
  "This stream is being recorded or downloaded already",
  "The recording is in the trash",
  "The VOD is still downloading. To stop it, cancel the download under Activity.",
  "The VOD download failed: no video came for 5 minutes",
  "The VOD download failed: {reason}",
  "The VOD download failed",
  "Not downloading: the disk is almost full",
  "The download was stopped: the disk is almost full",
  "The download was cancelled",
  "Not converting: the disk has too little room for the MP4; the parts are kept",
  "There is too little room on the disk",
  "This month's budget is used up",
  "Converting was stopped; the parts are kept",
  "This recording can't be saved again: it isn't a failed one with its parts, or it is in the trash",
  "Recording is still in progress",
  "Recording is already saved",
  "Recording isn't being converted",
  "No saved recording with this id",
  "Clips can be cut from saved recordings",
  "Only a saved MP4 can be transcoded",
  "This recording is transcoded already",
  "No such job",
  "That isn't an image ffmpeg can read",
  "No video to take a frame of",
  "No segment yet",
  "Kick no longer has this VOD",
  "Other sites can't be twins",
  "This service isn't installed",
  "The extension's program stopped: {error}",
  "The extension's program can't start: {error}",
  "{name} didn't answer",
  "{name} didn't answer: {error}",
  "Twitch API error {status}: {body}",
  "{name} can't check this channel",
  "{name} keeps no past streams",
  "{name} channels can't be twins",
  "{name} channel '{channel}' not found",
  "This is no address of a {name} channel",
  "This address is a {name} channel: add it as one",
  "A twin has to be on another platform",
  "One twin per platform",
  "{first} and {second} both have schedules, but only one channel records a simulcast; remove the other's first",
  "{twin} records this simulcast, and this channel's chat is saved with it. To record here instead, first remove the schedules of {twin}.",
  "Hours run from 0 to 24 and need a window; the minimum length is at least a minute, and pause and wait times can't be negative",
  "The priority is -1, 0 or 1",
  "Each limit needs to be more than 0, or empty for none",
  "Weekly: pick at least one weekday and repeat every 1 to 52 weeks",
  "Monthly: pick at least one weekday and which of them in the month",
  "Pick at least one day, a repeating rule or the Twitch schedule",
  "Invalid channel name or URL",
  "No YouTube channel at {url}",
  "Kick says {name} is live, but not where its stream is",
  "Too many channels are being looked up. Try again in a moment.",
  "Site '{name}' not found",
  "Enter an address that starts with http:// or https://",
  "An address can't contain a user name or password",
  "Neither Streamlink nor yt-dlp can record this address",
  "{tool} can't record this address",
  "Tapedeck records live streams from other sites, not finished videos",
  "{tool} isn't installed",
  "{tool} gave no answer within {secs} s",
  "{tool} was still busy after {secs} s",
  "Tapedeck has no address for this channel",
  "Nothing is scheduled or recorded for '{login}'",
  "A limit can't be negative: 0 for none, or empty for the service's",
  "1440p needs a personal OAuth token in the settings",
  "{name} is not live right now. Nothing was scheduled.",
  "{name}: that stream is for channel members only, which can't be recorded yet",
  "{name}: that video isn't live or scheduled. Nothing was scheduled.",
  "Download path is required",
  "Poll interval must be between 10 seconds and 24 hours",
  "Record at least 1 stream at once, or leave the limit empty",
  "The download limit is between 0.1 and 1000 MB/s, or empty",
  "OAuth token should be the ~30 letters/digits from the auth-token cookie",
  "The Kick token is the value of the session_token cookie, without spaces",
  "The proxy should look like http://host:port or socks5://user:password@host:port",
  "The URL should start with http:// or https://",
  "The ntfy URL needs a topic, like https://ntfy.sh/my-topic",
  "A Telegram target needs a chat ID",
  "Couldn't reach {host}",
  // before the one with {kind}, which would match it too
  "The server answered {status}",
  "{kind} answered {status}",
  "Cloud metadata addresses aren't allowed",
  "The issuer URL must start with https://",
  "The provider at this address calls itself {issuer}: enter that as the issuer URL",
  "The provider's token and user info addresses must start with https://",
  "This browser's push service isn't supported",
  "The push subscription's keys are not valid",
  "Too many devices get notifications already",
  "Wrong password",
  "Twitch isn't set up yet: enter its Client ID and Secret under Settings › Services › Twitch",
  "Twitch didn't renew the login ({status})",
  "Too many wrong passwords. Try again in 10 minutes.",
  "The upload is larger than 10 MB",
  "The upload took longer than a minute",
  "This device gets no notifications",
  "Another tab is still busy with this device's notifications",
  "The push service refused the message",
  "Viewers can watch recordings but not change anything",
  "Set an admin password first",
  "Passwords need at least 8 characters",
  "Single sign-on needs a client ID and an admin group",
  "Can't read {url}: {error}",
  "{url} is not an OpenID configuration: {error}",
  "Too many devices are waiting to be linked. Try again in 10 minutes.",
  "This file is encrypted: enter its password",
  "Wrong password or damaged file",
  "Not a Tapedeck settings file",
  "The file contains no settings",
  "No YouTube sign-in in this file: export the cookies of youtube.com while signed in",
  "Twitch auth failed ({status}), check Client ID / Secret",
  "Twitch Client Secret not set, and no Twitch account connected",
  "The Twitch login expired; connect the account again in Settings",
  "Kick didn't take the account token (Settings › Kick); it may have run out",
  "Transcription is turned off in Settings",
  "The API address must start with https:// (or http:// for a server in your network)",
  "The budget must be 0 or more",
  "{option} isn't a quality option ffmpeg takes here",
  "{option} needs one value, without / or \\",
  "Search term not understood",
  "Move recordings to the archive after at least one day",
  "Transcode hours run from 0 to 24 and need a window",
  "Unknown tags: {tags}. These exist: {list}",
  "Pick a codec under Settings › Library and storage first",
  "Transcode to av1 or hevc",
  "An encoder is picked together with its codec",
  'This recording is {codec} already. To re-encode it anyway, turn on "Also re-encode videos already in this codec" under Settings › Library and storage',
  'This recording is {codec} already. To re-encode it anyway, turn on "Also re-encode videos already in this codec" in the rules on the page of {name}',
  // before the one with {service}, which would match it too
  'This recording is {codec} already. To re-encode it anyway, turn on "Also re-encode videos already in this codec" in the default rules under Settings › Other sites',
  'This recording is {codec} already. To re-encode it anyway, turn on "Also re-encode videos already in this codec" in the default rules under Settings › {service}',
  "No archive folder is set",
  "Only a saved recording can go to the archive folder",
  "The recording is already in the archive folder",
  "The recording is moving to the archive folder",
  "Pick a summary model in Settings first",
  "Turn on transcription in Settings first",
  "Tapedeck doesn't answer on this address: add it to ALLOWED_HOSTS",
  "There is no transcript to summarize",
  "The AI service refused the API key ({status})",
  "The AI service didn't answer. The server's log says why.",
  "The recording's files are being moved or deleted right now",
  "Another recording has this one's name now, and restoring would overwrite it",
  "Another recording in the archive folder has this name",
  "The archive folder isn't there. Is its drive connected?",
  "A clip is 1 second to 1 hour long",
  "A clip's name is at most 100 characters",
  "A clip's name can't contain line breaks or control characters",
  "The position must be 0 or more seconds",
  "A note is at most 500 characters",
  "A recording takes at most 500 bookmarks",
  "A note can't contain line breaks or control characters",
  "This browser didn't let the text be copied",
  "A note is one line of at most 200 characters",
  "A link's end has to be in the future",
  "A link needs a recording to open",
  "This link needs its password",
  "Only running and saved recordings can be shared",
  "Link not found",
  "Clip not found",
  "Bookmark not found",
  "No device is waiting with this code",
  "Too many wrong codes. Try again in 10 minutes.",
  "No such device",
  "Both sides of a cut must be at least 10 seconds long",
  "Only saved recordings can be cut",
  "This recording is busy: wait for its other jobs to finish",
  "The video can only be cut at a keyframe, and the one before this position leaves less than 10 seconds",
  "The recording has changed since this cut was asked for",
  "The video's length can't be read",
  "The video's keyframes can't be read",
  "Cutting the video failed: {reason}",
  "The cut file's length can't be read",
  "The cut file is {got} s long instead of {secs} s; the original stays",
  "Twitch no longer has a VOD of this stream",
  "The VOD begins later than this recording",
  "The VOD doesn't match this recording: it holds more than one stream, or its rules paused part of it",
  "Joining the VOD download failed: {reason}",
  "The download's length can't be read; the original stays",
  "The download is {got} s long instead of {secs} s; the original stays",
  "Not a saved MP4 recording (anymore)",
  "Repairing the sound failed: {reason}",
  "The repaired sound isn't as long as the picture; the original stays",
  "The repaired file has {got} frames instead of {frames}; the original stays",
  "The repaired file is {got} s long instead of {secs} s; the original stays",
  "The repaired file's length can't be read",
  "A running job can't be cancelled",
  "Recording not found",
  "{path} isn't there",
  "{path} is another recording's",
  "{path} is there already",
  "Can't reach PyPI to check for updates",
  "Streamlink and yt-dlp are updated with the image",
  "Only streamlink and yt-dlp can be updated",
  "This tool isn't installed in a Python environment Tapedeck can update",
  "An update is already running",
  "Failed to start pip: {error}",
  "The update was stopped: pip took longer than 5 minutes",
  "Enter the address of a GitHub repository or of a catalog's file, beginning with https://",
  "The address has to begin with https://",
  "Can't load it: {error}",
  "The file is too big",
  "This is no catalog: {error}",
  "It needs a newer Tapedeck",
  "It has no version that can be installed",
  "Its manifest can't be read: {error}",
  "Its manifest is another extension's",
  "Not available for this system",
  "It is installed from somewhere else",
  "Its prefix isn't the one its channels are kept under",
  "{name} has the same prefix",
  "{name} has the same domain",
  "This catalog isn't on the list",
  "The key can't be read",
  "The catalog doesn't have the key that is named in its address",
  "The catalog has another key by now: compare it again",
  "The catalog's key has changed: accept the new one first",
  "The catalog's key changed meanwhile: look at it again",
  "It has no version that is signed with the catalog's key",
  "The catalog only has an older version: {version}",
  "The catalog doesn't have it any more",
  "The download isn't what the catalog says: its checksum is another one",
  "Its prefix is another service's, whose channels are here: {id}",
  "\"{id}\" can't be an extension's id",
  "\"{prefix}\" can't be an extension's prefix",
  "\"{domain}\" can't be an extension's domain",
  "Its name is empty or too long",
  "Its folder has to be called \"{id}\"",
  "There is no program in \"{version}\"",
  "No such extension",
];

// each as a pattern whose groups are its placeholders, in order
const SERVER_PATTERNS = SERVER_TEXTS.map((template) => {
  const parts = template.split(/\{(\w+)\}/);
  const source = parts.map((part, i) => (i % 2 ? "(.+?)" : part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))).join("");
  return { template, names: parts.filter((_, i) => i % 2), re: new RegExp(`^${source}$`, "s") };
});

// a reason may be a server text of its own ("No data recorded"), and a size or length comes with an English decimal point
const serverValue = (name: string, value: string, t: T) =>
  name === "reason" ? serverText(value, t) : ["size", "got", "secs"].includes(name) ? value.replace(".", t(".")) : value;

function knownServerText(text: string, t: T): string | null {
  for (const { template, names, re } of SERVER_PATTERNS) {
    const m = re.exec(text);
    if (m) return t(template, Object.fromEntries(names.map((name, i) => [name, serverValue(name, m[i + 1], t)])));
  }
  return null;
}

export const serverText = (text: string, t: T): string => knownServerText(text, t) ?? text;

// "3" or, while a filter hides some, "2/3"
export const count = (shown: number, total: number) => (shown === total ? `${total}` : `${shown}/${total}`);

// Where the login sends the browser afterwards: a page of this app, whatever `next` says (to a browser, `/\host`
// and `/<tab>/host` are another site, and so is `/.//host` once its dots are resolved; auth.rs `login_target` has the same rule for
// single sign-on), but not the login itself, which would send it on again and again.
export function loginTarget(next: string | null, origin: string) {
  try {
    const url = new URL(next ?? "/", origin);
    return url.origin === origin && !/^\/(\/|login(\.html)?$)/.test(url.pathname) ? `${url.pathname}${url.search}${url.hash}` : "/";
  } catch {
    return "/";
  }
}

export const channelHref = (login: string) => `/channel?name=${encodeURIComponent(login)}`;

// Google Takeout's subscriptions.csv: channel id, URL and title per line (the header is in the account's
// language, so lines are recognized by the id).
export function parseTakeout(text: string): { login: string; name: string }[] {
  return text.split(/\r?\n/).flatMap((line) => {
    const m = line.match(/^(UC[\w-]{22}),[^,]*,(.*)$/);
    return m ? [{ login: `yt:${m[1]}`, name: m[2].replace(/^"(.*)"$/, "$1").replaceAll('""', '"') }] : [];
  });
}

// `t`: start playing this many seconds in
export const watchHref = (id: number, t?: number) => `/watch?id=${id}${t != null ? `&t=${Math.floor(t)}` : ""}`;
// the recording at a chat message a search found, its chat panel searching for the same words
export const chatHref = (id: number, t: number, words: string) => `${watchHref(id, t)}&${new URLSearchParams({ chat: words })}`;
// a recording with one of its clips playing in the dialog
export const clipHref = (id: number, clip: number) => `/watch?id=${id}&clip=${clip}`;
// a recording still running, played from its newest part
export const liveHref = (id: number) => `/watch?id=${id}&live=1`;

// The server takes a new frame from the recording every 30 s; the step in the query makes the browser refetch.
export const liveThumbnail = (historyId: number, now: number) => `/api/history/${historyId}/thumbnail?t=${Math.floor(now / 30)}`;

// Local date as YYYY-MM-DD, the format of plan dates and <input type="date">.
export const isoDate = (d: Date) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;

// Six Monday-first weeks covering `month` (its first day).
export const monthCells = (month: Date) => {
  const offset = (month.getDay() + 6) % 7;
  return Array.from({ length: 42 }, (_, i) => new Date(month.getFullYear(), month.getMonth(), 1 - offset + i));
};

// English source strings; show them with t()
export const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
export const nthLabel = (n: number, t: T) => t(n === -1 ? "last" : ["1st", "2nd", "3rd", "4th", "5th"][n - 1]);

const weekdayList = (weekdays: number[], t: T) => weekdays.map((d) => t(WEEKDAYS[d - 1])).join(", ");

// "Usually Mon, Thu around 20:00"
export const usualText = (u: Usual, t: T) => t("Usually {days} around {time}", { days: weekdayList(u.weekdays, t), time: u.at });

// "Announced: Mon 20:00"
export const announcedText = (a: Announced, t: T, lang: Locale) =>
  t("Announced: {when}", {
    when: new Date(a.start * 1000).toLocaleString(lang, { weekday: "short", hour: "2-digit", minute: "2-digit" }),
  });

// "Every 2 weeks: Mon, Thu · 1st, last Sat of the month · Oct 3"
export function describePlan(plan: Plan, t: T, lang: Locale) {
  const days = (weekdays: number[]) => weekdayList(weekdays.toSorted((a, b) => a - b), t);
  const parts = [];
  const { weekly, monthly, dates } = plan;
  // the dialog also describes rules still being filled in
  if (weekly?.weekdays.length)
    parts.push(
      weekly.every === 1
        ? t("Every {days}", { days: days(weekly.weekdays) })
        : t("Every {n} weeks: {days}", { n: weekly.every, days: days(weekly.weekdays) }),
    );
  if (monthly?.weekdays.length && monthly.nth.length) {
    const nth = monthly.nth.toSorted((a, b) => (a < 0 ? 9 : a) - (b < 0 ? 9 : b)).map((n) => nthLabel(n, t));
    parts.push(t("{nth} {days} of the month", { nth: nth.join(", "), days: days(monthly.weekdays) }));
  }
  if (plan.announced) parts.push(t("Announced streams"));
  if (dates.length > 3) parts.push(t("{n} dates", { n: dates.length }));
  else if (dates.length) {
    const short = (d: string) => new Date(`${d}T00:00`).toLocaleDateString(lang, { month: "short", day: "numeric" });
    parts.push(dates.toSorted().map(short).join(", "));
  }
  return parts.join(" · ");
}
