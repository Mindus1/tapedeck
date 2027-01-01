import Link from "next/link";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { type Act, api, type HistoryEntry, type HistoryStatus, type LiveState, type Recording, type Transcode } from "../_lib/api";
import {
  channelHref,
  clock,
  duration,
  failureSummary,
  lengthSecs,
  liveHref,
  liveThumbnail,
  previewBackground,
  previewMoments,
  relativeDate,
  size,
  timeOfDay,
  transcodeText,
  watchHref,
} from "../_lib/format";
import { STATUSES, type Watched } from "../_lib/filters";
import { type Locale, type T, useT } from "../_lib/i18n";
import { useNow } from "../_lib/use-live";
import { heldText, platformOf, serviceName } from "../_lib/services";
import { useRecordedLength } from "./appearance";
import { itemOf } from "../_lib/shares";
import type { Share } from "./shell";
import { ArchiveIcon, ChevronIcon, EyeIcon, ShrinkIcon, StarIcon } from "./icons";
import { type BatchAction, SelectBox, type Selectable } from "./selection";
import {
  badge,
  disclosureArrow,
  Filter,
  inset,
  LiveBadge,
  Menu,
  type MenuItem,
  MultiFilter,
  overlay,
  Progress,
  ServiceIcons,
  Skeleton,
  statusStyle,
  summary,
  Thumbnail,
} from "./ui";

export const statusNames = (t: T): Record<HistoryStatus, string> => ({
  recording: t("Recording"),
  processing: t("Processing"),
  done: t("Done"),
  failed: t("Failed"),
});

// Every grid of cards: as many columns as fit, so a card is as wide on one page as on the next.
export const cardGrid = "grid gap-4 [grid-template-columns:repeat(auto-fill,minmax(min(100%,15rem),1fr))]";

// Which statuses a list of recordings shows; it reads and works like the services filter.
export function StatusFilter({ shown, onChange, small }: { shown: HistoryStatus[]; onChange: (shown: HistoryStatus[]) => void; small?: boolean }) {
  const { t } = useT();
  const n = shown.length;
  return (
    <MultiFilter
      label={t("Recording status")}
      text={n === STATUSES.length ? t("All statuses") : n === 0 ? t("No statuses") : t("{n} of {total} statuses", { n, total: STATUSES.length })}
      options={STATUSES.map((s) => [s, statusNames(t)[s]])}
      off={STATUSES.filter((s) => !shown.includes(s))}
      onChange={(off) => onChange(STATUSES.filter((s) => !off.includes(s)))}
      small={small}
    />
  );
}

// Whether a list of recordings shows those the viewer has watched, started or not watched; null for all.
export function WatchedFilter({ value, onChange, small }: { value: Watched | null; onChange: (watched: Watched | null) => void; small?: boolean }) {
  const { t } = useT();
  return (
    <Filter<Watched | "">
      label={t("Watched")}
      value={value ?? ""}
      options={[
        ["", t("Watched or not")],
        ["no", t("Not watched")],
        ["started", t("Started watching")],
        ["yes", t("Watched")],
      ]}
      onChange={(watched) => onChange(watched || null)}
      small={small}
    />
  );
}

export const isFinished = (h: HistoryEntry) => h.status === "done" || h.status === "failed";

// Its files are moving to the archive folder or the current folders: nothing else touches them until they are there.
const moving = (h: HistoryEntry) => h.progress?.step === "archiving" || h.progress?.step === "moving";

// Being trimmed or split.
export const trimming = (h: HistoryEntry) => h.progress?.step === "trimming";

// Either way no clip can be cut from it.
export const filesBusy = (h: HistoryEntry) => moving(h) || trimming(h);

// Whether its card and page show a StatusBadge: anything not plainly saved, and a saved one whose files are busy.
export const hasStatus = (h: HistoryEntry) => h.status !== "done" || filesBusy(h);

// Changes with what a saved recording's file shows: a trim or split changes when it starts or ends.
export const fileVersion = (h: Pick<HistoryEntry, "started_at" | "ended_at">) => `${h.started_at}-${h.ended_at}`;

