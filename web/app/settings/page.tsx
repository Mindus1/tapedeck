"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { type ReactNode, Suspense, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AiSection } from "../_components/ai-settings";
import { AppearanceSection } from "../_components/appearance";
import { SystemSection } from "../_components/backup";
import {
  BellIcon,
  CaptionsIcon,
  ChecklistIcon,
  ChevronIcon,
  ContrastIcon,
  ExtensionsIcon,
  LibraryIcon,
  LockIcon,
  PlatformIcon,
  PlugIcon,
  ServerIcon,
  VideoIcon,
} from "../_components/icons";
import { autoUpdateRow, ExtensionsSection } from "../_components/extensions";
import { DeviceCard, NotificationsSection } from "../_components/notifications";
import { AccessSection } from "../_components/security";
import { ExtensionSection, KickSection, OtherSitesSection, TwitchSection, YouTubeSection } from "../_components/services";
import { CardSkeleton, RecordingSection } from "../_components/settings";
import { type OwnSection, SaveBar, type SectionId, type Server, settingName, SettingsDraft, useSettingsDraft } from "../_components/settings-draft";
import { type Check, checks as healthChecks, Overview, worst } from "../_components/settings-overview";
import { LogOut, useShell } from "../_components/shell";
import { LibrarySection } from "../_components/storage-settings";
import { disclosureArrow, link, menuItem, Notice, PageTitle, SearchField, Skeleton, StatusDot, summary, UnsavedDot, useTitle } from "../_components/ui";
import { useLeave } from "../_components/unsaved";
import { type AiSettings, api, type Extensions, type Me, type NotifyTarget, pushState, type Settings, type Storage, type StorageSettings, type System } from "../_lib/api";
import { type T, useT } from "../_lib/i18n";
import { useLive } from "../_lib/use-live";
import { type Platform, serviceName, textIn } from "../_lib/services";

// English source strings; show them with t()
const SECTIONS: [OwnSection, string][] = [
  ["overview", "Overview"],
  ["recording", "Recordings"],
  ["extensions", "Extensions"],
  ["library", "Library and storage"],
  ["ai", "Transcripts and AI"],
  ["notifications", "Notifications"],
  ["access", "Login and access"],
  ["appearance", "Appearance"],
  ["system", "Backup and system"],
];
const ICONS: Record<OwnSection, typeof ChevronIcon> = {
  overview: ChecklistIcon,
  recording: VideoIcon,
  extensions: ExtensionsIcon,
  library: LibraryIcon,
  ai: CaptionsIcon,
  notifications: BellIcon,
  access: LockIcon,
  appearance: ContrastIcon,
  system: ServerIcon,
};

