import Link from "next/link";
import { useCallback, useRef, useState } from "react";
import { api, type CleanupEntry } from "../_lib/api";
import { cleanupReason, dayLabel, size, watchHref } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { type Platform, platformOf } from "../_lib/services";
import { useLive, useNow } from "../_lib/use-live";
import { useActions } from "./actions";
import { entryThumbnail } from "./entry";
import { StarIcon } from "./icons";
import { ActionButton, badge, button, Dialog, DialogClose, imageEdge, LoadMore, Notice, Skeleton, Thumbnail } from "./ui";

// rows added at a time: a first rule can let go of a whole Library
const STEP = 60;

// Whose recordings it lists: a channel's, a service's, or all.
export type CleanupScope = { login?: string; service?: Platform };

// What tonight's cleanup moves to the trash and why, with a star to keep one from it.
export function CleanupDialog({ login, service, onClose }: CleanupScope & { onClose: () => void }) {
  const { act } = useActions();
  const { t, lang } = useT();
  const now = useNow(60_000);
  const [tonight, setTonight] = useState<CleanupEntry[] | null>(null);
  // starred here: they stay in the list, so that the star can be taken back
  const [kept, setKept] = useState<CleanupEntry[]>([]);
  const [shown, setShown] = useState(STEP);
  // a slower answer that was asked for before the one on screen doesn't take its place
  const asks = useRef({ last: 0, shown: 0 });
  const load = useCallback(async () => {
    const ask = ++asks.current.last;
    const list = await api<CleanupEntry[]>("/cleanup");
    if (ask < asks.current.shown) return;
    asks.current.shown = ask;
    setTonight(list);
  }, []);
  const error = useLive(load, ["history", "schedules"]);

  // the server's list counts: one that is on it goes, also when its star was taken back elsewhere
  const staying = kept.filter((k) => !tonight?.some((h) => h.id === k.id));
  const star = (h: CleanupEntry, starred: boolean) =>
    act(async () => {
      await api(`/history/${h.id}/star`, "PUT", { starred });
      if (starred) setKept((list) => [...list.filter((k) => k.id !== h.id), h]);
      // the star is saved by now: a reload that fails says so above the list
      await load().catch(() => {});
      if (!starred) setKept((list) => list.filter((k) => k.id !== h.id));
    });

  const listed = (tonight ?? []).filter((h) => (!login || h.login === login) && (!service || platformOf(h.login) === service));
  const going = listed.filter((h) => !h.away);
  const away = listed.length - going.length;
  const list = [...listed, ...staying].sort((a, b) => a.started_at - b.started_at || a.id - b.id);
  const bytes = size(going.reduce((sum, h) => sum + (h.bytes ?? 0), 0), lang);
  const title = t("Cleanup tonight");
  return (
    <Dialog onClose={onClose} aria-label={title} className="m-auto w-[min(42rem,calc(100vw-2rem))]">
      <div className="space-y-1 border-b border-border p-4">
        <div className="flex items-center justify-between gap-3">
          <h2 className="text-base font-medium">{title}</h2>
          <DialogClose />
        </div>
        <p role="status" className="min-h-5 text-sm text-pretty text-muted">
          {tonight &&
            (going.length === 0
              ? t("Nothing moves to the trash tonight.")
              : going.length === 1
                ? t("1 recording ({size}) moves to the trash, where you can restore it for 7 days. A star keeps it.", { size: bytes })
                : t("{n} recordings ({size}) move to the trash, where you can restore them for 7 days. A star keeps one.", { n: going.length, size: bytes }))}
          {away > 0 &&
            ` ${away === 1 ? t("The file of 1 recording isn't there. It goes too if its drive is back by then.") : t("The files of {n} recordings aren't there. They go too if their drive is back by then.", { n: away })}`}
        </p>
      </div>
      {error && (
        <div className="p-4">
          <Notice text={error} />
        </div>
      )}
      {!tonight ? (
        !error && <CleanupSkeleton />
      ) : list.length === 0 ? (
        <p className="px-4 py-6 text-sm text-pretty text-muted">{t("Cleanup rules are on each channel's page, and for a whole service under Settings › Services.")}</p>
      ) : (
        <div className="max-h-[60vh] animate-fade overflow-y-auto p-2">
          <ul className="space-y-0.5">
            {list.slice(0, shown).map((h) => {
              const name = h.title || t("Untitled stream");
              const keep = staying.includes(h);
              return (
                <li key={h.id} className="flex items-center gap-3 px-2 py-2">
                  <Thumbnail src={entryThumbnail(h, now)} className={`w-20 rounded-md sm:w-24 ${imageEdge}`} />
                  {/* on a phone the reason goes under the date: beside it, the title would have no room */}
                  <div className="flex min-w-0 flex-1 items-center gap-x-3 gap-y-1 max-sm:flex-col max-sm:items-start">
                    <div className="min-w-0 max-sm:w-full sm:flex-1">
                      <Link href={watchHref(h.id)} title={name} className="block truncate text-sm font-medium hover:text-accent-text">
                        {name}
                      </Link>
                      <p className="text-xs text-muted sm:truncate">
                        {/* a no-break space before each dot, as on the cards */}
                        {!login && `${h.display_name}\u00a0· `}
                        {dayLabel(h.started_at, t, lang)}
                        {h.bytes != null && `\u00a0· ${size(h.bytes, lang)}`}
                      </p>
                    </div>
                    {keep ? (
                      <span className={`${badge} shrink-0 bg-ok-soft text-ok`}>{t("Stays")}</span>
                    ) : h.away ? (
                      <span className={`${badge} shrink-0 bg-raised text-muted`}>{t("File not there")}</span>
                    ) : (
                      <span className={`${badge} shrink-0 bg-warn-soft text-warn`}>{cleanupReason(h, t, lang)}</span>
                    )}
                  </div>
                  <ActionButton className={`${button.small} sm:min-w-25`} aria-pressed={keep} aria-label={`${keep ? t("Starred") : t("Star")}: ${name}`} onClick={() => star(h, !keep)}>
                    <StarIcon filled={keep} className="size-3.5" />
                    <span className="max-sm:sr-only">{keep ? t("Starred") : t("Star")}</span>
                  </ActionButton>
                </li>
              );
            })}
          </ul>
          {shown < list.length && <LoadMore onMore={async () => setShown((n) => n + STEP)} />}
        </div>
      )}
    </Dialog>
  );
}

// The rows while the server looks at the files.
function CleanupSkeleton() {
  return (
    <div aria-hidden className="animate-wait space-y-0.5 p-2">
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex items-center gap-3 px-2 py-2">
          <Skeleton className="aspect-video w-20 shrink-0 rounded-md sm:w-24" />
          <div className="flex-1 space-y-2">
            <Skeleton className="h-3.5 w-48 max-w-2/3 rounded" />
            <Skeleton className="h-3 w-40 max-w-1/2 rounded" />
          </div>
          <Skeleton className="h-6.5 w-16 rounded-lg" />
        </div>
      ))}
    </div>
  );
}
