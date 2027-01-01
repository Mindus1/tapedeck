"use client";

import Link from "next/link";
import { Fragment, type ReactNode, useCallback, useEffect } from "react";
import { useActions } from "./_components/actions";
import { ActivityList, ActivitySkeleton } from "./_components/activity-list";
import { loadNowLayout } from "./_components/appearance";
import { cardGrid, CardsSkeleton, EntryThumbnail, entryMenu, RecordingCard, runningEntry, skipFetch, starItem, stopRecording, videoCard } from "./_components/entry";
import { PlayIcon, PlusIcon } from "./_components/icons";
import { type ChannelGroup, groupSchedules, resumeSchedule, ScheduleChip } from "./_components/schedules";
import { FailingServices } from "./_components/settings-overview";
import { Setup } from "./_components/setup";
import { useShell } from "./_components/shell";
import { ActionButton, Avatar, button, ChannelLink, Empty, link, LiveDot, Menu, Notice, PageTitle, panel, rows, RowsSkeleton, Section, ServiceIcons, Skeleton } from "./_components/ui";
import { type Activity, type Announced, api, type HistoryEntry, type NowLayout, type Recording, type Schedule, type Usual } from "./_lib/api";
import { announcedText, channelHref, clock, dayLabel, duration, isoDate, liveHref, size, usualText, watchHref } from "./_lib/format";
import { useT } from "./_lib/i18n";
import { arrange, type NowSection } from "./_lib/now-layout";
import { itemOf } from "./_lib/shares";
import { useKept, useLive, useNow } from "./_lib/use-live";