// What the search finds: a setting's label, the id of its row (see Row), and other words people look for it by.
type Found = [section: SectionId, label: string, row: string, words?: string];
const searchIndex = (t: T): Found[] => [
  ["recording", t("Download path"), "download_path", t("folder disk")],
  ["recording", t("More root folders"), "root_folders"],
  ["recording", t("Check live status every"), "interval", t("poll interval")],
  ["recording", t("Record at most"), "max_recordings", t("limit at once")],
  ["recording", t("Limit downloads to"), "download_rate_mb"],
  ["recording", t("File names"), "filename_template"],
  ["recording", t("Folders"), "folder_templates"],
  ["recording", t("Move recordings to the current folders"), "relayout"],
  ["twitch", t("Client ID"), "client_id"],
  ["twitch", t("Client Secret"), "client_secret"],
  ["twitch", t("Personal OAuth token"), "oauth_token"],
  ["youtube", t("A member's cookies"), "youtube_cookies"],
  ["kick", t("Session token"), "kick_token"],
  ["extensions", t("Add a catalog"), "catalogs"],
  ["library", t("Write .nfo files for Jellyfin, Plex and Kodi"), "nfo_export"],
  ["library", t("Transcode recordings"), "transcode_codec"],
  ["library", t("Transcode every recording"), "transcode_auto"],
  ["library", t("Transcode hours"), "transcode_hours"],
  ["library", t("Encoder"), "transcode_encoder"],
  ["library", t("Also re-encode videos already in this codec"), "transcode_same"],
  ["library", t("Previews folder (optional)"), "previews_path"],
  ["library", t("Large previews"), "previews_hq"],
  ["library", t("Archive folder (optional)"), "archive_path"],
  ["library", t("Search across all chats"), "chat_search"],
  ["ai", t("Transcription"), "engine", t("subtitles whisper")],
  ["ai", t("Whisper model"), "whisper_model"],
  ["ai", t("Transcribe every new recording"), "ai_auto"],
  ["ai", t("API key"), "ai_api_key"],
  ["ai", t("Summary model (optional)"), "ai_chat_model"],
  ["ai", t("Monthly budget in USD (optional)"), "ai_budget"],
  ["notifications", t("Notify on this device"), "this_device"],
  ["notifications", t("Add a notification"), "notify_targets", t("messenger ntfy Discord Telegram webhook")],
  ["access", t("Admin password"), "admin_password"],
  ["access", t("Viewer password"), "viewer_password"],
  ["access", t("Single sign-on (OIDC)"), "oidc_issuer"],
  ["access", t("Sign out other browsers"), "sessions"],
  ["appearance", t("Theme"), "theme", t("dark light mode")],
  ["appearance", t("Accent color"), "accent"],
  ["appearance", t("Language"), "language"],
  ["appearance", t("Length shown"), "length"],
  ["appearance", t("Allow volume above 100%"), "volume_boost"],
  ["appearance", t("Letter and number shortcuts in the player"), "player_keys"],
  ["appearance", t("Now page"), "now_layout"],
  ["system", t("Backup"), "backup", t("export import restore")],
  ["system", t("Check for updates"), "tools", t("version Streamlink yt-dlp")],
  ["system", t("Log level"), "log_level", t("debug errors")],
];
// What every service has.
const defaultsIndex = (id: SectionId, t: T): Found[] => [
  [id, t("Default rules"), "default_rules", t("title category hours priority wait minimum length chat")],
  [id, t("Default cleanup"), "default_cleanup", t("clean up delete old watched trash keep")],
];

// The settings that show only once another one is set, or set so: the search leads to that one while they aren't there.
const SHOWN_WITH: Record<string, string> = {
  transcode_encoder: "transcode_codec",
  transcode_same: "transcode_codec",
  transcode_hours: "transcode_when",
  whisper_model: "engine",
  ai_auto: "engine",
  viewer_password: "admin_password",
  oidc_issuer: "admin_password",
  sessions: "admin_password",
};
function settingRow(id: string | undefined): HTMLElement | null {
  return id ? (document.getElementById(id) ?? settingRow(SHOWN_WITH[id])) : null;
}

// The page reads ?section=, which a static export only knows in the browser.
export default function SettingsPage() {
  return (
    <Suspense
      fallback={
        <>
          <div className="py-0.75"><Skeleton className="h-8 w-36 rounded-lg" /></div>
          <SettingsSkeleton />
        </>
      }
    >
      <SettingsView />
    </Suspense>
  );
}

// The nav and a section's card, in Layout's grid, until the settings are in; without room for both, the one that will show.
function SettingsSkeleton({ picked }: { picked?: boolean }) {
  return (
    <div aria-hidden className="grid grid-cols-1 gap-8 lg:grid-cols-[14rem_minmax(0,1fr)]">
      <div className={`space-y-3 ${picked ? "hidden lg:block" : ""}`}>
        <Skeleton className="h-9.5 w-full rounded-lg" />
        {/* as tall as the nav's rows: py-2 around a 20 px line */}
        <div className="space-y-0.5">
          {Array.from({ length: 9 }, (_, i) => (
            <div key={i} className="flex gap-2 px-3 py-2.5">
              <Skeleton className="size-4 shrink-0 rounded" />
              <Skeleton className={`h-4 rounded ${i % 2 ? "w-24" : "w-32"}`} />
            </div>
          ))}
        </div>
      </div>
      <div className={`max-w-3xl space-y-6 ${picked ? "" : "hidden lg:block"}`}>
        {/* the way back to the list */}
        <Skeleton className="h-5 w-28 rounded lg:hidden" />
        <div className="py-1"><Skeleton className="h-5 w-40 rounded" /></div>
        <CardSkeleton />
      </div>
    </div>
  );
}

