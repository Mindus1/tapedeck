"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useActions } from "../_components/actions";
import { useRecordedLength } from "../_components/appearance";
import { ArchivedLabel, canSaveAgain, downloadUrl, EntryError, EntryNotes, entryLength, entryMenu, entryThumbnail, filesBusy, fileVersion, hasStatus, hasVideo, isFinished, OnlyCopyBadge, restore, saveAgain, savedMp4, skipFetch, StatusBadge, stopConverting, trimming } from "../_components/entry";
import { type Cut, CutDialog, cutItems, CUTS } from "../_components/cut-dialog";
import { KIND } from "../_components/jobs";
import { ShareDialog } from "../_components/share-dialog";
import { ChevronIcon, DownloadIcon, StarIcon } from "../_components/icons";
import { BarePlayer, Player } from "../_components/player";
import { ActionButton, Avatar, button, ChannelLink, Dialog, DialogClose, disclosureArrow, imageEdge, inset, link, Menu, Notice, panel, Skeleton, summary, Thumbnail, useTitle } from "../_components/ui";
import { ChatReplay } from "../_components/chat-replay";
import { useShell } from "../_components/shell";
import { useHeatmap } from "../_components/timeline";
import { Bookmarks, Chapters, ClipBar, Clips, clipTitle, type Draft, Highlights, SummaryCard, Transcript, ViewersAndGaps } from "../_components/watch-panels";
import { api, type Bookmark, type Clip, type Highlight, type HistoryDetail, type Job, type Live } from "../_lib/api";
import { channelHref, clipOutside, dateTime, lengthSecs, movedTo, relativeDate, serverText, size, timeOfDay, transcodeText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { startOf, withOpenEnd } from "../_lib/player";
import { useLive, useNow } from "../_lib/use-live";
import { useQuery } from "../_lib/use-query";
import { can, platformOf } from "../_lib/services";

// The recording comes from ?id=, which a static export only knows in the browser (see channel/page.tsx).
export default function WatchPage() {
  return (
    <Suspense fallback={<WatchSkeleton />}>
      <Opened />
    </Suspense>
  );
}

// Another recording opened from here (Ctrl K, a search result) starts afresh: what the page kept of this one (a marked
// clip, a player that gave up, where it was) says nothing about the other. Theater mode is for the visit: the video as
// large as it fits, beside the chat if the recording has any.
function Opened() {
  const id = Number(useSearchParams().get("id"));
  const [theater, onTheater] = useTheater(id);
  return <Watch key={id} id={id} theater={theater} onTheater={onTheater} />;
}

// Whether the page before this one lists recordings: going back to it keeps its search, its filters and the place it was
// scrolled to. A browser without the Navigation API can't tell.
function cameFromList() {
  const { navigation } = window;
  const before = navigation?.currentEntry && navigation.entries()[navigation.currentEntry.index - 1]?.url;
  return !!before && ["/", "/library", "/channel"].includes(new URL(before).pathname);
}

// Theater mode takes an entry in the history, so that going back leaves it: on a phone, without a keyboard and with the
// app's navigation hidden, the back gesture may be the only way out. Leaving it otherwise goes back over that entry too,
// unless another recording was opened from it, which has an entry of its own.
function useTheater(id: number) {
  const [theater, setTheater] = useState(false);
  // whether that entry is the one shown: a jump within the recording replaces what the entry holds, so it can't say
  const own = useRef(false);
  useEffect(() => () => void (own.current = false), [id]);
  useEffect(() => {
    if (!theater) return;
    const leave = () => setTheater(false);
    addEventListener("popstate", leave);
    return () => {
      removeEventListener("popstate", leave);
      // theater mode's fullscreen (the video with its chat) ends with it
      if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    };
  }, [theater]);
  const onTheater = (on: boolean) => {
    if (on === theater) return;
    if (on) {
      history.pushState(null, "");
      own.current = true;
      setTheater(true);
    } else if (own.current) history.back();
    else setTheater(false);
  };
  return [theater, onTheater] as const;
}

// The page while the recording loads: breadcrumb, the player's box, the clip bar (an admin's usual view), title and the
// line under it, in the page's grid
// (its side column stays empty: what goes there is known only once the recording is).
function WatchSkeleton() {
  return (
    <>
      <div className="py-0.5"><Skeleton className="h-4 w-40 rounded" /></div>
      <div aria-hidden className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_20rem]">
        <div className="space-y-6">
          <Skeleton className="aspect-video w-full rounded-2xl" />
          <Skeleton className="h-9.5 w-64 rounded-lg" />
          <div className="space-y-3">
            <Skeleton className="h-7 w-2/3 rounded-lg" />
            <div className="flex items-center gap-3">
              <Skeleton className="size-8 shrink-0 rounded-full" />
              <Skeleton className="h-4 w-64 max-w-2/3 rounded" />
            </div>
          </div>
        </div>
      </div>
    </>
  );
}

