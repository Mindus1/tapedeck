import type { Heatmap, HistoryDetail, HistoryEntry, ShareInfo, ShareItem } from "./api";

// What a share link can show beside the video, in the order it is offered; the names are the server's (api/shares.rs).
export const SHARE_BOXES = ["chat", "highlights", "chapters", "viewers", "gaps", "transcript", "subtitles", "summary", "clips"] as const;
export type ShareBox = (typeof SHARE_BOXES)[number];

// Those a recording has something for, and those its link has already (`kept`), which may be from when it was still running. A
// clip's link leaves out what is about all of the recording.
export function boxesWith(
  h: Pick<HistoryDetail, "chapters" | "titles" | "viewers" | "gaps" | "transcript" | "summary">,
  heat: Pick<Heatmap, "counts" | "highlights">,
  clips: number,
  ofClip: boolean,
  kept: string[] = [],
): ShareBox[] {
  const has: Record<ShareBox, boolean> = {
    chat: heat.counts.some((n) => n > 0),
    highlights: heat.highlights.length > 0,
    chapters: h.chapters.length > 0 || h.titles.length > 1,
    viewers: h.viewers.length > 1,
    gaps: h.gaps.length > 0,
    transcript: h.transcript,
    subtitles: h.transcript && !ofClip,
    summary: h.summary != null && !ofClip,
    clips: clips > 0 && !ofClip,
  };
  return SHARE_BOXES.filter((box) => has[box] || (!ofClip && kept.includes(box)));
}

// How often a link's page asks again what became of its video, in ms, as it can't use /events: often while the video grows or is
// being saved, now and then while another one of the link's isn't saved or something that was chosen may still come, 0 for never.
export function askEvery(
  s: Pick<ShareInfo, "status" | "clip" | "boxes" | "transcript" | "subtitles" | "summary"> & { items: Pick<ShareInfo, "status">[] },
) {
  if (s.status === "recording" || s.status === "processing") return 5_000;
  const awaited = !s.clip && (["transcript", "subtitles", "summary"] as const).some((box) => s.boxes.includes(box) && !s[box]);
  return awaited || s.items.some((i) => i.status !== "done") ? 30_000 : 0;
}

// How long a link is valid: days from now, until a date that is picked, or without an end.
export type Span = "1" | "7" | "30" | "until" | "never";

// When it ends in unix seconds, null: never. `until` is a datetime-local field's value.
export const endsAt = (span: Span, until: string, now: number) =>
  span === "never" ? null : span === "until" ? Math.floor(new Date(until).getTime() / 1000) : Math.floor(now) + Number(span) * 86_400;

// A moment as such a field has it: local time, to the minute.
export function localInput(secs: number) {
  const at = new Date(secs * 1000);
  return new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export const shareUrl = (origin: string, token: string) => `${origin}/share#${token}`;

export const itemOf = (h: Pick<HistoryEntry, "id" | "title" | "display_name" | "started_at" | "status">): ShareItem => ({
  history_id: h.id, clip_id: null, title: h.title, display_name: h.display_name, started_at: h.started_at, status: h.status, trashed: false,
  clip_name: null, clip_range: null,
});

export const sameItem = (a: ShareItem, b: ShareItem) => a.history_id === b.history_id && a.clip_id === b.clip_id;
