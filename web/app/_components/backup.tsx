import { useCallback, useEffect, useRef, useState } from "react";
import { api, type LogLevel, type LogLine, type System, type ToolCheck } from "../_lib/api";
import { relativeDate, serverText } from "../_lib/format";
import { type T, useT } from "../_lib/i18n";
import { useLive } from "../_lib/use-live";
import { useActions } from "./actions";
import { useSettingsDraft } from "./settings-draft";
import { ActionButton, atEnd, button, Card, ConfirmButton, ExternalLink, field, flash, inset, Row, rows, Select, Skeleton, StatusDot, SubmitButton, useSubmit, WEBSITE } from "./ui";

// Export and import of all settings, secrets included, and the channels, what this server runs on, and its log.
export function SystemSection({ system, reload }: { system: System | null; reload: () => Promise<void> }) {
  const { t, lang } = useT();
  return (
    <>
      <Card title={t("Backup")}>
        <Backup />
        {system && (
          <p className="mt-3 text-xs text-muted">
            {system.backup_exported_at
              ? t("Last exported {when}", { when: relativeDate(system.backup_exported_at, t, lang, true) })
              : t("No backup of your settings and channels yet")}
          </p>
        )}
      </Card>
      {system && <SystemCard system={system} reload={reload} />}
      <Log />
    </>
  );
}

// What this server runs on; outside the Docker image, streamlink and yt-dlp can be updated here.
function SystemCard({ system, reload }: { system: System; reload: () => Promise<void> }) {
  const { t } = useT();
  const { act } = useActions();
  const [checks, setChecks] = useState<ToolCheck[]>([]);
  const check = () =>
    act(async () => {
      setChecks(await api<ToolCheck[]>("/system/tools/check", "POST"));
      await reload();
    });
  const update = (tool: string) =>
    act(async () => {
      try {
        const before = system.tools.find((x) => x.name === tool)?.version;
        const { version } = await api<{ version: string | null }>("/system/tools/update", "POST", { tool });
        // pip succeeded, yet there is nothing new: the newest release may need a newer Python
        if (version && version === before) return t("{tool} stayed at {version}: the newest release may need a newer Python", { tool, version });
      } finally {
        // a failed update may have got halfway; its own error is the one to show
        await reload().catch(() => {});
      }
    });
  return (
    <Card
      title={t("System")}
      extra={
        !system.in_image && (
          <ActionButton className={button.small} onClick={check}>
            {t("Check for updates")}
          </ActionButton>
        )
      }
    >
      <div className={rows}>
        <Row id="tools" group label="Tapedeck">
          <span className="flex flex-wrap gap-x-3 text-sm text-fg-2">
            <span>
              {system.version}
              {system.commit && ` (${system.commit.slice(0, 7)})`}
            </span>
            <ExternalLink href={WEBSITE}>{t("Website")}</ExternalLink>
          </span>
        </Row>
        {system.tools.map((tool) => {
          const found = checks.find((c) => c.name === tool.name);
          // Compared again with what is installed now: an update may not reach the latest version (its Python is too old
          // for it). yt-dlp's 2026.03.17 is PyPI's 2026.3.17, which numeric comparison takes as equal.
          const newer = !!found?.newer && !!tool.version && tool.version.localeCompare(found.latest, "en", { numeric: true }) < 0;
          // without a readable version nothing can be compared, so a check offers the update anyway
          const offer = tool.updatable && !!found && (tool.version ? newer : true);
          return (
            <Row
              key={tool.name}
              group
              label={tool.name}
              hint={newer && !tool.updatable && t("Installed outside Tapedeck's Python environment: update it the way it was installed.")}
            >
              {/* Row gives its control all the width it asks for, so the limits leave the name its place: a button's confirm
                  step wraps its text instead */}
              <span className="flex flex-wrap items-center gap-2 text-sm text-fg-2 @xl:max-w-80 @xl:flex-nowrap @2xl:max-w-lg">
                <span className="flex items-center gap-2 wrap-anywhere @xl:shrink-0">
                  <StatusDot tone={tool.installed ? "ok" : tool.name === "whisper-cli" ? "off" : "danger"} />
                  {tool.installed ? (tool.version ?? t("Installed")) : t("Not installed")}
                </span>
                {found && (
                  // the dot keeps two versions apart
                  <span className="shrink-0 text-muted before:mr-2 before:content-['·']">
                    {newer || !tool.version ? t("{version} available", { version: found.latest }) : t("Up to date")}
                  </span>
                )}
                {offer && (
                  // Taller than the text beside it: the margin keeps the row's height. Where it is narrow it has a line of
                  // its own, so the confirm step grows it in place instead of wrapping it away from the finger.
                  <span className="flex @max-xl:basis-full @xl:-my-1">
                    <ConfirmButton label={t("Update")} confirm={t("A running recording may start a new part.")} onConfirm={() => update(tool.name)} />
                  </span>
                )}
              </span>
            </Row>
          );
        })}
        <Row wide group label={t("Config folder")} hint={t("The database, downloaded whisper models and the log.")}>
          <code className="text-sm break-all text-fg-2">{system.config_dir}</code>
        </Row>
      </div>
      {system.in_image && <p className="mt-4 text-xs text-muted">{t("Streamlink and yt-dlp are updated with the image.")}</p>}
    </Card>
  );
}

