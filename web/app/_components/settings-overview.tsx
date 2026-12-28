import Link from "next/link";
import type { AiSettings, Extensions, Me, NotifyTarget, Schedule, Service, Settings, Storage, System } from "../_lib/api";
import { diskNames, duration, relativeDate, serverText, size, usd } from "../_lib/format";
import { type Locale, type T, useT } from "../_lib/i18n";
import { type Platform, platformOf, textIn } from "../_lib/services";
import { missingText } from "./extensions";
import { ChevronIcon } from "./icons";
import type { SectionId } from "./settings-draft";
import { useShell } from "./shell";
import { link, Notice, panel, rows, StatusDot, type Tone } from "./ui";

type Health = {
  settings: Settings;
  services: Service[];
  ai: AiSettings;
  notify: NotifyTarget[];
  extensions: Extensions;
  // whether this browser itself gets push notifications
  thisDevice: boolean;
  system: System | null;
  disk: Storage | null;
  me: Me;
  // scheduled channels per platform
  channels: Record<Platform, number>;
};
// One line of the overview: what it is about, how it stands, and the section that changes it. `failing`: a service whose
// channels can't be checked.
export type Check = { section: SectionId; label: string; tone: Tone; text: string; failing?: boolean };

const GB = 1024 ** 3;
const RANK: Tone[] = ["off", "ok", "warn", "danger"];
// The most urgent of `checks`, for a section's dot in the nav.
export const worst = (checks: Check[]) => checks.reduce<Tone>((a, c) => (RANK.indexOf(c.tone) > RANK.indexOf(a) ? c.tone : a), "off");

const withoutSetup = (n = 0, t: T) =>
  n === 0 ? t("Works without setup") : n === 1 ? t("Works without setup · 1 channel") : t("Works without setup · {n} channels", { n });

// How many channels have schedules, per platform.
export function channelCounts(schedules: Schedule[]) {
  const logins = [...new Set(schedules.map((s) => s.login))];
  const counts: Record<Platform, number> = {};
  for (const login of logins) counts[platformOf(login)] = (counts[platformOf(login)] ?? 0) + 1;
  return counts;
}

// Whether each service can record: the overview and the sidebar say the same.
export function serviceChecks(s: Settings, services: Service[], channels: Record<Platform, number>, t: T, lang: Locale): Check[] {
  const every = duration(s.poll_interval_secs);
  const out: Check[] = [];
  const add = (section: SectionId, label: string, tone: Tone, text: string, failing = false) => out.push({ section, label, tone, text, failing });

  // nothing is wrong with it where no channel needs it
  if (!s.client_id) add("twitch", "Twitch", channels.twitch ? "danger" : "off", t("Not set up"), true);
  else if (!s.client_secret_set && !s.twitch_account) add("twitch", "Twitch", "danger", t("The Client Secret is missing"), true);
  else if (s.twitch_error) add("twitch", "Twitch", "warn", serverText(s.twitch_error, t), true);
  else if (s.client_secret_set)
    add(
      "twitch",
      "Twitch",
      "ok",
      s.twitch_account
        ? t("Connected as {name} · notices stream starts instantly", { name: s.twitch_account })
        : t("Connected · notices stream starts instantly"),
    );
  else add("twitch", "Twitch", "ok", t("Connected as {name} · checked every {interval}", { name: s.twitch_account!, interval: every }));

  const expires = s.youtube_cookies?.expires;
  const week = Date.now() / 1000 + 7 * 86400;
  if (s.youtube_error) add("youtube", "YouTube", "warn", serverText(s.youtube_error, t), true);
  else if (expires != null && expires < week)
    add(
      "youtube",
      "YouTube",
      "warn",
      expires * 1000 < Date.now()
        ? t("The member's cookies have expired: members-only streams aren't recorded")
        : t("The member's cookies expire {when}", { when: relativeDate(expires, t, lang, true) }),
    );
  else
    add("youtube", "YouTube", "ok", withoutSetup(channels.youtube, t) + (s.youtube_cookies ? ` · ${t("members-only too")}` : ""));

  if (s.kick_error) add("kick", "Kick", "warn", serverText(s.kick_error, t), true);
  else add("kick", "Kick", "ok", withoutSetup(channels.kick, t) + (s.kick_token_set ? ` · ${t("account token set")}` : ""));
  for (const { id, name, problem } of services.filter((service) => !service.built_in && service.id !== "missing")) {
    const n = channels[id] ?? 0;
    if (problem) add(id, name, "warn", serverText(textIn(problem, lang), t), true);
    else add(id, name, "ok", n === 0 ? t("Installed") : n === 1 ? t("Installed · 1 channel") : t("Installed · {n} channels", { n }));
  }
  // whether streamlink and yt-dlp are there is the system's check
  add("other", t("Other sites"), "ok", withoutSetup(channels.other, t));
  if (channels.missing) add("extensions", t("Extensions"), "warn", missingText(channels.missing, t));
  return out;
}

