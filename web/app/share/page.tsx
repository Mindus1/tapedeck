"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import { ChatReplay } from "../_components/chat-replay";
import { DownloadIcon, LogoMark } from "../_components/icons";
import { BarePlayer } from "../_components/player";
import { useHeatmap } from "../_components/timeline";
import { button, Empty, field, Label, panel, Skeleton, SubmitButton, useSubmit, useTitle } from "../_components/ui";
import { Chapters, ClipDialog, Clips, Highlights, SummaryCard, Transcript, ViewersAndGaps } from "../_components/watch-panels";
import { api, ApiError, type Clip, type ShareInfo } from "../_lib/api";
import { clipOutside, dateTime, duration, serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { keepFocus } from "../_lib/keep-focus";
import { platformOf, setServices } from "../_lib/services";

type Shown = ShareInfo & { token: string };

// Recordings and clips for someone without an account. The token is in the fragment (/share#<token>), which no request
// carries, so it reaches only the /play/ routes and no server's log of pages.
export default function SharePage() {
  const [shared, setShared] = useState<Shown | "dead" | "locked" | null>(null);
  // whether the video shown plays by itself: the next one of a list, or one picked from it
  const [playOn, setPlayOn] = useState(false);

  // which question was the last: the answer to one before it no longer counts
  const asked = useRef(0);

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
        setShared({ ...info, token });
      }
      return true;
    } catch (e) {
      // No fragment and a refused token end the same way: nothing tells whether a link existed. A request that didn't get an
      // answer (offline, the server restarting) proves nothing.
      const over = !token || refused(e);
      if (over && !late()) setShared("dead");
      return over;
    }
  }, []);

  // picking a video takes the button that was pressed away for a moment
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

  return (
    // as tall as the window, so a player on its own shrinks to keep its controls in sight (a phone held sideways included);
    // what doesn't fit even then scrolls, as does what is beside it
    <div className="flex h-dvh flex-col overflow-y-auto">
      <header className="flex shrink-0 items-center gap-2.5 px-4 py-4 font-semibold md:px-6">
        <LogoMark />
        Tapedeck
      </header>
      {shared === "dead" ? (
        <Dead />
      ) : shared === "locked" ? (
        <Locked onOpen={() => show(location.hash.slice(1))} />
      ) : shared ? (
        <Shared
          // a new page for another link or video: the old one's state was about the old file
          key={`${shared.token}.${shared.item}`}
          {...shared}
          playOn={playOn}
          onPick={(item) => pick(shared, item)}
          // a link that ends while it plays only stalls the video: what is left of it, info tells, unless it can't be asked
          onError={() =>
            ask(`${shared.token}.${shared.item}`).then(
              (info) => info.locked && current(shared.token) && setShared("locked"),
              (e) => refused(e) && show(shared.token, shared.item),
            )
          }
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

function Shared({ playOn, onPick, onError, ...s }: Shown & { playOn: boolean; onPick: (item: number) => void; onError: () => void }) {
  const { t, lang } = useT();
  const video = useRef<HTMLVideoElement>(null);
  const [position, setPosition] = useState(0);
  const [clip, setClip] = useState<Clip | null>(null);
  const from = `/play/${encodeURIComponent(s.token)}.${s.item}`;
  const heat = useHeatmap(s.chat || s.highlights ? from : null, false, 0);
  // the same function throughout, for the transcript's list
  const seek = useCallback((secs: number) => {
    if (!video.current) return;
    video.current.currentTime = secs;
    video.current.play().catch(() => {});
  }, []);
  const stream = s.title || t("Untitled stream");
  const name = s.clip?.name || stream;
  useTitle(name);

  const hasChat = !!heat?.counts.some((n) => n > 0);
  const several = s.items.length > 1;
  const graphs = s.viewers.length > 1 || s.gaps.length > 0;
  const beside = several || hasChat || !!heat?.highlights.length || s.chapters.length > 0 || s.titles.length > 1 || graphs || s.summary != null;
  const below = s.clips.length > 0 || s.transcript;
  const roomy = beside || below;
  const next = s.items[s.items.findIndex((i) => i.id === s.item) + 1];

  // One tree for both layouts: what is beside the video may come late, and a player elsewhere in it would start over.
  return (
    <main
      className={
        !roomy
          ? alone
          : `mx-auto grid w-full gap-6 px-4 pb-8 md:px-6 ${
              // the rows: the player's is as tall as it is, and what is beside it runs on past that
              beside ? "max-w-420 xl:grid-cols-[minmax(0,1fr)_20rem] xl:grid-rows-[auto_1fr]" : "max-w-320"
            }`
      }
    >
      <div className={roomy ? "min-w-0 space-y-4" : givingWay}>
      <div className="flex shrink-0 animate-fade flex-wrap items-end justify-between gap-x-4 gap-y-3">
        <div className="min-w-0 space-y-1">
          <h1 className="text-xl font-medium wrap-anywhere">{name}</h1>
          {s.clip?.name && <p className="text-fg-2">{stream}</p>}
          <p className="text-sm text-muted">
            {s.channel} · {dateTime(s.started_at, lang)}
          </p>
        </div>
        {s.download && (
          <a href={`/api${from}/media?download=true`} download className={button.secondary}>
            <DownloadIcon />
            {t("Download")}
          </a>
        )}
      </div>
      <BarePlayer
        src={`/api${from}/media`}
        title={name}
        subtitles={s.subtitles ? `/api${from}/subtitles.vtt` : undefined}
        autoPlay={playOn}
        videoRef={video}
        onPosition={setPosition}
        onEnded={next && (() => onPick(next.id))}
        onError={onError}
        // what is beside it scrolls past, but the whole video still fits the window
        className={`animate-fade rounded-2xl ${roomy ? "max-h-[calc(100dvh-2rem)]" : "min-h-40"}`}
      />
      {s.expires_at != null && (
        <p className="shrink-0 animate-fade text-sm text-muted">{t("This link is valid until {date}", { date: dateTime(s.expires_at, lang) })}</p>
      )}
      </div>
      {beside && (
        // on a phone it comes right under the player
        <aside className="min-w-0 space-y-6 xl:col-start-2 xl:row-span-2 xl:row-start-1">
          {several && <Playlist {...s} onPick={onPick} />}
          {hasChat && (
            <ChatReplay from={from} recording={s.item} platform={platformOf(s.login)} userId={s.user_id} position={position} live={false} videoRef={video} fill={false} onSeek={seek} />
          )}
          {s.chapters.length > 0 && <Chapters title={t("Chapters")} chapters={s.chapters} position={position} onSeek={seek} />}
          {!!heat?.highlights.length && (
            // the frames beside them are the seek bar's previews, which a link doesn't open
            <Highlights highlights={heat.highlights} recording={{ id: 0, previews: 0, previews_at: 0 }} position={position} onSeek={seek} />
          )}
          {/* one title has nothing to jump between */}
          {s.titles.length > 1 && <Chapters title={t("Titles")} chapters={s.titles} position={position} onSeek={seek} />}
          {graphs && <ViewersAndGaps viewers={s.viewers} gaps={s.gaps} login={s.login} length={s.stream_secs} onSeek={seek} />}
          {s.summary && <SummaryCard summary={s.summary} onSeek={seek} />}
        </aside>
      )}
      {below && (
        <div className="min-w-0 space-y-6">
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

// The link's videos, the one playing marked; the next one follows by itself.
function Playlist({ items, item, onPick }: ShareInfo & { onPick: (item: number) => void }) {
  const { t, lang } = useT();
  return (
    <section className="space-y-2">
      <h2 className="flex justify-between text-sm font-medium">
        {t("Videos")} <span className="font-normal text-muted">{items.length}</span>
      </h2>
      <ol className="max-h-96 space-y-0.5 overflow-y-auto rounded-xl border border-border bg-surface p-1">
        {items.map((i) => (
          <li key={i.id}>
            <button
              type="button"
              aria-current={i.id === item || undefined}
              onClick={() => onPick(i.id)}
              className={`flex w-full items-baseline gap-3 rounded-lg px-3 py-2 text-left ${i.id === item ? "bg-accent-soft" : "hover:bg-raised"}`}
            >
              <span className="min-w-0 flex-1">
                <span className="line-clamp-2 text-sm wrap-anywhere">{i.clip?.name || i.title || t("Untitled stream")}</span>
                <span className="block text-xs text-muted">
                  {i.channel} · {dateTime(i.started_at, lang)}
                </span>
              </span>
              {i.length != null && <span className="shrink-0 text-xs text-muted">{duration(i.length)}</span>}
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
