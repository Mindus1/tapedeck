import { useEffect, useState } from "react";
import { api, type RelayoutPreview } from "../_lib/api";
import { size } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { ActionButton, button, caption, Dialog, Notice, Skeleton, Stat } from "./ui";

// English source strings; show them with t()
const WHY: Record<RelayoutPreview["left_out"][number]["why"], string> = {
  recording: "Still recording or being saved",
  trash: "In the trash",
  archive: "In the archive folder",
  busy: "Waiting for another job",
  missing: "Its file isn't there",
  service: "Its service isn't installed",
  root: "The root folder it goes to isn't there",
};

// the folders shown by name; the rest are counted
const FOLDERS = 5;

// Moving saved recordings (all, or one channel's) to where the current root folders and names put them: what would move,
// where to and what stays for now, before anything is touched.
export function RelayoutDialog({ channel, onClose }: { channel?: string; onClose: () => void }) {
  const { act } = useActions();
  const { t, lang } = useT();
  const path = `/storage/relayout${channel ? `?channel=${encodeURIComponent(channel)}` : ""}`;
  const [preview, setPreview] = useState<RelayoutPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    api<RelayoutPreview>(path).then(
      (p) => current && setPreview(p),
      (e: Error) => current && setError(e.message),
    );
    return () => {
      current = false;
    };
  }, [path]);
  const start = () =>
    act(async () => {
      await api(path, "POST");
      onClose();
      return t("Moving recordings to the current folders");
    });
  const title = t("Move recordings to the current folders");
  const p = preview;
  return (
    <Dialog onClose={onClose} aria-label={title} className="m-auto w-[min(34rem,calc(100vw-2rem))] space-y-5 p-5">
      <h2 className="text-base font-medium">{title}</h2>
      {error ? (
        <Notice text={error} />
      ) : !p ? (
        <PreviewSkeleton />
      ) : (
        <div className="animate-fade space-y-5 text-sm">
          {p.moving === 0 ? (
            <p>{p.left_out.length === 0 ? t("Every recording is where the current settings put it.") : t("Nothing can move right now.")}</p>
          ) : (
            <>
              <dl className="grid grid-cols-2 gap-4 sm:grid-cols-4">
                <Stat label={t("To move")} value={`${p.moving}`} />
                <Stat label={t("Size")} value={size(p.bytes, lang)} />
                <Stat label={t("To another disk")} value={`${p.copying}`} />
                <Stat label={t("In place already")} value={`${p.staying}`} />
              </dl>
              <div className="space-y-2">
                <h3 className={caption}>{t("Into these folders")}</h3>
                <ul className="space-y-1">
                  {p.folders.slice(0, FOLDERS).map((f) => (
                    <li key={f.path} className="flex items-baseline justify-between gap-3 text-xs">
                      <span className="min-w-0 font-mono break-all">{f.path}</span>
                      <span className="shrink-0 text-muted">{f.count}</span>
                    </li>
                  ))}
                </ul>
                {p.folders.length > FOLDERS && <p className="text-xs text-muted">{t("and {n} more", { n: p.folders.length - FOLDERS })}</p>}
              </div>
            </>
          )}
          {p.left_out.length > 0 && (
            <div className="space-y-2">
              <h3 className={caption}>{t("Staying where they are for now")}</h3>
              <ul className="space-y-1">
                {p.left_out.map((r) => (
                  <li key={r.why} className="flex justify-between gap-3">
                    <span>{t(WHY[r.why])}</span>
                    <span className="text-muted">{r.count}</span>
                  </li>
                ))}
              </ul>
              <p className="text-xs text-muted">{t("Move again once that is over.")}</p>
            </div>
          )}
          {p.moving > 0 && (
            <p className="text-xs text-muted">
              {t("Each recording moves with its chat, subtitles, previews and clips, and folders left empty go.")}{" "}
              {t("A media server such as Plex may take moved files for new ones and lose what was watched.")}
            </p>
          )}
        </div>
      )}
      <div className="flex justify-end gap-2">
        <button type="button" className={button.secondary} onClick={onClose}>
          {p?.moving === 0 ? t("Close") : t("Cancel")}
        </button>
        {p && p.moving > 0 && (
          <ActionButton className={button.primary} onClick={start}>
            {t("Move recordings")}
          </ActionButton>
        )}
      </div>
    </Dialog>
  );
}

// The numbers and folders while the preview reads the disk.
function PreviewSkeleton() {
  return (
    <div aria-hidden className="animate-wait space-y-5">
      <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
        {[0, 1, 2, 3].map((i) => (
          <div key={i} className="space-y-2">
            <Skeleton className="h-3 w-20 rounded" />
            <Skeleton className="h-5 w-12 rounded" />
          </div>
        ))}
      </div>
      <div className="space-y-2">
        <Skeleton className="h-3 w-28 rounded" />
        <Skeleton className="h-4 w-72 max-w-full rounded" />
        <Skeleton className="h-4 w-56 max-w-full rounded" />
      </div>
    </div>
  );
}
