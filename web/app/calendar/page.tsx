"use client";

import Link from "next/link";
import { useCallback, useState } from "react";
import { AlertIcon, ChevronIcon, PlatformIcon, StarIcon } from "../_components/icons";
import { button, caption, Notice, PageTitle } from "../_components/ui";
import { api, type HistoryEntry, type Schedule } from "../_lib/api";
import { isoDate, monthCells, timeOfDay, watchHref, WEEKDAYS } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { platformOf, serviceName } from "../_lib/services";
import { useLive } from "../_lib/use-live";

const SHOWN_PER_DAY = 3;
const PAGE = 500;

// Every recording of a range, newest first: a month with many channels has more than the one page the server gives.
async function recordedIn(range: string): Promise<HistoryEntry[]> {
  const entries: HistoryEntry[] = [];
  for (;;) {
    const last = entries.at(-1);
    const page = await api<HistoryEntry[]>(`/history?limit=${PAGE}&${range}${last ? `&before=${last.id}` : ""}`);
    entries.push(...page);
    if (page.length < PAGE) return entries;
  }
}

// An entry's service, first in its line so that a day's icons line up; hidden where the time is.
const mark = (login: string) => <PlatformIcon platform={platformOf(login)} muted className="hidden size-3.5 @[7rem]:block" />;

