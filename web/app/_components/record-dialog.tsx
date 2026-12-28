"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { type ReactNode, useEffect, useId, useState } from "react";
import {
  api,
  type ChannelResult,
  type ChatHit,
  type HistoryEntry,
  type Hit,
  type Moment as FoundMoment,
  type Rules,
  type Schedule,
  type ScheduleKind,
  type SiteProbe,
  type Tool,
} from "../_lib/api";
import {
  channelHref,
  chatHref,
  clipHref,
  clock,
  dateTime,
  isVodLink,
  relativeDate,
  serverText,
  watchHref,
} from "../_lib/format";
import { useT } from "../_lib/i18n";
import { channelUrlText, isSiteAddress, platformOf, qualitiesOf } from "../_lib/services";
import { useActions } from "./actions";
import { SearchIcon } from "./icons";
import { PlanDialog, type PlanTarget } from "./plan-dialog";
import { Avatar, button, caption, Dialog, Kbd, link, LiveBadge, marked, Segmented, Select, Skeleton, Spinner, SubmitButton, useRunning } from "./ui";
import { useLeave } from "./unsaved";
import { VodPicker } from "./vods";

// English source strings; show them with t()
export const MODES: { kind: ScheduleKind; label: string; text: string; done: string }[] = [
  { kind: "current", label: "This stream", text: "Only the stream that is live now. Removed once it ends.", done: "recording the current stream" },
  { kind: "next", label: "Next stream", text: "Skips a stream that is live now and records the next one.", done: "will record the next stream" },
  {
    kind: "always",
    label: "Every stream",
    text: "Every stream from now on. If you stop one, the schedule pauses until the channel has been offline for 5 minutes.",
    done: "will record every stream",
  },
  { kind: "planned", label: "On days…", text: "Only on days you pick in a calendar, or by a weekly or monthly rule.", done: "" },
];

// What a search found, and for which term: only the current term's answer shows (and can be recorded).
type Answer<T> = { term: string; list: T[]; error?: string };
const none = { term: "", list: [] };

