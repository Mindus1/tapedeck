"use client";

import Link from "next/link";
import { Suspense, useCallback, useRef } from "react";
import { cardGrid, CardsSkeleton, savedThumbnail, videoCard } from "../../_components/entry";
import { BookmarkIcon, ScissorsIcon } from "../../_components/icons";
import { badge, Empty, LoadMore, Notice, overlay, PageTitle, ResetFilters, SearchField, Segmented, ServiceIcons, Skeleton, Thumbnail } from "../../_components/ui";
import { api, type MomentCard } from "../../_lib/api";
import { clipHref, clipOutside, clock, liveThumbnail, PREVIEW, previewSpot, previewUrl, relativeDate, watchHref } from "../../_lib/format";
import { useT } from "../../_lib/i18n";
import { useKept, useLive, useNow } from "../../_lib/use-live";
import { useQuery, useTypedSearch } from "../../_lib/use-query";

const PAGE = 60;

// English source strings; show them with t()
const KINDS: [string, string][] = [
  ["", "All"],
  ["clip", "Clips"],
  ["bookmark", "Bookmarks"],
];

// The search and the kind come from the address, which a static export only knows in the browser (see channel/page.tsx).
export default function MomentsPage() {
  return (
    <Suspense
      fallback={
        <>
          {/* the title is as tall as a button */}
          <div className="py-0.75"><Skeleton className="h-8 w-56 rounded" /></div>
          <CardsSkeleton className={cardGrid} />
        </>
      }
    >
      <Moments />
    </Suspense>
  );
}

// Every clip and the viewer's own bookmarks, across all recordings.
function Moments() {
  const { t } = useT();
  const [params, setQuery] = useQuery();
  const search = (params.get("q") ?? "").trim();
  const kind = KINDS.some(([k]) => k === params.get("kind")) ? params.get("kind")! : "";
  const [typed, setTyped] = useTypedSearch(search, setQuery);
  const query = new URLSearchParams();
  if (search) query.set("q", search);
  if (kind) query.set("kind", kind);
  const asked = String(query);
  // the list on screen and the filter it was asked for, null before the first; another one dims it until its own is in
  const [listed, setListed] = useKept<{ asked: string; items: MomentCard[]; more: boolean } | null>("moments", null);
  // how many are shown: all of them are fetched again on each change, and another filter starts over at one page
  const shown = useRef({ asked: listed?.asked, count: Math.max(PAGE, listed?.items.length ?? 0) });
  const load = useCallback(async () => {
    if (shown.current.asked !== asked) shown.current = { asked, count: PAGE };
    const { count } = shown.current;
    const query = new URLSearchParams(asked);
    query.set("limit", String(count));
    const items = await api<MomentCard[]>(`/moments?${query}`);
    // a reply for another filter, or from before more were asked for, came too late
    if (shown.current.asked === asked && shown.current.count === count) setListed({ asked, items, more: items.length === count });
  }, [asked, setListed]);
  const error = useLive(load, ["history"]);
  const loadMore = () => {
    // from what is there, not from what was asked for last: that may have failed
    shown.current.count = listed!.items.length + PAGE;
    return load();
  };
  const stale = listed != null && listed.asked !== asked && !error;

  return (
    <>
      <nav aria-label={t("Breadcrumb")} className="text-sm text-muted">
        <Link href="/library" className="hover:text-fg">
          {t("Library")}
        </Link>
      </nav>
      <PageTitle
        extra={
          <div className="flex flex-wrap items-center gap-2 max-sm:w-full">
            <SearchField label={t("Search moments")} value={typed} onChange={(e) => setTyped(e.target.value)} className="w-64 max-sm:w-full" />
            <Segmented label={t("Kind of moment")} value={kind} options={KINDS.map(([k, text]) => [k, t(text)])} onChange={(kind) => setQuery({ kind })} />
            {/* left of the others, which stand at the right edge, so the search stays put while it is typed in */}
            <span className="empty:hidden sm:order-first">
              <ResetFilters active={asked !== ""} onReset={() => setQuery({ q: null, kind: null })} />
            </span>
          </div>
        }
      >
        {t("Clips and bookmarks")}
      </PageTitle>
      {error && <Notice ok={false} text={error} />}
      {listed == null ? (
        !error && <CardsSkeleton className={cardGrid} />
      ) : (
        <div aria-busy={stale} className={`animate-fade transition-opacity ${stale ? "opacity-50 delay-200" : ""}`}>
          {listed.items.length > 0 ? (
            <ul className={cardGrid}>
              {listed.items.map((m) => (
                <Card key={m.kind === "clip" ? `c${m.clip_id}` : `b${m.bookmark_id}`} m={m} />
              ))}
            </ul>
          ) : listed.asked ? (
            <Empty text={t("No clips or bookmarks match.")} />
          ) : (
            <Empty
              title={t("No clips or bookmarks yet")}
              text={t("Press B while watching a recording to bookmark the moment. Clips cut from recordings are listed here too.")}
            />
          )}
        </div>
      )}
      {listed?.more && <LoadMore onMore={loadMore} />}
    </>
  );
}

