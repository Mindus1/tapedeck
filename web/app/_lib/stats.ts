// The Statistics page's pure side. Imports nothing but types, so `node --test` loads it as it is.
import type { Stats } from "./api";

// How much of the streams' time the videos have, 0 to 1; null while there is nothing to go by.
export const captured = (seconds: number, missing: number) => (seconds + missing > 0 ? seconds / (seconds + missing) : null);

// A value axis from 0 to at least `max` in round steps (1, 2 or 5 times a power of ten), with four steps at most.
export function ticks(max: number) {
  const rough = Math.max(max, 1) / 4;
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((m) => m * power).find((s) => s >= rough)!;
  return Array.from({ length: Math.ceil(Math.max(max, 1) / step) + 1 }, (_, i) => i * step);
}

// The first day of a period ("2026-11-08" or "2026-11"), in this browser's time, so its name doesn't shift with the
// time zone.
export function periodDate(key: string) {
  const [year, month, day = 1] = key.split("-").map(Number);
  return new Date(year, month - 1, day);
}

// How strongly an hour of the week is drawn: 0 for none, then 1 to 4 by its share of the busiest hour.
export const heatLevel = (seconds: number, most: number) => (seconds > 0 && most > 0 ? Math.max(1, Math.ceil((seconds / most) * 4)) : 0);

// The hour of the week with the most recorded time as [day from Monday, hour]; null when nothing was recorded.
export function busiestHour(hours: number[]): [day: number, hour: number] | null {
  const most = Math.max(0, ...hours);
  const at = hours.indexOf(most);
  return most > 0 ? [Math.floor(at / 24), at % 24] : null;
}

export type ChannelOrder = "seconds" | "bytes" | "recordings";

// The channels with the most of `by` first; the server's order (by length) settles a tie.
export const ordered = (channels: Stats["channels"], by: ChannelOrder) => channels.toSorted((a, b) => b[by] - a[by]);
