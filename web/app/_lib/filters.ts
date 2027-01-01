// What a page's address says about its search and filters, so a view can be bookmarked or sent on. An address is
// untrusted: a status, service or kind counts only if it is a known one, a switch only for exactly `true`, and a
// search stays text to look for. A value never becomes part of a path, and requests are built with URLSearchParams.
import type { HistoryEntry, HistoryStatus } from "./api";

export const STATUSES: HistoryStatus[] = ["recording", "processing", "done", "failed"];

// What `GET /history?watched=` takes: not past 90 % (started ones included), started, watched.
const WATCHED = ["no", "started", "yes"] as const;
export type Watched = (typeof WATCHED)[number];

// `status`: the statuses shown; `watched`: null for all; `category`: empty for all
type LibraryFilter = { q: string; status: HistoryStatus[]; starred: boolean; gone: boolean; trash: boolean; watched: Watched | null; category: string };

export function libraryFilter(params: URLSearchParams): LibraryFilter {
  const on = (name: string) => params.get(name) === "true";
  return {
    q: (params.get("q") ?? "").trim(),
    // all without a list; a list without a known status shows none, as the server does for services
    status: params.has("status") ? knownIn(params.get("status"), STATUSES) : STATUSES,
    starred: on("starred"),
    gone: on("gone"),
    trash: on("trash"),
    watched: WATCHED.find((w) => w === params.get("watched")) ?? null,
    // any text: a category is whatever a service calls one, and the server only compares it
    category: params.get("category") ?? "",
  };
}

// The server's `watched=` for a list it already has (a channel's page): `watched_at` is its 90 % rule, and started is
// past the first minute, as `started!()` in db.rs has it.
export function watchedAs(h: Pick<HistoryEntry, "position" | "watched_at">, watched: Watched) {
  if (watched === "yes") return h.watched_at != null;
  if (watched === "started") return h.watched_at == null && (h.position ?? 0) > 60;
  return h.watched_at == null;
}

// How many filters leave out part of the Library, the search aside: the trash is a view of its own, not a filter.
export function libraryFilters(params: URLSearchParams, hiddenServices: number) {
  const f = libraryFilter(params);
  return [f.status.length !== STATUSES.length, f.starred, f.gone, f.watched != null, f.category !== "", hiddenServices > 0].filter(Boolean).length;
}

// What `queryWith` takes to put the Library's filters back (the trash stays as it is).
export const LIBRARY_RESET = { q: null, status: null, starred: null, gone: null, watched: null, category: null, hidden: null };

// The address's `status` for the statuses shown: none at all when all are, and `none` for not one, since an empty
// value leaves the address.
export const statusParam = (shown: HistoryStatus[]) => (shown.length === STATUSES.length ? null : shown.join() || "none");

// The known values a comma-separated list names (an address's `hidden` or `status`, or what the browser kept), in
// their own order.
export function knownIn<V extends string>(list: string | null, known: readonly V[]) {
  const named = (list ?? "").split(",");
  return known.filter((value) => named.includes(value));
}

// The query with `changes` in it, as the address shows it. What is empty leaves, so a view at its defaults has a
// plain address.
export function queryWith(params: URLSearchParams, changes: Record<string, string | null>) {
  const next = new URLSearchParams(params);
  for (const [name, value] of Object.entries(changes)) {
    if (value) next.set(name, value);
    else next.delete(name);
  }
  const query = next.toString();
  return query && `?${query}`;
}