// until the shell has counted them
const NO_CHANNELS: Record<Platform, number> = {};

function SettingsView() {
  const { me, channels, services } = useShell();
  const { t, lang } = useT();
  const admin = me?.role === "admin";
  const [server, setServer] = useState<Server | null>(null);
  const [system, setSystem] = useState<System | null>(null);
  const [disk, setDisk] = useState<Storage | null>(null);
  const [thisDevice, setThisDevice] = useState(false);
  const picked = useSearchParams().has("section");
  // counts loads and saves: an answer that something newer overtook has old values, which the next save would write back
  const latest = useRef(0);
  const load = useCallback(async () => {
    if (!admin) return;
    const own = ++latest.current;
    const [settings, ai, storage, notify, extensions, sys, dk] = await Promise.all([
      api<Settings>("/settings"),
      api<AiSettings>("/ai/settings"),
      api<StorageSettings>("/storage/settings"),
      api<NotifyTarget[]>("/notify/targets"),
      api<Extensions>("/extensions"),
      api<System>("/system"),
      api<Storage>("/storage"),
    ]);
    if (own !== latest.current) return;
    setServer({ settings, ai, storage, notify, extensions });
    setSystem(sys);
    setDisk(dk);
  }, [admin]);
  const error = useLive(load, ["settings", "jobs", "services"]);
  // once, for the Overview: from then on the card under Notifications says so
  useEffect(() => {
    if (admin) pushState().then((device) => setThisDevice(device != null), () => {});
  }, [admin]);

  if (!me)
    return (
      <>
        <PageTitle>{t("Settings")}</PageTitle>
        <SettingsSkeleton picked={picked} />
      </>
    );
  if (!admin)
    return (
      <>
        <PageTitle>{t("Settings")}</PageTitle>
        <div className="max-w-3xl space-y-6">
          <p className="text-sm text-muted">{t("You're logged in as a viewer. Only the admin can change settings.")}</p>
          <DeviceCard viewer />
          <AppearanceSection />
          <PhoneLogOut me={me} />
        </div>
      </>
    );
  return (
    <>
      <PageTitle>{t("Settings")}</PageTitle>
      {error && <Notice text={error} />}
      {server ? (
        <SettingsDraft
          server={server}
          onSaved={(saved) => {
            latest.current++;
            setServer((s) => s && { ...s, ...saved });
          }}
        >
          <Layout server={server} checks={healthChecks({ ...server, services, thisDevice, system, disk, me, channels: channels ?? NO_CHANNELS }, t, lang)} system={system} reload={load} onThisDevice={setThisDevice} />
        </SettingsDraft>
      ) : (
        !error && <SettingsSkeleton picked={picked} />
      )}
    </>
  );
}

// Elsewhere the sidebar has it, which a phone doesn't show.
const PhoneLogOut = ({ me }: { me: Me }) =>
  me.protected && (
    <div className="border-t border-border pt-3 md:hidden">
      <LogOut role={me.role} name={me.name} />
    </div>
  );

