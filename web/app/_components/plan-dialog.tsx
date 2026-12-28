import { type ReactNode, useEffect, useState } from "react";
import { api, type Plan, type Tool } from "../_lib/api";
import { describePlan, isoDate, monthCells, nthLabel, serverText, WEEKDAYS } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { can, platformOf } from "../_lib/services";
import { ChevronIcon } from "./icons";
import { ActionButton, button, checkbox, Dialog, field, inset, Select } from "./ui";

// `channel` is the channel's key, which the API gets, or with `tool` the address of another site to add with that tool;
// `name` is what the dialog shows.
export type PlanTarget = { channel: string; tool?: Tool; name: string; quality: string; plan: Plan | null };

export function PlanDialog({
  target,
  qualities,
  onSaved,
  onClose,
}: {
  target: PlanTarget;
  qualities: string[];
  onSaved: (message: string) => void | Promise<void>; // one that fails says why in the dialog
  onClose: () => void;
}) {
  const { t, lang } = useT();
  const weekdayOptions = WEEKDAYS.map((d, i): [number, string] => [i + 1, t(d)]);
  const nthOptions = [1, 2, 3, 4, -1].map((n): [number, string] => [n, nthLabel(n, t)]);

  // oxlint-disable-next-line react/purity -- the day it is
  const now = new Date();
  const today = isoDate(now);
  const [dates, setDates] = useState(() => target.plan?.dates.filter((d) => d >= today) ?? []);
  const [weeklyOn, setWeeklyOn] = useState(!!target.plan?.weekly);
  const [weekly, setWeekly] = useState(target.plan?.weekly ?? { weekdays: [], every: 1, start: today });
  const [monthlyOn, setMonthlyOn] = useState(!!target.plan?.monthly);
  const [monthly, setMonthly] = useState(target.plan?.monthly ?? { weekdays: [], nth: [] });
  const [announced, setAnnounced] = useState(!!target.plan?.announced);
  const [quality, setQuality] = useState(target.quality);
  // one that is gone (1440p without its token) would show as the first and be saved as it was
  const wanted = qualities.includes(quality) ? quality : "best";
  const [month, setMonth] = useState(() => new Date(now.getFullYear(), now.getMonth(), 1));
  // `asked`: the rules and range these days are for, or why there are none; until they are the ones shown, the calendar is
  // dimmed
  const [ruleDays, setRuleDays] = useState({ asked: "", days: new Set<string>(), error: "" });
  const [notSaved, setNotSaved] = useState("");

  const plan: Plan = { dates, weekly: weeklyOn ? weekly : null, monthly: monthlyOn ? monthly : null, announced };
  // what it opened with, to tell whether anything was changed
  const [opened] = useState(() => JSON.stringify([plan, quality]));
  const cells = monthCells(month);
  const [from, to] = [isoDate(cells[0]), isoDate(cells[41])];
  const thisMonth = month.getFullYear() === now.getFullYear() && month.getMonth() === now.getMonth();

  // The server evaluates the rules, so the calendar shows exactly the days the recorder will use.
  const rules = JSON.stringify({ weekly: plan.weekly, monthly: plan.monthly, announced });
  const asked = `${rules} ${from} ${to}`;
  const stale = ruleDays.asked !== asked;
  const error = notSaved || ruleDays.error;
  useEffect(() => {
    let current = true;
    const answered = (days: string[], error = "") => current && setRuleDays({ asked: `${rules} ${from} ${to}`, days: new Set(days), error });
    api<string[]>("/plan/days", "POST", { plan: { dates: [], ...JSON.parse(rules) }, from, to, login: target.channel }).then(
      (days) => answered(days),
      (e: Error) => answered([], e.message),
    );
    return () => {
      current = false;
    };
  }, [rules, from, to, target.channel]);

  const toggle = (day: string) => setDates(dates.includes(day) ? dates.filter((d) => d !== day) : [...dates, day]);
  const shiftMonth = (by: number) => setMonth(new Date(month.getFullYear(), month.getMonth() + by, 1));

  const save = async () => {
    setNotSaved("");
    try {
      const { display_name } = await api<{ display_name: string }>("/channels", "POST", {
        channel: target.channel,
        tool: target.tool,
        quality: wanted,
        mode: "planned",
        plan,
      });
      await onSaved(`${display_name}: ${t("will record on the planned days")}`);
    } catch (e) {
      setNotSaved((e as Error).message);
    }
  };

  return (
    <Dialog onClose={onClose} dirty={JSON.stringify([plan, quality]) !== opened} aria-label={t("Planned days")} className="m-auto w-[min(48rem,calc(100vw-2rem))] p-5">
      <h2 className="mb-4 text-base font-medium">
        {t("Planned days")} <span className="font-normal text-muted">· {target.name}</span>
      </h2>
      <div className="grid gap-5 md:grid-cols-2">
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <button
              type="button"
              className={button.smallIcon}
              disabled={thisMonth}
              onClick={() => shiftMonth(-1)}
              aria-label={t("Previous month")}
              title={t("Previous month")}
            >
              <ChevronIcon className="rotate-180" />
            </button>
            <span aria-live="polite" className="text-sm font-medium">
              {month.toLocaleDateString(lang, { month: "long", year: "numeric" })}
            </span>
            <button type="button" className={button.smallIcon} onClick={() => shiftMonth(1)} aria-label={t("Next month")} title={t("Next month")}>
              <ChevronIcon />
            </button>
          </div>
          <div aria-busy={stale} className={`grid grid-cols-7 gap-1 text-center transition-opacity ${stale ? "opacity-50 delay-200" : ""}`}>
            {WEEKDAYS.map((d) => (
              <span key={d} className="py-1 text-xs text-muted">
                {t(d)}
              </span>
            ))}
            {cells.map((d) => {
              const day = isoDate(d);
              const picked = dates.includes(day);
              const repeated = ruleDays.days.has(day);
              const style = picked
                ? "bg-accent text-white"
                : repeated
                  ? "bg-accent-soft text-accent-text hover:border-accent"
                  : `hover:bg-raised ${d.getMonth() !== month.getMonth() ? "text-muted" : ""}`;
              return (
                <button
                  key={day}
                  type="button"
                  disabled={day < today}
                  aria-pressed={picked}
                  aria-current={day === today ? "date" : undefined}
                  aria-label={`${d.toLocaleDateString(lang, { dateStyle: "full" })}${repeated ? `, ${t("Repeating rule")}` : ""}`}
                  onClick={() => toggle(day)}
                  // disabled: the full text color at half strength, not muted dimmed again
                  className={`h-9 rounded-lg border border-transparent text-sm transition-colors disabled:cursor-not-allowed disabled:text-fg disabled:opacity-50 ${style} ${
                    day === today ? "ring-1 ring-control" : ""
                  }`}
                >
                  {d.getDate()}
                </button>
              );
            })}
          </div>
          <p className="flex flex-wrap gap-4 text-xs text-muted">
            <span className="flex items-center gap-1.5">
              <span className="size-3 rounded bg-accent" />
              {t("Picked day (click to toggle)")}
            </span>
            <span className="flex items-center gap-1.5">
              <span className="size-3 rounded bg-accent-soft" />
              {t("Repeating rule")}
            </span>
          </p>
        </div>

        <div className="space-y-3">
          <Rule title={t("Repeat weekly")} on={weeklyOn} onToggle={setWeeklyOn}>
            <div className="flex flex-wrap items-center gap-2 text-sm text-fg-2">
              {rich(t(weekly.every === 1 ? "Every {n} week" : "Every {n} weeks, from the week of"), {
                n: (
                  <div className="w-20">
                    <Select
                      aria-label={t("Week interval")}
                      value={weekly.every}
                      onChange={(e) => setWeekly({ ...weekly, every: Number(e.target.value) })}
                    >
                      {Array.from({ length: 8 }, (_, i) => (
                        <option key={i} value={i + 1}>
                          {i + 1}
                        </option>
                      ))}
                    </Select>
                  </div>
                ),
              })}
              {weekly.every > 1 && (
                <div className="w-40">
                  <input
                    type="date"
                    className={field}
                    aria-label={t("First week")}
                    value={weekly.start}
                    onChange={(e) => e.target.value && setWeekly({ ...weekly, start: e.target.value })}
                  />
                </div>
              )}
            </div>
            <Chips
              label={t("Weekdays")}
              options={weekdayOptions}
              value={weekly.weekdays}
              onChange={(weekdays) => setWeekly({ ...weekly, weekdays })}
            />
          </Rule>
          <Rule title={t("Repeat monthly")} on={monthlyOn} onToggle={setMonthlyOn}>
            <Chips
              label={t("Which ones in the month")}
              options={nthOptions}
              value={monthly.nth}
              onChange={(nth) => setMonthly({ ...monthly, nth })}
            />
            <Chips
              label={t("Weekdays")}
              options={weekdayOptions}
              value={monthly.weekdays}
              onChange={(weekdays) => setMonthly({ ...monthly, weekdays })}
            />
            <p className="text-xs text-muted">{t("e.g. 2nd + Mon = the second Monday of every month")}</p>
          </Rule>
          {/* where a service announces nothing, a rule set anyway stays visible so it can be turned off */}
          {(announced || (!target.tool && can(platformOf(target.channel), "announced"))) && (
            <Rule title={t("Days the channel announced")} on={announced} onToggle={setAnnounced}>
              <p className="text-xs text-muted">{t("The days of the streams the channel announced (its Twitch schedule or YouTube's scheduled streams), checked every 6 hours.")}</p>
            </Rule>
          )}
          <label className="flex items-center gap-2 text-sm text-fg-2">
            {t("Quality")}
            <div className="w-36">
              <Select value={wanted} onChange={(e) => setQuality(e.target.value)}>
                {qualities.map((q) => (
                  <option key={q}>{q}</option>
                ))}
              </Select>
            </div>
          </label>
        </div>
      </div>

      <div className="mt-5 flex flex-wrap items-center gap-3 border-t border-border pt-4">
        <p className="min-w-0 flex-1 text-sm">
          {error ? (
            <span role="alert" className="text-danger">
              {serverText(error, t)}
            </span>
          ) : (
            <span className="text-muted">{describePlan(plan, t, lang) || t("No days picked yet")}</span>
          )}
        </p>
        <button type="button" className={button.secondary} onClick={onClose}>
          {t("Cancel")}
        </button>
        <ActionButton className={button.primary} onClick={save}>
          {t("Save")}
        </ActionButton>
      </div>
    </Dialog>
  );
}

function Rule({
  title,
  on,
  onToggle,
  children,
}: {
  title: string;
  on: boolean;
  onToggle: (on: boolean) => void;
  children: ReactNode;
}) {
  return (
    <fieldset className={`space-y-3 ${inset}`}>
      <label className="flex cursor-pointer items-center gap-2 text-sm font-medium">
        <input type="checkbox" className={checkbox} checked={on} onChange={(e) => onToggle(e.target.checked)} />
        {title}
      </label>
      {on && children}
    </fieldset>
  );
}

// Toggle buttons for a multi-choice value.
function Chips({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: [number, string][];
  value: number[];
  onChange: (value: number[]) => void;
}) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap gap-1">
      {options.map(([v, text]) => {
        const on = value.includes(v);
        return (
          <button
            key={v}
            type="button"
            aria-pressed={on}
            onClick={() => onChange(on ? value.filter((x) => x !== v) : [...value, v])}
            className={button.small}
          >
            {text}
          </button>
        );
      })}
    </div>
  );
}
