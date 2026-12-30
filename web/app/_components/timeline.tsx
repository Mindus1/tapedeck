import { type ReactNode, useEffect, useEffectEvent, useRef, useState } from "react";
import { api, type Bookmark, type Chapter, type Gap, type Heatmap } from "../_lib/api";
import { clock, duration, PREVIEW, previewBackground, previewSpot, previewUrl, sheetOrder } from "../_lib/format";
import { type Locale, type T, useT } from "../_lib/i18n";
import { heldText } from "../_lib/services";
import { markNear, playingFrom } from "../_lib/player";
import { floating } from "./ui";

type Range = { start: number; end: number };

// English source strings; show them with t()
export const GAP_LABEL: Record<Gap["cause"], string> = {
  interrupted: "Capture interrupted",
  ad: "Ad break",
  head: "Missed start",
  offline: "Stream offline",
  paused: "Paused by the rules",
  held: "Not public",
  limit: "Held back by the recording limit",
};
// what a gap in a recording of `login` is called, a held one after why its stream couldn't be recorded
export const gapLabel = (g: Gap, login: string, t: T, lang: Locale) =>
  (g.held && heldText(g.held, login, lang)) || t(GAP_LABEL[g.cause]);
// "Capture interrupted · 57m 24s"
export const gapText = (g: Gap, login: string, t: T, lang: Locale) => `${gapLabel(g, login, t, lang)} · ${duration(g.to - g.from)}`;
// the chapter at `secs`; one alone is just the stream, nothing to tell apart
export const chapterAt = (chapters: Chapter[], secs: number) =>
  chapters.length > 1 ? chapters.find((c) => secs >= c.start && secs < c.end) : undefined;
// filled in green, a pause nothing went wrong in amber, a loss red
export const gapColor = (g: Gap) => (g.filled ? "bg-ok" : ["ad", "offline", "paused", "held"].includes(g.cause) ? "bg-warn" : "bg-danger");

// Where the pointer is along a bar that spans `length` seconds: `x` in pixels, `at` in seconds.
export function usePointerAt(length: number) {
  const ref = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<{ x: number; at: number; width: number } | null>(null);
  const at = (clientX: number) => {
    const box = ref.current!.getBoundingClientRect();
    const x = Math.min(box.width, Math.max(0, clientX - box.left));
    return { x, at: (x / box.width) * length, width: box.width };
  };
  const track = { onPointerMove: (e: { clientX: number }) => setHover(at(e.clientX)), onPointerLeave: () => setHover(null) };
  return { ref, hover, at, track };
}

// A tooltip above a spot `x` pixels along a bar `width` wide, kept inside the bar.
export function Tip({ x, width, children }: { x: number; width: number; children: ReactNode }) {
  return (
    <div
      className={`pointer-events-none absolute bottom-full mb-2 -translate-x-1/2 overflow-hidden ${floating}`}
      style={{ left: Math.min(Math.max(x, 80), width - 80) }}
    >
      {children}
    </div>
  );
}

// Loads all of a recording's preview sheets once `near` (where playback starts) is set, nearest first, so a quick move
// along the seek bar finds them there. One at a time: the browser opens few connections per server, and the video's
// own requests need them.
export function usePreviewSheets(from: string, version: number, count: number, near: number | null) {
  const kept = useRef<HTMLImageElement[]>([]);
  const started = near != null;
  // read once at the start: a position that moves on later doesn't start the loading over
  const startSheet = useEffectEvent(() => previewSpot(near ?? 0).sheet);
  useEffect(() => {
    if (!started) return;
    let stopped = false;
    const order = sheetOrder(startSheet(), count);
    const next = () => {
      const sheet = order.shift();
      if (stopped || sheet == null) return;
      const image = new Image();
      image.onload = image.onerror = next;
      image.src = previewUrl(from, version, sheet);
      kept.current.push(image);
    };
    next();
    return () => {
      stopped = true;
    };
  }, [from, version, count, started]);
}

// A recording's chat activity; read again while it records, as its chat grows, and when another file with other times is
// played (`changes` counts them), not while gaps are filled in for one: what plays until then has the old times. A failed
// read keeps what the last one found, so the chat beside the video doesn't blink out.
export function useHeatmap(from: string | null, recording: boolean, changes: number) {
  const [read, setRead] = useState<{ from: string; heat: Heatmap } | null>(null);
  useEffect(() => {
    if (!from) return;
    let current = true;
    const load = () => api<Heatmap>(`${from}/heatmap`).then((heat) => current && setRead({ from, heat }), () => {});
    load();
    // a bucket is 30 s of chat
    const timer = recording ? setInterval(() => document.hidden || load(), 30_000) : undefined;
    return () => {
      current = false;
      clearInterval(timer);
    };
  }, [from, recording, changes]);
  return read && read.from === from ? read.heat : null;
}