// Theater mode with a chat goes by the screen's shape, not its width: a phone held sideways is short of md when Android's
// font size makes a rem larger. Wider than tall, the chat is beside the video, at most a third of the width. Taller than
// wide, it is under the video, whose row is as tall as the video at full width (the player has no height of its own to
// go by), leaving the chat at least 40 %.
const THEATER_WITH_CHAT =
  "portrait:grid-rows-[min(56.25vw,60dvh)_minmax(0,1fr)] landscape:grid-cols-[minmax(0,1fr)_min(20rem,33vw)] landscape:grid-rows-1";

function Watch({ id, theater, onTheater }: { id: number; theater: boolean; onTheater: (on: boolean) => void }) {
  const params = useSearchParams();
  // a search result opens the video where the words were said; t=0 too, not where it was left
  const startAt = startOf(params.get("t"));
  // "Watch live" on the Now page: a running recording from its newest part. As the page was opened: a search result of the
  // same recording (Ctrl K) has no `live`, and the player would start over without it.
  const [fromLive] = useState(params.get("live") === "1");
  const router = useRouter();
  const { act } = useActions();
  const { t, lang } = useT();
  const video = useRef<HTMLVideoElement>(null);
  const [h, setH] = useState<HistoryDetail | null>(null);
  const now = useNow(h?.status === "recording" ? 1000 : 60_000);
  const recorded = useRecordedLength();
  const [position, setPosition] = useState(0);
  const [paused, setPaused] = useState(true);
  // the file's own length, which can be shorter than what the recording's times say
  const [inFile, setInFile] = useState(Infinity);
  const [liveFailed, setLiveFailed] = useState(false);
  const [clip, setClip] = useState<{ start?: number; end?: number }>({});
  const [clipName, setClipName] = useState("");
  const [clips, setClips] = useState<Clip[]>([]);
  const [cutting, setCutting] = useState(false);
  // the clip playing in its dialog lives in the address, so its link can be passed on; read from it at once, so the
  // dialog and its sound go the moment it closes
  const [query, setQuery] = useQuery();
  const playing = clips.find((c) => c.id === Number(query.get("clip")) && c.bytes != null);
  const playClip = (clip: number | null) => setQuery({ clip: clip == null ? null : String(clip) });
  const savedAt = useRef(-1);
  const { admin } = useShell();
  const [bookmarks, setBookmarks] = useState<Bookmark[]>([]);
  // the Share dialog, for the recording or one of its clips
  const [sharing, setSharing] = useState<{ clip?: Clip } | null>(null);
  // the trim or split waiting for its confirmation
  const [cut, setCut] = useState<Cut | null>(null);
  // a moment just marked, waiting in the Bookmarks panel for its note
  const [draft, setDraft] = useState<Draft | null>(null);

  // ponytail: /jobs has the newest 50; a recording whose jobs are further back looks idle here, and the server refuses its cut
  const [jobs, setJobs] = useState<Job[]>([]);
  const ownJobs = jobs.filter((j) => j.history_id === h?.id);
  // the transcript comes part by part: each step of its job is another version of it
  const transcribing = ownJobs.find((j) => j.kind === "transcribe");
  const transcript = transcribing ? `${transcribing.id}-${transcribing.state}-${transcribing.progress}` : "";
  const cutJob = ownJobs.find((j) => CUTS.some((kind) => kind === j.kind));
  const cutRunning = (h != null && trimming(h)) || cutJob?.state === "running";
  // also between the tries of a swap, whatever /jobs still lists
  const cutUnderway = cutRunning || (h?.cut_pending ?? false);
  const beingCut = cutUnderway || cutJob?.state === "queued";
  // The file the player shows. A cut changes the recording's range before it swaps the file, so the new range counts only
  // once the job is over: until then the address would be the new file's and give the old one. A download from the VOD
  // makes it another file within the same range when it fills gaps in. `changes`: how many the page has seen.
  const [shown, setShown] = useState({ id: 0, range: "", version: "", changes: 0 });
  const range = h && isFinished(h) ? fileVersion(h) : "";
  const version = range && `${range}-${h?.gaps.filter((g) => g.filled).length}`;
  if (h && (shown.id !== h.id || (shown.version !== version && !beingCut))) {
    const again = shown.id === h.id;
    setShown({ id: h.id, range: beingCut ? "cutting" : range, version: beingCut ? "cutting" : version, changes: again ? shown.changes + 1 : 0 });
    // these were times in the file before the cut; the new player says where it is once it has moved from its start
    if (again && shown.range !== "" && shown.range !== range) {
      setPosition(0);
      setClip({});
      setDraft(null);
      setCut(null);
    }
  }
  const heat = useHeatmap(id, h?.status === "recording", shown.changes);
  // Where the player in place started (`key` names it) and whether it plays on: set when it comes, so a running
  // recording's stays put. `by` is the recording its times go by. Gaps filled in while it is being saved don't move them, as
  // its playlist has ended by then, nor does what changes with the next file.
  const [opened, setOpened] = useState({ key: "", start: 0, playing: false, range: "", by: null as HistoryDetail | null });
  // where the player is, as the server counts it; one that hasn't started yet stays at the start
  const moved = (secs: number) => (secs >= 1 && h && opened.by ? movedTo(secs, opened.by, h) : secs);
  const reached = moved(position);

  // ?t= leaves the address once it was followed, so that the same one picked again (Ctrl K) is new. The first player starts
  // there; later ones move the video.
  const first = useRef(startAt);
  const ready = opened.key !== "";
  useEffect(() => {
    if (startAt == null || !ready) return;
    setQuery({ t: null });
    if (startAt !== first.current && video.current) {
      video.current.currentTime = startAt;
      video.current.play().catch(() => {});
    }
    first.current = null;
  }, [startAt, ready, setQuery]);

  // a failed refresh keeps the list, and with it the panel and a note being typed there
  const loadBookmarks = useCallback(() => api<Bookmark[]>(`/history/${id}/bookmarks`).then(setBookmarks, () => {}), [id]);
  const load = useCallback(async () => {
    const [detail, cuts, queue] = await Promise.all([
      api<HistoryDetail>(`/history/${id}`),
      api<Clip[]>(`/history/${id}/clips`),
      api<Job[]>("/jobs"),
      loadBookmarks(),
    ]);
    setH(detail.ended_at == null ? { ...detail, chapters: withOpenEnd(detail.chapters), titles: withOpenEnd(detail.titles) } : detail);
    setClips(cuts.map((c) => ({ ...c, outside: clipOutside(c, detail) })));
    setJobs(queue);
  }, [id, loadBookmarks]);
  const error = useLive(load, ["history", "jobs"], h?.status === "recording" ? 5_000 : 30_000);
  useTitle(h && (h.title || t("Untitled stream")));

  // a channel without a schedule keeps no picture of its own; its platform has one, as on the channel page
  const [picture, setPicture] = useState<string | null>(null);
  const login = h?.login;
  const stored = h?.profile_image_url;
  useEffect(() => {
    if (!login || stored) return;
    api<Live>(`/live?channel=${encodeURIComponent(login)}`).then(
      (l) => setPicture(l.user.profile_image_url || null),
      () => {},
    );
  }, [login, stored]);

  // where you are, every 10 s of playing, for "Continue watching" and to resume here next time
  useEffect(() => {
    const step = Math.floor(reached / 10);
    // while the file is cut the server moves the position, which the old file's would undo
    if (reached < 1 || cutUnderway || step === savedAt.current) return;
    savedAt.current = step;
    api(`/history/${id}/progress`, "PUT", { position: reached }).catch(() => {});
  }, [id, reached, cutUnderway]);

  // the Bookmarks panel goes with its last one, deleted or given up, and the focus in it would fall to the page
  const marked = bookmarks.length > 0 || draft != null;
  const wasMarked = useRef(false);
  useEffect(() => {
    if (wasMarked.current && !marked && document.activeElement === document.body)
      video.current?.closest<HTMLElement>("[data-player]")?.focus({ preventScroll: true });
    wasMarked.current = marked;
  }, [marked]);

  // however the clip's dialog opened (its row, a link to it), the recording waits behind it
  const playingId = playing?.id;
  useEffect(() => {
    if (playingId != null) video.current?.pause();
  }, [playingId]);

  const star = () => act(() => api(`/history/${id}/star`, "PUT", { starred: !h?.starred }));
  const usePicture = () => act(() => api(`/history/${id}/avatar`, "POST", { at: position }).then(() => t("Channel picture saved")));
  // the next one may be marked while this one is cut
  const saveClip = () =>
    act(async () => {
      setCutting(true);
      try {
        await api(`/history/${id}/clips`, "POST", { start: clip.start, end: clip.end, name: clipName });
      } finally {
        setCutting(false);
      }
      setClip((now) => (now === clip ? {} : now));
      setClipName("");
      return t("Clip saved");
    });

  // the same function throughout, for the transcript's list
  const seek = useCallback((secs: number) => {
    if (!video.current) return;
    video.current.currentTime = secs;
    video.current.play().catch(() => {});
  }, []);

  // a highlight as a clip to adjust and save: from where it starts to a little after its burst, shown from its start
  const markHighlight = (x: Highlight) => {
    setClip({ start: x.at, end: Math.min(x.to + 5, video.current?.duration || Infinity) });
    seek(x.at);
  };

  if (!h)
    return error ? (
      <>
        <Breadcrumb />
        <Notice text={error} />
      </>
    ) : (
      <WatchSkeleton />
    );
  // browsers can't play a .ts; the player offers to download it or open it in mpv
  const saved = isFinished(h) && h.deleted_at == null && hasVideo(h);
  const playable = saved && !!h.file?.endsWith(".mp4");
  const videoLength = Math.min(lengthSecs(h, h.ended_at ?? now, true), inFile);
  const busy = h.progress != null || cutting || h.cut_pending || ownJobs.some((j) => j.state === "queued" || j.state === "running");
  const menu = entryMenu(h, act, t, admin, {
    leave: () => (cameFromList() ? router.back() : router.push("/library")),
    summarized: h.summary != null,
    share: () => setSharing({}),
    cuts: cutItems(position, videoLength, busy, t, setCut),
  });
  const shareable = admin && savedMp4(h);
  // not saved yet: its parts so far, as a stream that grows while it records
  const live = !isFinished(h) && !liveFailed;
  // a new player once the recording is saved or its file replaced or moved: the old one's state was about the old source.
  // The first starts at ?t=, or where a saved recording was left; one after a cut where the server moved that to; any other
  // goes on at the moment the last one got to, playing if that one was, and what is marked stays at its moment too.
  const playerKey = `${live}:${h.file}:${shown.version}`;
  if (opened.key !== playerKey) {
    const goesOn = opened.key !== "" && (opened.range === "" || opened.range === shown.range);
    const start = goesOn ? moved(position || opened.start) : (startAt ?? (live ? 0 : (h.position ?? 0)));
    setOpened({ key: playerKey, start, playing: goesOn && !paused, range: shown.range, by: h });
    if (goesOn) {
      setPosition(start);
      setClip({ start: clip.start && moved(clip.start), end: clip.end && moved(clip.end) });
      setDraft(draft && { ...draft, at: moved(draft.at) });
    }
  } else if (opened.by !== h && h.status !== "processing" && shown.version === version) setOpened({ ...opened, by: h });
  // a player that gave up, or a recording moved to the trash meanwhile, brings back the page
  const inTheater = theater && (saved || live);
  const hasChat = !!heat?.counts.some((n) => n > 0);
  // where a service's chat is never saved there is nothing to wait for either; what one saved that was removed is still there
  const chats = hasChat || can(platformOf(h.login), "chat");
  // the server reports how far the cut is; until its first report, it has just begun
  const clipPercent = h.progress?.step === "clipping" ? h.progress.percent : cutting ? 0 : null;

  const addBookmark = ({ at, note }: { at: number; note: string }) =>
    act(async () => {
      await api(`/history/${id}/bookmarks`, "POST", { at: moved(at), note });
      await loadBookmarks();
    });
  // B: the moment waits for its note in the panel. Where the panel isn't beside the video (below xl it's far under it,
  // and its field would scroll the video away) it's saved at once and the player says how it went (in fullscreen the
  // error's toast is out of sight); a moment marked while another waits keeps that one as it stands.
  const bookmark = (at: number) => {
    if (inTheater || document.fullscreenElement || !matchMedia("(width >= 80rem)").matches) {
      return addBookmark({ at, note: "" }).then((saved) => (saved ? t("Bookmark added") : t("Bookmark not saved")));
    }
    if (draft) addBookmark(draft);
    setDraft({ n: (draft?.n ?? 0) + 1, at, note: "" });
  };
  // listed before the field goes, so the row doesn't blink out and back
  const saveDraft = () => addBookmark(draft!).then((saved) => saved && setDraft(null));

  return (
    <>
      {error && <Notice text={error} />}
      <Breadcrumb hidden={inTheater} channel={h} />

      <div
        data-theater={inTheater || undefined}
        className={
          inTheater
            ? `fixed inset-0 z-40 grid animate-fade bg-black text-fg scheme-dark ${hasChat ? THEATER_WITH_CHAT : "grid-rows-1"}`
            : "grid animate-fade gap-6 xl:grid-cols-[minmax(0,1fr)_20rem]"
        }
      >
        <div className={inTheater ? "min-h-0 min-w-0" : "min-w-0 space-y-6"}>
          {saved || live ? (
            // what goes fullscreen, so that it stays when the player is another one
            <div className={inTheater ? "h-full" : undefined}>
              <Player
                key={playerKey}
                h={h}
                version={shown.version}
                transcriptVersion={transcript}
                videoRef={video}
                live={live}
                fromLive={fromLive}
                start={opened.start}
                playing={opened.playing}
                poster={entryThumbnail(h, now)}
                heat={heat}
                clip={clip}
                onClip={playable && admin ? setClip : undefined}
                bookmarks={bookmarks}
                onBookmark={bookmark}
                theater={inTheater}
                onTheater={onTheater}
                onPosition={(secs) => {
                  setPosition(secs);
                  setInFile(video.current?.duration || Infinity);
                }}
                onPaused={setPaused}
                onLiveFailed={() => setLiveFailed(true)}
              />
            </div>
          ) : (
            <Thumbnail src={entryThumbnail(h, now)} className={`w-full rounded-2xl ${imageEdge}`}>
              <p className="absolute inset-x-0 bottom-0 bg-black/70 px-4 py-3 text-sm text-white">
                {/* a running one that is shown at all has a player that gave up */}
                {!isFinished(h)
                  ? t("This recording can't be played here right now. Reload the page to try again.")
                  : h.deleted_at != null
                    ? t("This recording is in the trash. Restore it to watch it.")
                    : t("This recording has no file to play.")}
              </p>
            </Thumbnail>
          )}

          <div hidden={inTheater} className="space-y-6">
            {playable && admin && !filesBusy(h) && (
              <ClipBar clip={clip} name={clipName} position={position} onChange={setClip} onName={setClipName} onSave={saveClip} cutting={clipPercent} />
            )}

            <div className="space-y-3">
              <h1 className="text-xl font-medium wrap-anywhere">{h.title || t("Untitled stream")}</h1>
              <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                <span className="flex min-w-0 items-center gap-3">
                  <Avatar src={h.profile_image_url ?? picture} name={h.display_name} login={h.login} className="size-8 text-xs" />
                  <ChannelLink login={h.login} name={h.display_name} />
                </span>
                <span className="mr-auto text-sm text-muted" title={dateTime(h.started_at, lang)}>
                  {relativeDate(h.started_at, t, lang)} · {entryLength(h, now, recorded)}
                  {/* why the player's length stops short of the stream's */}
                  {h.live?.idle_since != null && ` · ${t("nothing recorded since {time}", { time: timeOfDay(h.live.idle_since, lang) })}`}
                  {(h.resolution ?? h.quality) && ` · ${h.resolution ?? h.quality}`}
                  {h.bytes != null && ` · ${size(h.bytes, lang)}`}
                </span>
                {hasStatus(h) && <StatusBadge h={h} />}
                {admin && h.progress?.step === "fetching" && (
                  <ActionButton className={button.secondary} onClick={() => act(() => skipFetch(h.id, t))}>
                    {t("Skip")}
                  </ActionButton>
                )}
                {admin && h.status === "processing" && h.progress?.step !== "downloading" && (
                  <ActionButton className={button.secondary} onClick={() => act(() => stopConverting(h.id, t))}>
                    {t("Stop converting")}
                  </ActionButton>
                )}
                {h.source_gone_at != null && <OnlyCopyBadge login={h.login} />}
                {h.archived && <ArchivedLabel />}
                {isFinished(h) && h.deleted_at == null && (
                  <ActionButton
                    aria-pressed={h.starred}
                    className={button.secondary}
                    onClick={star}
                    title={h.starred ? t("Starred: kept when cleaning up") : t("Star it")}
                  >
                    <StarIcon filled={h.starred} />
                    {h.starred ? t("Starred") : t("Star")}
                  </ActionButton>
                )}
                {admin && ((playable && h.status === "done") || h.status === "recording") && (
                  <ActionButton
                    className={button.secondary}
                    onClick={usePicture}
                    title={t("The middle of this frame becomes the channel's picture (the newest frame while recording)")}
                  >
                    {t("Use as channel picture")}
                  </ActionButton>
                )}
                {/* the menu wraps with the button before it, not alone onto a row of its own */}
                {(playable || menu.length > 0) && (
                  <span className="flex items-center gap-3">
                    {playable && (
                      <a href={downloadUrl(h.id)} download className={button.secondary}>
                        <DownloadIcon />
                        {t("Download")}
                      </a>
                    )}
                    {menu.length > 0 && <Menu label={t("More actions")} items={menu} />}
                  </span>
                )}
              </div>
              <EntryNotes h={h} />
              {h.transcode && <p className="text-sm text-muted">{transcodeText(h.transcode, h, t, lang)}</p>}
              <EntryError h={h} />
              {admin && canSaveAgain(h) && (
                <ActionButton className={button.secondary} onClick={() => act(() => saveAgain(h.id, t))}>
                  {t("Try saving again")}
                </ActionButton>
              )}
              {h.deleted_at != null && (
                <div className={`${panel} flex flex-wrap items-center gap-3 px-4 py-3 text-sm`}>
                  <p className="flex-1 text-muted">
                    {t("In the trash since {when}. It's deleted for good after 7 days.", { when: relativeDate(h.deleted_at, t, lang, true) })}
                  </p>
                  {admin && (
                    <ActionButton className={button.secondary} onClick={() => act(async () => void (await restore(id)))}>
                      {t("Restore")}
                    </ActionButton>
                  )}
                </div>
              )}
              {h.damaged && h.deleted_at == null && (
                <div className="space-y-2 rounded-xl border border-warn/40 bg-warn-soft px-4 py-3 text-sm">
                  <p className="font-medium text-warn">{t("The file looks damaged")}</p>
                  <p className="max-w-[90ch] text-fg-2">
                    {h.redownloadable
                      ? t(
                          "The last check found errors, so parts may not play. If Twitch still has the VOD, you can download the recording again, and the new file replaces this one.",
                        )
                      : t("The last check found errors, so parts may not play.")}
                  </p>
                  <details className="group text-xs text-muted">
                    <summary className={`${summary} gap-1`}>
                      <ChevronIcon className={`size-3.5 ${disclosureArrow}`} />
                      {t("What the check found")}
                    </summary>
                    <pre className={`mt-1 overflow-x-auto whitespace-pre-wrap ${inset}`}>{h.damaged}</pre>
                  </details>
                  {admin && h.redownloadable && (
                    <ActionButton
                      className={button.secondary}
                      onClick={() => act(() => api(`/history/${id}/redownload`, "POST").then(() => t("Download queued. It shows under Activity › Jobs.")))}
                    >
                      {t("Download again from the VOD")}
                    </ActionButton>
                  )}
                </div>
              )}
              {h.job && (
                <JobNote
                  name={h.job.kind === "transcribe" ? t("Transcript") : t("Summary")}
                  job={h.job}
                  running={h.job.state === "running" && h.job.total ? t("{done} of {total} parts done", { done: h.job.progress, total: h.job.total }) : undefined}
                />
              )}
              {/* a running one is the badge above */}
              {cutJob && !cutRunning && h.deleted_at == null && <JobNote name={t(KIND[cutJob.kind])} job={cutJob} />}
            </div>
            {clips.length > 0 && (
              <Clips clips={clips} admin={admin} onOpen={(c) => playClip(c.id)} onShare={shareable ? (clip) => setSharing({ clip }) : undefined} />
            )}
            {h.transcript && <Transcript key={shown.version} id={h.id} version={transcript} position={position} onSeek={playable ? seek : undefined} />}
          </div>
        </div>

        <aside hidden={inTheater && !hasChat} className={inTheater ? "min-h-0" : "space-y-6"}>
          {(playable || live) && chats && (
            <ChatReplay
              // another recording, another search that led here, or another file starts it afresh: a cut moves the chat, as
              // do gaps that were filled in
              key={`${h.id}:${params.get("chat") ?? ""}:${shown.version}`}
              id={h.id}
              platform={platformOf(h.login)}
              userId={h.user_id}
              position={position}
              live={live}
              videoRef={video}
              fill={inTheater}
              onLeave={inTheater ? () => onTheater(false) : undefined}
              find={params.get("chat") ?? undefined}
              onSeek={seek}
            />
          )}
          <div hidden={inTheater} className="space-y-6">
            {h.chapters.length > 0 && (
              <Chapters title={t("Chapters")} chapters={h.chapters} position={position} onSeek={playable || live ? seek : undefined} />
            )}
            {marked && (
              <Bookmarks
                id={h.id}
                bookmarks={bookmarks}
                draft={draft}
                position={position}
                onSeek={playable || live ? seek : undefined}
                onDraft={setDraft}
                onSaveDraft={saveDraft}
                onChange={loadBookmarks}
              />
            )}
            {!!heat?.highlights.length && (
              <Highlights
                highlights={heat.highlights}
                recording={h}
                position={position}
                onSeek={playable || live ? seek : undefined}
                onClip={playable && admin && !filesBusy(h) ? markHighlight : undefined}
              />
            )}
            {/* one title has nothing to jump between */}
            {h.titles.length > 1 && (
              <Chapters title={t("Titles")} chapters={h.titles} position={position} onSeek={playable || live ? seek : undefined} />
            )}
            {(h.viewers.length > 1 || h.gaps.length > 0) && (
              <ViewersAndGaps
                viewers={h.viewers}
                gaps={h.gaps}
                login={h.login}
                length={(h.ended_at ?? now) - h.started_at}
                onSeek={playable || live ? seek : undefined}
              />
            )}
            {/* read once; the panels above are what you follow while watching */}
            {h.summary && <SummaryCard summary={h.summary} onSeek={playable ? seek : undefined} />}
          </div>
        </aside>
      </div>

      {/* closing it unmounts its video, which stops it. As wide as the screen's height lets the whole video show: all but
          the 7.25rem of the browser's margin (2rem + 6px), the border, the padding, the title and the gap under it; the
          2.5rem are the padding beside it */}
      {playing && (
        <Dialog
          onClose={() => playClip(null)}
          aria-label={clipTitle(playing)}
          className="m-auto w-[min(64rem,calc(100vw-2rem),calc((100dvh-7.25rem)*16/9+2.5rem))] space-y-3 p-5"
        >
          <div className="flex items-center justify-between gap-3">
            <h2 className="min-w-0 truncate font-medium">{clipTitle(playing)}</h2>
            <DialogClose />
          </div>
          <BarePlayer src={`/api/clips/${playing.id}/file`} title={clipTitle(playing)} autoPlay className="rounded-xl" />
        </Dialog>
      )}
      {sharing && <ShareDialog history={h} clips={clips} clip={sharing.clip} onClose={() => setSharing(null)} />}
      {cut && <CutDialog id={h.id} cut={cut} length={videoLength} onClose={() => setCut(null)} />}
    </>
  );
}

