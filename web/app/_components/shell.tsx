"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useId, useState, useSyncExternalStore } from "react";
import {
  api, type Disk, type JobCounts, type Me, pushState, type Recording, type Schedule, type Service, type Settings, type ShareItem, type ShareLink, type Storage,
} from "../_lib/api";
import { diskNames, size } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { focusMain, keepFocus } from "../_lib/keep-focus";
import { pushSubscription } from "../_lib/push";
import { loadServices, useLive, useOnline } from "../_lib/use-live";
import { onServices, type Platform, services } from "../_lib/services";
import { ActionsProvider, useActions } from "./actions";
import { syncAppearance } from "./appearance";
import { ActivityIcon, CalendarIcon, ChannelsIcon, ClockIcon, GearIcon, LibraryIcon, LogoMark, NowIcon, PlayIcon, PlusIcon, ShareIcon } from "./icons";
import { RecordDialog } from "./record-dialog";
import { ShareDialog } from "./share-dialog";
import { SettingsDraftKeeper, useUnsavedSettings } from "./settings-draft";
import { channelCounts, serviceChecks, worst } from "./settings-overview";
import { ActionButton, button, floating, Kbd, link, LiveDot, Notice, Skeleton, StatusDot, touch, UnsavedDot } from "./ui";
import { loggingOut, UnsavedGuard, useLeave } from "./unsaved";

// labels: English source strings, shown with t()
const NAV = [
  { href: "/", label: "Now", Icon: NowIcon },
  { href: "/library", label: "Library", Icon: LibraryIcon },
  { href: "/calendar", label: "Calendar", Icon: CalendarIcon },
  { href: "/channels", label: "Channels", Icon: ChannelsIcon },
  { href: "/activity", label: "Activity", Icon: ActivityIcon },
  { href: "/shares", label: "Shares", Icon: ShareIcon, admin: true },
  { href: "/settings", label: "Settings", Icon: GearIcon },
];

// Opens the Share dialog: for recordings or clips, or for a link of theirs to change.
export type Share = (items: ShareItem[], link?: ShareLink) => void;
// openRecord and share are unset for viewers, who can do neither
type ShellState = {
  settings: Settings | null;
  me: Me | null;
  admin: boolean;
  services: Service[];
  channels: Record<Platform, number> | null;
  openRecord?: () => void;
  share?: Share;
};
// before they are loaded, the same list each time
const NONE: Service[] = [];
const ShellContext = createContext<ShellState>({ settings: null, me: null, admin: false, services: [], channels: null });

// The settings, who is logged in and whether to show what only an admin may do, the services, scheduled channels per
// service and the Record dialog, for any page.
export const useShell = () => useContext(ShellContext);

export function Shell({ children }: { children: ReactNode }) {
  // the login page loads nothing that needs a login, a shared link nothing but what it shares
  const path = usePathname();
  if (path === "/login" || path === "/share") return <ActionsProvider>{children}</ActionsProvider>;
  return <AppShell>{children}</AppShell>;
}