export default function NowPage() {
  const { settings, me, openRecord } = useShell();
  const { t } = useT();
  const [recordings, setRecordings] = useKept<Recording[]>("now.recordings", []);
  const [schedules, setSchedules] = useKept<Schedule[]>("now.schedules", []);
  const [recent, setRecent] = useKept<HistoryEntry[]>("now.recent", []);
  const [watching, setWatching] = useKept<HistoryEntry[]>("now.watching", []);
  // null until they are in, so Up next doesn't say "When they go live" first
  const [hints, setHints] = useKept<Hints | null>("now.hints", null);
  const [activity, setActivity] = useKept<Activity[]>("now.activity", []);
  const [layout, setLayout] = useKept<NowLayout | null>("now.layout", null);
  const [loaded, setLoaded] = useKept("now.loaded", false);

  const load = useCallback(async () => {
    const [r, c, h, a, w, l] = await Promise.all([
      api<Recording[]>("/recordings"),
      api<Schedule[]>("/channels"),
      api<HistoryEntry[]>("/history?status=processing,done,failed&limit=10"),
      api<Activity[]>("/activity"),
      api<HistoryEntry[]>("/continue"),
      loadNowLayout(),
    ]);
    // what Up next says about a channel's next stream; the page works without it
    Promise.all([api<Hints["usual"]>("/usual"), api<Hints["announced"]>("/announced")])
      .then(([usual, announced]) => setHints({ usual, announced }))
      .catch(() => setHints((h) => h ?? { usual: {}, announced: {} }));
    setWatching(w);
    setRecordings(r);
    setSchedules(c);
    setRecent(h);
    setActivity(a.slice(0, 8));
    setLayout(l);
    setLoaded(true);
  }, [setRecordings, setSchedules, setRecent, setWatching, setHints, setActivity, setLayout, setLoaded]);
  const error = useLive(load, ["recordings", "history", "schedules", "activity", "layout"]);
  // the running recordings' sizes grow without events, so these are asked for more often
  const loadRunning = useCallback(async () => setRecordings(await api<Recording[]>("/recordings")), [setRecordings]);
  useLive(loadRunning, [], 5_000);
  const waiting = groupSchedules(schedules.filter((s) => !s.recording));
  // a fresh install: no credentials yet, or nothing scheduled or recorded so far
  const fresh = settings && loaded && schedules.length === 0 && recent.length === 0;
  // a failed load shows its error instead
  const waitingForData = !loaded && !error;
  const { order, hidden } = arrange(layout);

  // by their names in _lib/now-layout.ts, shown in the order the viewer gave them (Settings › Appearance)
  const sections: Record<NowSection, ReactNode> = {
    recording: (recordings.length > 0 || !fresh) && (
      <Section
        title={
          <>
            {recordings.length > 0 && <LiveDot pulse />}
            {t("Recording now")}
            <span className="font-normal text-muted">{recordings.length || ""}</span>
          </>
        }
      >
        {recordings.length === 1 ? (
          <LiveCard r={recordings[0]} />
        ) : recordings.length > 1 ? (
          <Cards entries={recordings.map(runningEntry)} />
        ) : waitingForData ? (
          <LiveCardSkeleton />
        ) : (
          loaded &&
          !fresh && (
            <Empty title={t("Nothing is being recorded")} text={t("Channels you schedule are recorded here as soon as they go live.")}>
              {openRecord && (
                <button type="button" className={button.primary} onClick={openRecord}>
                  <PlusIcon />
                  {t("Record a channel")}
                </button>
              )}
            </Empty>
          )
        )}
      </Section>
    ),
    next: (
      <div className="grid gap-8 lg:grid-cols-[minmax(0,1fr)_22rem]">
        <div className="min-w-0">
          <Section
            title={t("Up next")}
            extra={
              <Link href="/channels" className={`text-sm ${link}`}>
                {t("All channels")}
              </Link>
            }
          >
            {waiting.length > 0 ? (
              <UpNext groups={waiting} hints={hints} />
            ) : waitingForData ? (
              <RowsSkeleton n={2} />
            ) : (
              loaded && <p className="text-sm text-muted">{recordings.length > 0 ? t("No other channels are scheduled") : t("No channels are scheduled")}</p>
            )}
          </Section>
        </div>
        <Section
          title={t("Activity")}
          extra={
            <Link href="/activity" className={`text-sm ${link}`}>
              {t("All")}
            </Link>
          }
        >
          {activity.length > 0 ? (
            <ActivityList items={activity} />
          ) : waitingForData ? (
            <ActivitySkeleton />
          ) : (
            loaded && <p className="text-sm text-muted">{t("Nothing has happened yet")}</p>
          )}
        </Section>
      </div>
    ),
    // the cards run across the page, as wide as in the Library
    continue: watching.length > 0 && (
      <Section title={t("Continue watching")}>
        <Cards entries={watching} />
      </Section>
    ),
    recent: (
      <Section
        title={t("Recently recorded")}
        extra={
          <Link href="/library" className={`text-sm ${link}`}>
            {t("Open library")}
          </Link>
        }
      >
        {recent.length > 0 ? (
          <Cards entries={recent} />
        ) : waitingForData ? (
          <CardsSkeleton n={5} className={cardGrid} />
        ) : (
          loaded && <p className="text-sm text-muted">{t("No recordings yet")}</p>
        )}
      </Section>
    ),
  };

  return (
    <>
      <PageTitle>{t("Now")}</PageTitle>
      {error && <Notice ok={false} text={error} />}
      {me?.old_image && (
        <Notice
          warn
          text={t(
            "Tapedeck's Docker image has moved, and its old address stops getting updates in a few versions. In compose.yaml, change the image to this, with your own tag if it isn't latest:\n{line}\n\nThen run this in the same folder:\n{command}",
            { line: "image: ghcr.io/ferrichrome/tapedeck:latest", command: "docker compose pull && docker compose up -d" },
          )}
        />
      )}
      <FailingServices />
      {fresh && me?.role === "admin" && openRecord && <Setup settings={settings} onRecord={openRecord} />}
      {order
        .filter((section) => !hidden.includes(section))
        .map((section) => (
          <Fragment key={section}>{sections[section]}</Fragment>
        ))}
    </>
  );
}

