"use client";

import Link from "next/link";
import { Suspense, useCallback, useState } from "react";
import { libraryHidden } from "../../_components/appearance";
import { useShell } from "../../_components/shell";
import { GAP_LABEL, Tip, usePointerAt } from "../../_components/timeline";
import { Avatar, Card, ChannelLink, Empty, Filter, link, Notice, PageTitle, ResetFilters, Segmented, ServiceFilter, Share, Skeleton, Stat } from "../../_components/ui";
import { api, type Gap, type Stats } from "../../_lib/api";
import { duration, size } from "../../_lib/format";
import { type Locale, type T, useT } from "../../_lib/i18n";
import { busiestHour, captured, type ChannelOrder, heatLevel, ordered, periodDate, ticks } from "../../_lib/stats";
import { useLive } from "../../_lib/use-live";
import { useHidden, useQuery } from "../../_lib/use-query";

// The time span and the services come from the address, which a static export only knows in the browser (see
// channel/page.tsx).
export default function StatsPage() {
  return (
    <Suspense fallback={<StatsSkeleton />}>
      <Statistics />
    </Suspense>
  );
}

// English source strings; show them with t()
const SPANS: [string, string][] = [
  ["30", "30 days"],
  ["365", "12 months"],
  ["", "All"],
];

// A length that adds up many recordings: in whole hours once the minutes no longer matter, written as `duration` does.
const long = (seconds: number, lang: Locale) => (seconds < 36_000 ? duration(seconds) : `${Math.round(seconds / 3600).toLocaleString(lang)}h`);
const percent = (share: number, lang: Locale) => share.toLocaleString(lang, { style: "percent", maximumFractionDigits: 1 });
const recordings = (n: number, t: T, lang: Locale) => (n === 1 ? t("1 recording") : t("{n} recordings", { n: n.toLocaleString(lang) }));

function Statistics() {
  const { t, lang } = useT();
  const [params, setQuery] = useQuery();
  const span = SPANS.some(([days]) => days === params.get("days")) ? params.get("days")! : "";
  // the Library's own choice of services; null until the stored one is read, so nothing loads unfiltered first
  const all = useShell().services;
  const ids = all.map((s) => s.id);
  const [hidden, setHidden] = useHidden(libraryHidden, ids);
  const services = ids.filter((id) => !hidden?.includes(id)).join();
  const [stats, setStats] = useState<{ of: string; stats: Stats } | null>(null);
  const query = `days=${span || 0}${hidden?.length ? `&services=${services}` : ""}`;
  const ready = hidden != null;
  const load = useCallback(async (current: () => boolean) => {
    if (!ready) return;
    const stats = await api<Stats>(`/stats?${query}`);
    // the first look at all of a large Library takes a moment
    if (current()) setStats({ of: query, stats });
  }, [query, ready]);
  const error = useLive(load, ["history"], 60_000);
  const s = stats?.stats;

  return (
    <>
      <nav aria-label={t("Breadcrumb")} className="text-sm text-muted">
        <Link href="/library" className="hover:text-fg">
          {t("Library")}
        </Link>
      </nav>
      <PageTitle
        extra={
          <div className="flex flex-wrap items-center gap-2">
            <Segmented label={t("Time span")} value={span} options={SPANS.map(([days, text]) => [days, t(text)])} onChange={(days) => setQuery({ days })} />
            <ServiceFilter services={all} off={hidden ?? []} onChange={setHidden} />
            <ResetFilters
              active={span !== "" || !!hidden?.length}
              onReset={() => {
                setQuery({ days: null });
                setHidden([]);
              }}
            />
          </div>
        }
      >
        {t("Statistics")}
      </PageTitle>
      {error && <Notice ok={false} text={error} />}
      {!s ? (
        !error && <StatsBody />
      ) : s.recordings === 0 ? (
        <Empty
          title={t("Nothing to count")}
          text={span || hidden?.length ? t("No saved recording is from this time span and these services.") : t("Once a recording is saved, its numbers show here.")}
        />
      ) : (
        // a changed span or service keeps the old numbers, dimmed, until the new ones are there
        <div aria-busy={stats.of !== query} className={`space-y-6 transition-opacity ${stats.of === query ? "" : "opacity-50 delay-200"}`}>
          <p className="max-w-[90ch] text-sm text-muted">
            {t("The saved recordings in your Library, by when they were recorded. What is in the trash or was deleted isn't counted.")}
          </p>
          <Totals s={s} t={t} lang={lang} />
          <Recorded s={s} t={t} lang={lang} />
          {/* two columns that each run their own length, so a short card leaves no hole beside a long one */}
          <div className="grid items-start gap-6 xl:grid-cols-2">
            <div className="space-y-6">
              <Channels s={s} t={t} lang={lang} />
              <Week s={s} t={t} lang={lang} />
            </div>
            <div className="space-y-6">
              <Categories s={s} t={t} lang={lang} />
              <Gaps s={s} t={t} lang={lang} />
              <Storage s={s} t={t} lang={lang} />
            </div>
          </div>
        </div>
      )}
    </>
  );
}

