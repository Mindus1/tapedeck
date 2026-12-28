import { useEffect, useRef, useState } from "react";
import { api, type Settings } from "../_lib/api";
import { serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { type Platform, serviceName } from "../_lib/services";
import { FolderField } from "./folder-picker";
import { useSettingsDraft } from "./settings-draft";
import { useShell } from "./shell";
import { CloseIcon, PlatformIcon, PlusIcon } from "./icons";
import { RelayoutDialog } from "./relayout-dialog";
import { button, Card, field, NumberWithUnit, panel, Row, rows, Select, Skeleton } from "./ui";

// Where recordings go and how often the live status is checked.
export function RecordingSection({ settings }: { settings: Settings }) {
  const { value, patch } = useSettingsDraft();
  const { t } = useT();
  const f = value("settings");
  return (
    <>
      <Card>
        <div className={rows}>
          <Row id="download_path" wide group label={t("Download path")} hint={t("Recordings go here, in the folders set under Names and folders.")}>
            <FolderField label={t("Download path")} required value={f.download_path} onChange={(download_path) => patch("settings", { download_path })} />
          </Row>
          <Row
            id="root_folders"
            wide
            group
            label={t("More root folders")}
            hint={t(
              "Other places to record into, such as a disk per service. A service or a channel picks one in its rules, the rest goes to the download path. Each has its own trash, and its own disk is checked for free space.",
            )}
          >
            <div className="space-y-3">
              {f.root_folders.map((root, i) => (
                <FolderField
                  // by their number too: one added or removed closes a picker that would now be another folder's
                  key={`${f.root_folders.length}-${i}`}
                  label={t("Root folder {n}", { n: i + 1 })}
                  value={root}
                  onChange={(path) => patch("settings", { root_folders: f.root_folders.map((r, at) => (at === i ? path : r)) })}
                >
                  <button
                    type="button"
                    className={button.secondaryIcon}
                    aria-label={t("Remove root folder {n}", { n: i + 1 })}
                    title={t("Remove root folder {n}", { n: i + 1 })}
                    onClick={() => patch("settings", { root_folders: f.root_folders.filter((_, at) => at !== i) })}
                  >
                    <CloseIcon />
                  </button>
                </FolderField>
              ))}
              {settings.root_folders
                .filter((root) => root.recordings > 0 && !f.root_folders.includes(root.path))
                .map((root) => (
                  <p key={root.path} className="text-xs text-warn">
                    {root.recordings === 1
                      ? t("1 recording is in {path}. It stays there and keeps playing; only new recordings go elsewhere.", { path: root.path })
                      : t("{n} recordings are in {path}. They stay there and keep playing; only new recordings go elsewhere.", {
                          n: root.recordings,
                          path: root.path,
                        })}
                  </p>
                ))}
              <button type="button" className={button.secondary} onClick={() => patch("settings", { root_folders: [...f.root_folders, ""] })}>
                <PlusIcon />
                {t("Add a root folder")}
              </button>
            </div>
          </Row>
          <Row
            id="interval"
            group
            label={t("Check live status every")}
            hint={t("With a Twitch Client Secret, Tapedeck learns at once when a Twitch channel goes live, so for those this check is only a fallback.")}
          >
            <NumberWithUnit
              aria-label={t("Interval")}
              min={f.unit === 60 ? 1 : 10}
              max={86400 / f.unit}
              value={f.interval}
              onChange={(e) => patch("settings", { interval: e.target.value })}
              unit={
                <Select aria-label={t("Unit")} value={f.unit} onChange={(e) => patch("settings", { unit: Number(e.target.value) })}>
                  <option value={1}>{t("seconds")}</option>
                  <option value={60}>{t("minutes")}</option>
                </Select>
              }
            />
          </Row>
          <Row
            id="max_recordings"
            label={t("Record at most")}
            hint={t("Empty: no limit. With the limit reached, a channel with a higher priority takes the place of the one with the lowest. Lowering it stops the recordings over it.")}
          >
            <NumberWithUnit
              min={1}
              max={100}
              step={1}
              unit={t("streams at once")}
              placeholder={t("No limit")}
              value={f.max_recordings}
              onChange={(e) => patch("settings", { max_recordings: e.target.value })}
            />
          </Row>
          <Row
            id="download_rate_mb"
            label={t("Limit downloads to")}
            hint={t("For each VOD download and each backfill of missed parts, so several at once can add up. Live recording is never slowed. Empty: no limit.")}
          >
            <NumberWithUnit
              min={0.1}
              max={1000}
              step={0.1}
              unit={t("MB/s")}
              placeholder={t("No limit")}
              value={f.download_rate_mb}
              onChange={(e) => patch("settings", { download_rate_mb: e.target.value })}
            />
          </Row>
        </div>
      </Card>
      <NamingCard tags={settings.naming_tags} />
    </>
  );
}

// The file names' template, or a service's folders.
type Template = "filename_template" | { folders: Platform };
// A built-in service's is a setting of its own, the added ones' are kept together.
const folderKey = (platform: Platform) => `folder_template_${platform}` as "folder_template_twitch";
type Paths = Record<Platform, string>;

// What each tag is filled with (English source strings; show them with t()).
const TAG_HINT: Record<string, string> = {
  channel: "The channel's name",
  login: "The channel's login (Twitch, Kick), ID (YouTube) or name made from its address (other sites)",
  service: "Twitch, YouTube, Kick or Other",
  title: "The stream's title when the recording starts",
  game: "The category",
  date: "2026-11-01",
  time: "20-15-00",
  year: "2026",
  month: "11",
  day: "01",
  hour: "20",
  minute: "15",
  second: "00",
  stream_id: "The stream's ID (YouTube: the video ID)",
  quality: "The quality recorded, like best or 720p60",
};

// Where new recordings go below the download path. The backend fills the templates, so it also makes the
// examples, from a sample stream per service.
function NamingCard({ tags }: { tags: string[] }) {
  const { value, patch, edited } = useSettingsDraft();
  const { t } = useT();
  const f = value("settings");
  const services = useShell().services.filter((s) => s.id !== "missing");
  const platforms = services.map((s) => s.id);
  const added = (platform: Platform) => services.some((s) => s.id === platform && !s.built_in);
  const text = (key: Template) => (key === "filename_template" ? f[key] : added(key.folders) ? (f.folder_templates[key.folders] ?? "") : f[folderKey(key.folders)]);
  const [target, setTarget] = useState<Template>("filename_template");
  const [moving, setMoving] = useState(false);
  // the move goes by the saved settings, not by what is typed here
  const unsaved = edited.includes("recording");
  const [example, setExample] = useState<Paths | string | null>(null);
  // the templates as one value, so the preview is asked for again only when one changes
  const templates = JSON.stringify({
    filename_template: f.filename_template,
    ...Object.fromEntries(platforms.filter((p) => !added(p)).map((p) => [folderKey(p), f[folderKey(p)]])),
    folder_templates: f.folder_templates,
  });

  useEffect(() => {
    let current = true;
    const timer = setTimeout(() => {
      api<Paths>("/naming/preview", "POST", JSON.parse(templates)).then(
        (paths) => current && setExample(paths),
        (e: Error) => current && setExample(e.message),
      );
    }, 300);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [templates]);

  const set = (key: Template, to: string) =>
    patch(
      "settings",
      key === "filename_template" ? { [key]: to } : added(key.folders) ? { folder_templates: { ...f.folder_templates, [key.folders]: to } } : { [folderKey(key.folders)]: to },
    );
  const nameOf = (key: Template) => (key === "filename_template" ? key : key.folders);
  const fields = useRef<Record<string, HTMLInputElement | null>>({});
  // A field keeps its selection after losing focus, so a tag replaces it, or goes in at the cursor.
  const insert = (tag: string) => {
    const el = fields.current[nameOf(target)];
    const before = text(target);
    const start = el?.selectionStart ?? before.length;
    const caret = start + tag.length;
    set(target, before.slice(0, start) + tag + before.slice(el?.selectionEnd ?? start));
    setTimeout(() => {
      el?.focus();
      el?.setSelectionRange(caret, caret);
    });
  };
  const input = (key: Template, label: string, placeholder?: string) => (
    <input
      ref={(el) => {
        fields.current[nameOf(key)] = el;
      }}
      className={`${field} font-mono`}
      aria-label={label}
      placeholder={placeholder}
      value={text(key)}
      onFocus={() => setTarget(key)}
      onChange={(e) => set(key, e.target.value)}
    />
  );
  return (
    <Card title={t("Names and folders")}>
      <div className={rows}>
        <Row id="filename_template" wide group label={t("File names")} hint={t("The tags are filled in per stream. Empty: the default.")}>
          {input("filename_template", t("File names"), "{channel}_{date}_{time}")}
        </Row>
        <Row id="folder_templates" wide group label={t("Folders")} hint={t("Per service, below the download path or the root folder it records into; / starts a subfolder. Empty: no folders.")}>
          <div className="grid gap-3 @xl:grid-cols-2">
            {platforms.map((platform) => (
              <span key={platform} className="flex items-center gap-2">
                <PlatformIcon platform={platform} />
                {input({ folders: platform }, platform === "other" ? t("Folders of other sites") : t("{service} folders", { service: serviceName(platform, t) }))}
              </span>
            ))}
          </div>
        </Row>
        <Row wide group label={t("Tags")} hint={t("Adds the tag at the cursor in the field last used.")}>
          <div className="flex flex-wrap gap-1.5">
            {tags.map((tag) => (
              <button
                key={tag}
                type="button"
                title={TAG_HINT[tag] && t(TAG_HINT[tag])}
                className={`${button.small} font-mono`}
                onClick={() => insert(`{${tag}}`)}
              >
                {`{${tag}}`}
              </button>
            ))}
          </div>
        </Row>
        <Row wide group label={t("Example")} hint={t("Below the download path, for a sample stream.")}>
          {example === null ? (
            <div aria-hidden className="space-y-1.5">
              {platforms.map((platform) => (
                <Skeleton key={platform} className="h-4 w-72 max-w-full rounded" />
              ))}
            </div>
          ) : typeof example === "string" ? (
            <p className="text-sm text-danger">{serverText(example, t)}</p>
          ) : (
            <div className="animate-fade space-y-1.5 font-mono text-xs break-all">
              {platforms.map((platform) => (
                <p key={platform} className="flex items-start gap-2">
                  {/* the mark alone names the service; mt-px centers it on the 16 px line */}
                  <span role="img" aria-label={serviceName(platform, t)} className="mt-px flex">
                    <PlatformIcon platform={platform} className="size-3.5" />
                  </span>
                  <span>{example[platform]}</span>
                </p>
              ))}
            </div>
          )}
        </Row>
        <Row
          id="relayout"
          group
          label={t("Move recordings to the current folders")}
          hint={
            unsaved
              ? t("Save your changes first.")
              : t("Recordings saved before a change of root folder or names stay where they are. This moves them to where they would go today.")
          }
        >
          <button type="button" className={button.secondary} disabled={unsaved} onClick={() => setMoving(true)}>
            {t("Move recordings…")}
          </button>
        </Row>
      </div>
      {moving && <RelayoutDialog onClose={() => setMoving(false)} />}
    </Card>
  );
}

// A settings card while it loads: its title and a few rows (see Card and Row).
export function CardSkeleton({ n = 3 }: { n?: number }) {
  return (
    <div aria-hidden className={`animate-wait ${panel} p-5`}>
      {/* where the title's 32 px row and its mb-4 are */}
      <Skeleton className="mt-2 mb-6 h-4 w-40 rounded" />
      <div className={rows}>
        {Array.from({ length: n }, (_, i) => (
          <div key={i} className="space-y-2 py-4 first:pt-0 last:pb-0">
            <Skeleton className="h-4 w-48 max-w-1/2 rounded" />
            <Skeleton className="h-3 w-80 max-w-2/3 rounded" />
          </div>
        ))}
      </div>
    </div>
  );
}