// A saved recording's thumbnail, under an address that changes with its file and when it is made again in another size.
export const savedThumbnail = (h: Pick<HistoryEntry, "id" | "started_at" | "ended_at" | "thumbnail_at">) => `/api/history/${h.id}/thumbnail?v=${fileVersion(h)}-${h.thumbnail_at}`;

// The live preview while recording, a frame of the file once finished, nothing while remuxing.
export function entryThumbnail(h: HistoryEntry, now: number) {
  if (h.status === "recording") return liveThumbnail(h.id, now);
  return isFinished(h) && h.file ? savedThumbnail(h) : null;
}

// The stream's length from start to end, or with `recorded` only what the video has.
export const entryLength = (h: HistoryEntry, now: number, recorded: boolean) => duration(lengthSecs(h, h.ended_at ?? now, recorded));

// A running recording as /recordings has it, as the entry its card shows.
export const runningEntry = (r: Recording): HistoryEntry => ({
  id: r.history_id,
  login: r.login,
  stream_id: r.stream_id,
  display_name: r.display_name,
  title: r.title,
  quality: r.quality,
  resolution: null,
  file: null,
  started_at: r.started_at,
  ended_at: null,
  bytes: r.bytes,
  status: "recording",
  error: null,
  progress: r.progress,
  stream_started_at: r.stream_started_at,
  user_id: null,
  starred: r.starred,
  deleted_at: null,
  source_gone_at: null,
  profile_image_url: r.profile_image_url,
  transcript: false,
  live: {
    capturing: r.capturing,
    held: r.held,
    idle_since: r.idle_since,
    saved_at: r.saved_at,
    limited: r.limited,
    disk_full: r.disk_full,
    pause_word: r.pause_word,
    pause_at: r.pause_at,
  },
  transcoded: false,
  transcode: null,
  missing: r.missing,
  previews: 0,
  previews_at: 0,
  thumbnail_at: 0,
  position: null,
  watched_at: null,
});

// Stops a channel's recording; with `remove`, its schedules go too.
export const stopRecording = (login: string, t: T, remove = false) =>
  api(`/channels/${login}/stop${remove ? "?remove=true" : ""}`, "POST").then(() =>
    remove
      ? t("Recording stopped, schedule removed")
      : t("Recording stopped. “Every stream” and “Planned days” go on after the channel has been offline for 5 minutes."),
  );

export const mediaUrl = (id: number) => `/api/history/${id}/media`;
export const downloadUrl = (id: number) => `${mediaUrl(id)}?download=true`;

// A recording whose state shows instead of the Live badge: nothing is captured right now, but it goes on (its stream is on but
// can't be recorded, its title has a word the rules pause for, the recording limit holds it back, or it waits for its stream to
// come back until it is saved), or it runs out until such a word pauses it.
const showsState = (live: LiveState) => !live.capturing || live.held != null || live.pause_at != null;

function stateText(live: LiveState, login: string, now: number, t: T, lang: Locale): [string, string] {
  if (live.pause_at != null) {
    const left = live.pause_at - now;
    return [
      left > 0 ? t("Pausing · {time}", { time: clock(left) }) : t("Pausing"),
      t("The title contains “{word}”: the recording pauses when the time is up, unless the word is gone by then.", { word: live.pause_word ?? "" }),
    ];
  }
  if (live.pause_word != null) return [t("Paused"), t("The title contains “{word}”: the recording goes on once the word is gone.", { word: live.pause_word })];
  if (live.held != null)
    return [
      heldText(live.held, login, lang) ?? t("Not public"),
      t("The stream is on but can't be recorded right now. The recording goes on once it can."),
    ];
  if (live.disk_full) return [t("Disk almost full"), t("It goes on when there is room on its disk.")];
  if (live.limited) return [t("Held back by the recording limit"), t("It goes on when a recording slot is free.")];
  const left = live.saved_at != null ? live.saved_at - now : 0;
  return [
    left > 0 ? t("Reconnecting · {time}", { time: clock(left) }) : t("Reconnecting"),
    t("The capture ended. If the stream comes back within the wait set in the rules, the recording goes on."),
  ];
}