// English source strings; show them with t()
const LEVELS: [LogLevel, string][] = [
  ["error", "Errors only"],
  ["warn", "Warnings and errors"],
  ["info", "Normal"],
  ["debug", "Everything, with each command run"],
];
const LEVEL_STYLE: Record<LogLevel, string> = { error: "text-danger", warn: "text-warn", info: "text-fg-2", debug: "text-muted" };

type LogPage = { lines: LogLine[]; newest: number };

// The server's log: how much it keeps, its latest lines as they come, and its files to attach to an issue.
function Log() {
  const { t, lang } = useT();
  const { value, patch } = useSettingsDraft();
  // null until the first answer
  const [lines, setLines] = useState<LogLine[] | null>(null);
  const newest = useRef(0);
  const box = useRef<HTMLDivElement>(null);
  // the newest lines stay in view, unless one scrolled up to read
  const following = useRef(true);
  const load = useCallback(async () => {
    const after = newest.current;
    let page = await api<LogPage>(`/logs?after=${after}`);
    // a restarted server counts its lines from 1 again
    const restarted = page.newest < after;
    if (restarted) page = await api<LogPage>("/logs?after=0");
    newest.current = page.newest;
    if (restarted || page.lines.length > 0) setLines((old) => [...(restarted ? [] : (old ?? [])), ...page.lines].slice(-1000));
    else setLines((old) => old ?? []);
  }, []);
  const error = useLive(load, [], 2_000);
  useEffect(() => {
    if (following.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lines]);
  const time = (at: number) => new Date(at * 1000).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  return (
    <Card title={t("Log")}>
      <div className={rows}>
        <Row id="log_level" label={t("Log level")} hint={t("Everything also logs each command that runs, which helps with a problem but makes the log grow fast.")}>
          <Select
            className="w-full @xl:w-56"
            value={value("settings").log_level}
            onChange={(e) => patch("settings", { log_level: e.target.value as LogLevel })}
          >
            {LEVELS.map(([level, label]) => (
              <option key={level} value={level}>
                {t(label)}
              </option>
            ))}
          </Select>
        </Row>
        <div className="space-y-3 py-4 last:pb-0">
          <div
            ref={box}
            role="log"
            // read by going there: said as they come, a screen reader would never be done with them
            aria-live="off"
            aria-label={t("Latest log lines")}
            tabIndex={0}
            onScroll={(e) => (following.current = atEnd(e.currentTarget))}
            className={`h-80 overflow-y-auto ${inset} font-mono text-xs leading-relaxed`}
          >
            {lines == null && error ? (
              <p className="font-sans text-danger">{serverText(error, t)}</p>
            ) : lines == null ? (
              <div aria-hidden className="space-y-2">
                {["w-3/4", "w-1/2", "w-2/3", "w-5/6", "w-1/3", "w-3/5"].map((w) => (
                  <Skeleton key={w} className={`h-3 rounded ${w}`} />
                ))}
              </div>
            ) : (
              <div className="animate-fade">
                {lines.length === 0 ? (
                  <p className="text-muted">{t("Nothing logged yet")}</p>
                ) : (
                  lines.map((l) => (
                    <p key={l.seq} className="wrap-anywhere whitespace-pre-wrap">
                      <span className="text-muted">{time(l.at)}</span>{" "}
                      <span className={`inline-block w-12 ${LEVEL_STYLE[l.level]}`}>{l.level.toUpperCase()}</span> {l.text}
                    </p>
                  ))
                )}
              </div>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <p className="mr-auto text-xs text-muted">{t("In the config folder under logs/: a new file every 5 MB, and the three before it.")}</p>
            <a href="/api/logs/download" download className={button.small}>
              {t("Download log")}
            </a>
          </div>
        </div>
      </div>
    </Card>
  );
}

type Restored = { added: number; here: number; left_out: number };

// What became of the file's channels; nothing for a file without any, from before they were in it.
function restoredTexts({ added, here, left_out }: Restored, t: T) {
  if (added + here + left_out === 0) return [];
  // the space after a number doesn't break: it stays on the line of what it counts
  return [
    added === 1 ? t("1 channel added") : t("{n} channels added", { n: added }),
    here > 0 && (here === 1 ? t("1 was here already") : t("{n} were here already", { n: here })),
    left_out > 0 && t("{n} left out (see the log)", { n: left_out }),
  ].flatMap((text) => (text ? text.replace(" ", "\u00a0") : []));
}

// With a password the file is encrypted on the server (the browser's crypto API needs HTTPS, which a
// LAN setup usually lacks).
function Backup() {
  const { act } = useActions();
  const { discard } = useSettingsDraft();
  const { t } = useT();
  const [mode, setMode] = useState<"export" | "import" | null>(null);
  const [password, setPassword] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const toggle = (next: "export" | "import") => {
    setMode(mode === next ? null : next);
    setPassword("");
  };

  const exportFile = () =>
    act(async () => {
      const data = await api<unknown>("/settings/export", "POST", { password: password || null });
      const url = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }));
      const link = document.createElement("a");
      link.href = url;
      link.download = `tapedeck-settings${password ? "-encrypted" : ""}.json`;
      link.click();
      URL.revokeObjectURL(url);
      setMode(null);
      return password ? t("Encrypted settings exported") : t("Settings exported");
    });

  const importFile = () =>
    act(async () => {
      if (!file) return;
      let parsed: unknown;
      try {
        parsed = JSON.parse(await file.text());
      } catch {
        throw new Error(t("That file is not a settings export (no valid JSON)"));
      }
      const { channels } = await api<{ channels: Restored }>("/settings/import", "POST", { file: parsed, password: password || null });
      // edits from before would be saved over what was imported
      discard();
      return [t("Settings imported"), ...restoredTexts(channels, t)].join(" · ");
    });

  const [running, onSubmit] = useSubmit(() => (mode === "export" ? exportFile() : importFile()));
  return (
    <div id="backup" className={`space-y-3 ${flash}`}>
      <div className="flex flex-wrap items-center gap-2">
        <p className="mr-auto text-sm text-muted">{t(
          "Your settings and your channels with their schedules and rules as a file, for another install or to restore them here. The recordings, their history and your own channel pictures aren't in it: to keep those, back up the config folder and the recordings.",
        )}</p>
        <span className="flex gap-2">
          <button type="button" className={button.secondary} aria-expanded={mode === "export"} onClick={() => toggle("export")}>
            {t("Export…")}
          </button>
          <button type="button" className={button.secondary} aria-expanded={mode === "import"} onClick={() => toggle("import")}>
            {t("Import…")}
          </button>
        </span>
      </div>
      {mode && (
        <form className={`space-y-2 ${inset}`} onSubmit={onSubmit}>
          {mode === "import" && (
            <input
              type="file"
              accept=".json,application/json"
              required
              aria-label={t("Settings file")}
              onChange={(e) => setFile(e.target.files?.[0] ?? null)}
              className="block w-full text-xs text-muted file:mr-3 file:rounded-lg file:border file:border-border file:bg-raised file:px-2.5 file:py-1 file:text-xs file:font-medium file:text-fg file:transition-colors hover:file:border-border-strong"
            />
          )}
          <div className="flex gap-2">
            <input
              className={field}
              type="password"
              autoComplete="new-password"
              aria-label={t("Password")}
              placeholder={mode === "export" ? t("Password (optional)") : t("Password, if the file is encrypted")}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
            <SubmitButton className={button.primary} running={running}>{mode === "export" ? t("Download") : t("Import")}</SubmitButton>
          </div>
          <p className="text-xs text-muted">
            {mode === "export"
              ? t("Without a password, your secrets are in the file in plain text: client secrets, API keys, tokens (also those in the addresses of other sites), session IDs, the proxy's password and notification addresses.")
              : t("Replaces all settings with the ones from the file and adds its channels. Channels that are here already stay as they are.")}
          </p>
        </form>
      )}
    </div>
  );
}
