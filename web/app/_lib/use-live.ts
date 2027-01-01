import { type Dispatch, type SetStateAction, useEffect, useState } from "react";
import { api, type Service } from "./api";
import { services, setServices } from "./services";

// What the server reports as changed (see AppState::changed); "all" after a reconnect or a user action.
type Kind = "recordings" | "history" | "schedules" | "activity" | "settings" | "jobs" | "layout" | "appearance" | "services";

const bus = new EventTarget();
let source: EventSource | null = null;
let online = true;
// set before the first connect
let watching = false;
// whether something may have changed unnoticed since the pages loaded, so opening a connection reloads them
let missed = false;

function setOnline(value: boolean) {
  if (online === value) return;
  online = value;
  bus.dispatchEvent(new Event("connection"));
}

// One /api/events connection for the whole app, opened by the first page that needs it, and only while the page is
// shown: over HTTP/1.1 a browser opens six connections to a server, so with one held by each of six tabs a seventh would
// wait for its page forever.
function connect() {
  if (!watching) {
    watching = true;
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) {
        source?.close();
        source = null;
        return;
      }
      // not only once the connection is open: behind a proxy that holds it back it never is
      refreshAll();
      connect();
    });
  }
  if (document.hidden) missed = true;
  if (source || document.hidden) return;
  source = new EventSource("/api/events");
  source.onmessage = (e) => bus.dispatchEvent(new CustomEvent("change", { detail: e.data }));
  source.onopen = () => {
    setOnline(true);
    if (missed) refreshAll();
    missed = true;
  };
  // EventSource reconnects by itself after a network error, but gives up for good on an error status (a
  // reverse proxy's 502 while the server restarts, say), so then a new one is opened.
  source.onerror = () => {
    setOnline(false);
    if (source?.readyState !== EventSource.CLOSED) return;
    source = null;
    setTimeout(connect, 5000);
  };
}

export const refreshAll = () => bus.dispatchEvent(new CustomEvent("change", { detail: "all" }));

// One request for however many ask at the same time.
let listing: Promise<void> | null = null;
export const loadServices = () =>
  (listing ??= api<Service[]>("/services")
    .then(setServices)
    .finally(() => (listing = null)));

// Whether nobody sees or hears the page: it is in the background and plays nothing. A running recording that plays there
// goes on in the saved file, which the page has to learn of.
export const unattended = () => document.hidden && ![...document.querySelectorAll("video")].some((video) => !video.paused);

// Runs `load` now, whenever the server reports one of `kinds` as changed, and every `every` ms as a fallback
// (e.g. for growing file sizes) while the page is attended; shown again, it reloads. Returns the last load error. `load`
// can ask whether its answer still counts: not once another `load` took its place (another month, say), which may have been
// the faster one. It waits until the services are known, as nobody can tell whose a channel is before that: a page keeps
// its skeleton, or shows why they can't be loaded.
// `alone` is for what shows no channel.
export function useLive(load: (current: () => boolean) => Promise<void>, kinds: Kind[], every = 30_000, alone = false) {
  const [error, setError] = useState<string | null>(null);
  const key = kinds.join();
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let active = true;
    let running = false;
    let pending = false;
    const run = async () => {
      if (running) { pending = true; return; }
      running = true;
      do {
        pending = false;
        await (alone || services().length ? load(() => active) : loadServices().then(() => load(() => active))).then(
          () => active && setError(null),
          (e: Error) => active && setError(e.message),
        );
      } while (pending && active);
      running = false;
    };
    run();
    const wanted = key.split(",");
    const onChange = (e: Event) => {
      const what = (e as CustomEvent<string>).detail;
      if (what !== "all" && !wanted.includes(what)) return;
      clearTimeout(timer);
      timer = setTimeout(run, 200); // several changes at once: one reload
    };
    bus.addEventListener("change", onChange);
    connect();
    const poll = setInterval(() => unattended() || run(), every);
    return () => {
      active = false;
      bus.removeEventListener("change", onChange);
      clearTimeout(timer);
      clearInterval(poll);
    };
  }, [load, key, every, alone]);
  return error;
}

// What pages last showed, by name. A full load drops it, and logging in or out is one.
const kept = new Map<string, unknown>();

// useState for what a page loads: back on the page it is there with the first render, so the browser finds the place the
// page was scrolled to, and useLive brings it up to date.
export function useKept<S>(name: string, empty: S): [S, Dispatch<SetStateAction<S>>] {
  const [value, setValue] = useState<S>(() => (kept.has(name) ? (kept.get(name) as S) : empty));
  useEffect(() => void kept.set(name, value), [name, value]);
  return [value, setValue];
}

// Whether the live connection to the server is up.
export function useOnline() {
  const [value, setValue] = useState(true);
  useEffect(() => {
    const update = () => setValue(online);
    bus.addEventListener("connection", update);
    return () => bus.removeEventListener("connection", update);
  }, []);
  return value;
}

// Seconds since the epoch, updated every `ms` (for running timers).
export function useNow(ms = 1000) {
  // 0 only while the pages are prerendered, where nothing with a time in it shows yet
  const [now, setNow] = useState(() => (typeof window === "undefined" ? 0 : Date.now() / 1000));
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now() / 1000), ms);
    return () => clearInterval(timer);
  }, [ms]);
  return now;
}
