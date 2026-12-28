"use client";

import { Suspense, useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useActions } from "../_components/actions";
import { storedText, useRecordedLength } from "../_components/appearance";
import { cardGrid } from "../_components/entry";
import { ExtensionsLink, missingText } from "../_components/extensions";
import { GridIcon, ListIcon, PlusIcon } from "../_components/icons";
import { type ChannelGroup, groupSchedules, RemoveChannelDialog, resumeSchedule, ScheduleChip, useScheduleMenu } from "../_components/schedules";
import { type BatchAction, SelectBox, type Selectable, SelectionBar, useSelection } from "../_components/selection";
import { FailingServices } from "../_components/settings-overview";
import { useShell } from "../_components/shell";
import {
  Avatar,
  button,
  ChannelLink,
  Empty,
  Menu,
  type MenuItem,
  Notice,
  PageTitle,
  panel,
  ProgressText,
  rows,
  ResetFilters,
  RowsSkeleton,
  ServiceFilter,
  ServiceIcons,
  Skeleton,
} from "../_components/ui";
import { FollowsDialog } from "../_components/follows-dialog";
import { type Announced, api, type Schedule, type Unscheduled, type Usual } from "../_lib/api";
import { announcedText, channelHref, duration, serverText, size, usualText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { useKept, useLive } from "../_lib/use-live";
import { useHidden, useQuery } from "../_lib/use-query";
import { platformOf } from "../_lib/services";

const SHOWS = ["all", "recording", "paused", "unscheduled"] as const;
type Show = (typeof SHOWS)[number];
type View = "list" | "grid";

// The list or the grid, kept in the browser; the list unless the grid was picked
const storedView = storedText("channels_view", "channelsview");
// The services switched off, kept in the browser like the Library's: a service added later starts shown.
const hiddenServices = storedText("channels_hidden", "channelsfilter");

// What is shown comes from the address (useHidden, useQuery), which a static export only knows in the browser.
export default function ChannelsPage() {
  return (
    <Suspense fallback={<RowsSkeleton />}>
      <Channels />
    </Suspense>
  );
}

function Channels() {
  const { admin, openRecord, services: listed, channels: scheduled } = useShell();
  const [schedules, setSchedules] = useKept<Schedule[]>("channels.schedules", []);
  const [unscheduled, setUnscheduled] = useKept<Unscheduled[]>("channels.unscheduled", []);
  const [loaded, setLoaded] = useKept("channels.loaded", false);
  // in the address like the services, so that coming back from a channel keeps it
  const [params, setQuery] = useQuery();
  const show = SHOWS.find((s) => s === params.get("show")) ?? "all";
  const [hidden, setHidden] = useHidden(hiddenServices, listed.map((s) => s.id));
  const [importing, setImporting] = useState(false);
  const [usual, setUsual] = useKept<Record<string, Usual>>("channels.usual", {});
  const [announced, setAnnounced] = useKept<Record<string, Announced[]>>("channels.announced", {});
  const view: View = useSyncExternalStore(storedView.subscribe, storedView.read, () => "") === "grid" ? "grid" : "list";
  const { t, lang } = useT();

  const load = useCallback(async () => {
    const [list, rest, u, a] = await Promise.all([
      api<Schedule[]>("/channels"),
      api<Unscheduled[]>("/unscheduled"),
      api<Record<string, Usual>>("/usual").catch(() => ({})),
      api<Record<string, Announced[]>>("/announced").catch(() => ({})),
    ]);
    setSchedules(list);
    setUnscheduled(rest);
    setUsual(u);
    setAnnounced(a);
    setLoaded(true);
  }, [setSchedules, setUnscheduled, setUsual, setAnnounced, setLoaded]);
  const error = useLive(load, ["schedules", "recordings", "history"]);
  const all = groupSchedules(schedules, unscheduled);
  const services = listed.filter((s) => all.some((g) => platformOf(g.login) === s.id));
  const groups = all.filter((g) => !hidden?.includes(platformOf(g.login)));
  const showing: Record<Show, (g: ChannelGroup) => boolean> = {
    all: () => true,
    recording: (g) => g.recording,
    paused: (g) => g.paused,
    unscheduled: (g) => g.schedules.length === 0,
  };
  const shown = groups.filter(showing[show]);
  const counts: [Show, string, number][] = [
    ["all", t("All"), groups.length],
    ["recording", t("Recording"), groups.filter(showing.recording).length],
    ["paused", t("Paused"), groups.filter(showing.paused).length],
    ["unscheduled", t("Not scheduled"), groups.filter(showing.unscheduled).length],
  ];
  useRemovalFailures(all);
  const views: [View, string, typeof ListIcon][] = [
    ["list", t("List"), ListIcon],
    ["grid", t("Grid"), GridIcon],
  ];
  const Channel = view === "grid" ? ChannelCard : ChannelRow;
  const selection = useSelection(shown.map((g) => g.login));
  const picked = shown.filter((g) => selection.selected.has(g.login));
  const [removingPicked, setRemovingPicked] = useState<ChannelGroup[] | null>(null);
  const actions: BatchAction<ChannelGroup>[] = [
    {
      label: t("Resume"),
      applies: (g) => g.paused,
      run: (g) => Promise.all(g.schedules.filter((s) => s.paused).map(resumeSchedule)),
    },
  ];

  return (
    <>
      <PageTitle
        extra={
          openRecord && (
            <div className="flex flex-wrap gap-2">
              <button type="button" className={button.secondary} onClick={() => setImporting(true)}>
                {t("Import followed channels")}
              </button>
              {/* a phone has it in the bar right above */}
              <button type="button" className={`${button.primary} max-md:hidden`} onClick={openRecord}>
                <PlusIcon />
                {t("Record a channel")}
              </button>
            </div>
          )
        }
      >
        {t("Channels")}
      </PageTitle>
      {error && <Notice text={error} />}
      <FailingServices />
      {!!scheduled?.missing && (
        <Notice warn text={missingText(scheduled.missing, t)}>
          {admin && <ExtensionsLink />}
        </Notice>
      )}

      {all.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          {services.length > 1 && <ServiceFilter small services={listed} off={hidden ?? []} onChange={setHidden} />}
          <div role="group" aria-label={t("Show channels")} className="flex flex-wrap gap-1.5">
            {counts.map(([value, label, n]) => (
              <button key={value} type="button" aria-pressed={show === value} onClick={() => setQuery({ show: value === "all" ? null : value })} className={button.small}>
                {label} {n}
              </button>
            ))}
          </div>
          <ResetFilters
            small
            active={show !== "all" || !!hidden?.length}
            onReset={() => {
              setQuery({ show: null });
              setHidden([]);
            }}
          />
          <div role="group" aria-label={t("View")} className="ml-auto flex gap-1.5">
            {views.map(([value, label, Icon]) => (
              <button
                key={value}
                type="button"
                aria-label={label}
                title={label}
                aria-pressed={view === value}
                onClick={() => storedView.write(value === "grid" ? "grid" : "")}
                className={button.smallIcon}
              >
                <Icon className="size-3.5" />
              </button>
            ))}
          </div>
        </div>
      )}

      {!loaded && !error && (
        <>
          {/* the filters' row, so the list doesn't drop when it comes */}
          <div aria-hidden className="flex gap-1.5">
            <Skeleton className="h-6.5 w-80 max-w-2/3 rounded-lg" />
            <Skeleton className="ml-auto h-6.5 w-14 rounded-lg" />
          </div>
          {view === "grid" ? <ChannelCardsSkeleton /> : <RowsSkeleton />}
        </>
      )}

      {loaded && all.length === 0 && (
        <Empty
          title={t("No channels yet")}
          text={t("Pick a channel and choose whether to record this stream, the next one, every stream or planned days.")}
        >
          {openRecord && (
            <button type="button" className={button.primary} onClick={openRecord}>
              <PlusIcon />
              {t("Record a channel")}
            </button>
          )}
        </Empty>
      )}

      {all.length > 0 && shown.length === 0 && <Empty text={t("No channels match the filter.")} />}
      {shown.length > 0 && (
        <ul className={`animate-fade ${view === "grid" ? cardGrid : `@container ${rows} ${panel}`}`}>
          {shown.map((g) => (
            <Channel
              key={g.login}
              g={g}
              admin={admin}
              select={admin ? selection.box(g.login) : undefined}
              hint={announced[g.login]?.[0] ? announcedText(announced[g.login][0], t, lang) : usual[g.login] && usualText(usual[g.login], t)}
            />
          ))}
        </ul>
      )}

      <SelectionBar items={picked} total={shown.length} actions={actions} onAll={selection.all} onClear={selection.clear}>
        <button type="button" className={button.smallDanger} onClick={() => setRemovingPicked(picked)}>
          {picked.length === 1 ? t("Remove channel…") : t("Remove channels…")}
        </button>
      </SelectionBar>
      {removingPicked && (
        <RemoveChannelDialog
          channels={removingPicked.map((g) => ({ login: g.login, name: g.display_name }))}
          onClose={() => setRemovingPicked(null)}
          onRemoved={selection.clear}
        />
      )}
      {importing && <FollowsDialog scheduled={new Set(all.filter((g) => g.schedules.length > 0).map((g) => g.login))} onClose={() => setImporting(false)} />}
    </>
  );
}

