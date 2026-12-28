import Link from "next/link";
import { useEffect, useState } from "react";
import { api, type Vod } from "../_lib/api";
import { dateTime, dayLabel, duration, serverText, watchHref } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { platformOf, qualitiesOf } from "../_lib/services";
import { useActions } from "./actions";
import { ActionButton, badge, button, checkbox, Dialog, DialogClose, imageEdge, LiveBadge, Select, Skeleton, statusStyle, Thumbnail } from "./ui";

// a stream that is still running has no whole VOD yet, and one being recorded or downloaded would get a second copy
const downloadable = (v: Vod) => !v.live && !v.unfinished;

// Past streams to download from their VODs: the one a link names, or those a channel's service still has. What is
// picked is queued; each shows up in the Library at once, as a recording being saved.
export function VodPicker({
  from,
  onQueued,
  onPick,
}: {
  from: { link: string } | { channel: string };
  onQueued: () => void;
  // how many are picked, for a dialog that asks before dropping them
  onPick?: (count: number) => void;
}) {
  const { act } = useActions();
  const { t, lang } = useT();
  const query = new URLSearchParams(from).toString();
  const one = "link" in from;
  const [found, setFound] = useState<{ query: string; vods: Vod[]; error?: string } | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [quality, setQuality] = useState("best");
  useEffect(() => onPick?.(picked.length), [picked.length, onPick]);
  useEffect(() => {
    const abort = new AbortController();
    api<Vod[]>(`/vods?${query}`, "GET", undefined, abort.signal).then(
      (vods) => {
        setFound({ query, vods });
        // a link asks for that one stream, unless the library has it; from a list, it is the user who picks
        setPicked(one ? vods.filter((v) => downloadable(v) && v.history_id == null).map((v) => v.id) : []);
      },
      (e: Error) => abort.signal.aborted || setFound({ query, vods: [], error: e.message }),
    );
    return () => abort.abort();
  }, [query, one]);

  // an answer for another link doesn't show
  const answer = found?.query === query ? found : null;
  if (!answer) return <VodsSkeleton n={one ? 1 : 3} />;
  if (answer.error)
    return (
      <p role="alert" className="px-4 py-6 text-sm text-danger">
        {serverText(answer.error, t)}
      </p>
    );
  const vods = answer.vods;
  if (vods.length === 0) return <p className="px-4 py-6 text-sm text-muted">{t("The service has no past streams of this channel.")}</p>;

  const chosen = vods.filter((v) => picked.includes(v.id) && downloadable(v));
  const missing = vods.filter((v) => downloadable(v) && v.history_id == null);
  const qualities = qualitiesOf(platformOf(vods[0].login));
  const wanted = qualities.includes(quality) ? quality : "best";
  const download = () =>
    act(async () => {
      for (const v of chosen) {
        await api("/vods", "POST", { link: v.link, quality: wanted });
        // if a later one fails, trying again doesn't ask for this one twice
        setPicked((ids) => ids.filter((id) => id !== v.id));
      }
      onQueued();
      return chosen.length === 1
        ? t("Download queued. It shows under Activity › Jobs.")
        : t("{n} downloads queued. They show under Activity › Jobs.", { n: chosen.length });
    });

  return (
    <>
      <ul className="max-h-[50vh] animate-fade space-y-0.5 overflow-y-auto p-2">
        {vods.map((v) => (
          <li key={v.id}>
            <label className={`flex items-center gap-3 rounded-lg px-2 py-2 ${downloadable(v) ? "cursor-pointer hover:bg-raised" : ""}`}>
              <input
                type="checkbox"
                className={checkbox}
                disabled={!downloadable(v)}
                checked={chosen.includes(v)}
                onChange={(e) => setPicked(e.target.checked ? [...picked, v.id] : picked.filter((id) => id !== v.id))}
              />
              <Thumbnail src={v.thumbnail_url || null} className={`w-24 rounded-md ${imageEdge} ${downloadable(v) ? "" : "opacity-60"}`} />
              {/* on a phone the badge goes under the date: beside it, the title would have no room */}
              <span className="flex min-w-0 flex-1 items-center gap-x-3 gap-y-1 max-sm:flex-col max-sm:items-start">
                <span className="min-w-0 sm:flex-1 max-sm:w-full">
                  <span className="block truncate text-sm font-medium">{v.title || t("Untitled stream")}</span>
                  <span className="block truncate text-xs text-muted">
                    {/* a channel's own list says whose they are above it */}
                    {one && `${v.display_name} · `}
                    {v.approximate ? dayLabel(v.started_at, t, lang) : dateTime(v.started_at, lang)}
                    {v.secs > 0 && ` · ${duration(v.secs)}`}
                  </span>
                </span>
                {v.live ? (
                  <LiveBadge />
                ) : v.unfinished ? (
                  <span className={`${badge} ${statusStyle.processing}`}>{t("Being saved")}</span>
                ) : (
                  v.history_id != null && (
                    <Link href={watchHref(v.history_id)} onClick={onQueued} className={`${badge} bg-ok-soft text-ok hover:underline`}>
                      {t("In your library")}
                    </Link>
                  )
                )}
              </span>
            </label>
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap items-center gap-3 border-t border-border px-4 py-3">
        <label className="flex items-center gap-3 text-sm text-muted">
          {t("Quality")}
          <Select className="w-full max-w-40" value={wanted} onChange={(e) => setQuality(e.target.value)}>
            {qualities.map((q) => (
              <option key={q}>{q}</option>
            ))}
          </Select>
        </label>
        {!one && missing.length > 0 && (
          <button type="button" className={button.small} onClick={() => setPicked(missing.map((v) => v.id))}>
            {t("Select what's missing")}
          </button>
        )}
        <span className="flex-1" />
        <ActionButton className={button.primary} disabled={chosen.length === 0} onClick={download}>
          {chosen.length > 1 ? t("Download {n} streams", { n: chosen.length }) : t("Download")}
        </ActionButton>
      </div>
    </>
  );
}

// The list's rows while the service is asked: checkbox, thumbnail, title and the line under it.
function VodsSkeleton({ n }: { n: number }) {
  return (
    <div aria-hidden className="space-y-0.5 p-2">
      {Array.from({ length: n }, (_, i) => (
        <div key={i} className="flex items-center gap-3 px-2 py-2">
          <Skeleton className="size-4 shrink-0 rounded" />
          <Skeleton className="aspect-video w-24 shrink-0 rounded-md" />
          <div className="flex-1 space-y-2">
            <Skeleton className="h-3.5 w-2/3 rounded" />
            <Skeleton className="h-3 w-1/2 rounded" />
          </div>
        </div>
      ))}
    </div>
  );
}

// A channel's past streams, from its "⋯" menu.
export function VodsDialog({ login, name, onClose }: { login: string; name: string; onClose: () => void }) {
  const { t } = useT();
  const [picked, setPicked] = useState(0);
  return (
    <Dialog
      onClose={onClose}
      dirty={picked > 0}
      aria-label={t("Past streams")}
      className="m-auto w-[min(44rem,calc(100vw-2rem))] overflow-hidden p-0"
    >
      <div className="flex items-center gap-3 border-b border-border px-5 py-4">
        <h2 className="flex-1 text-base font-medium">
          {t("Past streams")} <span className="font-normal text-muted">· {name}</span>
        </h2>
        <DialogClose />
      </div>
      <VodPicker from={{ channel: login }} onQueued={onClose} onPick={setPicked} />
    </Dialog>
  );
}