export function checks({ settings: s, services, ai, notify, extensions, thisDevice, system, disk, me, channels }: Health, t: T, lang: Locale): Check[] {
  const every = duration(s.poll_interval_secs);
  const out = serviceChecks(s, services, channels, t, lang);
  const add = (section: SectionId, label: string, tone: Tone, text: string) => out.push({ section, label, tone, text });

  if (extensions.broken.length) add("extensions", t("Extensions"), "warn", t("Can't be used: {reason}", { reason: extensions.broken.map((b) => b.id).join(", ") }));

  const updates = services.filter((service) => service.update).map((service) => `${service.name} ${service.update}`);
  if (updates.length) add("extensions", t("Extensions"), "warn", t("Update available: {names}", { names: updates.join(", ") }));

  add("recording", t("Recordings"), "ok", t("Saving to {path} · checking every {interval}", { path: s.download_path, interval: every }));

  const disks = disk?.disks ?? [];
  const names = diskNames(disks);
  for (const [i, d] of disks.entries()) {
    if (d.free == null) continue;
    const forecast = d.days_left != null && d.days_left < 90 ? Math.max(1, Math.round(d.days_left)) : null;
    const free = size(d.free, lang);
    const text =
      forecast == null
        ? t("{size} free", { size: free })
        : forecast === 1
          ? t("{size} free · full in about a day", { size: free })
          : t("{size} free · full in about {n} days", { size: free, n: forecast });
    const tone = d.free < 2 * GB ? "danger" : d.free < 20 * GB || (forecast ?? 99) < 14 ? "warn" : "ok";
    add("library", d.kind === "archive" ? t("Archive disk") : t("Disk space"), tone, names[i] ? `${names[i]} · ${text}` : text);
  }

  if (ai.engine === "off") add("ai", t("Transcripts"), "off", t("Off"));
  else if (ai.engine === "local" && !ai.whisper_available) add("ai", t("Transcripts"), "warn", t("whisper-cli isn't installed"));
  else if (ai.engine === "local") add("ai", t("Transcripts"), "ok", t("On this server · {model}", { model: ai.whisper_model }));
  else add("ai", t("Transcripts"), "ok", t("Cloud service · {spent} this month", { spent: usd(ai.spent_this_month, lang) }));

  add(
    "notifications",
    t("Notifications"),
    notify.length || thisDevice ? "ok" : "off",
    notify.length === 0 ? (thisDevice ? t("This device") : t("None set up")) : notify.length === 1 ? t("1 target") : t("{n} targets", { n: notify.length }),
  );

  // the header logs people in as admin, password or not
  if (system?.proxy_header && !system.trusted_proxies.length) add("access", t("Login"), "warn", t("Your reverse proxy's header counts from every address"));
  else if (me.protected) add("access", t("Login"), "ok", t("Password required"));
  else if (system?.proxy_header) add("access", t("Login"), "ok", t("Your reverse proxy handles logins"));
  else add("access", t("Login"), "warn", t("Anyone who can reach Tapedeck can change everything"));

  if (system) {
    const missing = system.tools.filter((tool) => !tool.installed && tool.name !== "whisper-cli").map((tool) => tool.name);
    const versions = system.tools.map((tool) => (tool.installed ? `${tool.name} ${tool.version ?? ""}`.trim() : null)).filter(Boolean);
    add(
      "system",
      t("Tools"),
      missing.length ? "danger" : "ok",
      missing.length ? t("Not installed: {tools}", { tools: missing.join(", ") }) : versions.join(" · "),
    );
    if (system.root_in_image) add("system", t("User"), "warn", t("Runs as root: set PUID and PGID so its files belong to you"));
    const exported = system.backup_exported_at;
    if (!exported) add("system", t("Backup"), "warn", t("No backup of your settings and channels yet"));
    else add("system", t("Backup"), Date.now() / 1000 - exported > 30 * 86400 ? "warn" : "ok", t("Last exported {when}", { when: relativeDate(exported, t, lang, true) }));
  }
  return out;
}

// The services that can't check their scheduled channels, on the pages that say what is recorded next: a phone has no
// sidebar to say it. For admins, who can do something about it.
export function FailingServices() {
  const { settings, me, services, channels } = useShell();
  const { t, lang } = useT();
  if (me?.role !== "admin" || !settings || !channels) return null;
  return serviceChecks(settings, services, channels, t, lang)
    .filter((c) => c.failing && channels[c.section])
    .map((c) => (
      <Notice key={c.section} warn text={t("{service} can't be checked, so its streams may be missed. {reason}", { service: c.label, reason: c.text })}>
        <Link href={`/settings?section=${c.section}`} className={link}>
          {t("Settings")}
        </Link>
      </Notice>
    ));
}

// Everything at a glance; each line leads to the section that changes it.
export function Overview({ checks }: { checks: Check[] }) {
  return (
    <ul className={`@container ${rows} overflow-hidden ${panel}`}>
      {checks.map((c, i) => (
        // two disks have the same label
        <li key={i}>
          {/* a narrow list has the state under its label, lined up with it: indented by the dot and the gap */}
          <Link
            href={`/settings?section=${c.section}`}
            title={c.text}
            className="flex items-center gap-x-3 gap-y-0.5 px-5 py-3.5 transition-colors hover:bg-raised @max-xl:flex-wrap"
          >
            <StatusDot tone={c.tone} />
            <span className="w-44 shrink-0 text-sm font-medium @max-xl:mr-auto">{c.label}</span>
            <span className={`line-clamp-2 min-w-0 flex-1 text-sm wrap-anywhere @max-xl:order-last @max-xl:basis-full @max-xl:pl-5 ${c.tone === "warn" ? "text-warn" : c.tone === "danger" ? "text-danger" : "text-muted"}`}>
              {c.text}
            </span>
            <ChevronIcon className="text-muted" />
          </Link>
        </li>
      ))}
    </ul>
  );
}