type Part = { s: Stats; t: T; lang: Locale };

function Totals({ s, t, lang }: Part) {
  const share = captured(s.seconds, s.missing);
  return (
    <Card>
      <dl className="grid grid-cols-2 gap-x-4 gap-y-5 sm:grid-cols-3 lg:grid-cols-5">
        <Stat label={t("Recordings")} value={s.recordings.toLocaleString(lang)} />
        <Stat label={t("Total length")} value={long(s.seconds, lang)} />
        <Stat label={t("Total size")} value={size(s.bytes, lang)} hint={s.seconds > 0 ? t("{size} per hour", { size: size((s.bytes / s.seconds) * 3600, lang) }) : undefined} />
        <Stat
          label={t("Watched")}
          value={percent(s.watched / s.recordings, lang)}
          hint={
            s.recordings === 1
              ? t("{n} of 1 recording", { n: s.watched })
              : t("{n} of {total} recordings", { n: s.watched.toLocaleString(lang), total: s.recordings.toLocaleString(lang) })
          }
        />
        <Stat
          label={t("Captured")}
          value={share == null ? "–" : percent(share, lang)}
          hint={s.missing > 0 ? t("{time} missing", { time: duration(s.missing) }) : t("nothing missing")}
        />
      </dl>
    </Card>
  );
}

// What was recorded in each day or month, as columns of hours; the one under the pointer says its numbers.
function Recorded({ s, t, lang }: Part) {
  const n = s.periods.length;
  const axis = ticks(Math.max(...s.periods.map((p) => p.seconds)) / 3600);
  const top = axis.at(-1)! * 3600;
  const { ref, hover, track } = usePointerAt(n);
  const pointed = hover ? Math.min(n - 1, Math.floor(hover.at)) : null;
  const name = (key: string, long?: boolean) =>
    periodDate(key).toLocaleDateString(
      lang,
      s.by === "day"
        ? { day: "numeric", month: long ? "long" : "short", weekday: long ? "short" : undefined, year: long ? "numeric" : undefined }
        : { month: long ? "long" : "short", year: "numeric" },
    );
  const numbers = (p: Stats["periods"][number]) =>
    `${duration(p.seconds)} · ${recordings(p.recordings, t, lang)} · ${size(p.bytes, lang)}`;
  // a name under every column would run into the next: about eight of the days, twelve of the months
  const every = Math.ceil(n / (s.by === "day" ? 8 : 12));
  return (
    <Card title={s.by === "day" ? t("Recorded per day") : t("Recorded per month")}>
      <div className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-xs text-muted">
        <div aria-hidden className="flex h-44 flex-col-reverse justify-between text-right">
          {axis.map((h) => (
            // each on its line of the grid: half its height above it
            <span key={h} className="-my-2 leading-4">
              {h.toLocaleString(lang)}h
            </span>
          ))}
        </div>
        <div className="relative">
          {axis.map((h) => (
            <span key={h} aria-hidden className="absolute inset-x-0 border-t border-border" style={{ bottom: `${((h * 3600) / top) * 100}%` }} />
          ))}
          <div ref={ref} {...track} role="list" className="relative flex h-44 items-end">
            {s.periods.map((p, i) => (
              <div key={p.key} role="listitem" className={`flex h-full min-w-0 flex-1 items-end justify-center px-px ${i === pointed ? "bg-raised" : ""}`}>
                {/* a recorded minute still shows: at least a hairline of a column */}
                <span className={`w-full max-w-6 rounded-t bg-accent ${p.seconds > 0 ? "min-h-px" : ""}`} style={{ height: `${(p.seconds / top) * 100}%` }} />
                <span className="sr-only">
                  {name(p.key, true)}: {numbers(p)}
                </span>
              </div>
            ))}
          </div>
          {hover && pointed != null && (
            <Tip x={((pointed + 0.5) / n) * hover.width} width={hover.width}>
              <p className="px-2 pt-1 text-center text-xs whitespace-nowrap text-fg">{name(s.periods[pointed].key, true)}</p>
              <p className="px-2 pb-1 text-center text-xs whitespace-nowrap">{numbers(s.periods[pointed])}</p>
            </Tip>
          )}
        </div>
        <span />
        <div aria-hidden className="flex">
          {s.periods.map((p, i) => (
            // the latest one is named, and from there every so many back; a phone has room for half of them, unless there
            // are only a few (a name with its year is about as wide as a fifth of a phone)
            <span key={p.key} className="flex min-w-0 flex-1 justify-center whitespace-nowrap">
              {(n - 1 - i) % every === 0 && <span className={n > 4 && (n - 1 - i) % (2 * every) ? "max-sm:hidden" : ""}>{name(p.key)}</span>}
            </span>
          ))}
        </div>
      </div>
    </Card>
  );
}

