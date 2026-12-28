import Link from "next/link";
import { api, type Job } from "../_lib/api";
import { duration, relativeDate, serverText, size, usd, watchHref } from "../_lib/format";
import { type Locale, type T, useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { useShell } from "./shell";
import { ActionButton, badge, button, ConfirmButton, panel, Progress, rows } from "./ui";

// English source strings; show them with t()
export const KIND: Record<Job["kind"], string> = {
  transcribe: "Transcript",
  summarize: "Summary",
  previews: "Previews",
  transcode: "Transcode",
  transcode_now: "Transcode",
  verify: "Check",
  redownload: "Download",
  subtitles: "Subtitles",
  fix_sound: "Sound repair",
  chat: "Chat replay",
  archive: "Archive",
  relayout: "Move",
  vod: "VOD download",
  trim_start: "Trim start",
  trim_end: "Trim end",
  split: "Split",
};

// what each queue is for; a job waits only behind those of its own queue
const QUEUE: Record<Job["queue"], string> = {
  local: "local work",
  online: "online work",
  files: "video files",
  downloads: "downloads",
};

function jobState(j: Job, t: T, lang: Locale) {
  if (j.state === "running" && j.encoding) {
    const e = j.encoding;
    const done = `${e.percent}% · ${e.speed.toLocaleString(lang, { minimumFractionDigits: 1, maximumFractionDigits: 1 })}×`;
    return e.left_secs != null ? t("{done}, {time} left", { done, time: duration(e.left_secs) }) : done;
  }
  if (j.state === "running" && j.percent != null) return j.bytes_per_sec != null ? `${j.percent}% · ${size(j.bytes_per_sec, lang)}/s` : `${j.percent}%`;
  if (j.state === "running") return j.total ? t("{done} of {total} parts", { done: j.progress, total: j.total }) : t("Running");
  if (j.state === "queued" && j.attempts > 0) return t("Retrying {when}", { when: relativeDate(j.not_before, t, lang, true) });
  if (j.state === "queued") return t("Queued: {queue}", { queue: t(QUEUE[j.queue]) });
  return { running: t("Running"), done: t("Done"), failed: t("Failed") }[j.state];
}

const STATE_STYLE: Record<Job["state"], string> = {
  queued: "bg-raised text-muted",
  running: "bg-accent-soft text-accent-text",
  done: "bg-ok-soft text-ok",
  failed: "bg-danger-soft text-danger",
};

// Background work on recordings being done, waiting, or failed (with retry), plus what was done this week. Only admins
// change it.
export function JobList({ jobs }: { jobs: Job[] }) {
  const { act } = useActions();
  const { admin } = useShell();
  const { t, lang } = useT();
  const retry = (j: Job) => act(() => api(`/jobs/${j.id}/retry`, "POST"));
  const remove = (j: Job) => act(() => api(`/jobs/${j.id}`, "DELETE"));
  return (
    <ul className={`@container ${rows} ${panel}`}>
      {jobs.map((j) => {
        const title = j.title || t("Untitled stream");
        const away = j.state === "queued" ? t("Cancel") : t("Remove");
        return (
        // as tall as a row with an error under its title, so a list doesn't step with what each row holds
        <li key={j.id} className="flex min-h-15 flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3">
          <span className="basis-full text-sm font-medium @3xl:w-32 @3xl:shrink-0 @3xl:basis-auto">{t(KIND[j.kind])}</span>
          <div className="min-w-0 basis-full @3xl:flex-1 @3xl:basis-0">
            {/* the title gives way first, so the line always says whose recording it is */}
            <Link
              href={watchHref(j.history_id)}
              title={`${title} · ${j.display_name}`}
              className="flex gap-1 text-sm hover:text-accent-text"
            >
              <span className="truncate">{title}</span>
              <span className="max-w-1/2 shrink-0 truncate text-muted">· {j.display_name}</span>
            </Link>
            {j.error && j.state !== "done" && <p className="text-xs wrap-anywhere text-danger">{serverText(j.error, t)}</p>}
          </div>
          {j.cost_usd > 0 && <span className="text-xs text-muted">{usd(j.cost_usd, lang, 3)}</span>}
          {j.state === "running" && j.encoding && j.encoding.bytes > 0 && (
            <span className="text-xs text-muted">
              {j.encoding.final_bytes != null
                ? t("{size} of ~{total}", { size: size(j.encoding.bytes, lang), total: size(j.encoding.final_bytes, lang) })
                : size(j.encoding.bytes, lang)}
            </span>
          )}
          {j.state === "running" && (j.encoding || j.percent != null) && <Progress value={(j.encoding?.percent ?? j.percent ?? 0) / 100} aria-hidden />}
          <span className={`${badge} ${STATE_STYLE[j.state]}`}>{jobState(j, t, lang)}</span>
          {admin && j.state === "failed" && (
            <ActionButton className={button.small} aria-label={`${t("Retry")}: ${title}`} onClick={() => retry(j)}>
              {t("Retry")}
            </ActionButton>
          )}
          {/* a running job goes on, except a VOD download */}
          {admin && j.state === "running" && j.kind === "vod" && (
            <ConfirmButton label={t("Cancel")} of={title} confirm={t("What it has downloaded so far is deleted.")} onConfirm={() => remove(j)} />
          )}
          {admin && j.state !== "running" && (
            <ActionButton className={button.small} aria-label={`${away}: ${title}`} onClick={() => remove(j)}>
              {away}
            </ActionButton>
          )}
        </li>
        );
      })}
    </ul>
  );
}