// Ctrl K: find a channel (with its live status) and record it, or jump to a recording.
export function RecordDialog({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const { act, toast } = useActions();
  const router = useRouter();
  const leave = useLeave();
  const { t, lang } = useT();
  const [query, setQuery] = useState("");
  const [channels, setChannels] = useState<Answer<ChannelResult>>(none);
  const [recordings, setRecordings] = useState<Answer<HistoryEntry>>(none);
  const [said, setSaid] = useState<Answer<Hit>>(none);
  const [written, setWritten] = useState<Answer<ChatHit>>(none);
  const [moments, setMoments] = useState<Answer<FoundMoment>>(none);
  const [probe, setProbe] = useState<{ term: string; found?: SiteProbe; error?: string }>({ term: "" });
  // the tool picked for this address; another address starts from its own default
  const [chosen, setChosen] = useState<{ term: string; tool: Tool }>({ term: "", tool: "streamlink" });
  const [active, setActive] = useState(0);
  const [mode, setMode] = useState<ScheduleKind>("always");
  const [picked, setPicked] = useState("best");
  const [planning, setPlanning] = useState<PlanTarget | null>(null);
  const [recording, run] = useRunning();
  // the results' list and its options, for the field that moves through them
  const listId = useId();

  // links go to the server as they are, which looks up just the channel they point at
  const term = query.trim();
  // a link to a past stream is about that stream: it is downloaded (VodPicker), not scheduled. A Twitch or Kick one
  // reads as such, so no channel is searched; a YouTube video link is one once the search says the video has ended.
  const vodLink = isVodLink(term);
  // another site's address is asked of Streamlink and yt-dlp on the server instead of the channel search
  const site = isSiteAddress(term);
  useEffect(() => {
    if (!term || vodLink) return;
    // a term typed over or a closed dialog stops its lookups, so they don't hold up the next one
    const abort = new AbortController();
    const get = <T,>(path: string) => api<T>(path, "GET", undefined, abort.signal);
    const q = encodeURIComponent(term);
    const timer = setTimeout(() => {
      if (site)
        api<SiteProbe>("/sites/probe", "POST", { url: term }, abort.signal).then(
          (found) => setProbe({ term, found }),
          (e: Error) => abort.signal.aborted || setProbe({ term, error: e.message }),
        );
      else
        get<ChannelResult[]>(`/search/channels?q=${q}`).then(
          (found) => setChannels({ term, list: withExact(found, term) }),
          (e: Error) => abort.signal.aborted || setChannels({ term, list: withExact([], term), error: e.message }),
        );
      get<HistoryEntry[]>(`/history?q=${q}&limit=4`).then((list) => setRecordings({ term, list }), () => {});
      get<Hit[]>(`/search?q=${q}`).then((found) => setSaid({ term, list: found.slice(0, 5) }), () => {});
      get<ChatHit[]>(`/search/chat?q=${q}`).then((list) => setWritten({ term, list }), () => {});
      get<FoundMoment[]>(`/search/moments?q=${q}`).then((list) => setMoments({ term, list }), () => {});
      setActive(0);
      // an address typed by hand is one with every letter, and each probe runs two programs
    }, site ? 700 : 250);
    return () => {
      abort.abort();
      clearTimeout(timer);
    };
  }, [term, vodLink, site]);

  // While a changed term is looked up, the last answers stay, dimmed, so the dialog keeps its size; only the current
  // term's channel can be recorded. A probe takes up to 20 s: its place shows a skeleton, and the rest isn't dimmed.
  const searching = !!term && !vodLink && !site && channels.term !== term;
  const probing = site && probe.term !== term;
  const probed = site && probe.term === term ? probe : undefined;
  const siteFound = probed?.found;
  // why the address can't be recorded; one that already is a channel is that channel
  const refused =
    probed?.error ??
    (!siteFound || siteFound.key
      ? undefined
      : !siteFound.streamlink && !siteFound.ytdlp
        ? "Neither Streamlink nor yt-dlp can record this address"
        : siteFound.finished
          ? "Tapedeck records live streams from other sites, not finished videos"
          : undefined);
  const siteChannel: ChannelResult | undefined =
    siteFound && !refused
      ? {
          // a new site has no key yet; `web:` is the platform it goes on
          broadcaster_login: siteFound.key ?? "web:",
          display_name: siteFound.name,
          // the probe asks only yt-dlp whether it is live: an address just Streamlink knows may be, and the server checks
          is_live: siteFound.live || !siteFound.ytdlp,
          thumbnail_url: "",
          game_name: "",
          title: siteFound.title ?? "",
        }
      : undefined;
  const tool: Tool = chosen.term === term ? chosen.tool : siteFound?.streamlink ? "streamlink" : "yt-dlp";
  const pastStream = vodLink || (channels.term === term && !!channels.list[0]?.past);
  // a past stream's link typed over leaves no channel row behind while the new text is looked up
  const leftPast = searching && !!channels.list[0]?.past;
  const shown = <T,>(answer: Answer<T>) => (!term || pastStream || leftPast ? [] : searching || answer.term === term ? answer.list : []);
  const found = shown(channels);
  const matches = shown(recordings);
  const quotes = shown(said);
  const chats = shown(written);
  const named = shown(moments).filter((m) => m.kind === "clip");
  // the search needs words of the note, so none without one arrives here
  const noted = shown(moments).filter((m) => m.kind === "bookmark");
  const searchError = channels.term === term && channels.error;
  const nothing = !!term && !site && !pastStream && !searching && !searchError && [found, matches, quotes, chats, named, noted].every((list) => list.length === 0);
  const selected = siteChannel ?? found[Math.min(active, found.length - 1)];
  // a pasted link to a scheduled YouTube stream can be recorded as "this stream" once it starts
  const scheduled = selected?.starts_at ?? null;
  const effectiveMode = mode === "current" && !selected?.is_live && scheduled == null ? "always" : mode;
  const modeInfo = MODES.find((m) => m.kind === effectiveMode)!;
  const qualities = qualitiesOf(selected ? platformOf(selected.broadcaster_login) : "twitch");
  const quality = qualities.includes(picked) ? picked : "best";

  // the option the arrow keys reach comes into view, and a new search's first one
  useEffect(() => void document.getElementById(`${listId}-${active}`)?.scrollIntoView({ block: "nearest" }), [listId, active, channels.term]);

  // however it closes, it opens empty next time, not dimmed with the last search
  const close = () => {
    setQuery("");
    [setChannels, setRecordings, setSaid, setWritten, setMoments].forEach((set) => set(none));
    setProbe({ term: "" });
    onClose();
  };

  const record = async () => {
    if (!selected || searching) return;
    // a new site, or one whose schedules ended, is added by its address with the picked tool; one that is a channel by its key
    const channel = siteFound ? (siteFound.key ?? siteFound.url) : selected.broadcaster_login;
    const added = siteFound && !siteFound.key ? tool : undefined;
    const [schedules, rules] = await Promise.all([
      api<Schedule[]>("/channels").catch(() => null),
      // a new site has none yet
      added ? null : api<Rules>(`/channels/${encodeURIComponent(channel)}/rules`).catch(() => null),
    ]);
    // a simulcast twin records these streams already (the server would refuse): its page, where its schedules are
    const twin = schedules?.find((s) => rules?.twins.includes(s.login));
    if (twin) {
      close();
      leave(() => router.push(channelHref(twin.login)));
      toast(true, t("{twin} already records these streams. This channel's chat is saved with it.", { twin: twin.display_name }));
      return;
    }
    if (effectiveMode === "planned") {
      // planning a channel that already has a plan edits that plan
      const existing = schedules?.find((s) => s.kind === "planned" && s.login === channel);
      close();
      setPlanning({ channel, tool: added, name: selected.display_name, quality, plan: existing?.plan ?? null });
      return;
    }
    // it closes once that worked: an error leaves what was typed and picked
    return act(async () => {
      const video = effectiveMode === "current" ? selected.video_id : null;
      const body = { channel, tool: added, quality, mode: effectiveMode, video };
      const { login, display_name } = await api<{ login: string; display_name: string }>("/channels", "POST", body);
      close();
      const text = `${display_name}: ${t(modeInfo.done)}`;
      // Enter records, though the search was maybe for a recording; one there already isn't this one's to take back
      if (!schedules || schedules.some((s) => s.login === login && s.kind === effectiveMode)) return text;
      return { text, undo: () => api(`/channels/${encodeURIComponent(login)}/${effectiveMode}`, "DELETE") };
    });
  };

  return (
    <>
      <Dialog
        open={open}
        onClose={close}
        aria-label={t("Record a channel")}
        className="mx-auto mt-[8dvh] w-[min(40rem,calc(100vw-2rem))] p-0"
      >
        {/* no taller than the screen: only what was found gives way, and scrolls */}
        <form
          className="flex max-h-[calc(92dvh-1rem)] flex-col"
          onSubmit={(e) => {
            e.preventDefault();
            run(record());
          }}
        >
          <div className="flex items-center gap-3 border-b border-border px-4">
            <SearchIcon className="text-muted" />
            <input
              autoFocus
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={selected != null}
              aria-controls={listId}
              aria-activedescendant={selected && `${listId}-${siteChannel ? 0 : found.indexOf(selected)}`}
              aria-label={t("Channel name, link, or a recording's title")}
              placeholder={t("Channel, @handle or link")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                  e.preventDefault();
                  const step = e.key === "ArrowDown" ? 1 : -1;
                  setActive((i) => Math.max(0, Math.min(found.length - 1, i + step)));
                }
              }}
              className="h-14 min-w-0 flex-1 bg-transparent text-base outline-none"
            />
            {(searching || probing) && <Searching label={t("Searching")} />}
            <Kbd>Esc</Kbd>
          </div>

          {!term && (
            <p className="px-4 py-6 text-sm text-muted">
              {t(
                "Type a Twitch or Kick channel or a YouTube @handle, or paste a link to record it: from Twitch, YouTube, Kick or another site that Streamlink or yt-dlp can record. A link to a past stream on Twitch, Kick or YouTube downloads that stream.",
              )}
            </p>
          )}

          {pastStream && (
            <div>
              <p className={`${caption} px-4 pt-3`}>{t("Past stream")}</p>
              <VodPicker from={{ link: term }} onQueued={close} />
            </div>
          )}

          <div aria-busy={searching} className={`min-h-0 overflow-y-auto transition-opacity ${searching ? "opacity-50 delay-200" : ""}`}>
            {probing && <SiteSkeleton />}
            {refused && (
              <div className="p-2">
                <p className={heading}>{t("Other sites")}</p>
                <p role="alert" className="px-2 pb-2 text-sm text-danger">
                  {serverText(refused, t)}
                </p>
              </div>
            )}
            {siteFound && siteChannel && (
              <div className="space-y-2 p-2">
                <div className="space-y-0.5">
                  <p className={heading}>{t("Other sites")}</p>
                  <div id={listId} role="listbox" aria-label={t("Other sites")}>
                    {/* its badge says only what was checked */}
                    <ChannelOption
                      id={`${listId}-0`}
                      c={{ ...siteChannel, is_live: siteFound.live }}
                      address={channelUrlText(siteChannel.broadcaster_login, siteChannel.display_name, siteFound.url)}
                      selected
                      onDoubleClick={() => run(record())}
                    />
                  </div>
                </div>
                {siteFound.key ? (
                  <p className="px-2 pb-1 text-sm text-muted">
                    {t("Already one of your channels.")}{" "}
                    <Link href={channelHref(siteFound.key)} onClick={close} className={link}>
                      {t("Open channel")}
                    </Link>
                  </p>
                ) : (
                  <div className="flex flex-wrap items-center gap-x-3 gap-y-2 px-2 pb-1 text-sm text-muted">
                    {t("Record with")}
                    <Segmented
                      label={t("Record with")}
                      value={tool}
                      options={[
                        ["streamlink", "Streamlink"],
                        ["yt-dlp", "yt-dlp"],
                      ]}
                      unavailable={(v) => ((v === "streamlink" ? siteFound.streamlink : siteFound.ytdlp) ? undefined : t("Can't record this address"))}
                      onChange={(v) => setChosen({ term, tool: v })}
                    />
                  </div>
                )}
              </div>
            )}
            {found.length > 0 && (
              <div className="space-y-0.5 p-2">
                <p className={heading}>{t("Channels")}</p>
                <div id={listId} role="listbox" aria-label={t("Channels")} className="space-y-0.5">
                  {found.map((c, i) => (
                    <ChannelOption
                      key={c.broadcaster_login}
                      id={`${listId}-${i}`}
                      c={c}
                      selected={c === selected}
                      onClick={() => setActive(i)}
                      onDoubleClick={() => run(record())}
                    />
                  ))}
                </div>
              </div>
            )}
            {searchError && (
              <p role="alert" className="px-4 pb-3 text-xs text-danger">
                {t("Search failed: {error}", { error: serverText(searchError, t) })}
              </p>
            )}
            {nothing && (
              <p role="status" className="px-4 py-6 text-sm text-muted">
                {t("Nothing found")}
              </p>
            )}

            {matches.length > 0 && (
              <Results title={t("In your recordings")}>
                {matches.map((h) => (
                  <Link
                    key={h.id}
                    href={watchHref(h.id)}
                    replace={isOpen(watchHref(h.id))}
                    onClick={close}
                    className="flex items-baseline gap-3 rounded-lg px-2 py-2 text-sm hover:bg-raised"
                  >
                    <span className="min-w-0 flex-1 truncate">{h.title || t("Untitled stream")}</span>
                    <span className="shrink-0 text-xs text-muted">
                      {h.display_name} · {relativeDate(h.started_at, t, lang)}
                    </span>
                  </Link>
                ))}
              </Results>
            )}

            {quotes.length > 0 && (
              <Results title={t("Said in your recordings")}>
                {quotes.map((hit) => (
                  <Moment
                    key={`${hit.history_id}-${hit.start_ms}`}
                    href={watchHref(hit.history_id, hit.start_ms / 1000)}
                    at={hit.start_ms / 1000}
                    recording={hit.title || hit.display_name}
                    onOpen={close}
                  >
                    <Snippet text={hit.snippet} />
                  </Moment>
                ))}
              </Results>
            )}

            {chats.length > 0 && (
              <Results title={t("Written in chat")}>
                {chats.map((hit) => (
                  <Moment
                    key={hit.history_id}
                    href={chatHref(hit.history_id, hit.at, term)}
                    at={hit.at}
                    recording={hit.title || hit.display_name}
                    onOpen={close}
                    after={
                      // a column as wide as +99 once a row has a count, so the titles end on one line
                      chats.some((c) => c.more > 0) && (
                        <span className="w-6 shrink-0 text-right text-xs text-muted" title={hit.more > 0 ? t("{n} more in this recording's chat", { n: hit.more }) : undefined}>
                          {hit.more > 0 && `+${hit.more}`}
                        </span>
                      )
                    }
                  >
                    <span className="font-medium">{hit.user}</span>
                    <span className="text-muted">: </span>
                    <Snippet text={hit.snippet} />
                  </Moment>
                ))}
              </Results>
            )}

            {named.length > 0 && (
              <Results title={t("Clips")}>
                {named.map((m) => (
                  <Moment key={m.clip_id} href={clipHref(m.history_id, m.clip_id)} at={m.at} recording={m.title || m.display_name} onOpen={close}>
                    {m.text}
                  </Moment>
                ))}
              </Results>
            )}

            {noted.length > 0 && (
              <Results title={t("Bookmarks")}>
                {noted.map((m) => (
                  <Moment key={m.bookmark_id} href={watchHref(m.history_id, m.at)} at={m.at} recording={m.title || m.display_name} onOpen={close}>
                    {m.text}
                  </Moment>
                ))}
              </Results>
            )}
          </div>

          {selected && (
            <div className="space-y-3 border-t border-border px-4 py-4">
              <Segmented
                label={t("What to record")}
                className="grid grid-cols-2 sm:grid-cols-4"
                value={effectiveMode}
                options={MODES.map((m) => [m.kind, t(m.label)])}
                unavailable={(kind) =>
                  kind === "current" && !selected.is_live && scheduled == null ? t("{name} isn't live right now", { name: selected.display_name }) : undefined
                }
                onChange={setMode}
              />
              <p className="text-sm text-fg-2">
                {effectiveMode === "current" && scheduled != null
                  ? t("Records the scheduled stream when it starts ({when}). Removed once it ends.", { when: dateTime(scheduled, lang) })
                  : t(modeInfo.text)}
              </p>
              <label className="flex items-center gap-3 text-sm text-muted">
                {t("Quality")}
                <Select className="w-full max-w-40" value={quality} onChange={(e) => setPicked(e.target.value)}>
                  {qualities.map((q) => (
                    <option key={q}>{q}</option>
                  ))}
                </Select>
              </label>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border bg-raised/50 px-4 py-3">
            <button type="button" className={button.secondary} onClick={close}>
              {t("Cancel")}
            </button>
            {!pastStream && (
              <SubmitButton className={button.primary} running={recording} disabled={!selected || searching}>
                {effectiveMode === "planned" ? t("Pick days…") : t("Record")}
                <Kbd onAccent>Enter</Kbd>
              </SubmitButton>
            )}
          </div>
        </form>
      </Dialog>
      {planning && (
        <PlanDialog
          target={planning}
          qualities={qualitiesOf(planning.tool ? "other" : platformOf(planning.channel))}
          onClose={() => setPlanning(null)}
          onSaved={(text) => {
            setPlanning(null);
            act(async () => text);
          }}
        />
      )}
    </>
  );
}

// A channel a search found, with its picture and what it streams (or, for another site, its address): an option of a listbox
// that is `selected` or not, or without that a button of its own.
export function ChannelOption({
  id,
  c,
  address,
  selected,
  onClick,
  onDoubleClick,
}: {
  id?: string;
  c: ChannelResult;
  address?: string;
  selected?: boolean;
  onClick?: () => void;
  onDoubleClick?: () => void;
}) {
  const { t, lang } = useT();
  // a pasted link to a scheduled stream is about that video, not what the channel streams now
  const live = c.is_live && c.starts_at == null;
  return (
    <button
      id={id}
      type="button"
      role={selected == null ? undefined : "option"}
      aria-selected={selected}
      onClick={onClick}
      onDoubleClick={onDoubleClick}
      className={`flex w-full scroll-my-2 items-center gap-3 rounded-lg px-2 py-2 text-left ${selected ? "bg-accent-soft" : "hover:bg-raised"}`}
    >
      <Avatar src={c.thumbnail_url || null} name={c.display_name} login={c.broadcaster_login} live={live} className="size-9 text-sm" />
      <span className="min-w-0 flex-1">
        <span className="block text-sm font-medium">{c.display_name}</span>
        {address ? (
          <span className="block truncate font-mono text-xs text-muted">{address}</span>
        ) : (
          <span className="block truncate text-xs text-muted">
            {c.starts_at != null
              ? t("Scheduled for {when}", { when: dateTime(c.starts_at, lang) })
              : live
                ? [c.game_name, c.title].filter(Boolean).join(" · ")
                : c.thumbnail_url
                  ? t("Offline")
                  : t("Not checked yet")}
          </span>
        )}
      </span>
      {live && <LiveBadge />}
    </button>
  );
}

// The site's row while Streamlink and yt-dlp are asked, which can take 20 s, with what is going on where the choice of
// tool comes.
function SiteSkeleton() {
  const { t } = useT();
  return (
    <div className="space-y-2 p-2">
      <div className="space-y-0.5">
        <p className={heading}>{t("Other sites")}</p>
        <div aria-hidden className="flex items-center gap-3 px-2 py-2">
          <Skeleton className="size-9 rounded-full" />
          <span className="flex-1 space-y-1.5">
            <Skeleton className="h-4 w-40 rounded" />
            <Skeleton className="h-3 w-full max-w-64 rounded" />
          </span>
        </div>
      </div>
      <p className="animate-wait px-2 pb-1 text-sm text-muted">{t("Checking what can record this address…")}</p>
    </div>
  );
}

// the heading over a group of what was found
const heading = `${caption} px-2 pt-1 pb-1.5`;

// One more group of results, under a line that parts it from the ones above.
function Results({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="space-y-0.5 border-t border-border p-2">
      <p className={heading}>{title}</p>
      {children}
    </div>
  );
}

function Searching({ label }: { label: string }) {
  return (
    <span role="status" aria-label={label} className="flex text-muted">
      <Spinner />
    </span>
  );
}

// Whether a result is in the recording whose page is open: it then takes that page's place in the history, or every one
// picked would be another step on the way back, with nothing to see change.
function isOpen(href: string) {
  const { pathname, searchParams } = new URL(href, location.href);
  return pathname === location.pathname && searchParams.get("id") === new URLSearchParams(location.search).get("id");
}

// A moment in a recording that a search found: when it is, what was said or written there, and which recording.
function Moment({
  href,
  at,
  recording,
  onOpen,
  after,
  children,
}: {
  href: string;
  at: number;
  recording: string;
  onOpen: () => void;
  after?: ReactNode;
  children: ReactNode;
}) {
  return (
    <Link href={href} replace={isOpen(href)} onClick={onOpen} className="flex items-baseline gap-3 rounded-lg px-2 py-2 text-sm hover:bg-raised">
      {/* as wide as 10:00:00 */}
      <span className="w-13 shrink-0 text-xs text-accent-text">
        {/* a clip whose start was trimmed off its recording has no time there */}
        {at >= 0 && clock(at)}
      </span>
      <span className="min-w-0 flex-1 truncate">{children}</span>
      <span className="max-w-40 shrink-0 truncate text-xs text-muted">{recording}</span>
      {after}
    </Link>
  );
}

// A search snippet with the matching words (between [[ and ]]) marked.
function Snippet({ text }: { text: string }) {
  return text.split(/\[\[|\]\]/).map((part, i) =>
    i % 2 ? (
      <mark key={i} className={marked}>
        {part}
      </mark>
    ) : (
      part
    ),
  );
}

// The channel with exactly the typed login first; when Twitch's search didn't return it (or search failed), it
// comes last, unchecked, so it can still be recorded without a half-typed name taking the top.
function withExact(found: ChannelResult[], term: string) {
  const login = term.toLowerCase();
  if (!/^[a-z0-9_]{1,25}$/.test(login)) return found;
  const exact = found.find((c) => c.broadcaster_login === login);
  if (exact) return [exact, ...found.filter((c) => c !== exact)];
  return [...found, { broadcaster_login: login, display_name: term, is_live: false, thumbnail_url: "", game_name: "", title: "" }];
}