// A removal this page saw running that couldn't move all its recordings says so when it ends.
function useRemovalFailures(all: ChannelGroup[]) {
  const { toast } = useActions();
  const { t } = useT();
  const watched = useRef(new Set<string>());
  // logins removing now, and those whose run ended with recordings left
  const running = all.filter((g) => g.removing?.running).map((g) => g.login);
  const failed = all.filter((g) => g.removing && !g.removing.running && g.removing.failed > 0);
  const key = `${running.join()} ${failed.map((g) => g.login).join()}`;
  useEffect(() => {
    for (const login of running) watched.current.add(login);
    for (const g of failed) {
      if (!watched.current.delete(g.login)) continue;
      const { failed: n, error } = g.removing!;
      const why = serverText(error ?? "", t);
      toast(
        false,
        n === 1
          ? t("{name}: 1 recording couldn't be moved to the trash: {error}", { name: g.display_name, error: why })
          : t("{name}: {n} recordings couldn't be moved to the trash: {error}", { name: g.display_name, n, error: why }),
      );
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `key` names what `running` and `failed` hold
  }, [key, toast, t]);
}

type ChannelProps = {
  g: ChannelGroup;
  admin: boolean;
  hint?: string;
  select?: Selectable; // admins pick several
};

// What a channel's row and card both show: its state, its menu, and what it has recorded.
function useChannel({ g, admin, hint, select }: ChannelProps) {
  const { t, lang } = useT();
  const recorded = useRecordedLength();
  const [scheduleItems, dialog] = useScheduleMenu(g.login, g.display_name, g.schedules);
  const items: MenuItem[] = [{ label: t("Open channel"), href: channelHref(g.login) }, ...(admin ? scheduleItems : [])];
  return {
    state: g.removing?.running ? (
      <ProgressText value={g.removing.done / Math.max(1, g.removing.total)}>
        {t("Moving {done} of {total} to the trash", { done: g.removing.done, total: g.removing.total })}
      </ProgressText>
    ) : (
      <p className={`text-xs ${g.recording ? "text-danger" : g.paused ? "text-warn" : "text-muted"}`}>
        {g.recording
          ? t("Recording now")
          : g.paused
            ? t("Paused")
            : g.schedules.length === 0
              ? t("Not scheduled")
              : platformOf(g.login) === "missing"
                ? t("Its service isn't installed")
                : t("Waiting for a stream")}
      </p>
    ),
    count: g.recordings === 1 ? t("1 recording") : t("{n} recordings", { n: g.recordings }),
    amount: `${size(g.bytes, lang)} · ${duration(recorded ? g.video_seconds : g.seconds)}`,
    menu: <Menu label={t("Actions for {name}", { name: g.display_name })} items={items} />,
    hint: hint && !g.recording && <p className="truncate text-xs text-muted">{hint}</p>,
    // in a list, a column of checkboxes that is always there; on a card, shown like a recording card's
    select: (always: boolean) =>
      select && <SelectBox {...select} active={select.active || always} label={t("Select {name}", { name: g.display_name })} className="size-5" />,
    dialog,
  };
}

function ChannelRow(p: ChannelProps) {
  const { g } = p;
  const { state, hint, count, amount, menu, select, dialog } = useChannel(p);
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3">
      {select(true)}
      {/* without its login: the marks by the name say the service */}
      <Avatar src={g.profile_image_url} name={g.display_name} live={g.recording} className="size-9 text-sm" />
      <div className="min-w-0 flex-1 @2xl:w-56 @2xl:flex-none">
        <ChannelName g={g} />
        {state}
        {hint}
      </div>
      {/* in a narrow list its schedules and its recordings get a line of their own, under the name and the menu */}
      <div className="order-last flex basis-full items-end justify-between gap-x-4 @2xl:contents">
        <div className="flex min-w-0 flex-1 flex-wrap gap-1.5">
          {g.schedules.map((s) => (
            <ScheduleChip key={s.kind} s={s} />
          ))}
        </div>
        {g.recordings > 0 && (
          <p className="shrink-0 text-right text-xs text-muted">
            {count}
            <br />
            {amount}
          </p>
        )}
      </div>
      {menu}
      {dialog}
    </li>
  );
}

