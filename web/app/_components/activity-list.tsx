import Link from "next/link";
import type { ReactNode } from "react";
import type { Activity } from "../_lib/api";
import { dateTime, relativeDate, serverText, watchHref } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { ActivityIcon, AlertIcon, ArchiveIcon, BoltIcon, CheckIcon, ClockIcon, FolderIcon } from "./icons";
import { link, panel, rows, Skeleton } from "./ui";

const ICON: Record<string, ReactNode> = {
  recording_started: <BoltIcon className="text-live" />,
  recording_paused: <ClockIcon className="text-warn" />,
  recording_saved: <CheckIcon className="text-ok" />,
  recording_failed: <AlertIcon className="text-danger" />,
  limit: <AlertIcon className="text-warn" />,
  finished_video: <AlertIcon className="text-warn" />,
  damaged: <AlertIcon className="text-warn" />,
  source_gone: <AlertIcon className="text-warn" />,
  archived: <ArchiveIcon className="text-muted" />,
  moved: <FolderIcon className="text-muted" />,
  disk: <AlertIcon className="text-warn" />,
  login_locked: <AlertIcon className="text-warn" />,
  service_missing: <AlertIcon className="text-warn" />,
  extension_failed: <AlertIcon className="text-warn" />,
  catalog_changed: <AlertIcon className="text-warn" />,
};

// entries about one recording that link to it
const LINKED = ["recording_saved", "recording_failed", "damaged", "transcoded", "redownloaded", "trimmed", "split", "source_gone", "archived", "disk", "limit", "finished_video"];

export function ActivityList({ items }: { items: Activity[] }) {
  const { t, lang } = useT();
  return (
    <ol className={`animate-fade ${rows} ${panel}`}>
      {items.map((a) => (
        <li key={a.id} className="flex gap-3 px-4 py-3">
          {/* the 16 px icon centered on the text's first line */}
          <span className="mt-0.5 flex">{ICON[a.kind] ?? <ActivityIcon className="text-muted" />}</span>
          <div className="min-w-0 space-y-0.5">
            <p id={`activity-${a.id}`} className="text-sm leading-snug wrap-anywhere">
              {serverText(a.text, t)}
            </p>
            <p className="text-xs text-muted">
              <span title={dateTime(a.at, lang)}>{relativeDate(a.at, t, lang)}</span>
              {a.history_id != null && LINKED.includes(a.kind) && (
                <>
                  {" · "}
                  <Link href={watchHref(a.history_id)} aria-describedby={`activity-${a.id}`} className={link}>
                    {/* why it failed, and what is left of it, is on its page */}
                    {a.kind === "recording_failed" ? t("Open recording") : t("Watch")}
                  </Link>
                </>
              )}
            </p>
          </div>
        </li>
      ))}
    </ol>
  );
}

// The list while it loads: an icon, a line of text and its time.
export function ActivitySkeleton({ n = 4 }: { n?: number }) {
  return (
    <div aria-hidden className={`animate-wait ${rows} ${panel}`}>
      {Array.from({ length: n }, (_, i) => (
        <div key={i} className="flex gap-3 px-4 py-3">
          <Skeleton className="mt-0.5 size-4 shrink-0 rounded" />
          <div className="flex-1 space-y-2 py-0.5">
            <Skeleton className="h-3.5 w-64 max-w-4/5 rounded" />
            <Skeleton className="h-3 w-24 rounded" />
          </div>
        </div>
      ))}
    </div>
  );
}
