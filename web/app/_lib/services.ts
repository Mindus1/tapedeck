import type { Service, Text } from "./api";
import type { Locale, T } from "./i18n";

// A service's id: "twitch", "youtube", "kick", "other" (other sites) and whatever else the server lists; "missing" for
// channels whose service isn't installed.
export type Platform = string;

// The services as the server lists them (GET /services), so the helpers below need nothing but a channel's key. Empty until
// they are loaded, which every page's data waits for (useLive).
let known: Service[] = [];
const listeners = new Set<() => void>();
export const services = () => known;
export function setServices(list: Service[]) {
  known = list;
  listeners.forEach((changed) => changed());
}
export function onServices(changed: () => void) {
  listeners.add(changed);
  return () => void listeners.delete(changed);
}
export const serviceOf = (id: Platform) => known.find((s) => s.id === id);

// Twitch channels are keyed by their login, all others by a prefix that tells their service, like `yt:<channel id>` or
// `kick:<slug>` (Platform::of on the server).
export function platformOf(login: string): Platform {
  const end = login.indexOf(":") + 1;
  return end === 0 ? "twitch" : (known.find((s) => s.prefix === login.slice(0, end))?.id ?? "missing");
}

// What a service can do. One that isn't listed can do nothing, except that a rule for categories stays in view: it may
// have them.
type Ability = "chat" | "vods" | "search" | "announced" | "from_start" | "categories";
export const can = (id: Platform, what: Ability) => serviceOf(id)?.[what] ?? what === "categories";

export const qualitiesOf = (id: Platform) => serviceOf(id)?.qualities ?? ["best"];

export const serviceName = (id: Platform, t: T) =>
  id === "other" ? t("Other sites") : id === "missing" ? t("Not installed") : (serviceOf(id)?.name ?? id);

// An extension's text in the reader's language, else in English.
export const textIn = (text: Text, lang: Locale) => (typeof text === "string" ? text : (text[lang.slice(0, 2)] ?? text.en ?? Object.values(text)[0] ?? ""));

// Why a stream of the channel is on but can't be recorded, as its service calls it.
export function heldText(reason: string, login: string, lang: Locale) {
  const text = serviceOf(platformOf(login))?.held?.[reason];
  return text && textIn(text, lang);
}

// The channel on its service, and how it's written there. The channel's own address, which the server sends (`url`), comes
// first: the one another site was added with, or the page an extension names. Without it and a pattern there is no link.
export const channelUrl = (login: string, url?: string | null) =>
  url ?? serviceOf(platformOf(login))?.channel_url?.replace("{channel}", login.slice(login.indexOf(":") + 1)) ?? null;
export function channelUrlText(login: string, name: string, url?: string | null) {
  if (platformOf(login) === "youtube" && name.startsWith("@")) return `youtube.com/${name}`;
  const text = (channelUrl(login, url) ?? "").replace(/^https?:\/\//, "");
  return platformOf(login) === "other" ? text : text.replace(/^www\./, "").replace(/\/$/, "");
}

// Where a saved chat line came from: its `src` is what its service's keys start with, without the colon (Platform::chat_src
// on the server); Twitch's lines have none.
export const chatPlatform = (src?: string): Platform => platformOf(src ? `${src}:` : "");

// A simulcast twin's field as the server reads channel inputs, which take a bare name for a Twitch login; and what the field
// shows of a saved twin. An extension's is its key, which the server knows without asking the extension.
export function twinInput(platform: Platform, text: string) {
  const input = text.trim();
  if (!/^[\w.-]+$/.test(input)) return input;
  return `${platform === "youtube" ? "@" : (serviceOf(platform)?.prefix ?? "")}${input}`;
}
export const twinText = (key: string) => (serviceOf(platformOf(key))?.built_in ? channelUrlText(key, "") : key);

// Whether a text is the address of another site, which Streamlink or yt-dlp are asked about (the server runs them, so
// nothing else is). The services' own links go to the channel search, which would only search the address by name; the
// server knows them by the same domains (Platform::hosts).
export function isSiteAddress(text: string) {
  if (!/^https?:\/\//i.test(text)) return false;
  try {
    const host = `.${new URL(text).hostname.replace(/\.$/, "")}`;
    return !known.some((s) => s.hosts.some((domain) => host.endsWith(`.${domain}`)));
  } catch {
    return false;
  }
}