function AppShell({ children }: { children: ReactNode }) {
  const path = usePathname();
  const [settings, setSettings] = useState<Settings | null>(null);
  const [me, setMe] = useState<Me | null>(null);
  const [storage, setStorage] = useState<Storage | null>(null);
  const [live, setLive] = useState(0);
  const [recordOpen, setRecordOpen] = useState(false);
  const openRecord = useCallback(() => setRecordOpen(true), []);
  const [sharing, setSharing] = useState<{ items: ShareItem[]; link?: ShareLink; on: string } | null>(null);
  const share = useCallback<Share>((items, link) => setSharing({ items, link, on: location.pathname }), []);
  // it is about something on the page it was opened on, and goes with it
  if (sharing && sharing.on !== path) setSharing(null);
  // the watch page gives its player all the width beside the sidebar; the others read better as a column
  const wide = path === "/watch";

  const load = useCallback(async () => {
    const [s, st, r] = await Promise.all([api<Settings>("/settings"), api<Storage>("/storage"), api<Recording[]>("/recordings")]);
    setSettings(s);
    setStorage(st);
    setLive(r.length);
  }, []);
  const failed = useLive(load, ["settings", "recordings", "history"], 60_000, true) != null;
  // apart from the rest: who is logged in decides the Record button, which mustn't wait on the disks
  const loadMe = useCallback(async () => setMe(await api<Me>("/auth/me")), []);
  const meFailed = useLive(loadMe, ["settings"], 60_000, true) != null;
  // the last channel of a service that isn't installed may go, and Twitch's qualities follow the settings
  const listed = useSyncExternalStore(onServices, services, () => NONE);
  useLive(loadServices, ["services", "schedules", "settings"], 60_000, true);
  // apart from the rest: a transcode tells of its jobs every percent
  const [jobs, setJobs] = useState<JobCounts | null>(null);
  const loadJobs = useCallback(async () => setJobs(await api<JobCounts>("/jobs/counts")), []);
  useLive(loadJobs, ["jobs"]);
  const [schedules, setSchedules] = useState<Schedule[] | null>(null);
  const loadChannels = useCallback(async () => setSchedules(await api<Schedule[]>("/channels")), []);
  useLive(loadChannels, ["schedules"]);
  useLive(syncAppearance, ["appearance"], 60_000, true);

  const channels = schedules && channelCounts(schedules);

  useEffect(keepFocus, []);

  // ends a subscription left by another login, whether or not anyone opens Settings
  useEffect(() => void pushState().catch(() => {}), []);

  // until the server says who is logged in, nobody counts as an admin: a viewer would see an admin's buttons and lose them
  // again (if it can't say, they are there, as the server decides anyway)
  const admin = me ? me.role === "admin" : meFailed;
  useEffect(() => {
    if (!admin) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setRecordOpen(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [admin]);
  const onRecord = admin ? openRecord : undefined;

  return (
    <ActionsProvider>
      <ShellContext value={{ settings, me, admin, services: listed, channels, openRecord: onRecord, share: admin ? share : undefined }}>
        <UnsavedGuard>
          <SettingsDraftKeeper>
            <SkipLink />
            <div className="min-h-dvh md:flex">
              <Sidebar live={live} jobs={jobs} channels={channels} storage={storage} settings={settings} me={me} failed={failed} meFailed={meFailed} onRecord={onRecord} />
              <MobileBar onRecord={onRecord} />
              <main id="main" className={`w-full min-w-0 flex-1 space-y-8 px-4 pt-5 pb-28 md:pt-7 md:pb-12 ${wide ? "md:px-6" : "mx-auto max-w-350 md:px-8"}`}>
                <OfflineBanner />
                {children}
              </main>
              <MobileTabs live={live} />
            </div>
          </SettingsDraftKeeper>
          <RecordDialog open={recordOpen} onClose={() => setRecordOpen(false)} />
          {sharing && <ShareDialog items={sharing.items} link={sharing.link} onClose={() => setSharing(null)} />}
        </UnsavedGuard>
      </ShellContext>
    </ActionsProvider>
  );
}

// Past the navigation, for the keyboard: the page's first stop, shown while it has the focus.
function SkipLink() {
  const { t } = useT();
  return (
    <a
      data-nav
      href="#main"
      className={`${button.primary} sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:px-3 focus:py-2`}
      onClick={(e) => {
        // the address stays as it is
        e.preventDefault();
        focusMain();
      }}
    >
      {t("Skip to content")}
    </a>
  );
}

// pages that are opened from one of the navigation's and belong to it
const WITHIN: Record<string, string> = { "/channel": "/channels", "/watch": "/library", "/link": "/settings" };
const IN_LIBRARY = ["/calendar", "/shares"];
const isActive = (path: string, href: string) => (href === "/" ? path === "/" : (WITHIN[path] ?? path).startsWith(href));

// One line for all services, each one's state in a card on hover or focus; it leads to the first one that needs
// something, else to the overview.
function ServicesStatus({ settings, channels }: { settings: Settings; channels: Record<Platform, number> }) {
  const { services: listed } = useShell();
  const { t, lang } = useT();
  const id = useId();
  const services = serviceChecks(settings, listed, channels, t, lang);
  const trouble = services.filter((c) => c.tone === "warn" || c.tone === "danger");
  const hint = "underline decoration-dotted underline-offset-2";
  // Escape hides the card until the pointer or focus leaves
  const [dismissed, setDismissed] = useState(false);
  return (
    <div
      className="group relative"
      onKeyDown={(e) => e.key === "Escape" && setDismissed(true)}
      onPointerLeave={() => setDismissed(false)}
      onBlur={() => setDismissed(false)}
    >
      <Link
        href={trouble[0] ? `/settings?section=${trouble[0].section}` : "/settings"}
        aria-describedby={id}
        className="flex items-start gap-2 px-3 text-xs text-muted hover:text-fg"
      >
        <span className="flex h-4 items-center">
          <StatusDot tone={worst(services)} />
        </span>
        {trouble.length === 0 ? (
          <span>{rich(t("{services} connected"), { services: <span className={hint}>{t("Services")}</span> })}</span>
        ) : (
          <span className={hint}>
            {trouble.length === 1 ? t("1 service needs attention") : t("{n} services need attention", { n: trouble.length })}
          </span>
        )}
      </Link>
      {/* padding, not a margin, between the line and the card, so the pointer can move onto the card */}
      <div
        id={id}
        role="tooltip"
        className={`invisible absolute bottom-full left-0 z-20 w-max max-w-2xl pb-2 opacity-0 transition-opacity ${dismissed ? "" : "group-focus-within:visible group-focus-within:opacity-100 group-hover:visible group-hover:opacity-100"}`}
      >
        <ul className={`space-y-2 p-3 text-xs ${floating}`}>
          {services.map((c) => (
            <li key={c.section} className="flex gap-2">
              <span className="flex h-4 items-center">
                <StatusDot tone={c.tone} />
              </span>
              <span className="w-24 shrink-0 font-medium whitespace-nowrap">{c.label}</span>
              <span className="line-clamp-2 min-w-0 break-words text-muted" title={c.text}>
                {c.text}
              </span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

// Jobs running and waiting, like the count on Now. Waiting is normal (transcodes wait for their hours), so it reads
// as information, not as a warning.
function JobCountsBadge({ running, queued }: JobCounts) {
  const { t } = useT();
  const count = (n: number, Icon: typeof ClockIcon, label: string) =>
    n > 0 && (
      <span className="flex items-center gap-1" title={label}>
        <Icon className="size-3.5" />
        <span aria-hidden>{n}</span>
        <span className="sr-only">{label}</span>
      </span>
    );
  if (running === 0 && queued === 0) return null;
  return (
    <span className="flex items-center gap-2 text-xs text-muted">
      {count(running, PlayIcon, t("Running jobs: {n}", { n: running }))}
      {count(queued, ClockIcon, t("Queued jobs: {n}", { n: queued }))}
    </span>
  );
}

// At Settings in the navigation: edits that aren't saved, else an extension's update, which only an admin can install.
function SettingsDot() {
  const { admin, services: listed } = useShell();
  const { t } = useT();
  if (useUnsavedSettings()) return <UnsavedDot />;
  return admin && listed.some((s) => s.update) && <StatusDot tone="warn" label={t("Extension update available")} />;
}

function Brand() {
  return (
    <Link href="/" className="flex items-center gap-2.5 font-semibold">
      <LogoMark />
      Tapedeck
    </Link>
  );
}

function Sidebar({
  live,
  jobs,
  channels,
  storage,
  settings,
  me,
  failed,
  meFailed,
  onRecord,
}: {
  live: number;
  jobs: JobCounts | null;
  channels: Record<Platform, number> | null;
  storage: Storage | null;
  settings: Settings | null;
  me: Me | null;
  failed: boolean;
  meFailed: boolean;
  onRecord?: () => void;
}) {
  const path = usePathname();
  const { admin } = useShell();
  const { t } = useT();
  return (
    <nav
      data-nav
      aria-label={t("Main")}
      className="sticky top-0 z-30 hidden h-dvh w-60 shrink-0 flex-col gap-6 border-r border-border bg-surface px-3 py-5 md:flex short:overflow-x-hidden short:overflow-y-auto"
    >
      <div className="px-3">
        <Brand />
      </div>
      {onRecord ? (
        <button type="button" className={button.primary} onClick={onRecord}>
          <PlusIcon />
          <span className="flex-1 text-left">{t("Record")}</span>
          <Kbd onAccent>{t("Ctrl K")}</Kbd>
        </button>
      ) : (
        // its place, so the navigation doesn't move down once the server says who is logged in
        !me && !meFailed && <Skeleton className="h-9.5 rounded-lg" />
      )}
      <ul className="space-y-0.5 text-sm">
        {NAV.map(({ href, label, Icon, admin: only }) => {
          const active = isActive(path, href);
          // its place, as for Record, until the server says who is logged in
          if (only && !admin) return !me && !meFailed && <li key={href} className="px-3 py-2"><Skeleton className="h-5 w-24 rounded" /></li>;
          return (
            <li key={href}>
              <Link
                href={href}
                aria-current={active ? "page" : undefined}
                className={`flex items-center gap-3 rounded-lg px-3 py-2 transition-colors ${
                  active ? "bg-accent-soft font-medium text-fg" : "text-muted hover:bg-raised hover:text-fg"
                }`}
              >
                <Icon />
                <span className="flex-1">{t(label)}</span>
                {href === "/" && live > 0 && (
                  <span className="flex items-center gap-1.5 text-xs text-muted" title={t("{n} recording", { n: live })}>
                    <LiveDot />
                    <span aria-hidden>{live}</span>
                    <span className="sr-only">{t("{n} recording", { n: live })}</span>
                  </span>
                )}
                {href === "/activity" && jobs && <JobCountsBadge {...jobs} />}
                {href === "/settings" && <SettingsDot />}
              </Link>
            </li>
          );
        })}
      </ul>
      {/* on a low screen only the disks give way, and scroll: Log out stays in reach. A phone held sideways is lower than
          even the rest: there all of the navigation scrolls */}
      <div className="mt-auto flex min-h-0 flex-col gap-3 short:shrink-0">
        {storage ? <StorageCard storage={storage} /> : !failed && <Skeleton className="h-20 rounded-xl" />}
        {me?.role === "admin" && settings && channels && <ServicesStatus settings={settings} channels={channels} />}
        {me?.protected && me.role && <LogOut role={me.role} name={me.name} />}
      </div>
    </nav>
  );
}

function StorageCard({ storage }: { storage: Storage }) {
  const { t } = useT();
  const labels = { download: storage.disks.length > 1 ? t("Recordings") : t("Storage"), archive: t("Archive") };
  const names = diskNames(storage.disks);
  return (
    <div className="min-h-0 space-y-3 overflow-y-auto rounded-xl border border-border bg-bg p-3 text-xs">
      {storage.disks.map((d, i) => (
        <DiskSpace key={d.folders[0]} disk={d} label={names[i] ?? labels[d.kind]} />
      ))}
    </div>
  );
}

// One disk: what its recordings take against everything else on it, and when it is full at this rate.
function DiskSpace({ disk, label }: { disk: Disk; label: string }) {
  const { recordings, trash, free, total, days_left } = disk;
  const used = total != null && free != null ? total - free : null;
  const { t, lang } = useT();
  return (
    <div className="space-y-2">
      <div className="flex justify-between gap-2">
        <span className="min-w-0 truncate font-medium text-fg-2" title={disk.folders.join("\n")}>
          {label}
        </span>
        {free != null && <span className="shrink-0 text-muted">{t("{size} free", { size: size(free, lang) })}</span>}
      </div>
      {used != null && total ? (
        // recordings, then everything else on the disk, then what is free
        <div className="flex h-1.5 overflow-hidden rounded-full bg-raised" aria-hidden>
          <span className="bg-accent" style={{ width: `${(Math.min(recordings, used) / total) * 100}%` }} />
          <span className="bg-control" style={{ width: `${(Math.max(0, used - recordings) / total) * 100}%` }} />
        </div>
      ) : null}
      <p className="text-muted">{t("Recordings take {size}", { size: size(recordings, lang) })}</p>
      {trash > 0 && <p className="text-muted">{t("Trash: {size}", { size: size(trash, lang) })}</p>}
      {days_left != null && days_left < 90 && (
        <p className={days_left < 14 ? "text-warn" : "text-muted"}>
          {days_left < 1.5 ? t("Full in about a day at this rate") : t("Full in about {n} days at this rate", { n: Math.round(days_left) })}
        </p>
      )}
    </div>
  );
}

export function LogOut({ role, name }: { role: Me["role"]; name: Me["name"] }) {
  const { t } = useT();
  const leave = useLeave();
  const unsaved = useUnsavedSettings();
  const { toast } = useActions();
  const logOut = async () => {
    // Whoever logs in next on this device isn't who its notifications were for: the server ends them with the session, the
    // browser whatever another login left. Neither its service worker nor a push service may keep anyone from logging out.
    const within3s = <V,>(work: Promise<V>) => Promise.race([work.catch(() => null), new Promise<null>((done) => setTimeout(done, 3000, null))]);
    const device = await within3s(pushSubscription());
    try {
      await api("/auth/logout", "POST", device ? { endpoint: device.endpoint } : undefined);
    } catch (e) {
      return toast(false, (e as Error).message);
    }
    loggingOut.current = true;
    if (device) await within3s(device.unsubscribe());
    // a full load closes the event stream
    location.href = "/login";
  };
  const viewer = role === "viewer";
  const template = viewer ? t("Logged in as {name} (viewer)") : t("Logged in as {name}");
  const vars = { name: name ?? "" };
  const whole = viewer ? t("Logged in as {name} (viewer)", vars) : t("Logged in as {name}", vars);
  return (
    // Log out goes to its own line when a name doesn't leave it room, rather than cutting even a short name
    <p className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1 px-3 text-xs text-muted">
      {name ? (
        // only the name is cut, so the role stays readable; all of it on hover
        <span className="flex min-w-0 whitespace-pre" title={whole}>
          {rich(template, { name: <span className="min-w-0 truncate">{name}</span> })}
        </span>
      ) : (
        t(viewer ? "Logged in as viewer" : "Logged in as admin")
      )}
      <ActionButton className={`${link} ${touch} shrink-0`} onClick={() => leave(logOut, unsaved ? t("Settings") : undefined)}>
        {t("Log out")}
      </ActionButton>
    </p>
  );
}

function MobileBar({ onRecord }: { onRecord?: () => void }) {
  const { t } = useT();
  return (
    <header data-nav className="sticky top-0 z-30 [@media(max-height:25rem)]:static flex items-center justify-between border-b border-border bg-surface px-4 py-3 md:hidden">
      <Brand />
      {onRecord && (
        <button type="button" className={button.primary} onClick={onRecord}>
          <PlusIcon />
          {t("Record")}
        </button>
      )}
    </header>
  );
}

function MobileTabs({ live }: { live: number }) {
  const path = usePathname();
  const { t } = useT();
  return (
    <nav data-nav aria-label={t("Main")} className="fixed inset-x-0 bottom-0 z-30 grid grid-cols-5 border-t border-border bg-surface md:hidden">
      {/* five tabs is what fits: the Library leads to the calendar and the shares */}
      {NAV.filter((n) => !IN_LIBRARY.includes(n.href)).map(({ href, label, Icon }) => {
        const active = isActive(IN_LIBRARY.includes(path) ? "/library" : path, href);
        return (
          <Link
            key={href}
            href={href}
            aria-current={active ? "page" : undefined}
            className={`relative flex flex-col items-center gap-1 py-2.5 text-[11px] transition-colors ${active ? "text-accent-text" : "text-muted"}`}
          >
            <Icon className="size-5" />
            {t(label)}
            {href === "/" && live > 0 && (
              // on the icon's top right corner
              <span className="absolute top-2 left-1/2 ml-2">
                <LiveDot />
                <span className="sr-only">{t("{n} recording", { n: live })}</span>
              </span>
            )}
            {href === "/settings" && (
              // on the icon's top right corner, as a flex item so that it has its size
              <span className="absolute top-2 left-1/2 ml-2 flex">
                <SettingsDot />
              </span>
            )}
          </Link>
        );
      })}
    </nav>
  );
}

function OfflineBanner() {
  const online = useOnline();
  const { t } = useT();
  if (online) return null;
  return <Notice warn text={t("Can't reach the server. Reconnecting…")} />;
}