// The one running recording, wide: its card's thumbnail, and beside it what the stream shows now and the buttons. Two or
// more are plain cards.
function LiveCard({ r }: { r: Recording }) {
  const { act } = useActions();
  const { admin, share } = useShell();
  const { t, lang } = useT();
  const entry = runningEntry(r);
  const stop = (remove = false) => act(() => stopRecording(r.login, t, remove));
  // the server leaves out a start it can't trust (a stream running for days, another site's)
  const startDelay = r.stream_started_at != null ? r.started_at - r.stream_started_at : null;
  return (
    // only its thumbnail is a link, so its border doesn't change on hover
    <article className={`animate-fade ${videoCard} border-border lg:flex-row`}>
      <Link href={liveHref(r.history_id)} className="lg:w-1/2">
        {/* before the chips on the picture, which say its state */}
        <span className="sr-only">{t("Watch {name} live", { name: r.display_name })}</span>
        <EntryThumbnail h={entry} />
      </Link>
      {/* min-w-0: a long title, kept on one line, would otherwise squeeze the preview beside it */}
      <div className="flex min-w-0 flex-1 flex-col gap-3 p-4 lg:p-6">
        <div className="flex items-center gap-3">
          <Avatar src={r.profile_image_url} name={r.display_name} live className="size-9 text-sm" />
          <div className="min-w-0 flex-1">
            <p className="flex items-baseline gap-1.5 text-sm">
              <span className="max-w-3/4 shrink-0 truncate" title={r.display_name}>
                <ChannelLink login={r.login} name={r.display_name} />
              </span>
              {r.game_name && <span className="truncate text-muted">· {r.game_name}</span>}
            </p>
            <p className="truncate text-lg text-fg" title={r.title ?? undefined}>
              {r.title || t("Untitled stream")}
            </p>
          </div>
          <ServiceIcons login={r.login} />
          <Menu
            label={t("More for {name}", { name: r.display_name })}
            items={[
              { label: t("Open channel"), href: channelHref(r.login) },
              starItem(entry, act, t),
              ...(share ? [{ label: t("Share…"), onClick: () => share([itemOf(entry)]) }] : []),
              ...(admin ? [{ label: t("Stop and remove schedule"), danger: true, onClick: () => stop(true) }] : []),
            ]}
          />
        </div>
        <p className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted">
          <span>{r.quality}</span>
          {r.bytes != null && <span>{size(r.bytes, lang)}</span>}
          {r.viewer_count != null && <span>{t("{n} viewers", { n: r.viewer_count.toLocaleString(lang) })}</span>}
          {startDelay != null && <span>{t("Started {time} after going live", { time: duration(startDelay) })}</span>}
        </p>
        {r.chapters.length > 0 && (
          <ol className="flex flex-wrap gap-1.5 text-xs">
            {r.chapters.map((c) => (
              <li key={c.start} className="rounded-md bg-raised px-2 py-1 text-fg-2">
                <span className="text-muted">{clock(c.start)}</span> {c.title}
              </li>
            ))}
          </ol>
        )}
        <div className="mt-auto flex flex-wrap gap-2">
          <Link href={liveHref(r.history_id)} className={button.primary}>
            <PlayIcon />
            {t("Watch live")}
          </Link>
          <Link href={watchHref(r.history_id)} className={button.secondary}>
            {t("From the start")}
          </Link>
          {admin && r.progress?.step === "fetching" && (
            <ActionButton className={button.secondary} onClick={() => act(() => skipFetch(r.history_id, t))}>
              {t("Skip the missed parts")}
            </ActionButton>
          )}
          {admin && (
            <ActionButton
              className={button.secondary}
              title={t("Stops this recording. An every-stream schedule pauses until the channel has been offline for 5 minutes.")}
              onClick={() => stop()}
            >
              {t("Stop")}
            </ActionButton>
          )}
        </div>
      </div>
    </article>
  );
}

// The LiveCard while the page loads: the preview, then the channel, the details and the buttons.
function LiveCardSkeleton() {
  return (
    <div aria-hidden className={`animate-wait ${videoCard} border-border lg:flex-row`}>
      <Skeleton className="aspect-video w-full lg:w-1/2" />
      <div className="flex flex-1 flex-col gap-3 p-4 lg:p-6">
        <div className="flex items-center gap-3">
          <Skeleton className="size-9 shrink-0 rounded-full" />
          <div className="flex-1 space-y-2">
            <Skeleton className="h-3.5 w-32 rounded" />
            <Skeleton className="h-5 w-3/4 rounded" />
          </div>
        </div>
        <Skeleton className="h-3 w-56 max-w-full rounded" />
        <div className="mt-auto flex gap-2">
          <Skeleton className="h-9.5 w-32 rounded-lg" />
          <Skeleton className="h-9.5 w-32 rounded-lg" />
        </div>
      </div>
    </div>
  );
}