function ChannelCard(p: ChannelProps) {
  const { g } = p;
  const { state, hint, count, amount, menu, select, dialog } = useChannel(p);
  return (
    // the panel's frame, in the accent while picked (`panel` would set the border's color too)
    <li className={`group flex flex-col gap-3 rounded-2xl border bg-surface p-4 ${p.select?.checked ? "border-accent" : "border-border"}`}>
      <div className="flex items-start justify-between gap-2">
        <Avatar src={g.profile_image_url} name={g.display_name} live={g.recording} className="size-14 text-xl" />
        {/* further apart on a touch screen, where each takes taps 44 px around it */}
        <span className="flex items-center gap-1 pointer-coarse:gap-6">
          {select(false)}
          {menu}
        </span>
      </div>
      <div className="min-w-0">
        <ChannelName g={g} />
        {state}
        {hint}
      </div>
      {g.schedules.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {g.schedules.map((s) => (
            <ScheduleChip key={s.kind} s={s} />
          ))}
        </div>
      )}
      {/* at the card's foot, so cards in a row line it up whatever is above */}
      {g.recordings > 0 && (
        <p className="mt-auto text-xs text-muted">
          {count} · {amount}
        </p>
      )}
      {dialog}
    </li>
  );
}

// The name, cut short before the service marks are
function ChannelName({ g }: { g: ChannelGroup }) {
  return (
    <p className="flex min-w-0 items-center gap-1.5">
      <span className="truncate" title={g.display_name}>
        <ChannelLink login={g.login} name={g.display_name} />
      </span>
      <ServiceIcons login={g.login} twins={g.twins} />
    </p>
  );
}

function ChannelCardsSkeleton() {
  return (
    <div aria-hidden className={`animate-wait ${cardGrid}`}>
      {Array.from({ length: 4 }, (_, i) => (
        <div key={i} className={`${panel} space-y-3 p-4`}>
          <Skeleton className="size-14 rounded-full" />
          <Skeleton className="h-3.5 w-28 rounded" />
          <Skeleton className="h-3 w-20 rounded" />
        </div>
      ))}
    </div>
  );
}
