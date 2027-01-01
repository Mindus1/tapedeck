import { useSearchParams } from "next/navigation";
import { useEffect, useEffectEvent, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { knownIn, queryWith } from "./filters";

const CHANGED = "querychange";
const onChange = (listener: () => void) => {
  window.addEventListener(CHANGED, listener);
  return () => window.removeEventListener(CHANGED, listener);
};

// Replaces the history entry instead of adding one, so Back leaves the page rather than stepping through every
// filter and keystroke.
function setQuery(changes: Record<string, string | null>) {
  const query = queryWith(new URLSearchParams(window.location.search), changes);
  window.history.replaceState(null, "", query || window.location.pathname);
  window.dispatchEvent(new Event(CHANGED));
}

// A page's query parameters as its state, and a way to change some of them (null or "" takes one out). They are read
// from the address itself: a change is there at once, while Next brings it into useSearchParams a moment later, and
// until then a checkbox or select set from that would fall back to what it was. The page needs a <Suspense> around
// it (see channel/page.tsx).
export function useQuery() {
  // Next's own navigations (a link to this page with another query, back and forward) have changed the address by
  // the time its params have
  const navigated = useSearchParams();
  useEffect(() => void window.dispatchEvent(new Event(CHANGED)), [navigated]);
  const search = useSyncExternalStore(onChange, () => window.location.search, () => "");
  return [useMemo(() => new URLSearchParams(search), [search]), setQuery] as const;
}

// What a search box holds while `search` is what the address says: the box is ahead of the address while typing, and
// follows an address that changed from outside (the sidebar's link to the plain page).
export function useTypedSearch(search: string, setQuery: (changes: { q: string }) => void) {
  const [typed, setTyped] = useState(search);
  const written = useRef(search);
  useEffect(() => {
    if (search === written.current) return;
    written.current = search;
    setTyped(search);
  }, [search]);
  const writeSearch = useEffectEvent((text: string) => {
    if (text === search) return;
    written.current = text;
    setQuery({ q: text });
  });
  useEffect(() => {
    // nothing to write, and a write still under way would bring back a search that was just reset
    if (typed.trim() === written.current) return;
    const timer = setTimeout(() => writeSearch(typed.trim()), 250);
    return () => clearTimeout(timer);
  }, [typed]);
  return [typed, setTyped] as const;
}

type Store = { read: () => string; write: (text: string) => void; subscribe: (onChange: () => void) => () => void };

// A filter of values switched off (the Library's services, Activity's kinds). The address's `hidden` says which when
// it has one, so a bookmark shows what was saved; a plain address shows what this browser kept, and gets that written
// in. A change goes to both. null until the browser's storage is read.
export function useHidden(store: Store, known: readonly string[]) {
  const [params] = useQuery();
  const named = params.get("hidden");
  const stored = useSyncExternalStore(store.subscribe, store.read, () => null);
  const kept = stored == null ? null : knownIn(stored, known);
  const fromStore = named == null ? (kept?.join() ?? "") : "";
  useEffect(() => {
    if (fromStore) setQuery({ hidden: fromStore });
  }, [fromStore]);
  const setHidden = (off: string[]) => {
    store.write(off.join());
    setQuery({ hidden: off.join() });
  };
  return [named == null ? kept : knownIn(named, known), setHidden] as const;
}