function StateBadge({ live, login }: { live: LiveState; login: string }) {
  const { t, lang } = useT();
  const [text, title] = stateText(live, login, useNow(), t, lang);
  return (
    <span className={`${badge} bg-warn-soft text-warn`} title={title}>
      {text}
    </span>
  );
}

// A stopped YouTube recording first fetches what it missed (its start, gaps), then joins the parts.
function statusText(status: HistoryStatus, p: HistoryEntry["progress"], t: T) {
  if (!p) return statusNames(t)[status];
  if (p.step === "fetching") return t("Fetching missed parts {percent}%", { percent: p.percent });
  if (p.step === "archiving") return t("Archiving {percent}%", { percent: p.percent });
  if (p.step === "moving") return t("Moving {percent}%", { percent: p.percent });
  if (p.step === "trimming") return t("Cutting {percent}%", { percent: p.percent });
  if (p.step === "downloading") return t("Downloading the VOD {percent}%", { percent: p.percent });
  return t("Converting {percent}%", { percent: p.percent });
}

// `bar`: false on a thumbnail, whose chip has the percentage and no room beside it
export function StatusBadge({ h, bar = true }: { h: HistoryEntry; bar?: boolean }) {
  const { t } = useT();
  if (h.status === "recording" && h.live && showsState(h.live)) return <StateBadge live={h.live} login={h.login} />;
  const busy = filesBusy(h);
  // a running YouTube recording fetches what it missed while it records
  const fetching = h.progress?.step === "fetching";
  const p = h.status === "processing" || busy || fetching ? h.progress : null;
  return (
    <span className="inline-flex items-center gap-2">
      <span className={`${badge} ${statusStyle[busy || fetching ? "processing" : h.status]}`}>{statusText(h.status, p, t)}</span>
      {p && bar && <Progress value={p.percent / 100} aria-hidden />}
    </span>
  );
}

// Stops fetching what a recording missed; it is saved with what it has.
export const skipFetch = (id: number, t: T) => api(`/history/${id}/skip-fetch`, "POST").then(() => t("The missed parts are skipped"));

// Transcodes a saved recording now, outside the set hours too.
const transcodeNow = (id: number, t: T) => api(`/history/${id}/transcode`, "POST").then(() => t("Transcode queued"));

// Stops saving a recording whose stream is over; it fails and keeps its parts folder, which can then be deleted.
export const stopConverting = (id: number, t: T) =>
  api(`/history/${id}/stop-converting`, "POST").then(() => t("Converting stopped, the parts are kept"));

// Joins the parts of a recording that couldn't be saved once more, when what was in the way is gone (its drive is back, the
// disk has room again). Failed ones without parts have no size: nothing was recorded, or a VOD that didn't come down.
export const canSaveAgain = (h: HistoryEntry) => settled(h) && h.status === "failed" && h.bytes != null;
export const saveAgain = (id: number, t: T) => api(`/history/${id}/join`, "POST").then(() => t("Saving the recording again"));

// An icon on a card's thumbnail, named by what it means.
function IconChip({ label, title = label, className, children }: { label: string; title?: string; className: string; children: ReactNode }) {
  return (
    <span className={`flex rounded-md p-0.5 ${className}`} title={title} role="img" aria-label={label}>
      {children}
    </span>
  );
}

function TranscodedBadge({ transcode, h }: { transcode: Transcode; h: HistoryEntry }) {
  const { t, lang } = useT();
  return (
    <IconChip label={t("Transcoded")} title={transcodeText(transcode, h, t, lang)} className="bg-ok-soft text-ok">
      <ShrinkIcon />
    </IconChip>
  );
}

function ArchivedBadge() {
  const { t } = useT();
  return (
    <IconChip label={t("In the archive folder")} className="bg-raised text-muted">
      <ArchiveIcon />
    </IconChip>
  );
}

// Its video is seen to 90 %: the card shows this instead of the progress bar.
function WatchedBadge({ at }: { at: number }) {
  const { t, lang } = useT();
  return (
    <IconChip label={t("Watched")} title={t("Watched {date}", { date: relativeDate(at, t, lang, true) })} className="bg-raised text-muted">
      <EyeIcon />
    </IconChip>
  );
}