type Hints = { usual: Record<string, Usual>; announced: Record<string, Announced[]> };

// Channels waiting for their next stream, with the next planned day, the next announced stream, or when
// they usually go live.
function UpNext({ groups, hints }: { groups: ChannelGroup[]; hints: Hints | null }) {
  const { act } = useActions();
  const { admin } = useShell();
  const { t, lang } = useT();
  const nextDays = useNextPlannedDays(groups);
  const resume = (s: Schedule) =>
    act(async () => {
      await resumeSchedule(s);
      return `${s.display_name}: ${t("resumed")}`;
    });
  return (
    <ul className={`animate-fade ${rows} ${panel}`}>
      {groups.map((g) => {
        const paused = g.schedules.find((s) => s.paused);
        const planned = nextDays?.[g.login];
        const announced = hints?.announced[g.login]?.[0];
        const usual = hints?.usual[g.login];
        // when it usually streams says nothing where only planned days are recorded and none is left
        const idle = planned === null && g.schedules.every((s) => s.kind === "planned");
        return (
          <li key={g.login} className="flex items-center gap-3 px-4 py-3">
            <Avatar src={g.profile_image_url} name={g.display_name} login={g.login} className="size-9 text-sm" />
            {/* without room beside the name, what comes next wraps under it */}
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-2">
              <div className="min-w-48 flex-1 space-y-1">
                <ChannelLink login={g.login} name={g.display_name} />
                <div className="flex flex-wrap gap-1.5">
                  {g.schedules.map((s) => (
                    <ScheduleChip key={s.kind} s={s} />
                  ))}
                </div>
              </div>
              {paused && admin ? (
                <ActionButton className={button.small} aria-label={`${t("Resume now")}: ${g.display_name}`} onClick={() => resume(paused)}>
                  {t("Resume now")}
                </ActionButton>
              ) : (
                hints &&
                nextDays && (
                  <span className="text-sm text-muted">
                    {planned
                      ? t("Next: {day}", { day: planned })
                      : idle
                        ? t("No planned day soon")
                        : announced
                          ? announcedText(announced, t, lang)
                          : usual
                            ? usualText(usual, t)
                            : t("When they go live")}
                  </span>
                )
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}

// login → "Monday" / "3 Nov" for channels with planned days; the rules are evaluated by the server.
function useNextPlannedDays(groups: ChannelGroup[]) {
  const { t, lang } = useT();
  // null until the first answer
  const [days, setDays] = useKept<Record<string, string | null> | null>("now.days", null);
  const plans = JSON.stringify(groups.flatMap((g) => g.schedules.filter((s) => s.plan && !s.paused).map((s) => [s.login, s.plan])));
  // asked again on a page still open the next day
  const from = isoDate(new Date(useNow(60_000) * 1000));
  useEffect(() => {
    const today = new Date(`${from}T00:00`);
    const to = isoDate(new Date(today.getFullYear(), today.getMonth(), today.getDate() + 60));
    let current = true;
    Promise.all(
      (JSON.parse(plans) as [string, unknown][]).map(async ([login, plan]) => {
        const found = await api<string[]>("/plan/days", "POST", { plan, from, to, login }).catch(() => []);
        return [login, found[0] ? dayLabel(new Date(`${found[0]}T00:00`).getTime() / 1000, t, lang) : null] as const;
      }),
    ).then((entries) => current && setDays(Object.fromEntries(entries)));
    return () => {
      current = false;
    };
  }, [plans, from, t, lang, setDays]);
  return days;
}

// A row of video cards; running ones count their length by the second.
function Cards({ entries }: { entries: HistoryEntry[] }) {
  const { act } = useActions();
  const { admin, share } = useShell();
  const { t } = useT();
  return (
    <ul className={`animate-fade ${cardGrid}`}>
      {entries.map((h) => (
        <RecordingCard key={h.id} h={h} menu={entryMenu(h, act, t, admin, share)} />
      ))}
    </ul>
  );
}
