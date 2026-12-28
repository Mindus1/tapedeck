// The service worker, read as text like notify.rs, and run with stand-ins for what a browser gives it.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const read = (path: string) => readFileSync(new URL(`../../../${path}`, import.meta.url), "utf8");
const worker = read("web/public/sw.js");

type Shown = { title: string; body: string; icon: string; tag: string; data: string };
type Page = { url: string; focused?: boolean };

function run(language = "en-US", pages: Page[] = []) {
  const handlers: Record<string, (event: object) => void> = {};
  const shown: Shown[] = [];
  const opened: string[] = [];
  const skipped: boolean[] = [];
  const windows = pages.map((page) => ({
    get url() {
      return page.url;
    },
    focus: async () => void (page.focused = true),
  }));
  runInNewContext(worker, {
    URL,
    skipWaiting: async () => void skipped.push(true),
    navigator: { language },
    location: { origin: "https://td.example" },
    clients: { matchAll: async () => windows, openWindow: async (url: string) => void opened.push(url) },
    registration: { showNotification: async (title: string, options: Shown) => void shown.push({ ...options, title }) },
    addEventListener: (type: string, handler: (event: object) => void) => (handlers[type] = handler),
  });
  const fire = async (type: string, event: object) => {
    let done: unknown;
    handlers[type]({ ...event, waitUntil: (promise: unknown) => (done = promise) });
    await done;
  };
  return {
    kinds: Object.keys(handlers),
    opened,
    skipped,
    install: () => fire("install", {}),
    push: async (message: object) => {
      await fire("push", { data: { json: () => message } });
      return shown.at(-1)!;
    },
    click: (data: string) => fire("notificationclick", { notification: { data, close() {} } }),
  };
}

const message = { kind: "recording_saved", name: "Vexa", title: "Boss rush", history_id: 7 };

test("every kind notifications go out for has a title in both languages", async () => {
  const body = /pub fn group\(kind: &str\)[^{]*\{([\s\S]*?)\n\}/.exec(read("backend/src/notify.rs"))![1];
  const kinds = [...body.matchAll(/^\s*("[^=]*)=>/gm)].flatMap(([, arm]) => [...arm.matchAll(/"(\w+)"/g)].map(([, kind]) => kind));
  assert.ok(kinds.length >= 9, kinds.join());
  for (const kind of kinds) {
    const [en, de] = [await run("en-US").push({ ...message, kind }), await run("de-AT").push({ ...message, kind })];
    assert.ok(en.title !== "Tapedeck" && de.title !== "Tapedeck" && en.title !== de.title, kind);
  }
});

test("a push says what happened to what", async () => {
  const { push } = run();
  assert.deepEqual({ ...(await push(message)) }, {
    title: "Recording saved", body: "Vexa · Boss rush", icon: "/icon-192.png", tag: "recording_saved-7", renotify: true, data: "/watch?id=7",
  });
  assert.equal((await push({ ...message, title: "" })).body, "Vexa");
  // about no recording: two channels' don't replace each other
  const raid = await push({ ...message, kind: "raid", history_id: null });
  assert.deepEqual([raid.tag, raid.data], ["raid-Vexa", "/activity"]);
  const test = { kind: "test", name: "", title: "", history_id: null };
  assert.equal((await push(test)).title, "Notifications work on this device");
  assert.equal((await run("de-DE").push(test)).title, "Benachrichtigungen funktionieren auf diesem Gerät");
  assert.equal((await push({ ...test, kind: "from a newer server" })).title, "Tapedeck");
});

test("only the recording's id decides what a click opens", async () => {
  assert.equal((await run().push({ ...message, history_id: "7/../../evil", url: "https://evil.example" })).data, "/activity");
});

test("a click focuses the window that shows the page, else opens a new one", async () => {
  const none = run();
  await none.click("/watch?id=7");
  assert.deepEqual(none.opened, ["/watch?id=7"]);

  // what a window shows stays: a playing video, settings not saved yet
  const pages: Page[] = [{ url: "https://td.example/watch?id=3" }, { url: "https://td.example/settings" }];
  const open = run("en-US", pages);
  await open.click("/watch?id=7");
  assert.deepEqual([pages, open.opened], [[{ url: "https://td.example/watch?id=3" }, { url: "https://td.example/settings" }], ["/watch?id=7"]]);

  const there: Page[] = [{ url: "https://td.example/library" }, { url: "https://td.example/watch?id=7" }];
  const shows = run("en-US", there);
  await shows.click("/watch?id=7");
  assert.deepEqual([there.map((p) => p.focused), shows.opened], [[undefined, true], []]);
});

test("a new version takes over without every tab being closed", async () => {
  const { install, skipped } = run();
  await install();
  assert.deepEqual(skipped, [true]);
});

test("the worker does nothing but push", () => {
  assert.deepEqual(run().kinds.sort(), ["install", "notificationclick", "push"]);
});