// A month of recordings, plus the days planned schedules will record on (from today on).
export default function CalendarPage() {
  const [month, setMonth] = useState(() => {
    const now = new Date();
    return new Date(now.getFullYear(), now.getMonth(), 1);
  });
  const [recorded, setRecorded] = useState(new Map<string, HistoryEntry[]>());
  const [planned, setPlanned] = useState(new Map<string, Schedule[]>());
  // the month whose entries are on screen; until it is the one shown, the grid is dimmed
  const [loadedMonth, setLoadedMonth] = useState<Date | null>(null);
  // the day that shows all of its recordings
  const [open, setOpen] = useState<string | null>(null);
  const { t, lang } = useT();
  const service = (login: string) => serviceName(platformOf(login), t);

  const cells = monthCells(month);
  // oxlint-disable-next-line react/purity -- the day it is
  const today = isoDate(new Date());
  const load = useCallback(async (current: () => boolean) => {
    const cells = monthCells(month);
    const [first, last] = [cells[0], new Date(cells[41].getFullYear(), cells[41].getMonth(), cells[41].getDate() + 1)];
    const range = `from=${first.getTime() / 1000}&to=${last.getTime() / 1000}`;
    const [entries, schedules] = await Promise.all([
      recordedIn(range),
      api<Schedule[]>("/channels"),
    ]);
    const byDay = new Map<string, HistoryEntry[]>();
    for (const h of entries.toReversed()) {
      const day = isoDate(new Date(h.started_at * 1000));
      byDay.set(day, [...(byDay.get(day) ?? []), h]);
    }
    const plans = schedules.filter((s) => s.kind === "planned" && s.plan && !s.paused);
    const days = await Promise.all(
      plans.map((s) => api<string[]>("/plan/days", "POST", { plan: s.plan, from: isoDate(first), to: isoDate(cells[41]), login: s.login }).catch(() => [])),
    );
    const byPlan = new Map<string, Schedule[]>();
    plans.forEach((s, i) => days[i].forEach((d) => byPlan.set(d, [...(byPlan.get(d) ?? []), s])));
    if (!current()) return;
    setRecorded(byDay);
    setPlanned(byPlan);
    setLoadedMonth(month);
  }, [month]);
  const error = useLive(load, ["history", "schedules"]);
  // a failed load shows its error instead
  const stale = loadedMonth !== month && !error;
  const shift = (by: number) => setMonth(new Date(month.getFullYear(), month.getMonth() + by, 1));

  return (
    <>
      <PageTitle
        extra={
          <div className="flex items-center gap-2 max-sm:w-full">
            <button type="button" className={button.secondaryIcon} onClick={() => shift(-1)} aria-label={t("Previous month")} title={t("Previous month")}>
              <ChevronIcon className="rotate-180" />
            </button>
            <span aria-live="polite" className="w-40 text-center text-sm font-medium max-sm:flex-1">
              {month.toLocaleDateString(lang, { month: "long", year: "numeric" })}
            </span>
            <button type="button" className={button.secondaryIcon} onClick={() => shift(1)} aria-label={t("Next month")} title={t("Next month")}>
              <ChevronIcon />
            </button>
            <button
              type="button"
              className={button.secondary}
              onClick={() => setMonth(new Date(new Date().getFullYear(), new Date().getMonth(), 1))}
            >
              {t("Today")}
            </button>
          </div>
        }
      >
        {t("Calendar")}
      </PageTitle>
      {error && <Notice text={error} />}

      {/* relative: or the dates for screen readers would count as the page's width, not as this box's */}
      <div className="relative overflow-x-auto">
        <div
          aria-busy={stale}
          className={`grid min-w-[44rem] grid-cols-7 gap-px overflow-hidden rounded-2xl border border-border bg-border transition-opacity ${
            stale ? "opacity-50 delay-200" : ""
          }`}
        >
          {WEEKDAYS.map((d) => (
            <span key={d} className={`bg-surface px-3 py-2 ${caption}`}>
              {t(d)}
            </span>
          ))}
          {cells.map((d) => {
            const day = isoDate(d);
            const entries = recorded.get(day) ?? [];
            const plans = day >= today ? (planned.get(day) ?? []) : [];
            const outside = d.getMonth() !== month.getMonth();
            return (
              <div key={day} className={`@container min-h-28 space-y-1 p-2 ${outside ? "bg-bg" : "bg-surface"}`}>
                <p
                  aria-current={day === today ? "date" : undefined}
                  className={`flex size-6 items-center justify-center rounded-full text-xs ${
                    day === today ? "bg-accent font-medium text-white" : outside ? "text-muted" : ""
                  }`}
                >
                  <span aria-hidden>{d.getDate()}</span>
                  <span className="sr-only">{d.toLocaleDateString(lang, { dateStyle: "full" })}</span>
                </p>
                {(day === open ? entries : entries.slice(0, SHOWN_PER_DAY)).map((h) => (
                  <Link
                    key={h.id}
                    href={watchHref(h.id)}
                    title={`${h.display_name} (${service(h.login)}): ${h.title || t("Untitled stream")}`}
                    className={`flex items-center gap-1 rounded-md border border-transparent px-1.5 py-0.5 text-xs transition-colors ${
                      h.status === "failed" ? "bg-danger-soft text-danger hover:border-danger" : "bg-raised text-fg-2 hover:bg-border hover:text-fg"
                    }`}
                  >
                    {mark(h.login)}
                    {h.status === "failed" && (
                      <>
                        <AlertIcon className="size-3.5" />
                        <span className="sr-only">{t("Failed")}</span>
                      </>
                    )}
                    {h.starred && <StarIcon filled className="size-3.5 text-warn" />}
                    <span className="min-w-0 truncate">{h.display_name}</span>
                    <span className="sr-only"> {service(h.login)}</span>
                    {/* a day as narrow as on a phone has room for the name only */}
                    <span className="ml-auto hidden shrink-0 pl-1 text-muted @[7rem]:inline">{timeOfDay(h.started_at, lang)}</span>
                  </Link>
                ))}
                {entries.length > SHOWN_PER_DAY && (
                  <button
                    type="button"
                    aria-expanded={day === open}
                    onClick={() => setOpen(day === open ? null : day)}
                    className="block px-1.5 text-xs text-muted hover:underline"
                  >
                    {day === open ? t("Show fewer") : t("+{n} more", { n: entries.length - SHOWN_PER_DAY })}
                  </button>
                )}
                {plans.map(({ login, display_name: name }) => (
                  <p
                    key={login}
                    title={`${name} (${service(login)}): ${t("planned")}`}
                    className="flex items-center gap-1 rounded-md border border-dashed border-control px-1.5 py-0.5 text-xs text-muted"
                  >
                    {mark(login)}
                    <span className="min-w-0 truncate">{name}</span>
                    <span className="sr-only">
                      {" "}
                      {service(login)} {t("planned")}
                    </span>
                  </p>
                ))}
              </div>
            );
          })}
        </div>
      </div>
      {/* the swatches stand on the page's background, where the chips' fills alone don't show: they get an edge */}
      <p className="flex flex-wrap gap-4 text-xs text-muted">
        <span className="flex items-center gap-1.5">
          <span className="size-3 rounded border border-border bg-raised" /> {t("Recorded")}
        </span>
        <span className="flex items-center gap-1.5">
          <span className="size-3 rounded border border-border bg-danger-soft" /> {t("Failed")}
        </span>
        <span className="flex items-center gap-1.5">
          <span className="size-3 rounded border border-dashed border-control" /> {t("Planned")}
        </span>
      </p>
    </>
  );
}
