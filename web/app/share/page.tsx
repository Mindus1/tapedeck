"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import { ChatReplay } from "../_components/chat-replay";
import { DownloadIcon, LogoMark } from "../_components/icons";
import { Player } from "../_components/player";
import { type Sleep } from "../_components/sleep-timer";
import { theaterGrid, useTheater } from "../_components/theater";
import { useHeatmap } from "../_components/timeline";
import { badge, button, Empty, field, imageEdge, Label, LiveBadge, panel, Skeleton, SubmitButton, Thumbnail, useSubmit, useTitle, WEBSITE } from "../_components/ui";
import { Chapters, ClipDialog, Clips, Highlights, SummaryCard, Transcript, ViewersAndGaps } from "../_components/watch-panels";
import { api, ApiError, type Clip, type ShareInfo } from "../_lib/api";
import { clipOutside, dateTime, duration, movedTo, serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { keepFocus } from "../_lib/keep-focus";
import { withOpenEnd } from "../_lib/player";
import { platformOf, setServices } from "../_lib/services";
import { askEvery } from "../_lib/shares";
import { unattended } from "../_lib/use-live";

type Shown = ShareInfo & { token: string };

// Recordings and clips for someone without an account. The token is in the fragment (/share#<token>), which no request
// carries, so it reaches only the /play/ routes and no server's log of pages.
export default function SharePage() {
  const [shared, setShared] = useState<Shown | "dead" | "locked" | null>(null);
  // whether the video shown plays by itself: the next one of a list, or one picked from it
  const [playOn, setPlayOn] = useState(false);

  // which question was the last, and the last that is over: the answer to one before it no longer counts
  const asked = useRef(0);
  const answered = useRef(0);

  // Shows the link's first video, which is what counts as opening it, or the one with the id `item`. Whether it was answered.
  const show = useCallback(async (token: string, item?: number) => {
    const turn = ++asked.current;
    const late = () => turn !== asked.current || !current(token);
    try {
      const info = await ask(item == null ? token : `${token}.${item}`).catch((e) => {
        // taken out of the link, or in the trash by now: the others still play
        if (item == null || !refused(e) || late()) throw e;
        return ask(token);
      });
      if (late()) return true;
      if (info.locked) setShared("locked");
      else {
        setServices(info.services);
        const ends = info.status === "recording" ? { chapters: withOpenEnd(info.chapters), titles: withOpenEnd(info.titles) } : null;
        setShared({ ...info, ...ends, token });
      }
      return true;
    } catch (e) {
      // No fragment and a refused token end the same way: nothing tells whether a link existed. A request that didn't get an
      // answer (offline, the server restarting) proves nothing.
      const over = !token || refused(e);
      if (over && !late()) setShared("dead");
      return over;
    } finally {
      if (turn === asked.current) answered.current = turn;
    }
  }, []);

  // Asks again what became of the video shown, but not over a question that is still open: it may be about another one, picked
  // from the list.
  const refresh = useCallback(async (s: Shown) => {
    if (asked.current === answered.current) await show(s.token, s.item);
  }, [show]);
  useEffect(() => {
    const every = shared && typeof shared === "object" ? askEvery(shared) : 0;
    if (!every) return;
    const timer = setInterval(() => unattended() || refresh(shared as Shown), every);
    return () => clearInterval(timer);
  }, [shared, refresh]);

  // as in the app's shell: what had the focus can go, such as the player for the next video's
  useEffect(keepFocus, []);

  useEffect(() => {
    let retry: ReturnType<typeof setTimeout> | undefined;
    const open = async () => {
      const token = location.hash.slice(1);
      if (!(await show(token)) && current(token)) retry = setTimeout(open, 5000);
    };
    open();
    // another link pasted into this tab changes only the fragment, which loads no page
    const reopen = () => {
      clearTimeout(retry);
      setShared(null);
      setPlayOn(false);
      open();
    };
    window.addEventListener("hashchange", reopen);
    return () => {
      clearTimeout(retry);
      window.removeEventListener("hashchange", reopen);
    };
  }, [show]);

  const pick = (s: Shown, item: number) => {
    setPlayOn(true);
    show(s.token, item);
  };

  // the list of videos as the app's sidebar, with the name at its top
  const sidebar = shared != null && typeof shared === "object" && shared.items.length > 1;

  return (
    // as tall as the window, so a player on its own shrinks to keep its controls in sight (a phone held sideways included);
    // what doesn't fit even then scrolls, as does what is beside it
    <div className={`flex h-dvh flex-col overflow-y-auto ${sidebar ? "3xl:pt-6 3xl:pl-60" : ""}`}>
      <header className={`flex shrink-0 px-4 py-4 font-semibold md:px-6 ${sidebar ? "3xl:fixed 3xl:top-0 3xl:left-0 3xl:z-10" : ""}`}>
        {/* whoever got the link may not know Tapedeck; a tab of its own, so the video goes on */}
        <a href={WEBSITE} target="_blank" rel="noreferrer" className="flex items-center gap-2.5">
          <LogoMark />
          Tapedeck
        </a>
      </header>
      {shared === "dead" ? (
        <Dead />
      ) : shared === "locked" ? (
        <Locked onOpen={() => show(location.hash.slice(1))} />
      ) : shared ? (
        <Shared
          s={shared}
          playOn={playOn}
          onPick={(item) => pick(shared, item)}
          // a link that ends while it plays only stalls the video: what is left of it, info tells, unless it can't be asked
          onError={() => refresh(shared)}
        />
      ) : (
        <ShareSkeleton />
      )}
    </div>
  );
}

type Answer = (ShareInfo & { locked?: false }) | { locked: true };
const ask = (token: string) => (token ? api<Answer>(`/play/${encodeURIComponent(token)}/info`) : Promise.reject());
const refused = (e: unknown) => e instanceof ApiError && e.status < 500;
// an answer for a link pasted over since it was asked for: it no longer counts
const current = (token: string) => token === location.hash.slice(1);

// for a video on its own: as wide as the watch page's player beside the sidebar at 1920 px, and it gives way to what else
// has to fit the window's height
const alone = "mx-auto flex min-h-0 w-full max-w-320 flex-1 flex-col px-4 pb-6 md:px-6";
const givingWay = "flex min-h-0 flex-1 flex-col gap-4";

function Shared({ s, playOn, onPick, onError }: { s: Shown; playOn: boolean; onPick: (item: number) => void; onError: () => Promise<void> }) {
  const { t, lang } = useT();
  const video = useRef<HTMLVideoElement>(null);
  const [theaterOn, onTheater] = useTheater(s.token);
  const [position, setPosition] = useState(0);
  const [paused, setPaused] = useState(true);
  const [sleep, onSleep] = useState<Sleep>(null);
  const [clip, setClip] = useState<Clip | null>(null);
  // not saved yet: its parts so far, as a stream that grows while it records
  const live = s.status === "recording" || s.status === "processing";
  // The player in place (`key` names it): where it starts, whether it plays on or joins live, and whether it gave up. `by` is
  // what its times go by: the gaps that are filled in while the recording is being saved don't move them.
  const key = `${s.item}-${live}`;
  const first = { key, item: s.item, start: 0, playing: playOn, fromLive: s.status === "recording", failed: false, by: s };
  const [opened, setOpened] = useState(first);
  if (opened.item !== s.item) {
    // Another of the link's videos: these were about the one before. The page itself stays, and with it theater mode and
    // what is fullscreen.
    setOpened(first);
    setPosition(0);
    setClip(null);
    if (sleep === "chapter") onSleep(null);
  } else if (opened.key !== key) {
    // the same one, saved by now: it goes on at the moment the last player got to, playing if that one was
    const at = position || opened.start;
    const start = at >= 1 ? movedTo(at, opened.by, s) : at;
    setOpened({ ...first, start, playing: !paused, fromLive: false });
    setPosition(start);
  } else if (s.status === "recording" && opened.by !== s) setOpened({ ...opened, by: s });
  const plays = s.status === "done" || (live && !opened.failed);
  const theater = theaterOn && plays;
  const pending =
    s.status === "processing"
      ? t("The stream is over, and the video is being saved.")
      : s.status === "recording" && !s.capturing
        ? t("The recording is interrupted. It goes on here by itself.")
        : null;
  const from = `/play/${encodeURIComponent(s.token)}.${s.item}`;
  const heat = useHeatmap(s.chat || s.highlights ? from : null, s.status === "recording", live ? 0 : 1);
  // the same function throughout, for the transcript's list
  const seek = useCallback((secs: number) => {
    if (!video.current) return;
    video.current.currentTime = secs;
    video.current.play().catch(() => {});
  }, []);
  const stream = s.title || t("Untitled stream");
  const name = s.clip?.name || stream;
  useTitle(name);

  // in theater mode its place is kept until it is known, so that the video doesn't grow and shrink as the next one starts
  const hasChat = heat ? heat.counts.some((n) => n > 0) : theater && s.chat;
  const several = s.items.length > 1;
  const graphs = s.viewers.length > 1 || s.gaps.length > 0;
  const beside = hasChat || !!heat?.highlights.length || s.chapters.length > 0 || s.titles.length > 1 || graphs || s.summary != null;
  const below = s.clips.length > 0 || s.transcript;
  const roomy = several || beside || below;
  const next = s.items[s.items.findIndex((i) => i.id === s.item) + 1];

  // One tree for all layouts, theater mode included: what is beside the video may come late, and a player elsewhere in it
  // would start over.
  return (
    <main
      data-theater={theater || undefined}
      className={
        theater
          ? theaterGrid(hasChat)
          : !roomy
            ? `animate-fade ${alone}`
            : `mx-auto grid w-full animate-fade gap-6 px-4 pb-8 md:px-6 ${
                // the rows: the player's and the list's are as tall as they are, and what is beside them runs on past that
                beside ? `max-w-420 xl:grid-cols-[minmax(0,1fr)_20rem] ${several ? "xl:grid-rows-[auto_auto_1fr]" : "xl:grid-rows-[auto_1fr]"}` : "max-w-320"
              }`
      }
    >
      <div className={theater ? "min-h-0 min-w-0" : roomy ? "min-w-0 space-y-4" : givingWay}>
        <div hidden={theater} className="flex shrink-0 flex-wrap items-end justify-between gap-x-4 gap-y-3">
          <div className="min-w-0 space-y-1">
            <h1 className="text-xl font-medium wrap-anywhere">{name}</h1>
            {s.clip?.name && <p className="text-fg-2">{stream}</p>}
            <p className="flex flex-wrap items-center gap-2 text-sm text-muted">
              {live &&
                (pending ? (
                  <span className={`${badge} bg-warn-soft text-warn`}>{s.status === "processing" ? t("Being saved") : t("Interrupted")}</span>
                ) : (
                  <LiveBadge />
                ))}
              <span>
                {s.channel} · {dateTime(s.started_at, lang)}
              </span>
            </p>
          </div>
          {s.download && (
            <a href={`/api${from}/media?download=true`} download className={button.secondary}>
              <DownloadIcon />
              {t("Download")}
            </a>
          )}
        </div>
        {/* what goes fullscreen, so that it stays when the player is the next video's */}
        <div className={theater ? "h-full" : roomy ? undefined : "flex min-h-40 flex-col"}>
          {plays ? (
            <Player
              key={opened.key}
              h={s}
              from={from}
              videoRef={video}
              live={live}
              fromLive={opened.fromLive}
              start={opened.start}
              playing={opened.playing}
              pending={pending}
              heat={heat}
              theater={theater}
              onTheater={onTheater}
              onPosition={setPosition}
              onPaused={setPaused}
              chapters={opened.by.chapters}
              sleep={sleep}
              onSleep={onSleep}
              // one that isn't saved yet goes on as the saved one first
              onEnded={live ? undefined : next && (() => onPick(next.id))}
              onError={onError}
              // most often it was saved since the page last asked, or the link ended
              onLiveFailed={() => onError().then(() => setOpened((now) => (now.key === key ? { ...now, failed: true } : now)))}
              // what is beside it scrolls past, but the whole video still fits the window
              className={roomy ? "max-h-[calc(100dvh-2rem)]" : ""}
            />
          ) : (
            <Thumbnail src={null} className={`w-full rounded-2xl ${imageEdge}`}>
              <p role="alert" className="absolute inset-x-0 bottom-0 bg-black/70 px-4 py-3 text-sm text-white">
                {s.status === "failed"
                  ? t("This video isn't available at the moment.")
                  : s.status === "processing"
                    ? pending
                    : t("This recording can't be played here right now. Reload the page to try again.")}
              </p>
            </Thumbnail>
          )}
        </div>
        {s.expires_at != null && (
          <p hidden={theater} className="shrink-0 text-sm text-muted">
            {t("This link is valid until {date}", { date: dateTime(s.expires_at, lang) })}
          </p>
        )}
      </div>
      {several && <Playlist {...s} hidden={theater} onPick={onPick} />}
      {beside && (
        // on a phone it comes right under the player, or under the list
        <aside key={s.item} hidden={theater && !hasChat} className={theater ? "min-h-0" : "min-w-0 space-y-6 xl:col-start-2 xl:row-span-full"}>
          {hasChat && (
            <ChatReplay
              // a saved one's starts afresh: the gaps that were filled in moved it
              key={key}
              from={from}
              recording={s.item}
              platform={platformOf(s.login)}
              userId={s.user_id}
              position={position}
              live={live}
              videoRef={video}
              fill={theater}
              onLeave={theater ? () => onTheater(false) : undefined}
              onSeek={seek}
            />
          )}
          <div hidden={theater} className="space-y-6">
            {s.chapters.length > 0 && <Chapters title={t("Chapters")} chapters={s.chapters} position={position} onSeek={seek} />}
            {!!heat?.highlights.length && <Highlights from={from} highlights={heat.highlights} recording={s} position={position} onSeek={seek} />}
            {/* one title has nothing to jump between */}
            {s.titles.length > 1 && <Chapters title={t("Titles")} chapters={s.titles} position={position} onSeek={seek} />}
            {graphs && <ViewersAndGaps viewers={s.viewers} gaps={s.gaps} login={s.login} length={s.stream_secs} onSeek={seek} />}
            {s.summary && <SummaryCard summary={s.summary} onSeek={seek} />}
          </div>
        </aside>
      )}
      {below && (
        <div key={`below ${s.item}`} hidden={theater} className="min-w-0 space-y-6">
          {s.clips.length > 0 && (
            <Clips
              clips={s.clips.map((c) => ({ ...c, outside: outside(c, s) }))}
              admin={false}
              onOpen={(c) => {
                video.current?.pause();
                setClip(c);
              }}
              download={s.download ? (c) => `/api${from}/clips/${c.id}?download=true` : undefined}
            />
          )}
          {s.transcript && <Transcript from={from} version="" position={position} onSeek={seek} />}
        </div>
      )}
      {clip && <ClipDialog clip={clip} src={`/api${from}/clips/${clip.id}`} onClose={() => setClip(null)} />}
    </main>
  );
}

// the length leaves out the gaps already
const outside = (c: Clip, s: ShareInfo) => clipOutside(c, { started_at: 0, ended_at: s.length, stream_started_at: null, missing: 0 });

// The link's videos, the one playing marked; the next one follows by itself. Where the window has the room beside all the rest
// (3xl) it is where the app has its sidebar, as tall as the window; elsewhere right under the player, which keeps its width.
function Playlist({ items, item, hidden, onPick }: ShareInfo & { hidden: boolean; onPick: (item: number) => void }) {
  const { t, lang } = useT();
  const list = useRef<HTMLOListElement>(null);
  // the one playing comes into view in the list; scrollIntoView would move the page as well
  useEffect(() => {
    const box = list.current;
    const row = box?.querySelector<HTMLElement>("[aria-current]")?.parentElement;
    if (!box || !row) return;
    const below = row.offsetTop + row.offsetHeight - box.clientHeight;
    box.scrollTop = Math.min(row.offsetTop, Math.max(below, box.scrollTop));
  }, [item]);
  return (
    <section
      hidden={hidden}
      className="space-y-2 3xl:fixed 3xl:inset-y-0 3xl:left-0 3xl:flex 3xl:w-60 3xl:flex-col 3xl:border-r 3xl:border-border 3xl:bg-surface 3xl:pt-18"
    >
      <h2 className="flex justify-between text-sm font-medium 3xl:px-6">
        {t("Videos")} <span className="font-normal text-muted">{items.length}</span>
      </h2>
      <ol
        ref={list}
        className="relative max-h-96 space-y-0.5 overflow-y-auto rounded-xl border border-border bg-surface p-1 3xl:max-h-none 3xl:flex-1 3xl:rounded-none 3xl:border-0 3xl:px-3 3xl:pb-3"
      >
        {items.map((i) => (
          <li key={i.id}>
            <button
              type="button"
              aria-current={i.id === item || undefined}
              onClick={() => onPick(i.id)}
              className={`block w-full rounded-lg px-3 py-2 text-left ${i.id === item ? "bg-accent-soft" : "hover:bg-raised"}`}
            >
              <span className="line-clamp-2 text-sm wrap-anywhere">{i.clip?.name || i.title || t("Untitled stream")}</span>
              <span className="flex justify-between gap-3 text-xs text-muted">
                {/* the sidebar has no room for both in a line */}
                <span className="min-w-0 wrap-anywhere">
                  {i.channel}
                  <span className="3xl:hidden"> · </span>
                  <span className="3xl:block">{dateTime(i.started_at, lang)}</span>
                </span>
                <span className="shrink-0">{i.status === "recording" ? <LiveBadge /> : i.length != null && duration(i.length)}</span>
              </span>
            </button>
          </li>
        ))}
      </ol>
    </section>
  );
}

// a message in the middle of the window, not of the space below the header: the padding lifts it by half its 64 px, about
// half the header's height
const middle = "m-auto w-full animate-fade px-4 pb-16";

function Dead() {
  const { t } = useT();
  useTitle(t("This link no longer works"));
  return (
    <main className={`${middle} max-w-md`}>
      <Empty title={<h1>{t("This link no longer works")}</h1>} text={t("This link has expired or was revoked.")} />
    </main>
  );
}

// Asks for the link's password; the server then knows this browser.
function Locked({ onOpen }: { onOpen: () => Promise<unknown> }) {
  const { t } = useT();
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  useTitle(t("This link needs a password"));
  const [opening, onSubmit] = useSubmit(async () => {
    setError("");
    try {
      await api(`/play/${encodeURIComponent(location.hash.slice(1))}/unlock`, "POST", { password });
      await onOpen();
    } catch (e) {
      setError((e as Error).message);
    }
  });
  return (
    <main className={`${middle} max-w-sm`}>
      <form className={`${panel} space-y-5 p-6`} onSubmit={onSubmit}>
        <div className="space-y-1">
          <h1 className="font-medium">{t("This link needs a password")}</h1>
          <p className="text-sm text-muted">{t("Whoever sent you the link knows it.")}</p>
        </div>
        <Label text={t("Password")}>
          <input
            className={field}
            type="password"
            autoComplete="off"
            autoFocus
            required
            aria-invalid={!!error}
            aria-describedby={error ? "share-error" : undefined}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        </Label>
        {error && (
          <p id="share-error" role="alert" className="text-sm text-danger">
            {serverText(error, t)}
          </p>
        )}
        <SubmitButton className={`${button.primary} w-full`} running={opening}>
          {t("Open")}
        </SubmitButton>
      </form>
    </main>
  );
}

// the title, the line under it, the player and the date it runs out, as Shared lays them out for a video on its own
function ShareSkeleton() {
  return (
    <main className={alone}>
      <div aria-hidden className={givingWay}>
        <div className="shrink-0 space-y-2">
          <Skeleton className="h-7 w-2/3 rounded-lg" />
          <Skeleton className="h-4 w-64 max-w-2/3 rounded" />
        </div>
        <Skeleton className="aspect-video min-h-40 w-full rounded-2xl" />
        <Skeleton className="h-4 w-56 max-w-2/3 shrink-0 rounded" />
      </div>
    </main>
  );
}
