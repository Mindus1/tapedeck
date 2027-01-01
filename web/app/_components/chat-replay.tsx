import { type ComponentType, type CSSProperties, type ReactNode, type RefObject, useEffect, useRef, useState } from "react";
import { api, type BadgePicture, type ChatMessage } from "../_lib/api";
import { chatKeys, clock, serverText } from "../_lib/format";
import { type T, useT } from "../_lib/i18n";
import { nameColor } from "../_lib/name-color";
import { chatPlatform, type Platform, serviceName, serviceOf, services } from "../_lib/services";
import { CheckIcon, CloseIcon, GemIcon, GiftIcon, PlatformIcon, RibbonIcon, SearchIcon, ShieldIcon, VideoIcon } from "./icons";
import { atEnd, button, Filter, marked, panel, SearchField, Skeleton } from "./ui";

type EmoteMap = Map<string, string>; // emote name → image URL
type BadgeMap = Map<string, BadgePicture>; // a Twitch badge's "set/version" → its picture

// Third-party emotes of a channel (7TV for Twitch and Kick, BTTV and FFZ for Twitch only) plus the global ones (BTTV
// doesn't run on Kick), by name; none for an extension's service, where nobody has them. Loaded in the browser from their
// public APIs; any that fail are just shown as text.
async function thirdPartyEmotes(platform: Platform, userId: string | null): Promise<EmoteMap> {
  const map: EmoteMap = new Map();
  if (!serviceOf(platform)?.built_in) return map;
  const get = (url: string) => fetch(url).then((r) => (r.ok ? r.json() : null)).catch(() => null);
  type SevenTv = { emotes?: { name: string; data: { host: { url: string } } }[] };
  type Bttv = { id: string; code: string }[];
  type Ffz = { sets?: Record<string, { emoticons: { name: string; urls: Record<string, string> }[] }> };
  const twitch = platform === "twitch" ? userId : null;
  const seven = platform === "twitch" || platform === "kick" ? userId : null;
  const [sevenChannel, sevenGlobal, bttv, bttvGlobal, ffz] = await Promise.all([
    seven ? get(`https://7tv.io/v3/users/${platform}/${seven}`) : null,
    get("https://7tv.io/v3/emote-sets/global"),
    twitch ? get(`https://api.betterttv.net/3/cached/users/twitch/${twitch}`) : null,
    platform === "kick" ? null : get("https://api.betterttv.net/3/cached/emotes/global"),
    twitch ? get(`https://api.frankerfacez.com/v1/room/id/${twitch}`) : null,
  ]);
  const addSeven = (set: SevenTv | null | undefined) => set?.emotes?.forEach((e) => map.set(e.name, `https:${e.data.host.url}/1x.webp`));
  addSeven(sevenChannel?.emote_set);
  addSeven(sevenGlobal);
  const addBttv = (list: Bttv | null | undefined) => list?.forEach((e) => map.set(e.code, `https://cdn.betterttv.net/emote/${e.id}/1x`));
  addBttv(bttv?.channelEmotes);
  addBttv(bttv?.sharedEmotes);
  addBttv(bttvGlobal);
  Object.values((ffz as Ffz | null)?.sets ?? {}).forEach((set) => set.emoticons.forEach((e) => map.set(e.name, e.urls["1"])));
  return map;
}

// The badges the platforms share and Kick's own (English source strings; show them with t()): what each stands for, its
// colors, its icon, and the label a Twitch badge without its picture gets.
type Known = { title: string; style: string; icon: ComponentType<{ className?: string }>; label?: string };
const BADGES = new Map<string, Known>([
  ["broadcaster", { title: "Host", style: "bg-danger-soft text-danger", icon: VideoIcon, label: "Host" }],
  ["moderator", { title: "Moderator", style: "bg-ok-soft text-ok", icon: ShieldIcon, label: "Mod" }],
  ["vip", { title: "VIP", style: "bg-accent-soft text-accent-text", icon: GemIcon, label: "VIP" }],
  ["subscriber", { title: "Subscriber", style: "bg-warn-soft text-warn", icon: RibbonIcon, label: "Sub" }],
  ["member", { title: "Member", style: "bg-warn-soft text-warn", icon: RibbonIcon }],
  ["verified", { title: "Verified", style: "bg-raised text-muted", icon: CheckIcon }],
  ["founder", { title: "Founder", style: "bg-warn-soft text-warn", icon: RibbonIcon }],
  ["sub_gifter", { title: "Gifts subscriptions", style: "bg-accent-soft text-accent-text", icon: GiftIcon }],
]);

