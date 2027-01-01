"use client";

import { useRouter, useSearchParams } from "next/navigation";
import { useCallback, useEffect, useRef, useState } from "react";
import { api, type HistoryEntry, type Live, type Retention, type Rules, type Schedule } from "../_lib/api";
import { count, dateTime, duration, lengthSecs, relativeDate, size } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { useKept, useLive, useNow } from "../_lib/use-live";
import { useQuery } from "../_lib/use-query";
import { useActions } from "./actions";
import { useRecordedLength } from "./appearance";
import { libraryFilter, STATUSES, statusParam, watchedAs } from "../_lib/filters";
import { can, channelUrl, channelUrlText, platformOf } from "../_lib/services";
import { cardGrid, CardsSkeleton, entryMenu, RecordingCard, recordingActions, StatusFilter, WatchedFilter } from "./entry";
import { SelectionBar, useSelection } from "./selection";
import { PlatformIcon } from "./icons";
import { ExtensionsLink } from "./extensions";
import { PAUSED, ScheduleChip, useScheduleMenu } from "./schedules";
import { ChannelRules, CleanupForm } from "./channel-rules";
import { useShell } from "./shell";
import { Avatar, Card, Empty, ExternalLink, LiveBadge, LoadMore, Menu, type MenuItem, Notice, panel, ResetFilters, Section, Skeleton, Stat, useTitle } from "./ui";
import { RelayoutDialog } from "./relayout-dialog";
import { useUnsavedSettings } from "./settings-draft";
import { VodsDialog } from "./vods";

// Why a stream that is on isn't recorded; English source strings, shown with t()
const LEFT_OUT: Record<NonNullable<Live["left_out"]>, string> = {
  category: "Not recorded: the rules leave out this category.",
  title: "Not recorded: the title has a word the rules skip.",
  hours: "Not recorded: it started outside the hours in the rules.",
  day: "Not recorded: today isn't a planned day.",
};

// how many cards more are shown at a time
const STEP = 60;

export function ChannelOverview() {
  const param = useSearchParams().get("name") ?? "";
  // the built-in services' keys are lowercase, whatever an address says, but for YouTube's channel ids; an added service's
  // may tell cases apart
  const { services } = useShell();
  const platform = platformOf(param);
  const lowercase = platform !== "youtube" && services.some((s) => s.id === platform && s.built_in);
  const login = lowercase ? param.toLowerCase() : param;
  // another channel's page (Ctrl K, back) starts afresh, so nothing of one is shown, done or saved as the other's
  return <Channel key={login} login={login} />;
}