// The watch page says it in words, among its other text badges.
export function ArchivedLabel() {
  const { t } = useT();
  return (
    <span className={`${badge} gap-1 bg-raised text-muted`} title={t("In the archive folder")}>
      <ArchiveIcon className="size-3.5" />
      {t("Archived")}
    </span>
  );
}

// Its original is gone, so this recording is the only copy: a video removed from YouTube (privated or deleted), which
// cleanup then keeps, or a Twitch or Kick VOD that ran out, as they all do.
export function OnlyCopyBadge({ login }: { login: string }) {
  const { t } = useT();
  return (
    <span className={`${badge} bg-warn-soft text-warn`} title={onlyCopyText(login, t)}>
      {t("No longer available online")}
    </span>
  );
}

function onlyCopyText(login: string, t: T) {
  const service = platformOf(login);
  return service === "youtube"
    ? t("The video is gone from YouTube. This recording is the only copy, so cleanup keeps it.")
    : t("The VOD is gone from {service}. This recording is the only copy.", { service: serviceName(service, t) });
}

// What the badges of a recording explain in a tooltip, in words on its page: a phone shows no tooltips.
export function EntryNotes({ h }: { h: HistoryEntry }) {
  const { t, lang } = useT();
  const notes = [
    h.status === "recording" && h.live && showsState(h.live) && stateText(h.live, h.login, 0, t, lang)[1],
    h.source_gone_at != null && onlyCopyText(h.login, t),
  ].filter((note) => note !== false && note != null);
  return notes.map((note) => (
    <p key={note} className="text-sm text-muted">
      {note}
    </p>
  ));
}

// A failed recording's reason in one sentence, the raw output behind a toggle; other entries only carry notes,
// e.g. that a restart interrupted the recording.
export function EntryError({ h }: { h: HistoryEntry }) {
  const { t } = useT();
  if (!h.error) return null;
  const failed = h.status === "failed";
  return (
    <details className="group text-xs">
      {/* items-start: the arrow sits on the first line of a summary that wraps */}
      <summary className={`${summary} items-start gap-1 ${failed ? "text-danger" : "text-muted"}`}>
        <ChevronIcon className={`mt-px size-3.5 ${disclosureArrow}`} />
        {failed ? failureSummary(h.error, t) : t("Note")}
      </summary>
      <pre className={`mt-1 overflow-x-auto whitespace-pre-wrap text-muted ${inset}`}>{h.error}</pre>
    </details>
  );
}

export const restore = (id: number) => api(`/history/${id}/restore`, "POST");

// What touches a recording's files: it is over, not in the trash and not moving to the archive folder. A saved MP4 can
// be transcribed and transcoded.
const settled = (h: HistoryEntry) => h.deleted_at == null && isFinished(h) && !moving(h);
// A recording that couldn't be joined points to the folder of its parts, which nothing plays or downloads as a file. (A .ts
// is a failed one's from before recordings were kept in parts.)
export const hasVideo = (h: HistoryEntry) => /\.(mp4|ts)$/.test(h.file ?? "");
export const savedMp4 = (h: HistoryEntry) => settled(h) && h.status === "done" && !!h.file?.endsWith(".mp4");
// What a link can open: a running one is watched live, and saved under the same link.
export const shareable = (h: HistoryEntry) => savedMp4(h) || (h.deleted_at == null && !isFinished(h));

// Marking a saved recording watched or not without playing it puts the asker at its end or back at its start. One not
// started can only become watched, one watched only unwatched, one started either.
const canMarkWatched = (h: HistoryEntry) => settled(h) && h.status === "done" && h.watched_at == null;
const canMarkUnwatched = (h: HistoryEntry) => settled(h) && h.status === "done" && (h.watched_at != null || !!h.position);
const markWatched = (id: number, watched: boolean) => api(`/history/${id}/watched`, "PUT", { watched });

// `false` keeps its files also when it went to the trash since this page was loaded: the server refuses then.
const removeEntry = (h: HistoryEntry) => api(`/history/${h.id}?delete_file=false`, "DELETE");