// One badge of a message: its picture, or without one (Twitch isn't set up, it doesn't load) Tapedeck's own.
function Badge({ name, picture, twitch, t }: { name: string; picture?: BadgePicture; twitch: boolean; t: T }) {
  const [broken, setBroken] = useState(false);
  if (picture && !broken)
    return (
      <img
        src={picture.url}
        alt={picture.title}
        title={picture.title}
        onError={() => setBroken(true)}
        // lowered from the baseline onto the middle of the name; its size stays where a phone's chat shrinks the emotes
        className="mr-1 inline size-4.5! align-[-4px]"
      />
    );
  const known = BADGES.get(name);
  if (!known) return null;
  const { title, style, icon: Glyph, label } = known;
  return (
    <span title={t(title)} className={`mr-1 inline-block rounded-md px-1 align-[1px] text-[11px] leading-4 font-medium ${style}`}>
      {twitch && label ? (
        t(label)
      ) : (
        <>
          {/* lowered from the baseline so it centers on the label's capitals, as the other badges' text does */}
          <Glyph className="inline size-3.5 align-[-3px]" />
          <span className="sr-only">{t(title)}</span>
        </>
      )}
    </span>
  );
}

function Badges({ m, pictures, t }: { m: ChatMessage; pictures: BadgeMap; t: T }) {
  const twitch = chatPlatform(m.src) === "twitch";
  return m.badges.split(",").map((badge) => {
    const name = badge.split("/")[0];
    const picture = twitch ? pictures.get(badge) : name === "member" ? m.badge : undefined;
    return <Badge key={badge} name={name} picture={picture} twitch={twitch} t={t} />;
  });
}

// Super Chats and stickers, memberships and gifts stand out from the plain messages.
const KIND_STYLE: Record<NonNullable<ChatMessage["kind"]>, string> = {
  superchat: "bg-warn-soft",
  sticker: "bg-warn-soft",
  member: "bg-ok-soft",
  gift: "bg-accent-soft",
};

// The words of a search as the server splits them (chat_index::words): runs of letters and digits, in lowercase.
const searchWords = (text: string) => text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean);

// The message with Twitch's own emotes (positions from the `emotes` tag), YouTube's custom emoji and
// third-party emotes (both by name) as images; a word that has one of `found` (a search's words) is marked.
function renderText(m: ChatMessage, emotes: EmoteMap, found: string[] = []): ReactNode[] {
  const chars = Array.from(m.text); // the tag counts code points, not UTF-16 units
  const twitch: { start: number; end: number; id: string }[] = [];
  for (const group of m.emotes.split("/").filter(Boolean)) {
    const [id, ranges] = group.split(":");
    for (const range of ranges?.split(",") ?? []) {
      const [start, end] = range.split("-").map(Number);
      twitch.push({ start, end, id });
    }
  }
  twitch.sort((a, b) => a.start - b.start);
  const out: ReactNode[] = [];
  // YouTube's emoji can follow each other without a space (":a::b:")
  const words = (text: string, key: string) =>
    text.split(/(\s+|:[\w-]+:)/).forEach((w, i) => {
      // own keys only: "constructor" or "toString" would find what every object inherits
      const url = (m.emoji && Object.hasOwn(m.emoji, w) ? m.emoji[w] : undefined) ?? emotes.get(w);
      if (url) out.push(<img key={`${key}-${i}`} src={url} alt={w} title={w} className="inline h-7 align-middle" />);
      else if (found.some((word) => w.toLowerCase().includes(word))) out.push(<mark key={`${key}-${i}`} className={marked}>{w}</mark>);
      else out.push(w);
    });
  let at = 0;
  for (const e of twitch) {
    words(chars.slice(at, e.start).join(""), `t${at}`);
    const name = chars.slice(e.start, e.end + 1).join("");
    out.push(
      <img
        key={`e${e.start}`}
        src={`https://static-cdn.jtvnw.net/emoticons/v2/${e.id}/default/dark/1.0`}
        alt={name}
        title={name}
        className="inline h-7 align-middle"
      />,
    );
    at = e.end + 1;
  }
  words(chars.slice(at).join(""), `t${at}`);
  return out;
}

// A few lines of chat while it loads.
const ChatSkeleton = () => (
  <div aria-hidden className="space-y-3.5">
    {["w-3/4", "w-1/2", "w-5/6", "w-2/3", "w-3/5", "w-4/5"].map((w) => (
      <Skeleton key={w} className={`h-3.5 rounded ${w}`} />
    ))}
  </div>
);

