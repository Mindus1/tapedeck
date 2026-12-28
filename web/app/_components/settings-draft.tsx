"use client";

import { createContext, type Dispatch, type ReactNode, type SetStateAction, useContext, useEffect, useRef, useState } from "react";
import { type AiSettings, api, type Extensions, type LogLevel, type NotifyTarget, type Settings, type StorageSettings } from "../_lib/api";
import { useT } from "../_lib/i18n";
import type { Platform } from "../_lib/services";
import { useActions } from "./actions";
import { ActionButton, bar, button, Kbd } from "./ui";
import { loggingOut } from "./unsaved";

// What the forms edit, per endpoint. Secrets start empty: empty keeps the saved one.
export type Forms = {
  settings: {
    client_id: string;
    client_secret: string;
    oauth_token: string;
    clear_oauth_token: boolean;
    interval: number;
    unit: number; // 1 or 60: the interval is shown in seconds or minutes
    max_recordings: string; // "" = no limit
    download_rate_mb: string; // "" = no limit
    download_path: string;
    root_folders: string[];
    nfo_export: boolean;
    filename_template: string;
    folder_template_twitch: string;
    folder_template_youtube: string;
    folder_template_kick: string;
    folder_template_other: string;
    folder_templates: Record<Platform, string>;
    kick_token: string;
    clear_kick_token: boolean;
    log_level: LogLevel;
  };
  ai: Omit<AiSettings, "whisper_models" | "whisper_available" | "api_key_set" | "spent_this_month" | "budget_usd"> & {
    api_key: string;
    clear_api_key: boolean;
    budget: string; // "" = no limit
  };
  storage: Omit<StorageSettings, "encoders" | "encoder_args" | "chat_index" | "sound_gaps">;
  notify: { targets: NotifyTarget[] };
  // the added services' settings by `settingName`, and which secrets go (`clearName`)
  extensions: Record<string, string | boolean>;
};
type Endpoint = keyof Forms;
export type Server = { settings: Settings; ai: AiSettings; storage: StorageSettings; notify: NotifyTarget[]; extensions: Extensions };
// An id has no dot, nor has a key.
export const settingName = (id: Platform, key: string) => `${id}.${key}`;
export const clearName = (name: string) => `${name}.clear`;

type Draft = { [E in Endpoint]?: Partial<Forms[E]> };

function forms({ settings: s, ai, storage, notify, extensions }: Server): Forms {
  const unit = s.poll_interval_secs % 60 === 0 ? 60 : 1;
  return {
    settings: {
      client_id: s.client_id,
      client_secret: "",
      oauth_token: "",
      clear_oauth_token: false,
      interval: s.poll_interval_secs / unit,
      unit,
      max_recordings: s.max_recordings?.toString() ?? "",
      download_rate_mb: s.download_rate_mb?.toString() ?? "",
      download_path: s.download_path,
      root_folders: s.root_folders.map((root) => root.path),
      nfo_export: s.nfo_export,
      filename_template: s.filename_template,
      folder_template_twitch: s.folder_template_twitch,
      folder_template_youtube: s.folder_template_youtube,
      folder_template_kick: s.folder_template_kick,
      folder_template_other: s.folder_template_other,
      folder_templates: s.folder_templates,
      kick_token: "",
      clear_kick_token: false,
      log_level: s.log_level,
    },
    ai: {
      engine: ai.engine,
      whisper_model: ai.whisper_model,
      base_url: ai.base_url,
      api_key: "",
      clear_api_key: false,
      transcribe_model: ai.transcribe_model,
      chat_model: ai.chat_model,
      budget: ai.budget_usd?.toString() ?? "",
      auto: ai.auto,
    },
    storage: {
      transcode_codec: storage.transcode_codec,
      transcode_encoder: storage.transcode_encoder,
      transcode_args: storage.transcode_args,
      transcode_when: storage.transcode_when,
      transcode_hours: storage.transcode_hours,
      transcode_same: storage.transcode_same,
      transcode_auto: storage.transcode_auto,
      archive_path: storage.archive_path,
      archive_after_days: storage.archive_after_days,
      previews_path: storage.previews_path,
      previews_hq: storage.previews_hq,
      chat_search: storage.chat_search,
    },
    notify: { targets: notify },
    extensions: Object.fromEntries(
      extensions.installed.flatMap(({ id, settings }) =>
        settings.flatMap(({ key, value }) => [
          [settingName(id, key), value ?? ""],
          [clearName(settingName(id, key)), false],
        ]),
      ),
    ),
  };
}