// What several recordings picked together can have done (admins), by the same rules as each one's menu.
export function recordingActions(t: T, trash: boolean, share: Share | undefined): BatchAction<HistoryEntry>[] {
  const inTrash = (h: HistoryEntry) => h.deleted_at != null;
  if (trash)
    return [
      { label: t("Restore"), applies: inTrash, run: (h) => restore(h.id) },
      { label: t("Delete for good"), danger: true, applies: inTrash, run: (h) => api(`/history/${h.id}`, "DELETE") },
    ];
  return [
    ...(share ? [{ label: t("Share…"), applies: shareable, open: (picked: HistoryEntry[]) => share(picked.map(itemOf)) }] : []),
    { label: t("Transcribe"), applies: (h) => savedMp4(h) && !h.transcript, run: (h) => api(`/history/${h.id}/transcribe`, "POST") },
    { label: t("Summarize"), applies: (h) => h.transcript, run: (h) => api(`/history/${h.id}/summarize`, "POST") },
    { label: t("Transcode now"), applies: (h) => savedMp4(h) && !h.transcode && !h.transcoded, run: (h) => api(`/history/${h.id}/transcode`, "POST") },
    {
      label: t("Move to archive"),
      applies: (h) => settled(h) && h.status === "done" && !!h.file && h.archived === false,
      run: (h) => api(`/history/${h.id}/archive`, "POST"),
    },
    {
      label: t("Remove entry from Tapedeck"),
      danger: true,
      warning: t("Their chapters, transcripts and watch positions are removed too. The video files stay on disk."),
      applies: settled,
      run: removeEntry,
    },
    {
      label: t("Move to trash"),
      danger: "undoable",
      applies: (h) => settled(h) && !!h.file,
      run: (h) => api(`/history/${h.id}?delete_file=true`, "DELETE"),
      undo: (h) => restore(h.id),
    },
  ];
}

// Moves the files to the trash, with Undo in the message.
export const trash = (id: number, t: T) =>
  api(`/history/${id}?delete_file=true`, "DELETE").then(() => ({ text: t("Moved to the trash"), undo: () => restore(id) }));

export const toggleStar = (h: HistoryEntry) => api(`/history/${h.id}/star`, "PUT", { starred: !h.starred });

// A star is the asker's own, so viewers star too. It touches no files, so a running recording can have one.
export const starItem = (h: HistoryEntry, act: Act, t: T): MenuItem => ({
  label: h.starred ? t("Unstar") : t("Star"),
  onClick: () => act(() => toggleStar(h)),
});