// The way back to the Library, also from a recording that isn't there (any more), and to its channel.
function Breadcrumb({ channel, hidden }: { channel?: HistoryDetail; hidden?: boolean }) {
  const { t } = useT();
  return (
    <nav aria-label={t("Breadcrumb")} hidden={hidden} className="flex animate-fade flex-wrap items-center gap-2 text-sm text-muted">
      <Link href="/library" className="hover:text-fg">
        {t("Library")}
      </Link>
      {channel && (
        <>
          <span aria-hidden>/</span>
          <Link href={channelHref(channel.login)} className="hover:text-fg">
            {channel.display_name}
          </Link>
        </>
      )}
    </nav>
  );
}

// A job of the recording's that waits, runs (`running` says how far) or failed, and the way to the queue.
function JobNote({ name, job, running }: { name: string; job: Job; running?: string }) {
  const { t } = useT();
  const failed = job.state === "failed";
  return (
    <p className={`text-sm ${failed ? "text-danger" : "text-muted"}`}>
      {name}: {failed ? `${t("failed.")} ${serverText(job.error ?? "", t)}` : (running ?? t("waiting its turn"))}
      {/* the error doesn't end in a period, so the link would read as its last word */}
      {" · "}
      <Link href="/activity" className={link}>
        {t("Jobs")}
      </Link>
    </p>
  );
}