// The player's seek bar: what is played and buffered, chapters (named on hover), gaps, a marked clip and chat
// activity above it, a frame preview while hovering or dragging. A drag seeks once it is let go, so a long recording
// on a slow disk isn't asked for every pixel on the way. `from`–`to` is what can be seeked: all of a saved video, or
// a running recording's playlist so far.
// A file without a recording around it (BarePlayer) has none of the extras.
export function SeekBar({
  from,
  to,
  position,
  buffered,
  chapters = [],
  gaps = [],
  login = "",
  previews,
  heat = null,
  clip = {},
  bookmarks = [],
  onSeek,
}: {
  from: number;
  to: number;
  position: number;
  buffered: [number, number][];
  chapters?: Chapter[];
  gaps?: Gap[];
  login?: string; // whose recording it is, for what its service calls a gap
  previews?: { from: string; version: number; count: number };
  heat?: Heatmap | null;
  clip?: Partial<Range>;
  bookmarks?: Bookmark[];
  onSeek: (secs: number) => void;
}) {
  const length = to - from;
  const { ref: bar, hover, at, track } = usePointerAt(length);
  const [drag, setDrag] = useState<number | null>(null);
  const { t, lang } = useT();

  if (length <= 0) return <div className="mx-1 h-1 rounded-full bg-fg/20" />;
  const pct = (secs: number) => `${Math.min(100, Math.max(0, ((secs - from) / length) * 100))}%`;
  const shown = drag ?? position;
  // where playback is, not the drag: that is no seek until it's let go
  const loaded = playingFrom(buffered, position);
  const pointed = hover ? from + hover.at : null;
  // a gap that wasn't filled is a cut in the video, and a Super Chat a dot: close enough to them counts
  const near = length / 200;
  const gapAt = (secs: number) => gaps.find((g) => (g.filled ? secs >= g.at && secs < g.at + g.to - g.from : Math.abs(secs - g.at) < near));
  const max = Math.max(1, ...(heat?.counts ?? []));
  // a bar that reaches into a highlight's burst is part of it
  const inHighlight = (bucket: number) =>
    !!heat?.highlights.some((x) => x.from < (bucket + 1) * heat.bucket && x.to > bucket * heat.bucket);
  const spot = previewSpot(pointed ?? 0);
  const frame = pointed != null && previews && spot.sheet <= previews.count ? previewBackground(previews.from, previews.version, pointed) : null;
  const current = chapterAt(chapters, shown);
  const pointedGap = pointed != null ? gapAt(pointed) : undefined;
  const pointedChapter = pointed != null ? chapterAt(chapters, pointed) : undefined;
  const paid = pointed != null ? heat?.paid.find(([paidAt]) => Math.abs(paidAt - pointed) < near) : undefined;
  // a tick is too thin to hit exactly: within 6 px of it counts
  const marked = hover && pointed != null ? markNear(bookmarks, pointed, (6 / hover.width) * length) : -1;
  const pointedBookmark = marked >= 0 ? bookmarks[marked] : undefined;

  return (
    <div
      ref={bar}
      role="slider"
      tabIndex={0}
      aria-label={t("Seek")}
      aria-valuemin={Math.round(from)}
      aria-valuemax={Math.round(to)}
      aria-valuenow={Math.round(shown)}
      aria-valuetext={`${t("{time} of {length}", { time: clock(shown), length: clock(to) })}${current ? ` · ${current.title}` : ""}`}
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        setDrag(from + at(e.clientX).at);
      }}
      onPointerMove={(e) => {
        track.onPointerMove(e);
        if (drag != null) setDrag(from + at(e.clientX).at);
      }}
      onPointerUp={() => {
        if (drag != null) onSeek(drag);
        setDrag(null);
      }}
      onPointerCancel={() => setDrag(null)}
      onPointerLeave={track.onPointerLeave}
      // on a touch screen the bar takes taps and drags 44 px high, upwards: the buttons are below it
      className="group/seek relative h-5 cursor-pointer touch-none pointer-coarse:after:absolute pointer-coarse:after:inset-x-0 pointer-coarse:after:-top-6 pointer-coarse:after:bottom-0"
    >
      {/* a share link's highlights without its chat: when they were, not how busy the chat was */}
      {heat?.counts.length === 0 && heat.highlights.length > 0 && (
        <div className="pointer-events-none absolute inset-x-0 bottom-full h-5" aria-hidden>
          {heat.highlights.map((x) => (
            <span key={x.at} className="absolute bottom-0 h-full min-w-1 bg-accent" style={{ left: pct(x.from), width: pct(from + x.to - x.from) }} />
          ))}
        </div>
      )}
      {/* chat activity per 30 s with the highlights in the accent color, and when Super Chats were paid */}
      {heat && heat.counts.some((n) => n > 0) && (
        <div className="pointer-events-none absolute inset-x-0 bottom-full flex h-5 items-end" aria-hidden>
          {heat.counts.map((n, i) => (
            <span key={i} className={inHighlight(i) ? "bg-accent" : "bg-fg/15"} style={{ width: pct(from + heat.bucket), height: `${(n / max) * 100}%` }} />
          ))}
          {heat.paid.map(([paidAt], i) => (
            <span key={`p${i}`} className="absolute bottom-0 size-1.5 -translate-x-1/2 rounded-full bg-warn" style={{ left: pct(paidAt) }} />
          ))}
        </div>
      )}
      {/* 6 px drawn at 4 px, full height on hover: it grows by transform, without laying the bar out again */}
      <div className="absolute inset-x-0 top-1/2 h-1.5 -translate-y-1/2 scale-y-[0.667] overflow-hidden rounded-full bg-fg/20 transition-transform group-hover/seek:scale-y-100">
        {loaded && (
          <span className="absolute inset-y-0 bg-fg/25" style={{ left: pct(loaded[0]), width: `calc(${pct(loaded[1])} - ${pct(loaded[0])})` }} />
        )}
        <span data-played className="absolute inset-y-0 left-0 bg-accent" style={{ width: pct(shown) }} />
        {/* a filled stretch is a band along the bottom, so the played part shows above it; a cut a mark across */}
        {gaps
          .filter((g) => g.to > 0)
          .map((g) => (
            <span
              key={g.from}
              data-gap={g.filled ? "filled" : "cut"}
              className={`absolute ${g.filled ? "bottom-0 h-1/3" : "inset-y-0"} ${gapColor(g)}`}
              style={{ left: pct(g.at), width: g.filled ? `max(3px, ${pct(from + Math.min(g.to - g.from, to - g.at))})` : "3px" }}
            />
          ))}
        {clip.start != null && (
          <span
            className="absolute inset-y-0 border-x-2 border-accent bg-accent/40"
            style={{ left: pct(clip.start), width: `max(2px, ${pct(from + (clip.end ?? shown) - clip.start)})` }}
          />
        )}
        {chapters.slice(1).map((c) => (
          <span key={c.start} className="absolute inset-y-0 w-0.5 bg-black/70" style={{ left: pct(c.start) }} />
        ))}
      </div>
      {/* taller than the bar and edged in black, so it shows over the played part too and isn't taken for a chapter's
          boundary, which stays inside the bar */}
      {bookmarks.map((b) => (
        <span
          key={b.id}
          data-bookmark
          className="pointer-events-none absolute top-1/2 h-3 w-1 -translate-1/2 rounded-full border border-black/70 bg-accent"
          style={{ left: pct(b.at) }}
        />
      ))}
      <span
        className={`pointer-events-none absolute top-1/2 size-3 -translate-1/2 rounded-full bg-accent transition-transform ${drag != null ? "scale-100" : "scale-0 group-hover/seek:scale-100 group-focus-visible/seek:scale-100"}`}
        style={{ left: pct(shown) }}
      />
      {hover && pointed != null && (
        <Tip x={hover.x} width={hover.width}>
          {frame && <div style={{ width: PREVIEW.width, height: PREVIEW.height, ...frame }} />}
          {/* a gap's length on a line of its own, so a long kind can't cut it off; Tip assumes 160 px */}
          {pointedGap ? (
            <p className="max-w-40 px-2 pt-1 text-center text-xs text-muted">
              {gapLabel(pointedGap, login, t, lang)}
              <br />
              {duration(pointedGap.to - pointedGap.from)}
            </p>
          ) : (
            pointedChapter && <p className="max-w-40 truncate px-2 pt-1 text-center text-xs text-muted">{pointedChapter.title}</p>
          )}
          {paid && <p className="px-2 pt-1 text-center text-xs text-warn">{paid[1]}</p>}
          <p className={`px-2 text-center text-xs ${pointedBookmark?.note ? "pt-1" : "py-1"}`}>{clock(pointed)}</p>
          {/* a margin, not padding, below: line-clamp would show the cut line's top in the padding */}
          {pointedBookmark?.note && <p className="mb-1 line-clamp-3 max-w-40 px-2 text-center text-xs break-words text-fg-2">{pointedBookmark.note}</p>}
        </Tip>
      )}
    </div>
  );
}