// A recording's "⋯" menu, the same on its cards and its watch page. The watch page (`watching`) shows some of
// these as buttons, so its menu leaves them out, adds the summary's, and goes back to the library once the
// recording is removed, and offers to trim and split it where the player is (`cuts`). Viewers only get what changes nothing
// for anyone else. `share` opens the Share dialog, which leads to the links a recording has already.
export function entryMenu(
  h: HistoryEntry,
  act: Act,
  t: T,
  admin: boolean,
  share: Share | undefined,
  watching?: { leave: () => void; summarized: boolean; cuts: MenuItem[] },
): MenuItem[] {
  const card = !watching;
  const running = h.status === "recording";
  const thenLeave = <R,>(done: R) => {
    watching?.leave();
    return done;
  };
  const item = (show: boolean, ...items: MenuItem[]) => (show ? items : []);
  if (h.deleted_at != null)
    return [
      ...item(admin && card, { label: t("Restore"), onClick: () => act(async () => void (await restore(h.id))) }),
      ...item(admin, { label: t("Delete for good"), danger: true, onClick: () => act(() => api(`/history/${h.id}`, "DELETE").then(thenLeave)) }),
    ];
  // what would touch its files waits while they move to the archive folder
  const finished = settled(h);
  const mp4 = savedMp4(h);
  return [
    // a running one's card opens it live
    ...item(card && (!finished || !!h.file), { label: running ? t("From the start") : t("Watch"), href: watchHref(h.id) }),
    ...item(card && running, { label: t("Open channel"), href: channelHref(h.login) }),
    ...item(card && finished && hasVideo(h), { label: t("Download"), download: downloadUrl(h.id) }),
    ...item(card, starItem(h, act, t)),
    // where a viewer stands in it is their own, too. Not on its own page, where the player says where that is
    ...item(card && canMarkWatched(h), { label: t("Mark as watched"), onClick: () => act(() => markWatched(h.id, true)) }),
    ...item(card && canMarkUnwatched(h), { label: t("Mark as unwatched"), onClick: () => act(() => markWatched(h.id, false)) }),
    ...item(admin && card && h.progress?.step === "fetching", { label: t("Skip the missed parts"), onClick: () => act(() => skipFetch(h.id, t)) }),
    ...item(admin && running, { label: t("Stop"), onClick: () => act(() => stopRecording(h.login, t)) }),
    ...item(admin && card && h.status === "processing" && h.progress?.step !== "downloading", {
      label: t("Stop converting"),
      danger: true,
      onClick: () => act(() => stopConverting(h.id, t)),
    }),
    ...item(admin && card && canSaveAgain(h), { label: t("Try saving again"), onClick: () => act(() => saveAgain(h.id, t)) }),
    ...item(shareable(h) && !!share, { label: h.shares ? t("Share links ({n})…", { n: h.shares }) : t("Share…"), onClick: () => share?.([itemOf(h)]) }),
    ...item(admin && mp4, {
      label: h.transcript ? t("Transcribe again") : t("Transcribe"),
      onClick: () => act(() => api(`/history/${h.id}/transcribe`, "POST").then(() => t("Transcript queued. It shows on the recording's page when it's done."))),
    }),
    ...item(admin && !!watching && h.transcript, {
      label: watching?.summarized ? t("Summarize again") : t("Summarize"),
      onClick: () => act(() => api(`/history/${h.id}/summarize`, "POST").then(() => t("Summary queued. It shows here when it's done."))),
    }),
    // an earlier transcode that kept the original (it wasn't smaller) can be tried again, e.g. with other settings
    ...item(admin && mp4 && !h.transcode, {
      label: h.transcoded ? t("Transcode again") : t("Transcode now"),
      onClick: () => act(() => transcodeNow(h.id, t)),
    }),
    ...item(admin && mp4, ...(watching?.cuts ?? [])),
    // what removes something comes last
    ...item(admin && h.transcript, {
      label: t("Remove transcript"),
      danger: true,
      onClick: () => act(() => api(`/history/${h.id}/transcript`, "DELETE").then(() => t("Transcript removed"))),
    }),
    ...item(admin && !!watching?.summarized, {
      label: t("Remove summary"),
      danger: true,
      onClick: () => act(() => api(`/history/${h.id}/summary`, "DELETE").then(() => t("Summary removed"))),
    }),
    // stars others gave it, which they may never take back; for the admin's own, Unstar does
    ...item(admin && !!h.starred_by_others, {
      label: t("Remove everyone's stars"),
      title: t("Starred recordings are kept when cleaning up"),
      danger: true,
      onClick: () => act(() => api(`/history/${h.id}/stars`, "DELETE").then(() => t("Stars removed"))),
    }),
    ...item(admin && finished, {
      label: t("Remove entry from Tapedeck"),
      danger: true,
      confirm: t("Its chapters, transcript and watch position are removed too. The video file stays on disk."),
      onClick: () => act(() => removeEntry(h).then(() => thenLeave(t("Entry removed. The video file stays on disk.")))),
    }),
    ...item(admin && finished && h.status === "done" && !!h.file && h.archived === false, {
      label: t("Move to archive"),
      onClick: () => act(() => api(`/history/${h.id}/archive`, "POST").then(() => t("Queued for the archive folder"))),
    }),
    ...item(admin && finished && !!h.file, { label: t("Move to trash"), danger: "undoable", onClick: () => act(() => trash(h.id, t).then(thenLeave)) }),
    ...item(admin && running, { label: t("Stop and remove schedule"), danger: true, onClick: () => act(() => stopRecording(h.login, t, true)) }),
  ];
}

const SLIDES = 8;

