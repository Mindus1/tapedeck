"use client";

import Link from "next/link";
import { Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useActions } from "../_components/actions";
import { libraryHidden } from "../_components/appearance";
import { CleanupDialog } from "../_components/cleanup-dialog";
import { cardGrid, CardsSkeleton, entryMenu, RecordingCard, recordingActions, StatusFilter, WatchedFilter } from "../_components/entry";
import { SelectionBar, useSelection } from "../_components/selection";
import { BookmarkIcon, CalendarIcon, ChartIcon, PlusIcon, ShareIcon, StarIcon, TrashIcon } from "../_components/icons";
import { useShell } from "../_components/shell";
import {
  button,
  ConfirmButton,
  Empty,
  Filter,
  FilterBar,
  LoadMore,
  ResetFilters,
  ServiceFilter,
  Notice,
  PageTitle,
  ProgressText,
  SearchField,
  Section,
  Skeleton,
} from "../_components/ui";
import { api, type Emptying, type HistoryEntry } from "../_lib/api";
import { LIBRARY_RESET, libraryFilter, libraryFilters, statusParam } from "../_lib/filters";
import { periodLabel, serverText } from "../_lib/format";
import { type Locale, type T, useT } from "../_lib/i18n";
import { useLive } from "../_lib/use-live";
import { useHidden, useQuery, useTypedSearch } from "../_lib/use-query";

const PAGE = 60;
// the most the server sends at once
const MAX_PAGE = 500;

// The list as a visit of the page left it: coming back to that visit from a recording, all of it is there at once, so the
// browser finds the place it was scrolled to. `visit` is its entry in the browser's history; a new visit starts over.
let left: { visit: string | undefined; asked: string; entries: HistoryEntry[]; count: number } | null = null;
const visitNow = () => window.navigation?.currentEntry?.key;

// The newest `count` recordings for `query`, a page at a time past what the server sends at once.
async function newest(query: URLSearchParams, count: number) {
  const out: HistoryEntry[] = [];
  while (out.length < count) {
    const page = new URLSearchParams(query);
    const limit = Math.min(MAX_PAGE, count - out.length);
    page.set("limit", String(limit));
    if (out.length) page.set("before", String(out[out.length - 1].id));
    const got = await api<HistoryEntry[]>(`/history?${page}`);
    out.push(...got);
    if (got.length < limit) break;
  }
  return out;
}

// Entries arrive newest first, so their headings end up newest first too.
function grouped(entries: HistoryEntry[], t: T, lang: Locale) {
  const groups = new Map<string, { day: boolean; list: HistoryEntry[] }>();
  for (const h of entries) {
    const { label, day } = periodLabel(h.started_at, t, lang);
    if (!groups.has(label)) groups.set(label, { day, list: [] });
    groups.get(label)!.list.push(h);
  }
  return [...groups];
}

// A day's heading and cards, while the first list loads.
const DaySkeleton = () => (
  <div aria-hidden className="space-y-3">
    <div className="py-1.5"><Skeleton className="h-5 w-28 rounded" /></div>
    <CardsSkeleton className={cardGrid} />
  </div>
);

// One of the categories the Library's recordings (or the trash's) were in. A Library without any, as with services that
// have none, has no such filter: it is the last one and waits until they are known, so nothing beside it moves.
function CategoryFilter({ trash, value, onChange }: { trash: boolean; value: string; onChange: (category: string) => void }) {
  const { t, lang } = useT();
  const [names, setNames] = useState<string[]>([]);
  const load = useCallback(
    async (current: () => boolean) => {
      const names = await api<string[]>(`/categories${trash ? "?trashed=true" : ""}`);
      if (current()) setNames(names.toSorted((a, b) => a.localeCompare(b, lang)));
    },
    [trash, lang],
  );
  useLive(load, ["history"]);
  if (names.length === 0 && !value) return null;
  // the address may name one that no recording here has (any more): the field still says what the list was asked for
  const pickable = value && !names.includes(value) ? [value, ...names] : names;
  return <Filter label={t("Category")} value={value} options={[["", t("All categories")], ...pickable.map((name): [string, string] => [name, name])]} onChange={onChange} />;
}

// Search and filters come from the address, which a static export only knows in the browser (see channel/page.tsx).
export default function LibraryPage() {
  return (
    <Suspense
      fallback={
        <>
          {/* the title is as tall as a button */}
          <div className="py-0.75"><Skeleton className="h-8 w-32 rounded" /></div>
          <DaySkeleton />
        </>
      }
    >
      <Library />
    </Suspense>
  );
}