function Layout({
  server,
  checks,
  system,
  reload,
  onThisDevice,
}: {
  server: Server;
  checks: Check[];
  system: System | null;
  reload: () => Promise<void>;
  onThisDevice: (on: boolean) => void;
}) {
  const { me, services: listed } = useShell();
  const { t, lang } = useT();
  const { edited } = useSettingsDraft();
  const router = useRouter();
  const leave = useLeave();
  const param = useSearchParams().get("section");
  // grouped in the nav under one entry, after Recordings; one that isn't installed has nothing to set
  const services = listed.filter((s) => s.id !== "missing").map((s) => s.id);
  const picked: SectionId | null = SECTIONS.find(([id]) => id === param)?.[0] ?? services.find((id) => id === param) ?? null;
  const section = picked ?? "overview";
  const extension = server.extensions.installed.find((e) => e.id === section);
  const labels: Record<SectionId, string> = Object.fromEntries([
    ...SECTIONS.map(([id, label]) => [id, t(label)]),
    ...services.map((id) => [id, serviceName(id, t)]),
  ]);
  // PageTitle's, until a section is picked
  useTitle(picked ? `${labels[picked]} · ${t("Settings")}` : t("Settings"));
  const [query, setQuery] = useState("");
  const [flash, setFlash] = useState<string | null>(null);
  // open while one of its sections shows, until toggled
  const [servicesOpen, setServicesOpen] = useState<boolean | null>(null);

  // a search pick: once its section shows, scroll to the setting, light it up briefly and give it the focus, which was on
  // the result
  useEffect(() => {
    const row = settingRow(flash ?? undefined);
    if (!row) return;
    row.scrollIntoView({ block: "center", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
    row.dataset.flash = "";
    row.querySelector<HTMLElement>(":is(input, select, button):not([tabindex='-1'])")?.focus({ preventScroll: true });
    const timer = setTimeout(() => {
      delete row.dataset.flash;
      setFlash(null);
    }, 1500);
    return () => clearTimeout(timer);
  }, [flash, section]);

  // without room for both, the list and a section take turns: what had the focus is hidden with the one that goes
  const both = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const shows = (el: Element) => el.getClientRects().length > 0;
    const lost = document.activeElement;
    if (lost && both.current?.contains(lost) && !shows(lost)) [...both.current.querySelectorAll("a")].find(shows)?.focus();
  }, [picked]);

  const words = query.trim().toLowerCase();
  const added = server.extensions.installed.flatMap(({ id, name, settings, catalog }) => [
    ...settings.map((s): Found => [id, textIn(s.label, lang), settingName(id, s.key)]),
    ...(catalog ? [["extensions", `${t("Update automatically")}: ${name}`, autoUpdateRow(id)] satisfies Found] : []),
  ]);
  const index = words ? [...searchIndex(t), ...services.flatMap((id) => defaultsIndex(id, t)), ...added] : [];
  const hits = index.filter(([id, label, , more]) => `${label} ${labels[id]} ${more ?? ""}`.toLowerCase().includes(words));
  const pick = ([id, , row]: Found) => {
    const go = () => {
      setQuery("");
      setFlash(row);
      router.push(`/settings?section=${id}`);
    };
    // the open section's forms stay
    if (id === section) go();
    else leave(go);
  };
  const sectionChecks = (id: SectionId) => checks.filter((c) => c.section === id);
  // the most urgent line, so a full archive disk shows even while the download disk is fine
  const own = sectionChecks(section);
  const header = own.find((c) => c.tone === worst(own));

  // without a section beside it the list shows the state under the name, so the icon stays with the name's 20 px line (mt-0.5)
  const beside = "mt-0.5 self-start lg:mt-0 lg:self-center";
  const navItem = (id: SectionId, icon: ReactNode, nested = false) => {
    const tone = worst(sectionChecks(id));
    // the line under the name explains the dot
    const summary = sectionChecks(id).find((c) => c.tone === tone);
    const active = id === section;
    return (
      <li key={id}>
        <Link
          href={`/settings?section=${id}`}
          aria-current={active ? "page" : undefined}
          // menuItem's radius and hover, with the nav's own indent and active look
          className={`flex items-center gap-2 rounded-lg py-2 pr-3 transition-colors ${nested ? "pl-9" : "pl-3"} ${active ? "text-muted lg:bg-accent-soft lg:font-medium lg:text-fg" : "text-muted hover:bg-raised hover:text-fg"}`}
        >
          {icon}
          <span className="min-w-0 flex-1">
            <span className="block">{labels[id]}</span>
            {/* where the list stands alone it shows each section's state; beside a section only the dot, so this is its text there */}
            {summary && <span className="block truncate text-xs text-muted lg:sr-only">{summary.text}</span>}
          </span>
          {edited.includes(id) && <UnsavedDot />}
          {(tone === "warn" || tone === "danger") && <StatusDot tone={tone} />}
        </Link>
      </li>
    );
  };
  const servicesShown = servicesOpen ?? services.includes(section);
  const servicesTone = worst(services.flatMap(sectionChecks));

  return (
    <div ref={both} className="grid animate-fade grid-cols-1 gap-8 lg:grid-cols-[14rem_minmax(0,1fr)]">
      {/* phones and tablets: the list of sections, or one section; wider screens show both */}
      <nav aria-label={t("Settings")} className={`space-y-3 lg:sticky lg:top-7 lg:self-start ${picked ? "hidden lg:block" : ""}`}>
        <SearchField
          type="search"
          label={t("Search settings")}
          placeholder={t("Search")}
          className="w-full"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Enter" || !hits[0]) return;
            // or this same press would answer the question about unsaved edits, whose button takes the focus
            e.preventDefault();
            pick(hits[0]);
          }}
        />
        {words ? (
          <ul className="space-y-0.5 text-sm">
            {hits.length === 0 && (
              <li className="px-3 py-2 text-muted">
                <p role="status">{t("Nothing found")}</p>
              </li>
            )}
            {hits.map((hit) => (
              <li key={`${hit[0]} ${hit[2]}`}>
                <button type="button" className={menuItem} onClick={() => pick(hit)}>
                  <span>
                    <span className="block">{hit[1]}</span>
                    <span className="block text-xs text-muted">{labels[hit[0]]}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <ul className="space-y-0.5 text-sm">
            {SECTIONS.map(([id]) => {
              const Icon = ICONS[id];
              const item = navItem(id, <Icon className={beside} />);
              if (id !== "recording") return item;
              return [
                item,
                <li key="services">
                  <details open={servicesShown} onToggle={(e) => setServicesOpen(e.currentTarget.open)} className="group">
                    <summary className={`${summary} gap-2 rounded-lg px-3 py-2 text-muted transition-colors hover:bg-raised hover:text-fg`}>
                      <PlugIcon />
                      <span>{t("Services")}</span>
                      <ChevronIcon className={disclosureArrow} />
                      <span className="flex-1" />
                      {!servicesShown && services.some((s) => edited.includes(s)) && <UnsavedDot />}
                      {!servicesShown && (servicesTone === "warn" || servicesTone === "danger") && <StatusDot tone={servicesTone} />}
                    </summary>
                    <ul className="mt-0.5 space-y-0.5">{services.map((s) => navItem(s, <PlatformIcon platform={s} className={beside} />, true))}</ul>
                  </details>
                </li>,
              ];
            })}
          </ul>
        )}
        {me && <PhoneLogOut me={me} />}
      </nav>

      <div className={`max-w-3xl min-w-0 space-y-6 ${picked ? "" : "hidden lg:block"}`}>
        <Link href="/settings" className={`inline-flex items-center gap-1 text-sm ${link} lg:hidden`}>
          <ChevronIcon className="rotate-180" />
          {t("Settings")}
        </Link>
        <header className="space-y-1">
          <h2 className="text-lg font-medium">{labels[section]}</h2>
          {header && section !== "overview" && (
            <p className="flex gap-2 text-sm text-muted">
              <span className="flex h-5 items-center">
                <StatusDot tone={header.tone} />
              </span>
              <span className="min-w-0 wrap-anywhere">{header.text}</span>
            </p>
          )}
        </header>
        {section === "overview" && <Overview checks={checks} />}
        {section === "recording" && <RecordingSection settings={server.settings} />}
        {section === "twitch" && <TwitchSection settings={server.settings} />}
        {section === "youtube" && <YouTubeSection settings={server.settings} />}
        {section === "kick" && <KickSection settings={server.settings} />}
        {section === "other" && <OtherSitesSection />}
        {extension && <ExtensionSection key={extension.id} extension={extension} />}
        {section === "extensions" && <ExtensionsSection extensions={server.extensions} />}
        {section === "library" && <LibrarySection storage={server.storage} />}
        {section === "ai" && <AiSection ai={server.ai} />}
        {section === "notifications" && (
          <>
            <DeviceCard viewer={false} onState={onThisDevice} />
            <NotificationsSection />
          </>
        )}
        {section === "access" && me && <AccessSection me={me} system={system} />}
        {section === "appearance" && <AppearanceSection />}
        {section === "system" && <SystemSection system={system} reload={reload} />}
        <SaveBar labels={labels} />
      </div>
    </div>
  );
}