function Channel({ login }: { login: string }) {
  const { act } = useActions();
  const { t, lang } = useT();
  const kept = (what: string) => `channel.${login}.${what}`;
  const [history, setHistory] = useKept<HistoryEntry[]>(kept("history"), []);
  const [schedules, setSchedules] = useKept<Schedule[]>(kept("schedules"), []);
  const [profile, setProfile] = useKept<Live | null>(kept("profile"), null);
  // in the address like the Library's, so that coming back from a recording keeps them
  const [params, setQuery] = useQuery();
  const { status, watched } = libraryFilter(params);
  const [cards, setCards] = useKept(kept("cards"), STEP);
  const [retention, setRetention] = useKept<Retention | null>(kept("retention"), null);
  const [twins, setTwins] = useKept<string[]>(kept("twins"), []);
  const [loaded, setLoaded] = useKept(kept("loaded"), false);
  const { admin, settings, share } = useShell();

  const load = useCallback(async () => {
    const [h, c, r, rules] = await Promise.all([
      api<HistoryEntry[]>(`/history?login=${encodeURIComponent(login)}`),
      api<Schedule[]>("/channels"),
      api<Retention>(`/channels/${encodeURIComponent(login)}/retention`),
      api<Rules>(`/channels/${encodeURIComponent(login)}/rules`),
    ]);
    setHistory(h);
    setSchedules(c.filter((s) => s.login === login));
    setRetention(r);
    setTwins(rules.twins);
    setLoaded(true);
  }, [login, setHistory, setSchedules, setRetention, setTwins, setLoaded]);
  const error = useLive(load, ["history", "schedules", "recordings"]);

  // a YouTube twin is linked by its @handle, which only YouTube knows; once per page, not on every reload
  const youtubeTwin = twins.find((key) => platformOf(key) === "youtube");
  const [handle, setHandle] = useState<{ key: string; name: string } | null>(null);
  useEffect(() => {
    if (!youtubeTwin) return;
    let gone = false;
    api<Live>(`/live?channel=${encodeURIComponent(youtubeTwin)}`).then(
      (live) => gone || setHandle({ key: youtubeTwin, name: live.user.display_name }),
      () => {},
    );
    return () => {
      gone = true;
    };
  }, [youtubeTwin]);

  // Picture and live state need the platform (Twitch access); without it the page still lists the recordings, so errors aren't shown.
  const missing = platformOf(login) === "missing";
  const loadProfile = useCallback(async () => {
    if (missing) return;
    await api<Live>(`/live?channel=${encodeURIComponent(login)}`)
      .then(setProfile)
      .catch(() => setProfile(null));
  }, [login, missing, setProfile]);
  useLive(loadProfile, ["recordings", "schedules"], Math.max(10, settings?.poll_interval_secs ?? 60) * 1000);

  const name = history[0]?.display_name ?? schedules[0]?.display_name ?? profile?.user.display_name ?? login;
  useTitle(name);

  const picture = schedules[0]?.profile_image_url ?? history[0]?.profile_image_url ?? null;
  // another site's, or the page an extension names; not known here for a twin
  const address = schedules[0]?.url ?? history[0]?.url ?? profile?.user.url;
  const custom = !!picture?.startsWith("/api/");
  // filtered here, not by the server: the channel's numbers above go by all of its recordings
  const shown = history.filter((h) => status.includes(h.status) && (watched == null || watchedAs(h, watched)));
  const selection = useSelection(shown.map((h) => h.id));
  const bytes = history.reduce((sum, h) => sum + (h.bytes ?? 0), 0);

  // a failed first load still shows the channel (its menu and rules) under the error, but claims nothing of its schedules
  // and recordings
  if (!loaded && !error) return <ChannelSkeleton />;
  return (
    <>
      {error && <Notice text={error} />}
      <section className={`${panel} animate-fade space-y-5 p-5`}>
        <div className="flex flex-wrap items-center gap-5">
          {/* one set by hand comes first; the stored picture covers the platform being unreachable */}
          <Avatar
            src={(custom && picture) || profile?.user.profile_image_url || picture}
            name={name}
            login={login}
            live={!!profile?.live}
            className="size-20 text-3xl"
          />
          <div className="min-w-0 flex-1 space-y-2">
            <div className="flex flex-wrap items-center gap-3">
              <h1 className="text-2xl font-medium wrap-anywhere">{name}</h1>
              {profile?.live && <LiveBadge />}
              <span className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
                {missing && <span className="text-muted">{t("This service isn't installed")}</span>}
                {missing && admin && <ExtensionsLink />}
                {[login, ...twins].map((key) => {
                  const own = key === login ? address : undefined;
                  const href = channelUrl(key, own);
                  if (!href) return null;
                  const [site, ...path] = channelUrlText(key, key === login ? name : handle?.key === key ? handle.name : "", own).split("/");
                  return (
                    <ExternalLink key={key} href={href}>
                      {/* with twins, the marks tell the links apart; lowered from the baseline onto the text's middle. On a
                          narrow screen a link breaks after its site, never between the mark and the text */}
                      <span className="whitespace-nowrap">
                        {twins.length > 0 && <PlatformIcon platform={platformOf(key)} className="mr-1 inline size-3.5 align-[-2px]" />}
                        {site}/
                      </span>
                      <wbr />
                      {/* a YouTube channel id is one long word: on a phone it breaks where it must rather than run off the screen */}
                      <span className="wrap-anywhere">{path.join("/")}</span>
                    </ExternalLink>
                  );
                })}
              </span>
            </div>
            {profile?.stream && (
              <p className="truncate text-sm text-fg-2">
                {profile.stream.title}
                {profile.stream.game_name && <span className="text-muted"> · {profile.stream.game_name}</span>}
              </p>
            )}
            {profile?.left_out && <p className="text-sm text-warn">{t(LEFT_OUT[profile.left_out])}</p>}
            {loaded && (
              <div className="flex flex-wrap gap-1.5">
                {schedules.length === 0 ? (
                  <span className="text-xs text-muted">{t("Not scheduled")}</span>
                ) : (
                  schedules.map((s) => <ScheduleChip key={s.kind} s={s} />)
                )}
              </div>
            )}
            {/* the chip's own explanation is a tooltip, which a phone doesn't show */}
            {schedules.some((s) => s.paused) && <p className="text-xs text-muted">{t(PAUSED)}</p>}
          </div>
          {admin && <ChannelMenu login={login} name={name} schedules={schedules} custom={custom} />}
        </div>
        {loaded && (
          <dl className="grid grid-cols-2 gap-4 border-t border-border pt-5 sm:grid-cols-4">
            <Stat label={t("Recordings")} value={`${history.length}`} />
            <TotalLength history={history} />
            <Stat label={t("Total size")} value={bytes > 0 ? size(bytes, lang) : "–"} />
            <Stat
              label={t("Last recording")}
              value={history[0] ? relativeDate(history[0].started_at, t, lang) : "–"}
              title={history[0] && dateTime(history[0].started_at, lang)}
            />
          </dl>
        )}
      </section>

      {loaded && (
        <Section
          title={
            <>
              {t("Recordings")} <span className="font-normal text-muted">{count(shown.length, history.length)}</span>
            </>
          }
          extra={
            <div className="flex flex-wrap items-center gap-1.5">
              <StatusFilter small shown={status} onChange={(shown) => setQuery({ status: statusParam(shown) })} />
              <WatchedFilter small value={watched} onChange={(next) => setQuery({ watched: next })} />
              <ResetFilters
                small
                active={status.length !== STATUSES.length || watched != null}
                onReset={() => setQuery({ status: null, watched: null })}
              />
            </div>
          }
        >
          {history.length === 0 ? (
            <Empty text={t("No recordings of this channel yet.")} />
          ) : shown.length === 0 ? (
            <Empty text={t("No recordings match the filter.")} />
          ) : (
            <ul className={`${cardGrid} animate-fade`}>
              {shown.slice(0, cards).map((h) => (
                <RecordingCard
                  key={h.id}
                  h={h}
                  channel={false}
                  service={twins.length > 0}
                  menu={entryMenu(h, act, t, admin, share)}
                  select={admin ? selection.box(h.id) : undefined}
                />
              ))}
            </ul>
          )}
          {cards < shown.length && <LoadMore onMore={async () => setCards((n) => n + STEP)} />}
          <SelectionBar
            items={shown.filter((h) => selection.selected.has(h.id))}
            total={shown.length}
            actions={recordingActions(t, false, share)}
            onAll={selection.all}
            onClear={selection.clear}
          />
        </Section>
      )}

      {/* the platform's name for it: a YouTube channel's handle or title, where `name` can be its id */}
      {admin && <ChannelRules login={login} name={profile?.user.display_name || name} />}

      {admin && retention && history.length > 0 && (
        <Card title={t("Cleanup")}>
          {/* remount when saved values come back, so the form shows them; not for tonight's count, which changes with
              every recording saved or removed and would take what is being typed */}
          <CleanupForm key={JSON.stringify({ ...retention, expired_now: 0 })} path={`/channels/${encodeURIComponent(login)}/retention`} scope={{ login }} initial={retention} />
        </Card>
      )}
    </>
  );
}