function Library() {
  const { act, toast } = useActions();
  const { admin, openRecord, share } = useShell();
  const { t, lang } = useT();
  // the view is what the address says (libraryFilter), so it can be bookmarked; a change replaces the address
  const [params, setQuery] = useQuery();
  const { q: search, status, starred, gone, trash, watched: watching, category } = libraryFilter(params);
  // null until the stored filter is read (the static page has none), so nothing loads unfiltered first
  const all = useShell().services;
  const ids = all.map((s) => s.id);
  const [hidden, setHidden] = useHidden(libraryHidden, ids);
  const services = ids.filter((id) => !hidden?.includes(id)).join();
  // the trash lists every service: "Empty trash" empties all of it, not only what a filter left on screen
  const allServices = trash || hidden?.length === 0;
  const ready = trash || hidden != null;

  const [typed, setTyped] = useTypedSearch(search, setQuery);

  const query = new URLSearchParams();
  if (!allServices) query.set("services", services);
  const statuses = statusParam(status);
  if (statuses) query.set("status", statuses);
  if (search) query.set("q", search);
  if (starred) query.set("starred", "true");
  if (gone) query.set("only_copy", "true");
  if (watching) query.set("watched", watching);
  if (category) query.set("category", category);
  if (trash) query.set("trashed", "true");
  const asked = String(query);
  const [back] = useState(() => (left?.visit === visitNow() && left?.asked === asked ? left : null));
  // Next adds a new visit to the history once the page is in place: while it renders, the entry is still the one it was
  // opened from
  const visit = useRef<string>(undefined);
  useEffect(() => void (visit.current = visitNow()), []);
  const [entries, setEntries] = useState<HistoryEntry[]>(back?.entries ?? []);
  const [more, setMore] = useState(back != null && back.entries.length === back.count);
  // the filter the list on screen was asked for, null before the first; another one dims it until its own is in
  const [listed, setListed] = useState(back?.asked ?? null);
  // how many are shown: everything shown is fetched again on each change, so a card's state stays current; another
  // filter starts over at one page
  // ponytail: a long scroll fetches all of it again on every change; page-wise merging if that gets slow
  const shown = useRef({ filter: back?.asked ?? "", count: back?.count ?? PAGE });
  const load = useCallback(async () => {
    if (!ready) return;
    if (shown.current.filter !== asked) shown.current = { filter: asked, count: PAGE };
    const { filter, count } = shown.current;
    const list = await newest(new URLSearchParams(asked), count);
    // a reload that began before the next page was asked for (or another filter) mustn't put the shorter list back
    if (shown.current.filter !== filter || shown.current.count !== count) return;
    setEntries(list);
    setMore(list.length === count);
    setListed(filter);
    left = { visit: visit.current, asked, entries: list, count };
  }, [ready, asked]);
  const loadMore = () => {
    // from what is there, not from what was asked for last: that may have failed
    shown.current.count = entries.length + PAGE;
    return load();
  };
  const error = useLive(load, ["history"]);

  // emptying the trash runs on the server; every tab on the trash shows how far it is, and says how it went
  const [emptying, setEmptyingState] = useState<Emptying | null>(null);
  // an answer asked for before a run began (a reload, the poll) mustn't bring the button back or end it early
  const setEmptying = useCallback((next: Emptying) => setEmptyingState((last) => (last && next.run < last.run ? last : next)), []);
  const loadEmptying = useCallback(async () => {
    if (trash) setEmptying(await api<Emptying>("/trash"));
  }, [trash, setEmptying]);
  useLive(loadEmptying, ["history"]);
  // the run this page saw running, so its end is told once
  const watched = useRef<number | null>(null);
  useEffect(() => {
    if (!emptying) return;
    if (emptying.running) watched.current = emptying.run;
    else if (watched.current === emptying.run) {
      watched.current = null;
      const { failed, error } = emptying;
      if (failed === 0) toast(true, t("Trash emptied"));
      else
        toast(
          false,
          failed === 1
            ? t("1 recording couldn't be deleted: {error}", { error: serverText(error ?? "", t) })
            : t("{n} recordings couldn't be deleted: {error}", { n: failed, error: serverText(error ?? "", t) }),
        );
    }
  }, [emptying, toast, t]);
  // the services filter isn't there in the trash, which lists every service
  const filters = libraryFilters(params, trash ? 0 : (hidden?.length ?? 0));
  const narrowed = search !== "" || filters > 0;
  const filtered = trash || narrowed;

  const [cleaning, setCleaning] = useState(false);
  const loaded = listed != null;
  // of the list on screen, which stays while another category's loads
  const listedCategory = new URLSearchParams(listed ?? "").get("category") ?? undefined;
  const selection = useSelection(entries.map((h) => h.id));
  // a failed load isn't on its way: the list it leaves is shown as it is, under the error
  const stale = loaded && listed !== asked && !error;
  // on the list's first line, which is there anyway: among the filters it would start a line of its own at many widths
  const reset = narrowed && (
    <ResetFilters
      small
      active
      onReset={() => {
        setQuery(LIBRARY_RESET);
        if (!trash) setHidden([]);
      }}
    />
  );

  return (
    <>
      <PageTitle
        extra={
          // the pages stand beside the title, on a phone as icons, and the filters in a row of their own
          <>
            <FilterBar
              active={filters}
              search={
                <SearchField
                  label={t("Search titles and channels")}
                  value={typed}
                  onChange={(e) => setTyped(e.target.value)}
                  className="w-64 max-sm:min-w-0 max-sm:flex-1"
                />
              }
            >
              <button type="button" aria-pressed={starred} className={button.secondary} onClick={() => setQuery({ starred: starred ? null : "true" })}>
                <StarIcon filled={starred} />
                {t("Starred")}
              </button>
              <button
                type="button"
                aria-pressed={gone}
                title={t("Recordings whose original is gone: a video removed from YouTube, or a Twitch or Kick VOD that ran out")}
                className={button.secondary}
                onClick={() => setQuery({ gone: gone ? null : "true" })}
              >
                {t("No longer online")}
              </button>
              <StatusFilter shown={status} onChange={(shown) => setQuery({ status: statusParam(shown) })} />
              <WatchedFilter value={watching} onChange={(next) => setQuery({ watched: next })} />
              {!trash && <ServiceFilter services={all} off={hidden ?? []} onChange={setHidden} />}
              <CategoryFilter trash={trash} value={category} onChange={(next) => setQuery({ category: next })} />
            </FilterBar>
            {/* on a phone, closer and narrower: five of them fit beside the title */}
            <div className="flex flex-wrap justify-end gap-3 max-sm:gap-1 max-sm:*:px-2">
              <button type="button" aria-pressed={trash} className={button.secondary} onClick={() => setQuery({ trash: trash ? null : "true" })}>
                <TrashIcon />
                <span className="max-sm:sr-only">{t("Trash")}</span>
              </button>
              <Link href="/library/moments" className={button.secondary}>
                <BookmarkIcon />
                <span className="max-sm:sr-only">{t("Clips and bookmarks")}</span>
              </Link>
              <Link href="/library/stats" className={button.secondary}>
                <ChartIcon />
                <span className="max-sm:sr-only">{t("Statistics")}</span>
              </Link>
              {/* where the sidebar, which has them, gives way to the tabs */}
              <Link href="/calendar" className={`${button.secondary} md:hidden`}>
                <CalendarIcon />
                <span className="max-sm:sr-only">{t("Calendar")}</span>
              </Link>
              {admin && (
                <Link href="/shares" className={`${button.secondary} md:hidden`}>
                  <ShareIcon />
                  <span className="max-sm:sr-only">{t("Shares")}</span>
                </Link>
              )}
            </div>
          </>
        }
      >
        {t("Library")}
      </PageTitle>
      {error && <Notice ok={false} text={error} />}
      {trash && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-surface px-4 py-3 text-sm">
          <p className="text-muted">{t("Recordings in the trash are deleted for good after 7 days. Until then, Restore brings them back.")}</p>
          {emptying?.running ? (
            <ProgressText role="status" value={emptying.done / Math.max(1, emptying.total)}>
              {t("Deleting {done} of {total}", { done: emptying.done, total: emptying.total })}
            </ProgressText>
          ) : (
            admin && (
              <div className="flex flex-wrap items-center gap-2">
                <button type="button" className={button.small} onClick={() => setCleaning(true)}>
                  {t("Cleanup tonight…")}
                </button>
                {/* it empties all of the trash, not only what a search or filter left on screen */}
                {entries.length > 0 && !narrowed && (
                  // what the answer says, so the end is noticed even when it comes before the next reload
                  <ConfirmButton label={t("Empty trash")} onConfirm={() => act(async () => setEmptying(await api<Emptying>("/trash", "DELETE")))} />
                )}
              </div>
            )
          )}
        </div>
      )}

      {loaded ? (
        // another filter's list stays, dimmed, until this one's is in
        <div aria-busy={stale} className={`animate-fade space-y-8 transition-opacity ${stale ? "opacity-50 delay-200" : ""}`}>
          {entries.length === 0 &&
            (filtered ? (
              <Empty text={narrowed ? t("No recordings match.") : t("The trash is empty.")}>{reset}</Empty>
            ) : (
              <Empty title={t("Your library is empty")} text={t("Recordings show up here once a scheduled channel goes live.")}>
                {openRecord && (
                  <button type="button" className={button.primary} onClick={openRecord}>
                    <PlusIcon />
                    {t("Record a channel")}
                  </button>
                )}
              </Empty>
            ))}

          {grouped(entries, t, lang).map(([period, { day, list }], i) => (
            <Section key={period} title={period} extra={i === 0 && reset}>
              <ul className={cardGrid}>
                {list.map((h) => (
                  <RecordingCard
                    key={h.id}
                    h={h}
                    dated={!day}
                    category={listedCategory}
                    menu={entryMenu(h, act, t, admin, share)}
                    select={admin ? selection.box(h.id) : undefined}
                  />
                ))}
              </ul>
            </Section>
          ))}
        </div>
      ) : (
        !error && <DaySkeleton />
      )}

      {more && <LoadMore onMore={loadMore} />}
      {cleaning && <CleanupDialog onClose={() => setCleaning(false)} />}
      <SelectionBar
        items={entries.filter((h) => selection.selected.has(h.id))}
        total={entries.length}
        actions={recordingActions(t, trash, share)}
        onAll={selection.all}
        onClear={selection.clear}
      />
    </>
  );
}