// A moment as a card like a recording's: the frame at it where the recording has preview sheets, else the recording's own
// picture. It opens the recording there, a clip in its dialog.
function Card({ m }: { m: MomentCard }) {
  const { t, lang } = useT();
  const now = useNow(60_000);
  const clip = m.kind === "clip";
  // a clip of what was trimmed off its recording has no time there; the length leaves out the gaps already
  const placed = !clipOutside({ start: m.at, end: m.end ?? m.at }, { started_at: 0, ended_at: m.length, stream_started_at: null, missing: 0 });
  const frame = previewSpot(m.at);
  const framed = placed && frame.sheet <= m.previews;
  // none while it is being saved, as on a recording's card: its address would go on showing the last live frame
  const saved = m.status === "processing" ? null : savedThumbnail({ ...m, id: m.history_id });
  const picture = m.status === "recording" ? liveThumbnail(m.history_id, now) : saved;
  const time = { time: clock(m.at) };
  const name = m.text || (clip ? (placed ? t("Clip at {time}", time) : t("Clip")) : t("Bookmark at {time}", time));
  const recording = m.title || t("Untitled stream");
  const KindIcon = clip ? ScissorsIcon : BookmarkIcon;
  return (
    <li className={`${videoCard} border-border hover:border-border-strong`}>
      <Link href={clip ? clipHref(m.history_id, m.clip_id) : watchHref(m.history_id, m.at)} className="flex flex-1 flex-col">
        <Thumbnail src={framed ? null : picture} className="w-full">
          {/* an image, not a background: only an image waits until its card is near, and a sheet is large */}
          {framed && (
            <img
              src={previewUrl(`/history/${m.history_id}`, m.previews_at, frame.sheet)}
              alt=""
              loading="lazy"
              className="absolute max-w-none"
              style={{ width: `${PREVIEW.tiles * 100}%`, height: `${PREVIEW.tiles * 100}%`, left: `${frame.col * -100}%`, top: `${frame.row * -100}%` }}
            />
          )}
          <span className={`absolute top-1.5 left-1.5 gap-1 ${badge} ${overlay}`}>
            <KindIcon className="size-3.5" />
            {clip ? t("Clip") : t("Bookmark")}
          </span>
          <span className={`absolute right-1.5 bottom-1.5 ${badge} ${overlay}`}>{clock(m.end != null ? m.end - m.at : m.at)}</span>
        </Thumbnail>
        <div className="relative flex flex-1 flex-col gap-1 p-3 pr-10">
          <p title={name} className="line-clamp-2 text-sm leading-snug font-medium wrap-anywhere group-hover:text-accent-text">
            {name}
          </p>
          <p title={recording} className="truncate text-xs text-muted">
            {recording}
          </p>
          <p className="text-xs text-muted">
            {/* a no-break space before the dot: a wrapped line starts with the date, not with the dot */}
            {`${m.display_name}\u00a0· `}
            <span className="whitespace-nowrap">{relativeDate(m.started_at, t, lang)}</span>
          </p>
          <span className="absolute top-3 right-3.25">
            <ServiceIcons login={m.login} />
          </span>
        </div>
      </Link>
    </li>
  );
}