type Only = "all" | "chat" | "paid" | Platform;

// One message: when, where from (in a simulcast's chat), who and what.
function Message({
  m,
  recording,
  merged,
  emotes,
  badges,
  found,
  t,
}: {
  m: ChatMessage;
  recording: number;
  merged: boolean;
  emotes: EmoteMap;
  badges: BadgeMap;
  found?: string[];
  t: T;
}) {
  const color = nameColor(m.color, m.user, recording, m.slot);
  return (
    <>
      <span className="mr-1.5 text-xs text-muted">{clock(m.at)}</span>
      {/* lowered from the baseline onto the middle of the name beside it */}
      {merged && <PlatformIcon platform={chatPlatform(m.src)} className="mr-1 inline size-3.5 align-[-2px]" />}
      <Badges m={m} pictures={badges} t={t} />
      <span className="own-color font-medium" style={{ "--own-light": color.light, "--own-dark": color.dark } as CSSProperties}>
        {m.user}
      </span>
      {m.amount && <span className="ml-1.5 font-medium text-warn">{m.amount}</span>}
      {m.text && <span className="text-muted">: </span>}
      {renderText(m, emotes, found)}
    </>
  );
}

const WINDOW = 300; // seconds of chat loaded ahead
const LATE = 30; // seconds a message may be saved after its moment: YouTube's come some at a time
const FOUND = 500; // what a search of the chat returns at most
const LIST = 150; // messages the list keeps
const LIMIT = 1000; // what the endpoint returns of a window at most
const KEEP = 2000; // messages kept across windows, so a filtered list keeps its older ones

// a window starts on a 10 s mark, so one that follows on may begin up to 10 s past the last one's end
const followsOn = (w: { from: number; to: number }, secs: number) => secs >= w.from && secs <= w.to + 10;