const orNull = (text: string) => (text.trim() === "" ? null : Number(text));
const SAVE: { [E in Endpoint]: [path: string, body: (f: Forms[E]) => unknown] } = {
  settings: [
    "/settings",
    ({ interval, unit, max_recordings, download_rate_mb, ...f }) => ({
      ...f,
      poll_interval_secs: interval * unit,
      max_recordings: orNull(max_recordings),
      download_rate_mb: orNull(download_rate_mb),
    }),
  ],
  ai: ["/ai/settings", ({ budget, ...f }) => ({ ...f, budget_usd: orNull(budget) })],
  storage: ["/storage/settings", (f) => ({ ...f, archive_after_days: f.archive_path.trim() ? f.archive_after_days : 0 })],
  notify: ["/notify/targets", (f) => f.targets],
  extensions: [
    "/extensions/settings",
    (f) => {
      const out: Record<Platform, { values: Record<string, unknown>; clear: string[] }> = {};
      for (const [name, value] of Object.entries(f)) {
        const [id, key, clear] = name.split(".");
        out[id] ??= { values: {}, clear: [] };
        if (!clear) out[id].values[key] = value;
        else if (value) out[id].clear.push(key);
      }
      return out;
    },
  ],
};

// The settings sections an edit shows up under (nav dots, the save bar): the page's own, and one per service by its id.
export type OwnSection =
  | "overview"
  | "recording"
  | "extensions"
  | "library"
  | "ai"
  | "notifications"
  | "access"
  | "appearance"
  | "system";
export type SectionId = OwnSection | Platform;
const SETTINGS_SECTION: Record<keyof Forms["settings"], SectionId> = {
  client_id: "twitch",
  client_secret: "twitch",
  oauth_token: "twitch",
  clear_oauth_token: "twitch",
  interval: "recording",
  unit: "recording",
  max_recordings: "recording",
  download_rate_mb: "recording",
  download_path: "recording",
  root_folders: "recording",
  nfo_export: "library",
  filename_template: "recording",
  folder_template_twitch: "recording",
  folder_template_youtube: "recording",
  folder_template_kick: "recording",
  folder_template_other: "recording",
  folder_templates: "recording",
  kick_token: "kick",
  clear_kick_token: "kick",
  log_level: "system",
};
const sectionOf = (endpoint: Endpoint, key: string): SectionId =>
  endpoint === "settings"
    ? SETTINGS_SECTION[key as keyof Forms["settings"]]
    : endpoint === "extensions"
      ? key.split(".")[0]
      : ({ ai: "ai", storage: "library", notify: "notifications" } as const)[endpoint];

type DraftState = {
  value: <E extends Endpoint>(endpoint: E) => Forms[E];
  patch: <E extends Endpoint>(endpoint: E, patch: Partial<Forms[E]>) => void;
  edited: SectionId[];
  discard: () => void;
  forget: (extension: Platform) => void; // its unsaved settings
  save: () => Promise<void>;
};
const DraftContext = createContext<DraftState | null>(null);

type Kept = { draft: Draft; setDraft: Dispatch<SetStateAction<Draft>>; unsaved: boolean; setUnsaved: (unsaved: boolean) => void };
const KeptContext = createContext<Kept | null>(null);