// Frames from across a saved recording, one after the other over its thumbnail, from the seek bar's preview sheets:
// only the sheets these frames are on load, and a frame whose sheet isn't there (yet) shows the thumbnail through.
function Slideshow({ h }: { h: HistoryEntry }) {
  const [shown, setShown] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setShown((i) => (i + 1) % SLIDES), 800);
    return () => clearInterval(timer);
  }, []);
  return previewMoments(lengthSecs(h, h.ended_at ?? h.started_at, true), h.previews, SLIDES).map((secs, i) => (
    <span
      key={i}
      aria-hidden
      className={`absolute inset-0 bg-no-repeat transition-opacity duration-200 ${i === shown ? "" : "opacity-0"}`}
      style={previewBackground(`/history/${h.id}`, h.previews_at, secs)}
    />
  ));
}

// A video card's thumbnail with what it says over it, the same on every card: the state, or LIVE while it records, top
// left with the other chips; the star top right; the length bottom right; how far it was watched along the bottom edge.
// `chipsAt` moves the left chips aside for a selection checkbox. It has its own clock, by the second only while it records:
// the rest of the page stands still then.
export function EntryThumbnail({ h, chipsAt = "left-1.5", children }: { h: HistoryEntry; chipsAt?: string; children?: ReactNode }) {
  const { t } = useT();
  const watched = h.position != null && h.watched_at == null && h.ended_at != null ? Math.min(1, h.position / Math.max(1, lengthSecs(h, h.ended_at, true))) : null;
  const now = useNow(h.status === "recording" ? 1000 : 60_000);
  const recorded = useRecordedLength();
  const live = h.status === "recording" && !(h.live && showsState(h.live)) && h.progress?.step !== "fetching";
  return (
    <Thumbnail src={entryThumbnail(h, now)} className="w-full">
      {children}
      <span className={`absolute right-1.5 bottom-1.5 ${badge} ${overlay}`}>{entryLength(h, now, recorded)}</span>
      {/* chips 6 px into the card's 12 px corners, so their 6 px (rounded-md) corners are concentric with them;
          right-7.5: clear of the star (6 px in, 20 px wide) with the chips' 4 px gap */}
      {live || hasStatus(h) ? (
        <span className={`absolute top-1.5 right-7.5 flex ${chipsAt}`}>{live ? <LiveBadge /> : <StatusBadge h={h} bar={false} />}</span>
      ) : (
        (h.source_gone_at != null || h.transcode || h.archived || h.watched_at != null) && (
          <span className={`absolute top-1.5 right-7.5 flex flex-wrap gap-1 ${chipsAt}`}>
            {h.source_gone_at != null && <OnlyCopyBadge login={h.login} />}
            {h.transcode && <TranscodedBadge transcode={h.transcode} h={h} />}
            {h.archived && <ArchivedBadge />}
            {h.watched_at != null && <WatchedBadge at={h.watched_at} />}
          </span>
        )
      )}
      {h.starred && (
        <IconChip label={t("Starred")} className={`absolute top-1.5 right-1.5 ${overlay}`}>
          <StarIcon filled />
        </IconChip>
      )}
      {watched != null && (
        <span className="absolute inset-x-0 bottom-0 h-1 bg-black/50">
          <span className="block h-full bg-accent" style={{ width: `${watched * 100}%` }} />
          <span className="sr-only">{t("{percent}% watched", { percent: Math.round(watched * 100) })}</span>
        </span>
      )}
    </Thumbnail>
  );
}

// A video card's frame; the Now page's one wide card for a single running recording has it too.
export const videoCard = "group relative flex flex-col overflow-hidden rounded-xl border bg-surface transition-colors";

// The cards of a grid while it loads, in RecordingCard's shape. The page gives the grid's own classes.
export function CardsSkeleton({ n = 4, className }: { n?: number; className: string }) {
  return (
    <div aria-hidden className={className}>
      {Array.from({ length: n }, (_, i) => (
        <div key={i} className="animate-wait overflow-hidden rounded-xl border border-border bg-surface">
          <Skeleton className="aspect-video w-full" />
          <div className="space-y-2 p-3">
            <Skeleton className="h-4 w-4/5 rounded" />
            <Skeleton className="h-3 w-1/2 rounded" />
          </div>
        </div>
      ))}
    </div>
  );
}