// The chat as it was at the current point of the video, loaded a few minutes at a time. Its search lists the messages
// of the whole recording that have the words typed, in place of the replay; one of them plays the video from there.
export function ChatReplay({
  from,
  recording,
  platform,
  userId,
  position,
  live,
  videoRef,
  fill,
  find,
  onSeek,
  onLeave,
}: {
  from: string; // the recording's or the share link's path in the API
  recording: number; // what the names' colors go by where a service sends none
  platform: Platform;
  userId: string | null;
  position: number;
  live: boolean;
  videoRef: RefObject<HTMLVideoElement | null>; // the player's, whose length grows while `live`
  fill: boolean; // theater mode: the whole height, beside the video
  find?: string; // what to search for from the start: a search across the Library led here
  onSeek?: (secs: number) => void;
  onLeave?: () => void; // theater mode: a way out beside the chat, which on a phone may be all there is to tap
}) {
  // `full`: the endpoint's limit cut the window short, at `to`
  const [loaded, setLoaded] = useState<{ from: number; to: number; full: boolean; messages: ChatMessage[] } | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [emotes, setEmotes] = useState<EmoteMap>(new Map());
  const [badges, setBadges] = useState<BadgeMap>(new Map());
  const list = useRef<HTMLOListElement>(null);
  const { t } = useT();
  // null: the search is closed
  const [term, setTerm] = useState<string | null>(find || null);
  const toggle = useRef<HTMLButtonElement>(null);
  // opened by its button, the field is typed into next; opened by a link, the video's keys stay
  const [opened, setOpened] = useState(false);
  const [found, setFound] = useState<{ term: string; messages: ChatMessage[]; error?: string } | null>(null);
  const searched = term?.trim() ?? "";
  useEffect(() => {
    if (!searched) return;
    let current = true;
    const timer = setTimeout(
      () =>
        api<ChatMessage[]>(`${from}/chat/search?${new URLSearchParams({ q: searched })}`).then(
          (messages) => current && setFound({ term: searched, messages }),
          (e: Error) => current && setFound({ term: searched, messages: [], error: e.message }),
        ),
      250,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [from, searched]);

  useEffect(() => {
    thirdPartyEmotes(platform, userId).then(setEmotes);
  }, [platform, userId]);
  useEffect(() => {
    let current = true;
    // without them the badges have Tapedeck's own labels
    api<Record<string, BadgePicture>>(`${from}/chat/badges`).then((map) => current && setBadges(new Map(Object.entries(map))), () => {});
    return () => {
      current = false;
    };
  }, [from]);

  // A window from where it plays to five minutes ahead, with the messages before it that fill the list, so the list is
  // as full after a jump as it is while playing, and the next window still has what the list shows. A new one once
  // playback nears its end or leaves it. A busy chat's window ends at the last message the endpoint sent, and the next
  // goes on from there once playback gets that far.
  const near = loaded != null && followsOn(loaded, position);
  const needed = !loaded || position < loaded.from || position > loaded.to - (loaded.full ? 0 : 30);
  const start = loaded && !needed ? loaded.from : near && loaded.full ? Math.floor(loaded.to) : Math.floor(position / 10) * 10;
  useEffect(() => {
    if (!needed && !live) return;
    let current = true;
    let missed = false;
    const load = () => {
      missed = false;
      api<ChatMessage[]>(`${from}/chat?from=${start}&to=${start + WINDOW}&earlier=${LIST}`).then(
        (messages) => {
          if (!current) return;
          setFailed(null);
          const ahead = messages.filter((m) => m.at >= start);
          const full = ahead.length >= LIMIT;
          const to = full ? ahead[ahead.length - 1].at : start + WINDOW;
          // a window that follows on keeps what came before the new messages
          setLoaded((old) => {
            const first = messages[0]?.at ?? start;
            const before = old && followsOn(old, start) ? old.messages.filter((m) => m.at < first) : [];
            return { from: start, to, full, messages: [...before, ...messages].slice(-KEEP) };
          });
        },
        // a failed read keeps what is there and is tried again, paused too, where no next window comes
        (e: Error) => {
          if (!current) return;
          setFailed(e.message);
          missed = true;
        },
      );
    };
    load();
    // While it records its chat grows, and a window that reaches the end of the video is read again; one further back has
    // all it gets. A length that isn't known (none yet, Safari's own HLS player) says nothing.
    const grows = () => {
      const length = videoRef.current?.duration ?? NaN;
      return !Number.isFinite(length) || length < start + WINDOW + LATE;
    };
    const timer = setInterval(() => {
      if (!document.hidden && (missed || (live && grows()))) load();
    }, 5_000);
    return () => {
      current = false;
      clearInterval(timer);
    };
  }, [from, needed, start, live, videoRef]);

  // a simulcast's chat has the messages of each of its platforms
  const [only, setOnly] = useState<Only>("all");
  const messages = loaded?.messages ?? [];
  const platforms = new Set(messages.map((m) => chatPlatform(m.src)));
  const merged = platforms.size > 1;
  // what a search found can be from both platforms where the list as it plays is not, and the other way round
  const foundMerged = new Set(found?.messages.map((m) => chatPlatform(m.src))).size > 1;
  const foundWords = found ? searchWords(found.term) : [];
  const paid = messages.some((m) => m.kind);
  const kept = (m: ChatMessage) =>
    only === "all" || (only === "chat" ? !m.kind : only === "paid" ? !!m.kind : chatPlatform(m.src) === only);
  // after a jump past the loaded window, what it has is from before the jump: nothing until the new one is there (a
  // busy chat's short window stays while playback runs on past it)
  const covered = !!loaded && position <= loaded.to + (loaded.full ? 10 : 0);
  const shown = covered ? messages.filter((m) => m.at <= position && kept(m)).slice(-LIST) : [];
  const [shownKeys, foundKeys] = [chatKeys(shown), chatKeys(found?.messages ?? [])];
  // by its key: two lines of one moment are two
  const last = shownKeys.at(-1);
  // the newest message stays in view, unless one scrolled up to read; a jump in the video starts over at the newest
  const following = useRef(true);
  const readAt = useRef(position);
  useEffect(() => {
    if (position < readAt.current || position > readAt.current + 10) following.current = true;
    readAt.current = position;
  }, [position]);
  // a closed search brings another list, which starts at its top
  useEffect(() => void (following.current = true), [searched]);
  // also when theater mode changes its height
  useEffect(() => {
    if (following.current) list.current?.scrollTo({ top: list.current.scrollHeight });
  }, [last, searched, fill]);
  const height = fill ? "min-h-0 flex-1" : "h-96";
  // `relative`: the badges' texts for screen readers are absolute, and placed in the page they would make it as long as all
  // the messages
  const scrolling = `relative ${height} overflow-y-auto`;

  return (
    <section className={`flex flex-col ${fill ? "h-full border-l border-border bg-surface" : panel}`}>
      {/* on a phone held sideways theater mode's chat leaves out its header and gets smaller, emotes too: the player's
          button and going back leave theater mode there */}
      <div className={`flex min-h-12 items-center gap-2 border-b border-border py-2 pr-2 pl-4 ${fill ? "short:hidden" : ""}`}>
        <h2 className="mr-auto text-sm font-medium">{live ? t("Chat") : t("Chat replay")}</h2>
        {!searched && (merged || paid || only !== "all") && (
          <Filter
            small
            label={t("Show")}
            value={only}
            options={(
              [
                ["all", t("All messages")],
                ...services().map((s) => [s.id, serviceName(s.id, t)]),
                ["chat", t("Chat only")],
                ["paid", platforms.has("youtube") ? t("Super Chats") : t("Paid messages")],
              ] as [Only, string][]
            ).filter(([v]) => v === "all" || v === only || (v === "chat" || v === "paid" ? paid : merged && platforms.has(v)))}
            onChange={setOnly}
          />
        )}
        <button
          ref={toggle}
          type="button"
          className={button.icon}
          aria-label={t("Search the chat")}
          title={t("Search the chat")}
          aria-expanded={term != null}
          onClick={() => {
            setOpened(term == null);
            setTerm(term == null ? "" : null);
          }}
        >
          <SearchIcon />
        </button>
        {onLeave && (
          <button type="button" className={button.icon} aria-label={t("Leave theater mode")} title={t("Leave theater mode")} onClick={onLeave}>
            <CloseIcon />
          </button>
        )}
      </div>
      {term != null && (
        <div className="space-y-2 border-b border-border px-4 py-3">
          <SearchField
            label={t("Search the chat")}
            placeholder={t("Search what was written")}
            className="w-full"
            autoFocus={opened}
            value={term}
            onChange={(e) => setTerm(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Escape") return;
              setTerm(null);
              // the field goes away: the focus goes back to what opened it, not to the page
              toggle.current?.focus();
            }}
          />
          {searched && found && (
            <p className={`text-xs ${found.error ? "text-danger" : "text-muted"}`} aria-live="polite">
              {found.error
                ? t("Search failed: {error}", { error: serverText(found.error, t) })
                : found.messages.length === 0
                  ? t("No message has these words")
                  : found.messages.length >= FOUND
                    ? t("The first {n} messages", { n: FOUND })
                    : found.messages.length === 1
                      ? t("1 message")
                      : t("{n} messages", { n: found.messages.length })}
            </p>
          )}
        </div>
      )}
      {searched ? (
        <ol key={found?.term} className={`${scrolling} space-y-0.5 px-2 py-2 text-sm leading-snug transition-opacity ${fill ? "short:text-xs short:[&_img]:h-5" : ""} ${found?.term === searched ? "" : "opacity-50 delay-200"}`}>
          {!found && (
            <li className="px-2 py-1">
              <ChatSkeleton />
            </li>
          )}
          {found?.messages.map((m, i) => (
            <li key={foundKeys[i]}>
              <button
                type="button"
                disabled={!onSeek}
                onClick={() => onSeek?.(m.at)}
                className="block w-full rounded-lg px-2 py-1 text-left break-words enabled:hover:bg-raised disabled:cursor-default"
              >
                <Message m={m} recording={recording} merged={foundMerged} emotes={emotes} badges={badges} found={foundWords} t={t} />
              </button>
            </li>
          ))}
        </ol>
      ) : !loaded && !failed ? (
        <div className={`${height} overflow-hidden px-4 py-3`}>
          <ChatSkeleton />
        </div>
      ) : (
        <ol
          ref={list}
          // Safari gives a list that scrolls no focus of its own
          tabIndex={0}
          aria-label={live ? t("Chat") : t("Chat replay")}
          className={`${scrolling} animate-fade space-y-1.5 px-4 py-3 text-sm leading-snug ${fill ? "short:space-y-1 short:px-3 short:py-2 short:text-xs short:[&_img]:h-5" : ""}`}
          aria-live="off"
          onScroll={(e) => (following.current = atEnd(e.currentTarget))}
        >
          {shown.length === 0 && failed && <li className="text-danger">{serverText(failed, t)}</li>}
          {shown.length === 0 && !failed && covered && position >= loaded!.from && <li className="text-muted">{t("No chat at this point")}</li>}
          {shown.map((m, i) => (
            <li key={shownKeys[i]} className={`break-words ${m.kind ? `-mx-2 rounded-lg px-2 py-1.5 ${KIND_STYLE[m.kind]}` : ""}`}>
              <Message m={m} recording={recording} merged={merged} emotes={emotes} badges={badges} t={t} />
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}