// Holds the draft above the pages, so that opening another one keeps what was typed. Whether it differs from the
// server's values is as the Settings page last saw it: only that page loads them.
export function SettingsDraftKeeper({ children }: { children: ReactNode }) {
  const [draft, setDraft] = useState<Draft>({});
  const [unsaved, setUnsaved] = useState(false);
  // a reload or closing the tab would lose the edits, on any page
  useEffect(() => {
    if (!unsaved) return;
    const warn = (e: BeforeUnloadEvent) => !loggingOut.current && e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [unsaved]);
  return <KeptContext value={{ draft, setDraft, unsaved, setUnsaved }}>{children}</KeptContext>;
}

// For the navigation: Settings has edits that aren't saved.
export const useUnsavedSettings = () => useContext(KeptContext)!.unsaved;

// One draft for all of the settings, kept while switching sections and pages. Fields show the draft where it
// differs, else the server's value, so live updates never overwrite what is being typed.
export const useSettingsDraft = () => useContext(DraftContext)!;

export function SettingsDraft({ server, onSaved, children }: { server: Server; onSaved: (s: Partial<Server>) => void; children: ReactNode }) {
  const { draft, setDraft, setUnsaved } = useContext(KeptContext)!;
  const { act } = useActions();
  const { t } = useT();
  const base = forms(server);

  // an edit to an extension that was removed since has no place to go
  const edits = (endpoint: Endpoint) => Object.entries(draft[endpoint] ?? {}).filter(([key]) => key in base[endpoint]);
  const value = <E extends Endpoint>(endpoint: E): Forms[E] => ({ ...base[endpoint], ...Object.fromEntries(edits(endpoint)) });
  const patch = <E extends Endpoint>(endpoint: E, p: Partial<Forms[E]>) => setDraft((d) => ({ ...d, [endpoint]: { ...d[endpoint], ...p } }));
  const changed = (Object.keys(draft) as Endpoint[]).flatMap((endpoint) =>
    edits(endpoint)
      .filter(([key, v]) => JSON.stringify(v) !== JSON.stringify((base[endpoint] as Record<string, unknown>)[key]))
      .map(([key]) => [endpoint, key] as const),
  );
  const edited = [...new Set(changed.map(([endpoint, key]) => sectionOf(endpoint, key)))];

  const save = () =>
    act(async () => {
      for (const endpoint of new Set(changed.map(([e]) => e))) {
        const [path, body] = SAVE[endpoint];
        const sent: Record<string, unknown> = draft[endpoint] ?? {};
        const saved = await api<Server[typeof endpoint]>(path, "PUT", (body as (f: unknown) => unknown)(value(endpoint)));
        onSaved({ [endpoint]: saved });
        // what was changed while it was on its way isn't saved yet
        setDraft((d) => ({ ...d, [endpoint]: Object.fromEntries(Object.entries(d[endpoint] ?? {}).filter(([key, v]) => v !== sent[key])) }));
      }
      return t("Settings saved");
    });

  // told to the keeper, which still knows it once another page is open
  const dirty = edited.length > 0;
  useEffect(() => setUnsaved(dirty), [dirty, setUnsaved]);

  const forget = (id: Platform) =>
    setDraft((d) => ({ ...d, extensions: Object.fromEntries(Object.entries(d.extensions ?? {}).filter(([name]) => !name.startsWith(settingName(id, "")))) }));

  return <DraftContext value={{ value, patch, edited, discard: () => setDraft({}), forget, save }}>{children}</DraftContext>;
}

// Shown while there are unsaved edits, in any section; Ctrl S saves.
export function SaveBar({ labels }: { labels: Record<SectionId, string> }) {
  const { edited, discard, save } = useSettingsDraft();
  const { t } = useT();
  const dirty = edited.length > 0;
  // Ctrl S presses the button, so it shows the save running and can't start a second one meanwhile
  const saveButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!dirty) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        saveButton.current?.click();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dirty]);
  if (!dirty) return null;
  return (
    <div className={bar}>
      <p className="mr-auto text-sm text-fg-2">{t("Unsaved changes in {sections}", { sections: edited.map((s) => labels[s]).join(", ") })}</p>
      <button type="button" className={button.secondary} onClick={discard}>
        {t("Discard")}
      </button>
      <ActionButton ref={saveButton} className={button.primary} onClick={save}>
        {t("Save")}
        <Kbd onAccent className="hidden md:inline">
          {t("Ctrl S")}
        </Kbd>
      </ActionButton>
    </div>
  );
}
