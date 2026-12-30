"use client";

import { Suspense, useCallback } from "react";
import { ActivityList, ActivitySkeleton } from "../_components/activity-list";
import { storedText } from "../_components/appearance";
import { JobList } from "../_components/jobs";
import { Empty, LoadMore, MultiFilter, Notice, PageTitle, ResetFilters, Section, Skeleton } from "../_components/ui";
import { type Activity, api, type Job } from "../_lib/api";
import { useT } from "../_lib/i18n";
import { useKept, useLive } from "../_lib/use-live";
import { useHidden } from "../_lib/use-query";

// Every kind of entry the server writes (see `AppState::activity` calls), with its name; English source strings,
// show them with t()
const KINDS: [string, string][] = [
  ["recording_started", "Recording started"],
  ["recording_paused", "Recording paused"],
  ["recording_saved", "Recording saved"],
  ["recording_failed", "Recording failed"],
  ["limit", "Recording limit"],
  ["finished_video", "Finished video"],
  ["discarded", "Too short"],
  ["schedule_done", "Schedule done"],
  ["schedule_resumed", "Schedule resumed"],
  ["raid", "Raid"],
  ["members_only", "Members-only stream"],
  ["backfilled", "Gaps filled in"],
  ["transcoded", "Transcoded"],
  ["redownloaded", "Downloaded again"],
  ["trimmed", "Trimmed"],
  ["split", "Split in two"],
  ["damaged", "Damaged file"],
  ["source_gone", "No longer available online"],
  ["cleanup", "Cleanup"],
  ["archived", "Archived"],
  ["moved", "Moved to the current folders"],
  ["disk", "Disks"],
  ["service_missing", "Service not installed"],
  ["extension_update", "Extension update available"],
  ["extension_failed", "Extension update failed"],
  ["catalog_changed", "Catalog's key changed"],
  ["catalog_key", "Catalog's key remembered"],
  ["login_locked", "Login locked"],
  ["tools", "Tool updated"],
];

// The hidden kinds, comma-separated, in this browser's storage: what's hidden is kept, so a kind added to KINDS later
// starts shown.
const hiddenStore = storedText("activity_hidden", "activityfilter");
const KIND_NAMES = KINDS.map(([kind]) => kind);

function activityPath(kinds: string | null, before?: number) {
  const query = new URLSearchParams();
  if (kinds) query.set("kinds", kinds);
  if (before) query.set("before", String(before));
  return `/activity${query.size ? `?${query}` : ""}`;
}

// The hidden kinds come from the address, which a static export only knows in the browser (see channel/page.tsx).
export default function ActivityPage() {
  return (
    <Suspense
      fallback={
        <>
          {/* the title is as tall as a button */}
          <div className="py-0.75"><Skeleton className="h-8 w-32 rounded" /></div>
          <ActivitySkeleton />
        </>
      }
    >
      <ActivityLog />
    </Suspense>
  );
}

function ActivityLog() {
  // the list on screen and the filter it was asked for, null before the first; another one dims it until its own is in
  const [listed, setListed] = useKept<{ kinds: string | null; items: Activity[]; more: boolean } | null>("activity.listed", null);
  const [jobs, setJobs] = useKept<Job[]>("activity.jobs", []);
  const { t } = useT();
  // null until the stored filter is read (the static page has none), so nothing loads unfiltered first
  const [hidden, setHidden] = useHidden(hiddenStore, KIND_NAMES);
  // the kinds to ask for: only while some are hidden, so unknown kinds show otherwise
  const kinds = hidden?.length ? KIND_NAMES.filter((kind) => !hidden.includes(kind)).join() : null;
  const ready = hidden != null;

  const load = useCallback(async (current: () => boolean) => {
    if (!ready) return;
    const page = kinds === "" ? [] : await api<Activity[]>(activityPath(kinds));
    // a reply for another filter came too late
    if (!current()) return;
    // new entries push the page on from what was listed further back, which stays; if more came than a page has, the list
    // starts over
    const full = page.length === 50;
    const end = page.at(-1)?.id ?? 0;
    setListed((old) =>
      full && old?.kinds === kinds && old.items[0]?.id >= end
        ? { ...old, items: [...page, ...old.items.filter((a) => a.id < end)] }
        : { kinds, items: page, more: full },
    );
  }, [ready, kinds, setListed]);
  const loadJobs = useCallback(async () => setJobs(await api<Job[]>("/jobs")), [setJobs]);
  const activityError = useLive(load, ["activity"]);
  // its error counts too (an empty list must mean nothing is queued), and a move to the archive folder tells how far
  // it is with the recording's progress
  const error = useLive(loadJobs, ["jobs", "history"]) ?? activityError;
  const items = listed?.items ?? [];
  const stale = listed != null && listed.kinds !== kinds && !activityError;

  const loadOlder = async () => {
    if (!listed) return;
    const last = items[items.length - 1].id;
    const page = await api<Activity[]>(activityPath(listed.kinds, last));
    // not for a list that started over or is another filter's by now
    setListed((old) =>
      old?.kinds === listed.kinds && old.items.at(-1)?.id === last ? { ...old, items: [...old.items, ...page], more: page.length === 50 } : old,
    );
  };
  const names = KINDS.map(([kind, name]): [string, string] => [kind, t(name)]);
  const count = KINDS.length - (hidden?.length ?? 0);
  const filterText =
    count === KINDS.length ? t("All events") : count === 0 ? t("No events") : t("{n} of {total} events", { n: count, total: KINDS.length });

  return (
    <>
      <PageTitle
        extra={
          <div className="flex flex-wrap items-center gap-1.5">
            <MultiFilter small label={t("Shown events")} text={filterText} options={names} off={hidden ?? []} onChange={setHidden} />
            <ResetFilters small active={!!hidden?.length} onReset={() => setHidden([])} />
          </div>
        }
      >
        {t("Activity")}
      </PageTitle>
      {error && <Notice ok={false} text={error} />}
      {jobs.length > 0 && (
        <Section title={t("Jobs")}>
          <JobList jobs={jobs} />
        </Section>
      )}
      {listed ? (
        // another filter's list stays, dimmed, until this one's is in
        <div aria-busy={stale} className={`transition-opacity ${stale ? "opacity-50 delay-200" : ""}`}>
          {items.length === 0 &&
            (hidden?.length ? <Empty text={t("No activity matches the filter.")} /> : <Empty text={t("Recordings starting, ending or failing show up here.")} />)}
          {items.length > 0 &&
            (jobs.length > 0 ? (
              <Section title={t("Events")}>
                <ActivityList items={items} />
              </Section>
            ) : (
              <ActivityList items={items} />
            ))}
        </div>
      ) : (
        !error && <ActivitySkeleton />
      )}
      {listed?.more && items.length > 0 && <LoadMore onMore={loadOlder} />}
    </>
  );
}