// A recording as a card in a list (a <ul> with `cardGrid`): thumbnail with its length, title, channel, time and service; the
// menu sits beside the link. A saved one's frames play over the thumbnail while the mouse rests on it.
export function RecordingCard({
  h,
  menu,
  channel = true,
  service = true,
  dated = true,
  category,
  select,
}: {
  h: HistoryEntry;
  menu?: MenuItem[];
  channel?: boolean;
  service?: boolean; // false on a page where every card's is the same
  dated?: boolean; // false under a heading that is its day
  category?: string; // the one its list was asked for: the card says where it begins
  select?: Selectable; // where several can be picked
}) {
  const { t, lang } = useT();
  const [sliding, setSliding] = useState(false);
  const wait = useRef(0);
  useEffect(() => () => clearTimeout(wait.current), []);
  // half a second's rest, so a pointer crossing the grid starts none; touch has no hover, and less motion asked for
  // means none (the page's CSS can't reach this one)
  const startSlides = (e: React.PointerEvent) => {
    clearTimeout(wait.current); // back from the menu, which sits over the card but outside the link
    if (e.pointerType !== "mouse" || h.status !== "done" || h.previews === 0 || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    wait.current = window.setTimeout(() => setSliding(true), 500);
  };
  const stopSlides = () => {
    clearTimeout(wait.current);
    setSliding(false);
  };
  // the chips in the thumbnail's corner make way for the checkbox whenever it shows
  const chipsAt = !select ? "left-1.5" : select.active ? "left-8.5" : "left-1.5 group-hover:left-8.5 group-focus-within:left-8.5 [@media(hover:none)]:left-8.5";
  return (
    <li
      onPointerLeave={stopSlides}
      className={`${videoCard} ${select?.checked ? "border-accent" : "border-border hover:border-border-strong"}`}
    >
      {select && (
        // 6 px into the card's 12 px corner, like the chips. The span places it: the box itself is `relative` (touch),
        // which would win over `absolute` on the same element
        <span className="absolute top-1.5 left-1.5 z-10">
          <SelectBox
            {...select}
            label={t("Select {name}", { name: h.title || t("Untitled stream") })}
            // the chip is dark in both themes: a light checkbox reads on it
            className={`size-6 rounded-md scheme-light ${overlay}`}
          />
        </span>
      )}
      <Link href={h.status === "recording" ? liveHref(h.id) : watchHref(h.id)} onPointerEnter={startSlides} className="flex flex-1 flex-col">
      <EntryThumbnail h={h} chipsAt={chipsAt}>{sliding && <Slideshow h={h} />}</EntryThumbnail>
      <div className="relative flex flex-1 flex-col gap-1 p-3 pr-10">
        <p title={h.title ?? undefined} className="line-clamp-2 text-sm leading-snug font-medium wrap-anywhere group-hover:text-accent-text">
          {h.title || t("Untitled stream")}
        </p>
        <p className="text-xs text-muted">
          {/* a no-break space before each dot: a wrapped line starts with the next item, not with the dot */}
          {channel && `${h.display_name} · `}
          {/* a date's day and time stay together */}
          <span className="whitespace-nowrap">{dated ? relativeDate(h.started_at, t, lang) : timeOfDay(h.started_at, lang)}</span>
          {(h.resolution ?? h.quality) && ` · ${h.resolution ?? h.quality}`}
          {(isFinished(h) || h.status === "recording") && h.bytes != null && ` · ${size(h.bytes, lang)}`}
        </p>
        {category && h.category_at != null && (
          <p className="text-xs text-muted wrap-anywhere">
            {h.category_at > 0 ? t("{category} from {time}", { category, time: clock(h.category_at) }) : t("{category} from the start", { category })}
          </p>
        )}
        {h.status === "failed" && <p className="text-xs text-danger">{failureSummary(h.error, t)}</p>}
        {service && (
          // centered above the menu's dots, and clear of its button also under a title of one line
          <span className="absolute top-3 right-3.25">
            <ServiceIcons login={h.login} />
          </span>
        )}
      </div>
      </Link>
      {menu && menu.length > 0 && (
        // 4 px into the card's 12 px corner: the button's 8 px (rounded-lg) corner is concentric with it
        <div className="absolute right-1 bottom-1">
          <Menu label={t("Actions for {name}", { name: h.title || t("this recording") })} items={menu} />
        </div>
      )}
    </li>
  );
}