// A running recording counts with what it has so far, on a clock the rest of the page doesn't follow.
function TotalLength({ history }: { history: HistoryEntry[] }) {
  const { t } = useT();
  const recorded = useRecordedLength();
  const now = useNow(history.some((h) => h.status === "recording") ? 1000 : 60_000);
  const end = (h: HistoryEntry) => h.ended_at ?? (h.status === "recording" ? now : null);
  const seconds = history.reduce((sum, h) => sum + (end(h) == null ? 0 : lengthSecs(h, end(h)!, recorded)), 0);
  return <Stat label={t("Total length")} value={seconds > 0 ? duration(seconds) : "–"} />;
}

// The channel's schedules, and its picture: an uploaded image (or a frame, from the watch page) in place of
// the platform's.
function ChannelMenu({ login, name, schedules, custom }: { login: string; name: string; schedules: Schedule[]; custom: boolean }) {
  const router = useRouter();
  const [items, dialog] = useScheduleMenu(login, name, schedules, () => router.push("/channels"));
  const { act } = useActions();
  const { t } = useT();
  const file = useRef<HTMLInputElement>(null);
  const path = `/channels/${encodeURIComponent(login)}/avatar`;
  const upload = (image: File) => act(() => api(path, "PUT", image).then(() => t("Channel picture saved")));
  const picture: MenuItem[] = [
    { label: t("Change picture…"), onClick: () => file.current?.click() },
    ...(custom ? [{ label: t("Remove picture"), onClick: () => act(() => api(path, "DELETE")) }] : []),
  ];
  // the services that keep past streams Tapedeck can download
  const [pastStreams, setPastStreams] = useState(false);
  const vods: MenuItem[] = can(platformOf(login), "vods") ? [{ label: t("Download past streams…"), onClick: () => setPastStreams(true) }] : [];
  const [moving, setMoving] = useState(false);
  // as under Settings: unsaved folder or name edits would move the recordings to where they don't stay
  const unsaved = useUnsavedSettings();
  const relayout: MenuItem = {
    label: t("Move recordings to the current folders…"),
    disabled: unsaved,
    title: unsaved ? t("Save your changes first.") : undefined,
    onClick: () => setMoving(true),
  };
  return (
    <>
      <Menu label={t("Actions for {name}", { name })} items={[...picture, ...vods, relayout, ...items]} />
      {pastStreams && <VodsDialog login={login} name={name} onClose={() => setPastStreams(false)} />}
      {moving && <RelayoutDialog channel={login} onClose={() => setMoving(false)} />}
      <input
        ref={file}
        type="file"
        accept="image/*"
        hidden
        onChange={(e) => {
          const image = e.target.files?.[0];
          e.target.value = "";
          if (image) upload(image);
        }}
      />
      {dialog}
    </>
  );
}

// The page while the channel loads, also while the address is read (Suspense): the header's shape, then the cards.
export function ChannelSkeleton() {
  return (
    <>
      <div aria-hidden className={`${panel} animate-wait space-y-5 p-5`}>
        <div className="flex items-center gap-5">
          <Skeleton className="size-20 shrink-0 rounded-full" />
          <div className="flex-1 space-y-3">
            <Skeleton className="h-7 w-48 rounded-lg" />
            <Skeleton className="h-5 w-32 rounded-md" />
          </div>
        </div>
        <div className="grid grid-cols-2 gap-4 border-t border-border pt-5 sm:grid-cols-4">
          {[0, 1, 2, 3].map((i) => (
            <div key={i} className="space-y-2">
              <Skeleton className="h-3 w-20 rounded" />
              <Skeleton className="h-5 w-16 rounded" />
            </div>
          ))}
        </div>
      </div>
      <div aria-hidden className="space-y-3">
        <div className="py-1.5"><Skeleton className="h-5 w-32 rounded" /></div>
        <CardsSkeleton className={cardGrid} />
      </div>
    </>
  );
}
