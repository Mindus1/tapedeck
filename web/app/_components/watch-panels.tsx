import { useEffect, useMemo, useRef, useState } from "react";
import { api, type Bookmark, type Chapter, type Clip, type Gap, type Highlight, type HistoryDetail, type Summary, type TranscriptLine } from "../_lib/api";
import { clock, duration, inVideo, previewBackground, previewSpot, size, viewerLine, viewerSpot } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { DownloadIcon, PencilIcon, ScissorsIcon, TrashIcon } from "./icons";
import { BarePlayer } from "./player";
import { gapColor, gapLabel, gapText, Tip, usePointerAt } from "./timeline";
import { ActionButton, button, ConfirmButton, Dialog, DialogClose, field, imageEdge, Notice, panel, ProgressText, reveal, rows, SearchField, Section, Skeleton, SubmitButton, useSubmit } from "./ui";

// a clock column beside a list's text: as wide as 10:00:00 at this size, so the text beside it lines up
const clockColumn = "w-13 shrink-0 text-xs text-muted";
// a row of such a list, which plays from its moment; each adds its padding on the right and up and down
const listRow = "flex w-full items-baseline gap-3 rounded-lg pl-2 text-left text-sm disabled:cursor-default";

export function SummaryCard({ summary, onSeek }: { summary: Summary; onSeek?: (secs: number) => void }) {
  const { t } = useT();
  return (
    <section className={`${panel} space-y-3 p-4`}>
      <h2 className="text-sm font-medium">{t("Summary")}</h2>
      <p className="text-sm leading-relaxed text-fg-2">{summary.summary}</p>
      {summary.moments.length > 0 && (
        <ol className="-mx-2 space-y-1">
          {summary.moments.map((m) => (
            <li key={m.at}>
              <button
                type="button"
                disabled={!onSeek}
                onClick={() => onSeek?.(m.at)}
                className={`${listRow} py-1.5 pr-2 enabled:hover:bg-raised`}
              >
                <span className={clockColumn}>{clock(m.at)}</span>
                <span className="min-w-0 flex-1">{m.text}</span>
              </button>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

// The transcript, filtered as you type; a line plays the video from there, the one being said is marked. `version`: how far
// its job is, as the lines come part by part. `onSeek` stays the same function, or every step of the player builds the list.
// `from`: the recording's or the share link's path in the API.
export function Transcript({ from, version, position, onSeek }: { from: string; version: string; position: number; onSeek?: (secs: number) => void }) {
  const [lines, setLines] = useState<TranscriptLine[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const { t } = useT();
  useEffect(() => {
    let gone = false;
    api<TranscriptLine[]>(`${from}/transcript`).then(
      (l) => {
        if (gone) return;
        setLines(l);
        setError(null);
      },
      (e: Error) => gone || setError(e.message),
    );
    return () => {
      gone = true;
    };
  }, [from, version]);
  const words = filter.trim().toLowerCase();
  const all = useMemo(() => lines ?? [], [lines]);
  const shown = useMemo(() => (words ? all.filter((l) => l.text.toLowerCase().includes(words)) : all), [all, words]);
  const said = shown.findIndex((l) => position * 1000 >= l.start_ms && position * 1000 < l.end_ms);
  // a long stream has thousands of lines: built anew when the next one is said, not with every step of the player
  const list = useMemo(
    () =>
      shown.map((l, i) => (
        <li key={`${l.start_ms}-${i}`}>
          <button
            type="button"
            disabled={!onSeek}
            onClick={() => onSeek?.(l.start_ms / 1000)}
            aria-current={i === said || undefined}
            className={`${listRow} py-1 pr-2 ${i === said ? "bg-accent-soft" : "enabled:hover:bg-raised"}`}
          >
            <span className={clockColumn}>{clock(l.start_ms / 1000)}</span>
            {/* the list is as wide as the player; a line of it stays readable */}
            <span className="max-w-[90ch] min-w-0 flex-1">{l.text}</span>
          </button>
        </li>
      )),
    [shown, said, onSeek],
  );
  return (
    <Section
      title={t("Transcript")}
      extra={
        <SearchField label={t("Search the transcript")} placeholder={t("Search what was said")} value={filter} onChange={(e) => setFilter(e.target.value)} />
      }
    >
      {words && <p role="status" className="text-xs text-muted">{t("{shown} of {total} lines", { shown: shown.length, total: all.length })}</p>}
      {error && <Notice text={error} />}
      {lines == null ? (
        !error && (
          <div aria-hidden className={`animate-wait space-y-3.5 ${panel} p-4`}>
            {["w-4/5", "w-3/5", "w-2/3", "w-1/2", "w-3/4"].map((w) => (
              <div key={w} className="flex gap-3">
                <Skeleton className="h-3.5 w-10 rounded" />
                <Skeleton className={`h-3.5 rounded ${w}`} />
              </div>
            ))}
          </div>
        )
      ) : (
        <ol className={`max-h-[28rem] animate-fade space-y-0.5 overflow-y-auto ${panel} p-2`}>{list}</ol>
      )}
    </Section>
  );
}

// Marking a clip: start and end at the current point of the video, then saved as a file of its own.
export function ClipBar({
  clip,
  name,
  position,
  onChange,
  onName,
  onSave,
  cutting,
}: {
  clip: { start?: number; end?: number };
  name: string;
  position: number;
  onChange: (c: { start?: number; end?: number }) => void;
  onName: (name: string) => void;
  onSave: () => unknown;
  cutting: number | null; // percent while a clip is being cut
}) {
  const ready = clip.start != null && clip.end != null && clip.end - clip.start >= 1;
  const { t } = useT();
  const [saving, onSubmit] = useSubmit(onSave);
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <span className="mr-1 font-medium">{t("Clip")}</span>
      <button type="button" className={button.secondary} onClick={() => onChange({ start: position, end: clip.end && clip.end > position ? clip.end : undefined })}>
        {t("Start here")}
      </button>
      <button type="button" className={button.secondary} disabled={clip.start == null || position <= (clip.start ?? 0)} onClick={() => onChange({ ...clip, end: position })}>
        {t("End here")}
      </button>
      {clip.start != null && (
        <span className="text-xs text-muted">
          {clock(clip.start)} – {clip.end != null ? clock(clip.end) : "…"}
          {ready && ` · ${duration(clip.end! - clip.start!)}`}
        </span>
      )}
      {cutting != null && (
        <ProgressText role="progressbar" aria-valuenow={cutting} aria-valuemin={0} aria-valuemax={100} className="ml-auto" value={cutting / 100}>
          {t("Cutting the clip {percent}%", { percent: cutting })}
        </ProgressText>
      )}
      {cutting == null && clip.start != null && (
        <form className="contents" onSubmit={onSubmit}>
          <input
            className={`${field} ml-auto sm:w-56`}
            aria-label={t("Clip name")}
            placeholder={t("Name (optional)")}
            maxLength={100}
            value={name}
            onChange={(e) => onName(e.target.value)}
          />
          <button
            type="button"
            className={button.secondary}
            onClick={() => {
              onChange({});
              onName("");
            }}
          >
            {t("Cancel")}
          </button>
          <SubmitButton className={button.primary} running={saving} disabled={!ready}>{t("Save clip")}</SubmitButton>
        </form>
      )}
    </div>
  );
}

// where it is in the video, or how long it is once the video no longer has its range
const clipRange = (c: Clip) => (c.outside ? duration(c.end - c.start) : `${clock(c.start)} – ${clock(c.end)}`);
export const clipTitle = (c: Clip) => c.name || clipRange(c);

// The saved clips: a click plays one (`onOpen`), an admin renames it in place and, while the recording can be shared,
// shares it (`onShare`). `download`: where one is saved from, unless it can't be (a share link that doesn't allow it).
export function Clips({
  clips,
  admin,
  onOpen,
  onShare,
  download,
}: {
  clips: Clip[];
  admin: boolean;
  onOpen: (clip: Clip) => void;
  onShare?: (clip: Clip) => void;
  download?: (clip: Clip) => string;
}) {
  const { t } = useT();
  return (
    <Section title={t("Clips")}>
      <ul className={`${panel} ${rows} overflow-hidden`}>
        {clips.map((c) => (
          <ClipRow key={c.id} clip={c} admin={admin} onOpen={() => onOpen(c)} onShare={onShare && (() => onShare(c))} download={download?.(c)} />
        ))}
      </ul>
    </Section>
  );
}

// A clip playing in a dialog; closing it unmounts its video, which stops it. As wide as the screen's height lets the whole
// video show: all but the 7.25rem of the browser's margin (2rem + 6px), the border, the padding, the title and the gap under
// it; the 2.5rem are the padding beside it.
export function ClipDialog({ clip, src, onClose }: { clip: Clip; src: string; onClose: () => void }) {
  return (
    <Dialog
      onClose={onClose}
      aria-label={clipTitle(clip)}
      className="m-auto w-[min(64rem,calc(100vw-2rem),calc((100dvh-7.25rem)*16/9+2.5rem))] space-y-3 p-5"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 className="min-w-0 truncate font-medium">{clipTitle(clip)}</h2>
        <DialogClose />
      </div>
      <BarePlayer src={src} title={clipTitle(clip)} />
    </Dialog>
  );
}

// What a row's field holds while it is edited in place. The field goes away with the focus in it: the button that
// opened it (`opener`), back in its place, takes it.
function useEditing() {
  const [value, setValue] = useState<string | null>(null);
  const refocus = useRef(false);
  const stop = () => {
    refocus.current = true;
    setValue(null);
  };
  const opener = (el: HTMLButtonElement | null) => {
    if (el && refocus.current) el.focus();
    refocus.current = false;
  };
  return [value, setValue, stop, opener] as const;
}

function ClipRow({ clip: c, admin, onOpen, onShare, download }: { clip: Clip; admin: boolean; onOpen: () => void; onShare?: () => void; download?: string }) {
  const { act } = useActions();
  const { t, lang } = useT();
  const [name, setName, stopRenaming, renameButton] = useEditing();
  const [saving, onSubmit] = useSubmit(() =>
    act(async () => {
      await api(`/clips/${c.id}`, "PATCH", { name });
      stopRenaming();
    }),
  );
  const missing = c.bytes == null;
  // the buttons are named with their clip: every row has the same ones
  const of = (action: string) => `${action}: ${clipTitle(c)}`;
  return (
    // the row lights up under the pointer as a whole, though only its text opens the clip; where the buttons leave the
    // text too little room (a phone), they go to a line of their own
    <li className="flex flex-wrap items-center pr-4 text-sm transition-colors has-[[data-open]:enabled:hover]:bg-raised">
      {name == null ? (
        <button
          type="button"
          data-open
          disabled={missing}
          onClick={onOpen}
          // the list clips what sticks out of it, so the focus ring goes inside
          className="min-w-0 grow basis-48 py-2.5 pl-4 text-left focus-visible:-outline-offset-2 disabled:cursor-default"
        >
          <span className="block truncate">{clipTitle(c)}</span>
          <span className="block text-xs text-muted">
            {c.name && `${clipRange(c)} · `}
            {!c.outside && `${duration(c.end - c.start)} · `}
            {missing ? <span className="text-danger">{t("File missing")}</span> : size(c.bytes!, lang)}
          </span>
        </button>
      ) : (
        <form className="flex min-w-0 grow basis-64 items-center gap-2 py-2 pl-4" onSubmit={onSubmit}>
          <input
            className={`${field} min-w-0`}
            aria-label={t("Clip name")}
            placeholder={t("Name (optional)")}
            maxLength={100}
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === "Escape" && stopRenaming()}
          />
          <button type="button" className={`${button.small} shrink-0`} onClick={stopRenaming}>
            {t("Cancel")}
          </button>
          <SubmitButton className={`${button.small} shrink-0`} running={saving}>{t("Save")}</SubmitButton>
        </form>
      )}
      {/* on a phone they are a line under the text, whose own padding already is the space between them */}
      <span className="ml-auto flex gap-2 py-2 pl-4 empty:hidden max-sm:pt-0 max-sm:pb-2.5">
        {admin && name == null && (
          <button
            type="button"
            className={button.small}
            aria-label={of(t("Rename"))}
            ref={renameButton}
            onClick={() => setName(c.name)}
          >
            {t("Rename")}
          </button>
        )}
        {/* a clip without its file has nothing to share or download, but their places are kept: the buttons after them
            stay in line with the other rows' */}
        {onShare && (
          <button type="button" className={`${button.small} ${missing ? "invisible" : ""}`} aria-label={of(t("Share"))} onClick={onShare}>
            {t("Share")}
          </button>
        )}
        {/* the icon alone on a phone, where the words don't fit beside the others; the padding undoes the 2 px a leading
            icon sits further out */}
        {download && (
          <a href={download} download aria-label={of(t("Download"))} className={`${button.small} max-sm:pl-3 ${missing ? "invisible" : ""}`}>
            <DownloadIcon className="size-3.5" />
            <span className="max-sm:sr-only">{t("Download")}</span>
          </a>
        )}
        {admin && (
          // its file is gone with it, not in the trash
          <ConfirmButton label={t("Delete")} of={clipTitle(c)} onConfirm={() => act(() => api(`/clips/${c.id}`, "DELETE"))} />
        )}
      </span>
    </li>
  );
}

// The viewers with the gaps right under them, both along the stream as it happened: a gap the video leaves
// out keeps its stretch, with the viewers counted meanwhile where there were any (a dashed line where not). Hover
// for the count at a moment, or within a gap for what it was; click to jump there in the video. The list says where
// each gap is in the video, how long it was and whether it was filled in (from the VOD or YouTube's rewind window);
// an unfilled missed start lies before the bar.
export function ViewersAndGaps({
  viewers,
  gaps,
  login,
  length,
  onSeek,
}: {
  viewers: [number, number][];
  gaps: Gap[];
  login: string;
  length: number; // seconds from the start of the recording to its end, or to now
  onSeek?: (secs: number) => void;
}) {
  const { t, lang } = useT();
  const end = Math.max(length, 1);
  const { ref, hover, at, track } = usePointerAt(end);
  const pct = (secs: number) => `${(secs / end) * 100}%`;
  const graph = viewers.length > 1;
  const peak = Math.max(0, ...viewers.map(([, n]) => n));
  const line = viewerLine(viewers, end);
  const spot = hover && viewerSpot(viewers, gaps, hover.at);
  const missed = gaps.filter((g) => !g.filled).reduce((sum, g) => sum + g.to - g.from, 0);
  const gapsHeading = (
    <h2 className="flex justify-between text-sm font-medium">
      {t("Gaps")}{" "}
      <span className="font-normal text-muted">{missed > 0 ? t("{time} missing", { time: duration(missed) }) : t("all filled in")}</span>
    </h2>
  );
  return (
    <section className="space-y-2">
      {graph ? (
        <h2 className="flex justify-between text-sm font-medium">
          {t("Viewers")} <span className="font-normal text-muted">{t("peak {n}", { n: peak.toLocaleString(lang) })}</span>
        </h2>
      ) : (
        gapsHeading
      )}
      <div
        ref={ref}
        {...track}
        onClick={(e) => {
          const { at: secs } = viewerSpot(viewers, gaps, at(e.clientX).at);
          if (onSeek && secs != null) onSeek(inVideo(secs, gaps));
        }}
        className={`relative flex flex-col gap-1 ${onSeek && spot?.at != null ? "cursor-pointer" : ""}`}
      >
        {graph && (
          <svg viewBox="0 0 100 40" preserveAspectRatio="none" className="h-20 w-full rounded-lg bg-raised" role="img" aria-label={t("Viewers over the stream")}>
            <path d={line.solid} fill="none" stroke="var(--accent)" strokeWidth={1.5} vectorEffect="non-scaling-stroke" />
            <path d={line.dashed} fill="none" stroke="var(--muted)" strokeWidth={1.5} strokeDasharray="3 3" vectorEffect="non-scaling-stroke" />
          </svg>
        )}
        {gaps.length > 0 && (
          <div className="relative h-2 overflow-hidden rounded-full bg-border-strong" role="img" aria-label={t("Where the gaps are in the stream")}>
            {gaps
              .filter((g) => g.to > 0)
              .map((g) => (
                <span
                  key={g.from}
                  className={`absolute inset-y-0 ${gapColor(g)}`}
                  style={{ left: pct(g.from), width: `max(3px, ${pct(g.to - g.from)})` }}
                />
              ))}
          </div>
        )}
        {hover && spot?.at != null && (
          <>
            <span className="pointer-events-none absolute inset-y-0 w-px bg-fg/40" style={{ left: pct(spot.at) }} />
            <Tip x={(spot.at / end) * hover.width} width={hover.width}>
              <p className="whitespace-nowrap px-2 pt-1 text-center text-xs last:pb-1">
                {spot.sample && (
                  <>
                    <span>{t("{n} viewers", { n: spot.sample[1].toLocaleString(lang) })}</span>
                    <span className="text-muted"> · </span>
                  </>
                )}
                <span>{clock(inVideo(spot.at, gaps))}</span>
              </p>
              {spot.gap && <p className="whitespace-nowrap px-2 pb-1 text-center text-xs text-muted">{gapText(spot.gap, login, t, lang)}</p>}
            </Tip>
          </>
        )}
      </div>
      {gaps.length > 0 && (
        <>
          {graph && gapsHeading}
          <ol className="space-y-1 text-sm">
            {gaps.map((g) => (
              // the time in the chapters' column
              <li key={g.from} className="flex items-baseline gap-3">
                <span className={clockColumn}>{clock(g.at)}</span>
                <span className="min-w-0 flex-1">{gapLabel(g, login, t, lang)}</span>
                <span className={g.filled ? "text-ok" : "text-muted"}>
                  {duration(g.to - g.from)}
                  {g.filled && ` · ${t("filled in")}`}
                </span>
              </li>
            ))}
          </ol>
        </>
      )}
    </section>
  );
}

// The moments chat was busiest, to jump between: a list like the chapters', each row led by the frame it starts on once
// the recording has its preview sheets. `onClip` puts one into the clip bar.
export function Highlights({
  from,
  highlights,
  recording,
  position,
  onSeek,
  onClip,
}: {
  from: string; // the recording's or the share link's path in the API
  highlights: Highlight[];
  recording: Pick<HistoryDetail, "previews" | "previews_at">;
  position: number;
  onSeek?: (secs: number) => void;
  onClip?: (highlight: Highlight) => void;
}) {
  const { t } = useT();
  const framed = recording.previews > 0;
  return (
    <section className="space-y-2">
      <h2 className="flex justify-between text-sm font-medium">
        {t("Highlights")} <span className="font-normal text-muted">{highlights.length}</span>
      </h2>
      <ol className="-mx-2 space-y-1">
        {highlights.map((x) => {
          const current = position >= x.at && position < x.to;
          return (
            // the clip button lies over the row's end, so the row is as wide as a chapter's
            <li key={x.at} className="group relative">
              <button
                type="button"
                disabled={!onSeek}
                onClick={() => onSeek?.(x.at)}
                aria-current={current || undefined}
                className={`flex w-full gap-3 rounded-lg py-1.5 pl-2 text-left text-sm disabled:cursor-default ${onClip ? "pr-10" : "pr-2"} ${
                  framed ? "items-center" : "items-baseline"
                } ${current ? "bg-accent-soft" : "enabled:hover:bg-raised"}`}
              >
                {framed && (
                  <span
                    aria-hidden
                    className={`aspect-video w-24 shrink-0 rounded-md bg-raised ${imageEdge}`}
                    style={previewSpot(x.at).sheet <= recording.previews ? previewBackground(from, recording.previews_at, x.at) : undefined}
                  />
                )}
                {/* beside a frame the time stands over the line; without one the row is a chapter's */}
                <span className={framed ? "min-w-0 flex-1 space-y-0.5" : "contents"}>
                  <span className={framed ? "block text-xs text-muted" : clockColumn}>{clock(x.at)}</span>
                  <span className={framed ? "block" : "min-w-0 flex-1"}>{t("Chat {n}× busier", { n: x.strength })}</span>
                </span>
              </button>
              {onClip && (
                // placed by a wrapper: the button's touch area needs it to be `relative` itself
                <span className={`absolute top-1/2 right-1 -translate-y-1/2 ${reveal}`}>
                  <button type="button" className={button.icon} aria-label={`${t("Mark as clip")}: ${clock(x.at)}`} title={t("Mark as clip")} onClick={() => onClip(x)}>
                    <ScissorsIcon />
                  </button>
                </span>
              )}
            </li>
          );
        })}
      </ol>
    </section>
  );
}

// `n` tells one draft from the next: a moment can be marked twice
export type Draft = { n: number; at: number; note: string };

// The viewer's own bookmarks, in the chapters' pattern: a click plays from there, the one being played (up to the next)
// is marked. `draft` is a moment just marked, waiting at its place in the list for its note. `onChange` reloads the list.
export function Bookmarks({
  id,
  bookmarks,
  draft,
  position,
  onSeek,
  onDraft,
  onSaveDraft,
  onChange,
}: {
  id: number; // the recording's
  bookmarks: Bookmark[];
  draft: Draft | null;
  position: number;
  onSeek?: (secs: number) => void;
  onDraft: (draft: Draft | null) => void;
  onSaveDraft: () => Promise<unknown>;
  onChange: () => Promise<unknown>;
}) {
  const { t } = useT();
  // the draft goes after a bookmark at the same moment, which was there first
  const before = draft ? bookmarks.filter((b) => b.at <= draft.at) : bookmarks;
  const after = draft ? bookmarks.slice(before.length) : [];
  const row = (b: Bookmark, i: number) => (
    <BookmarkRow key={b.id} id={id} bookmark={b} current={position >= b.at && position < (bookmarks[i + 1]?.at ?? Infinity)} onSeek={onSeek} onChange={onChange} />
  );
  return (
    <section className="space-y-2">
      <h2 className="flex justify-between text-sm font-medium">
        {t("Bookmarks")} <span className="font-normal text-muted">{bookmarks.length}</span>
      </h2>
      <ol className="-mx-2 space-y-1">
        {before.map(row)}
        {draft && (
          // a new moment is a new field, focused
          <li key={`draft-${draft.n}`}>
            <NoteForm at={draft.at} note={draft.note} onNote={(note) => onDraft({ ...draft, note })} onSave={onSaveDraft} onCancel={() => onDraft(null)} />
          </li>
        )}
        {after.map((b, i) => row(b, before.length + i))}
      </ol>
    </section>
  );
}

function BookmarkRow({
  id,
  bookmark: b,
  current,
  onSeek,
  onChange,
}: {
  id: number;
  bookmark: Bookmark;
  current: boolean;
  onSeek?: (secs: number) => void;
  onChange: () => Promise<unknown>;
}) {
  const { act } = useActions();
  const { t } = useT();
  const [note, setNote, stopEditing, editButton] = useEditing();
  const name = `${clock(b.at)} ${b.note}`.trim();
  if (note != null)
    return (
      <li>
        <NoteForm
          at={b.at}
          note={note}
          onNote={setNote}
          onSave={() =>
            act(async () => {
              await api(`/bookmarks/${b.id}`, "PATCH", { note });
              await onChange();
              stopEditing();
            })
          }
          onCancel={stopEditing}
        />
      </li>
    );
  return (
    // the buttons lie over the row's end, so the row is as wide as a chapter's
    <li className="group relative">
      <button
        type="button"
        disabled={!onSeek}
        onClick={() => onSeek?.(b.at)}
        aria-current={current || undefined}
        className={`${listRow} py-1.5 pr-18 ${current ? "bg-accent-soft" : "enabled:hover:bg-raised"}`}
      >
        <span className={clockColumn}>{clock(b.at)}</span>
        <span className={`min-w-0 flex-1 wrap-anywhere ${b.note ? "" : "text-muted"}`}>{b.note || t("No note")}</span>
      </button>
      {/* placed by a wrapper: the buttons' touch areas need them to be `relative` themselves */}
      <span className={`absolute top-1/2 right-1 flex -translate-y-1/2 ${reveal}`}>
        <button
          type="button"
          className={button.icon}
          aria-label={`${t("Edit note")}: ${name}`}
          title={t("Edit note")}
          ref={editButton}
          onClick={() => setNote(b.note)}
        >
          <PencilIcon />
        </button>
        <ActionButton
          className={button.icon}
          aria-label={`${t("Delete bookmark")}: ${name}`}
          title={t("Delete bookmark")}
          onClick={() =>
            act(async () => {
              await api(`/bookmarks/${b.id}`, "DELETE");
              await onChange();
              return {
                text: t("Bookmark deleted"),
                undo: () => api(`/history/${id}/bookmarks`, "POST", { at: b.at, note: b.note }).then(onChange),
              };
            })
          }
        >
          <TrashIcon />
        </ActionButton>
      </span>
    </li>
  );
}

// A bookmark's note being written, in its row: Enter saves (an empty note too), Escape or Cancel leaves it as it was.
function NoteForm({
  at,
  note,
  onNote,
  onSave,
  onCancel,
}: {
  at: number;
  note: string;
  onNote: (note: string) => void;
  onSave: () => unknown;
  onCancel: () => void;
}) {
  const { t } = useT();
  const [saving, onSubmit] = useSubmit(onSave);
  return (
    <form className="flex flex-wrap items-baseline gap-x-3 gap-y-2 rounded-lg px-2 py-1.5 text-sm" onSubmit={onSubmit}>
      <span className={clockColumn}>{clock(at)}</span>
      <input
        className={`${field} min-w-0 flex-1`}
        aria-label={t("Bookmark note")}
        placeholder={t("Note (optional)")}
        maxLength={500}
        autoFocus
        value={note}
        onChange={(e) => onNote(e.target.value)}
        onKeyDown={(e) => e.key === "Escape" && onCancel()}
      />
      <span className="flex basis-full justify-end gap-2">
        <button type="button" className={button.small} onClick={onCancel}>
          {t("Cancel")}
        </button>
        <SubmitButton className={button.small} running={saving}>{t("Save")}</SubmitButton>
      </span>
    </form>
  );
}

// Chapters (or the stream's titles) to jump between, the one playing highlighted.
export function Chapters({
  title,
  chapters,
  position,
  onSeek,
}: {
  title: string;
  chapters: Chapter[];
  position: number;
  onSeek?: (secs: number) => void;
}) {
  return (
    <section className="space-y-2">
      <h2 className="text-sm font-medium">{title}</h2>
      <ol className="-mx-2 space-y-1">
        {chapters.map((c) => {
          const current = position >= c.start && position < c.end;
          return (
            <li key={c.start}>
              <button
                type="button"
                disabled={!onSeek}
                onClick={() => onSeek?.(c.start)}
                aria-current={current || undefined}
                className={`${listRow} py-1.5 pr-2 ${current ? "bg-accent-soft" : "enabled:hover:bg-raised"}`}
              >
                <span className={clockColumn}>{clock(c.start)}</span>
                <span className="min-w-0 flex-1">{c.title}</span>
              </button>
            </li>
          );
        })}
      </ol>
    </section>
  );
}