// English source strings; show them with t()
const ORDERS: [ChannelOrder, string][] = [
  ["seconds", "By length"],
  ["bytes", "By size"],
  ["recordings", "By recordings"],
];
const FEW = 8;

// Who fills the disk, and what of it gets watched.
function Channels({ s, t, lang }: Part) {
  const [by, setBy] = useState<ChannelOrder>("seconds");
  const [all, setAll] = useState(false);
  const channels = ordered(s.channels, by);
  const numeric = "py-2 pl-4 text-right whitespace-nowrap";
  return (
    <Card title={t("Channels")} extra={<Filter small label={t("Order")} value={by} options={ORDERS.map(([v, text]) => [v, t(text)])} onChange={setBy} />}>
      <table className="w-full text-sm">
        <thead>
          <tr className="text-xs text-muted">
            <th className="w-full pb-2 text-left font-normal">{t("Channel")}</th>
            <th className={`${numeric} pt-0 font-normal max-sm:hidden`}>{t("Recordings")}</th>
            <th className={`${numeric} pt-0 font-normal`}>{t("Length")}</th>
            <th className={`${numeric} pt-0 font-normal`}>{t("Size")}</th>
            <th className={`${numeric} pt-0 font-normal max-sm:hidden`}>{t("Watched")}</th>
          </tr>
        </thead>
        <tbody>
          {(all ? channels : channels.slice(0, FEW)).map((c) => (
            <tr key={c.login} className="border-t border-border">
              <td className="max-w-0 py-2">
                <span className="flex items-center gap-3">
                  <Avatar src={c.profile_image_url} name={c.display_name} login={c.login} className="size-6 text-xs" />
                  <span className="truncate">
                    <ChannelLink login={c.login} name={c.display_name} />
                  </span>
                </span>
              </td>
              <td className={`${numeric} max-sm:hidden`}>{c.recordings.toLocaleString(lang)}</td>
              <td className={numeric}>{long(c.seconds, lang)}</td>
              <td className={numeric}>
                {/* the bars start on one line, to be compared, whatever the number's width */}
                <span className="flex items-center justify-between gap-2">
                  {/* its share of all that is counted here */}
                  <Share value={s.bytes > 0 ? c.bytes / s.bytes : 0} className="w-12 max-sm:hidden" />
                  {size(c.bytes, lang)}
                </span>
              </td>
              <td className={`${numeric} max-sm:hidden`}>{t("{n} of {total}", { n: c.watched.toLocaleString(lang), total: c.recordings.toLocaleString(lang) })}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {channels.length > FEW && (
        <button type="button" className={`mt-3 text-sm ${link}`} aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? t("Show fewer") : t("Show all {n} channels", { n: channels.length })}
        </button>
      )}
    </Card>
  );
}

function Categories({ s, t, lang }: Part) {
  const most = s.categories[0]?.[1] ?? 0;
  return (
    <Card title={t("Categories")}>
      {s.categories.length === 0 ? (
        <p className="text-sm text-muted">{t("None of these recordings has a category.")}</p>
      ) : (
        <ol className="space-y-3 text-sm">
          {s.categories.map(([name, seconds]) => (
            <li key={name} className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] items-center gap-3">
              <Link href={`/library?${new URLSearchParams({ category: name })}`} title={name} className="truncate font-medium hover:text-accent-text">
                {name}
              </Link>
              {/* against the category with the most, which fills its bar */}
              <Share value={most > 0 ? seconds / most : 0} className="w-full" />
              <span className="w-14 text-right whitespace-nowrap">{long(seconds, lang)}</span>
            </li>
          ))}
        </ol>
      )}
    </Card>
  );
}

// more of the accent for more recorded time, from none to the busiest hour
const HEAT = ["bg-raised", "bg-accent/25", "bg-accent/50", "bg-accent/75", "bg-accent"];

// The hours of the week by how much was recorded in them: when your channels are live.
function Week({ s, t, lang }: Part) {
  const most = Math.max(...s.hours);
  // 2024-01-01 was a Monday
  const day = (d: number, long?: boolean) => new Date(2024, 0, 1 + d).toLocaleDateString(lang, { weekday: long ? "long" : "short" });
  const from = (h: number) => `${h}:00`;
  const busiest = busiestHour(s.hours);
  return (
    <Card title={t("When it records")}>
      {/* a table to those who can't see it: a row per day, each cell saying its hour and how much */}
      <div className="grid grid-cols-[auto_repeat(24,minmax(0,1fr))] items-center gap-0.5 text-xs text-muted" role="table" aria-label={t("Recorded time by weekday and hour")}>
        <div aria-hidden className="contents">
          <span />
          {[0, 6, 12, 18].map((h) => (
            <span key={h} className="col-span-6 pb-1">
              {from(h)}
            </span>
          ))}
        </div>
        {Array.from({ length: 7 }, (_, d) => (
          <div key={d} role="row" className="contents">
            <span role="rowheader" className="pr-2">
              <span aria-hidden>{day(d)}</span>
              <span className="sr-only">{day(d, true)}</span>
            </span>
            {s.hours.slice(d * 24, d * 24 + 24).map((seconds, h) => {
              const value = `${from(h)}: ${seconds > 0 ? duration(seconds) : t("nothing recorded")}`;
              return (
                <span key={h} role="cell" className={`aspect-square rounded forced-color-adjust-none ${HEAT[heatLevel(seconds, most)]}`} title={`${day(d, true)} ${value}`}>
                  <span className="sr-only">{value}</span>
                </span>
              );
            })}
          </div>
        ))}
      </div>
      <div className="mt-4 flex flex-wrap items-center justify-between gap-x-6 gap-y-2 text-xs text-muted">
        {busiest && <p>{t("Most in the hour from {when}, in the server's time.", { when: `${day(busiest[0], true)} ${from(busiest[1])}` })}</p>}
        <p aria-hidden className="ml-auto flex items-center gap-1">
          {t("Less")}
          {HEAT.map((step) => (
            <span key={step} className={`size-3 rounded forced-color-adjust-none ${step}`} />
          ))}
          {t("More")}
        </p>
      </div>
    </Card>
  );
}

// a value stays on one line; its name wraps instead
const line = "flex justify-between gap-4 [&>dd]:text-right [&>dd]:whitespace-nowrap";

// How much of the streams made it into the videos, and what became of the rest.
function Gaps({ s, t, lang }: Part) {
  const share = captured(s.seconds, s.missing);
  const causes = (Object.entries(s.causes) as [Gap["cause"], number][]).sort((a, b) => b[1] - a[1]);
  return (
    <Card title={t("Gaps")}>
      <dl className="space-y-2 text-sm">
        <div className={line}>
          <dt>{t("Captured")}</dt>
          <dd>{share == null ? "–" : percent(share, lang)}</dd>
        </div>
        <div className={line}>
          <dt>{t("Filled in afterwards")}</dt>
          <dd>{s.filled > 0 ? duration(s.filled) : "–"}</dd>
        </div>
        <div className={line}>
          <dt>{t("Missing")}</dt>
          <dd>{s.missing > 0 ? duration(s.missing) : "–"}</dd>
        </div>
        {causes.map(([cause, seconds]) => (
          <div key={cause} className={`${line} pl-4 text-muted`}>
            <dt>{t(GAP_LABEL[cause])}</dt>
            <dd>{duration(seconds)}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-3 text-xs text-pretty text-muted">
        {t("Missing is what a capture lost, an ad break covered, a late start missed or the recording limit held back. Time a stream was offline, paused by your rules or not public isn't counted.")}
      </p>
    </Card>
  );
}

function Storage({ s, t, lang }: Part) {
  return (
    <Card title={t("Storage")}>
      <dl className="space-y-2 text-sm">
        <div className={line}>
          <dt>{t("Saved by transcoding")}</dt>
          <dd>{s.transcoded > 0 ? `${size(s.saved_bytes, lang)} · ${recordings(s.transcoded, t, lang)}` : "–"}</dd>
        </div>
        {s.archived && (
          <div className={line}>
            <dt>{t("In the archive folder")}</dt>
            <dd>{s.archived.recordings > 0 ? `${size(s.archived.bytes, lang)} · ${recordings(s.archived.recordings, t, lang)}` : "–"}</dd>
          </div>
        )}
      </dl>
    </Card>
  );
}

// The page while its numbers load: the title, then the body's shapes.
function StatsSkeleton() {
  return (
    <>
      <div className="py-0.75"><Skeleton className="h-8 w-40 rounded" /></div>
      <StatsBody />
    </>
  );
}

const StatsBody = () => (
  <div aria-hidden className="space-y-6">
    <Skeleton className="h-4 w-96 max-w-full rounded" />
    <Skeleton className="h-24 rounded-2xl" />
    <Skeleton className="h-64 rounded-2xl" />
    <div className="grid gap-6 xl:grid-cols-2">
      <Skeleton className="h-72 rounded-2xl" />
      <Skeleton className="h-72 rounded-2xl" />
    </div>
  </div>
);
