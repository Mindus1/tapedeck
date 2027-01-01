// System tests: the parts every page shares, Now, the calendar, Activity and dialogs.
import type { Locator, Page } from "@playwright/test";
import { answerWith, expect, job, meAs, nextFrame, pickLanguage, schedule, seedRecording, shareToken, showTab, stubChannels, test, YOUTUBE } from "./fixtures";

test("every page and settings section renders without script errors", async ({ page, errors }) => {
  test.slow();
  for (const path of ["/", "/library", "/library/moments", "/library/stats", "/calendar", "/channels", "/activity", `/channel?name=${YOUTUBE}`]) {
    await page.goto(path);
    await expect(page.locator("main h1, main h2").first()).toBeVisible();
  }
  for (const section of ["overview", "recording", "twitch", "youtube", "kick", "other", "extensions", "library", "ai", "notifications", "access", "appearance", "system"]) {
    await page.goto(`/settings?section=${section}`);
    await expect(page.locator("main h2").first()).toBeVisible();
  }
  expect(errors).toEqual([]);
});

test("a tab in the background holds no connection, and catches up when it is shown again", async ({ page }) => {
  await page.addInitScript(() => {
    const Real = window.EventSource;
    const opened: EventSource[] = [];
    Object.assign(window, { opened, EventSource: class extends Real { constructor(url: string) { super(url); opened.push(this); } } });
  });
  const states = () => page.evaluate(() => (window as unknown as { opened: EventSource[] }).opened.map((source) => source.readyState));
  await page.goto("/activity");
  await expect.poll(states).toEqual([1]);
  await showTab(page, false);
  expect(await states()).toEqual([2]);
  const reloaded = page.waitForRequest((request) => new URL(request.url()).pathname === "/api/activity", { timeout: 5000 });
  await showTab(page, true);
  await expect.poll(states).toEqual([2, 1]);
  await reloaded;
});

test("a tab in the background asks for nothing, and at once when it is shown again without an event stream", async ({ page }) => {
  await page.clock.install();
  // a proxy that holds it back: it never opens
  await page.route("**/api/events", () => {});
  const asked: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    // pictures load when the browser gets to them
    if (pathname.startsWith("/api/") && request.resourceType() !== "image") asked.push(pathname);
  });
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Up next" })).toBeVisible();
  await expect.poll(() => asked).toContain("/api/announced"); // the last the page asks for
  // sizes grow without an event, the rest changes with one
  asked.length = 0;
  await page.clock.runFor(6_000);
  await expect.poll(() => new Set(asked)).toEqual(new Set(["/api/recordings"]));
  await showTab(page, false);
  asked.length = 0;
  await page.clock.runFor(120_000);
  expect(asked).toEqual([]);
  await showTab(page, true);
  await page.clock.runFor(300);
  await expect.poll(() => asked).toContain("/api/channels");
});

test("the Now page shows running recordings as cards that open them live, and keeps one that reconnects", async ({ page }) => {
  const now = Math.floor(Date.now() / 1000);
  // pause: the word in its title its rules pause for, and while it runs out, when the capture pauses
  const recording = (history_id: number, login: string, capturing: boolean, held: string | null = null, pause?: { word: string; at?: number }) => ({
    login, stream_id: "1", display_name: login, quality: "best", started_at: 1_700_000_000, history_id, bytes: 1000,
    title: `${login} stream`, game_name: null, viewer_count: null, stream_started_at: null, chapters: [], capturing, held,
    saved_at: capturing || held || pause ? null : now + 3600, limited: false, disk_full: false,
    pause_word: pause?.word ?? null, pause_at: pause?.at ?? null,
    progress: capturing && !pause ? { step: "fetching", percent: 40 } : null,
  });
  await page.route("**/api/recordings", (route) =>
    route.fulfill({
      json: [
        recording(1, "vexa", true),
        recording(2, "kick:anna", false),
        recording(3, "kick:mia", false, "private"),
        recording(4, "lumi", false, null, { word: "VOD" }),
        recording(5, "kiri", true, null, { word: "rerun", at: now + 240 }),
        { ...recording(6, "oslo", true), progress: null },
        { ...recording(7, "rin", false), saved_at: null, limited: true },
        { ...recording(8, "suki", false), saved_at: null, limited: true, disk_full: true },
      ],
    }),
  );
  let skipped = false;
  await page.route("**/api/history/1/skip-fetch", (route) => ((skipped = true), route.fulfill({ status: 204 })));
  let stopped = "";
  await page.route("**/api/channels/*/stop*", (route) => ((stopped = new URL(route.request().url()).pathname), route.fulfill({ status: 204 })));
  await page.goto("/");
  const card = (name: string) => page.getByRole("link", { name: new RegExp(`${name} stream`) });
  await expect(card("kick:anna").getByText(/^Reconnecting · \d/)).toBeVisible(); // until it is saved
  await expect(card("kick:mia").getByText("Not public")).toBeVisible();
  // paused while its title has a word its rules pause for, or running out until it does
  await expect(card("lumi").getByText("Paused", { exact: true })).toBeVisible();
  await expect(card("kiri").getByText(/^Pausing · \d/)).toBeVisible();
  await expect(card("oslo").getByText("Live", { exact: true })).toBeVisible();
  // held back by the recording limit: no wait runs out, it goes on when a slot is free
  await expect(card("rin").getByText("Held back by the recording limit")).toHaveAttribute("title", "It goes on when a recording slot is free.");
  // a slot wouldn't help this one
  await expect(card("suki").getByText("Disk almost full")).toHaveAttribute("title", "It goes on when there is room on its disk.");
  // fetching what it missed shows instead, as on every card
  await expect(card("vexa").getByText("Fetching missed parts 40%")).toBeVisible();
  await expect(card("vexa")).toHaveAttribute("href", "/watch?id=1&live=1");
  // what the wide card has as buttons, a card has in its menu
  const menu = () => page.getByRole("button", { name: "Actions for vexa stream" }).click();
  await menu();
  await expect(page.getByRole("link", { name: "From the start" })).toHaveAttribute("href", "/watch?id=1");
  await page.getByRole("button", { name: "Skip the missed parts" }).click();
  await expect.poll(() => skipped).toBe(true);
  await menu();
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  await expect.poll(() => stopped).toBe("/api/channels/vexa/stop");
  // what becomes of its schedule, which nothing on the page tells
  await expect(page.getByText("Recording stopped. “Every stream” and “Planned days” go on after the channel has been offline for 5 minutes.")).toBeVisible();
});

test("a planned channel's next day on the Now page is worked out again after midnight", async ({ page }) => {
  await page.clock.install({ time: new Date("2026-12-26T23:58:00") });
  await page.route("**/api/channels", (route) =>
    route.fulfill({
      json: [{
        login: "vexa", display_name: "Vexa", profile_image_url: null, kind: "planned", quality: "best", plan: { dates: ["2026-12-26", "2026-12-28"], weekly: null, monthly: null },
        recording: false, paused: false, recordings: 0, bytes: 0, seconds: 0, video_seconds: 0, twins: [],
      }],
    }),
  );
  await page.route("**/api/plan/days", (route) => {
    const { from } = route.request().postDataJSON();
    return route.fulfill({ json: ["2026-12-26", "2026-12-28"].filter((day) => day >= from) });
  });
  await page.goto("/");
  await expect(page.getByText("Next: Today")).toBeVisible();
  await page.clock.runFor(10 * 60_000);
  await expect(page.getByText("Next: 28 Dec")).toBeVisible();
});

test("a single running recording keeps half its card for the preview, however long its title", async ({ page }) => {
  await page.route("**/api/recordings", (route) =>
    route.fulfill({
      json: [{
        login: "emi", stream_id: "1", display_name: "Emi", quality: "best", started_at: 1_700_000_000, history_id: 1, bytes: 1000,
        title: `SUB SUNDAY!!!! ${"a very long stream title that goes on and on ".repeat(6)}`, game_name: "Counter-Strike 2: Global Offensive",
        viewer_count: 12790, stream_started_at: null, chapters: [], capturing: true, held: null, saved_at: null,
        pause_word: null, pause_at: null, progress: { step: "fetching", percent: 40 },
      }],
    }),
  );
  let skipped = false;
  await page.route("**/api/history/1/skip-fetch", (route) => ((skipped = true), route.fulfill({ status: 204 })));
  await page.goto("/");
  const card = page.locator("article");
  const preview = card.getByRole("link", { name: "Watch Emi live" });
  await expect(preview).toBeVisible();
  await expect(preview.getByText("Fetching missed parts 40%")).toBeVisible(); // the cards' chip
  const [cardWidth, previewWidth] = [(await card.boundingBox())!.width, (await preview.boundingBox())!.width];
  expect(previewWidth / cardWidth).toBeCloseTo(0.5, 1);
  await expect(card.getByRole("link", { name: "Watch live" })).toHaveAttribute("href", "/watch?id=1&live=1");
  await expect(card.getByRole("img", { name: "Twitch" })).toHaveAttribute("title", "Twitch"); // like the cards
  await card.getByRole("button", { name: "Skip the missed parts" }).click();
  await expect.poll(() => skipped).toBe(true);
  // Stop shows it is working until it is done
  const { promise: answered, resolve: answer } = Promise.withResolvers<void>();
  await page.route("**/api/channels/emi/stop", async (route) => (await answered, route.fulfill({ status: 204 })));
  const stop = card.getByRole("button", { name: "Stop", exact: true });
  await stop.click();
  await expect(stop).toHaveAttribute("aria-busy", "true");
  answer();
  await expect(stop).toBeEnabled();
  // on a phone the category gives way to the channel's name
  await page.setViewportSize({ width: 390, height: 844 });
  const name = card.getByRole("link", { name: "Emi", exact: true }).locator("..");
  expect(await name.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
});

test("phones get the tab bar and no sideways scrolling", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  for (const path of ["/", "/library", "/channels", "/settings?section=youtube"]) {
    await page.goto(path);
    await expect(page.getByRole("link", { name: "Library" }).last()).toBeVisible();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow, path).toBeLessThanOrEqual(0);
  }
});

test("a long word in a title or a channel's name breaks instead of widening the page", async ({ page, visitor }) => {
  const word = "Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichenverleihungszeremonie";
  const name = "Bundesministerium für Wirtschaft und Klimaschutz und noch etwas";
  const id = seedRecording({ login: "longword", name, title: word });
  const wider = (p: Page) => p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("heading", { name: word })).toBeVisible();
  expect(await wider(page), "watch").toBe(0);
  await page.goto("/channel?name=longword");
  const title = page.getByRole("link", { name: word }).locator("p").first();
  await expect(title).toBeVisible();
  // the card clips what is wider than it
  expect(await title.evaluate((p) => p.scrollWidth - p.clientWidth), "card").toBe(0);
  const token = await shareToken(page, id);
  const shared = await visitor.newPage();
  await shared.setViewportSize({ width: 390, height: 844 });
  await shared.goto(`/share#${token}`);
  await expect(shared.getByRole("heading", { name: word })).toBeVisible();
  expect(await shared.evaluate(() => Math.max(...[...document.querySelectorAll("main, h1")].map((el) => el.scrollWidth - el.clientWidth))), "share").toBe(0);
});

test("each page names itself in the browser's tab, and the navigation shows where it belongs", async ({ page }) => {
  const id = seedRecording({ title: "Named tab" });
  const nav = page.getByRole("navigation", { name: "Main" });
  const here = nav.locator("[aria-current=page]");
  await page.goto("/");
  await expect(page).toHaveTitle("Now · Tapedeck");
  await nav.getByRole("link", { name: "Library" }).click();
  await expect(page).toHaveTitle("Library · Tapedeck");
  await nav.getByRole("link", { name: "Channels" }).click();
  await expect(page).toHaveTitle("Channels · Tapedeck");
  await page.goto(`/watch?id=${id}`);
  await expect(page).toHaveTitle("Named tab · Tapedeck");
  await expect(here).toHaveText("Library");
  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "VexaPlays" }).click();
  await expect(page).toHaveTitle("VexaPlays · Tapedeck");
  await expect(here).toHaveText("Channels");
  await page.goBack();
  await expect(page).toHaveTitle("Named tab · Tapedeck");
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await page.goto("/login");
  await expect(page).toHaveTitle("Anmelden · Tapedeck");
});

test("the sidebar sums up the services and shows each one's state on hover", async ({ page }) => {
  await page.goto("/library");
  const nav = page.getByRole("navigation", { name: /^(Main|Hauptmenü)$/ });
  const tooltip = nav.getByRole("tooltip");
  await expect(tooltip).toBeHidden();
  await nav.getByRole("link", { name: /Services connected|needs? attention/ }).hover();
  for (const service of ["Twitch", "YouTube", "Kick", "Other sites"]) await expect(tooltip.getByText(service, { exact: true })).toBeVisible();

  // each service takes one line, in German too
  await answerWith(page, "**/api/settings", {
    client_id: "id", client_secret_set: true, twitch_account: "vexaplays", youtube_cookies: { expires: null },
    kick_error: null, kick_token_set: true,
  });
  await page.route("**/api/channels", (route) =>
    route.fulfill({ json: ["yt", "kick", "web"].flatMap((p) => Array.from({ length: 12 }, (_, i) => ({ login: `${p}:c${i}`, kind: "always" }))) }),
  );
  for (const [lang, connected] of [["en", "Connected as vexaplays · notices"], ["de", "Verbunden als vexaplays · "]]) {
    await pickLanguage(page, lang);
    await page.reload();
    await nav.getByRole("link", { name: /Services connected|Dienste verbunden/ }).hover();
    await expect(tooltip.getByText(connected)).toBeVisible();
    expect(await tooltip.getByRole("listitem").evaluateAll((lines) => lines.map((l) => l.clientHeight))).toEqual([16, 16, 16, 16]);
  }
  // still in German: why one fails too
  await answerWith(page, "**/api/settings", { kick_error: "Kick says xqc is live, but not where its stream is" });
  await page.reload();
  await nav.getByRole("link", { name: /Dienste? prüfen/ }).hover();
  await expect(tooltip.getByText("Laut Kick ist xqc live, aber Kick nennt keine Adresse des Streams")).toBeVisible();
});

test("the list of services lies on top of the player it reaches over", async ({ page }) => {
  // wide enough that the player reaches down to the list
  await page.setViewportSize({ width: 2560, height: 1080 });
  await answerWith(page, "**/api/settings", { client_id: "id", client_secret_set: true, twitch_account: "vexaplays" });
  await page.goto(`/watch?id=${seedRecording({ title: "Beside the list" })}`);
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: /Services connected|needs? attention/ }).hover();
  const list = page.getByRole("tooltip").getByRole("list");
  await expect(list).toBeVisible();
  const [card, player] = [(await list.boundingBox())!, (await page.locator("video").boundingBox())!];
  const end = { x: card.x + card.width - 4, y: card.y + card.height / 2 };
  expect(end.x).toBeGreaterThan(player.x);
  expect(end.y).toBeLessThan(player.y + player.height);
  expect(await list.evaluate((list, { x, y }) => list.contains(document.elementFromPoint(x, y)), end)).toBe(true);
});

test("a calendar entry shows when its recording started, and the name gives way first", async ({ page }) => {
  const id = seedRecording({ login: "longname", name: "AChannelWithAVeryLongNameIndeed", title: "Evening stream" });
  const at = new Date().setHours(21, 10, 0, 0) / 1000;
  await page.route("**/api/history?limit=500*", async (route) => {
    const all: { id: number }[] = await (await page.request.get("/api/history?limit=500")).json();
    await route.fulfill({ json: [{ ...all.find((h) => h.id === id), started_at: at }] });
  });
  await page.goto("/calendar");
  const entry = page.getByRole("link", { name: /AChannelWithAVeryLongNameIndeed/ });
  await expect(entry).toHaveText(/21:10$/);
  // the cell is too narrow for both: the time stays whole
  const [name, time] = [entry.locator("span").first(), entry.locator("span").last()];
  expect(await name.evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true);
  expect(await time.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
});

test("the calendar tells one name on two services apart by a gray icon, which a narrow day leaves out", async ({ page }) => {
  const at = new Date().setHours(12, 0, 0, 0) / 1000;
  const entry = { display_name: "Anna", title: "Evening stream", started_at: at };
  await page.route("**/api/history?limit=500*", (route) =>
    route.fulfill({ json: [{ ...entry, id: 1, login: "anna", status: "done", starred: true }, { ...entry, id: 2, login: "kick:anna", status: "failed" }] }),
  );
  await stubChannels(page, schedule("yt:anna", "Anna", 1, [], { kind: "planned", plan: { dates: [], weekly: null, monthly: null } }));
  await page.route("**/api/plan/days", (route) => route.fulfill({ json: [new Date().toLocaleDateString("sv")] }));
  await page.goto("/calendar");
  const entries = [
    page.getByRole("link", { name: /Anna Twitch/ }).and(page.getByTitle("Anna (Twitch): Evening stream")),
    page.getByRole("link", { name: /Anna Kick/ }).and(page.getByTitle("Anna (Kick): Evening stream")),
    page.getByTitle("Anna (YouTube): planned").filter({ hasText: "YouTube" }),
  ];
  const muted = await page.locator("p.text-muted").first().evaluate((p) => getComputedStyle(p).color);
  const heights = [];
  for (const shown of entries) {
    const icon = shown.locator("svg").first();
    await expect(icon).toBeVisible();
    await expect(icon).toHaveCSS("color", muted);
    // before the star and the warning, so the icons line up
    expect((await icon.boundingBox())!.x).toBe((await entries[0].locator("svg").first().boundingBox())!.x);
    heights.push((await shown.boundingBox())!.height);
  }
  expect(new Set(heights).size).toBe(1);
  await page.setViewportSize({ width: 390, height: 844 });
  for (const shown of entries) await expect(shown.locator("svg").first()).toBeHidden();
});

test("a day of the calendar with many recordings shows the rest of them in place", async ({ page }) => {
  const noon = new Date();
  noon.setHours(12, 0, 0, 0);
  await page.route("**/api/history?limit=500&from=*", (route) =>
    route.fulfill({
      json: [5, 4, 3, 2, 1].map((n) => ({ id: n, login: `channel${n}`, display_name: `Channel ${n}`, title: "", status: "done", started_at: noon.getTime() / 1000 + n * 60 })),
    }),
  );
  await page.goto("/calendar");
  const recordings = page.getByRole("main").getByRole("link");
  await expect(recordings).toHaveText([/Channel 1/, /Channel 2/, /Channel 3/]);
  const more = page.getByRole("button", { name: "+2 more" });
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await more.click();
  await expect(recordings).toHaveCount(5);
  await page.getByRole("button", { name: "Show fewer" }).click();
  await expect(recordings).toHaveCount(3);
});

test("the calendar shows the month picked last, also when the one before it answers later", async ({ page }) => {
  await page.route("**/api/channels", (route) => route.fulfill({ json: [] }));
  // each month has one recording, named by how far back the month is; last month's answer waits
  const months: string[] = [];
  const { promise: waiting, resolve: answer } = Promise.withResolvers<void>();
  await page.route("**/api/history?limit=500&from=*", async (route) => {
    const from = new URL(route.request().url()).searchParams.get("from")!;
    if (!months.includes(from)) months.push(from);
    const back = months.indexOf(from);
    if (back === 1) await waiting;
    await route.fulfill({ json: [{ id: back + 1, login: "back", display_name: `${back} back`, title: "", status: "done", started_at: Number(from) + 14 * 86400 }] });
  });
  await page.goto("/calendar");
  await expect(page.getByRole("link", { name: "0 back" })).toBeVisible();
  await page.getByRole("button", { name: "Previous month" }).click();
  await expect.poll(() => months.length).toBe(2);
  await page.getByRole("button", { name: "Previous month" }).click();
  await expect(page.getByRole("link", { name: "2 back" })).toBeVisible();
  const late = page.waitForResponse((r) => r.url().includes(`from=${months[1]}`));
  answer();
  await late;
  await expect(page.locator("[aria-busy=true]")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "2 back" })).toBeVisible();
});

test("a removed channel's planned days leave the calendar, also beside two channels of one name", async ({ page }) => {
  const planned = (login: string, name: string) =>
    schedule(login, name, 0, [], { kind: "planned", plan: { dates: ["2099-01-01"], weekly: null, monthly: null, announced: false } });
  let schedules = [planned("other", "Other"), planned("same", "Same"), planned("kick:same", "Same")];
  await page.route("**/api/channels", (route) => route.fulfill({ json: schedules }));
  await page.route("**/api/plan/days", (route) => route.fulfill({ json: [new Date().toLocaleDateString("sv")] }));
  await page.clock.install();
  await page.goto("/calendar");
  const chips = page.locator("p[title$=': planned']");
  await expect(chips).toHaveText(["Other Twitch planned", "Same Twitch planned", "Same Kick planned"]);
  schedules = schedules.slice(1);
  await page.clock.fastForward(31_000); // the next poll
  await expect(chips).toHaveText(["Same Twitch planned", "Same Kick planned"]);
});

test("the activity feed shows in German", async ({ page }) => {
  const entry = { id: 1, at: Math.floor(Date.now() / 1000), kind: "recording_saved", login: "vexa", history_id: 1, text: "Vexa: recording saved" };
  await page.route("**/api/activity", (route) => route.fulfill({ json: [entry, { ...entry, id: 2, kind: "other", text: "Something new" }] }));
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await page.goto("/activity");
  await expect(page.getByText("Vexa: Aufnahme gespeichert")).toBeVisible();
  await expect(page.getByText("Something new")).toBeVisible(); // a text it doesn't know stays as it is
});

test("a catalog's key in the activity breaks instead of running out of its box", async ({ page }) => {
  // without a hyphen, where a line may break anyway
  const key = "ed25519:godSSpZwfa_jYhoVvi0GUfcO7wukeCmhu8txGAK17Rk";
  const text = `Remembered the key of example.org: ${key}`;
  await page.route("**/api/activity*", (route) => route.fulfill({ json: [{ id: 1, at: 1_790_000_000, kind: "other", login: null, history_id: null, text }] }));
  // on a small phone the box is narrower than the key on both pages
  await page.setViewportSize({ width: 320, height: 844 });
  for (const path of ["/", "/activity"]) {
    await page.goto(path);
    const entry = page.getByText(key);
    await expect(entry).toBeVisible();
    expect(await entry.evaluate((p) => p.scrollWidth - p.clientWidth), path).toBe(0);
  }
});

test("the activity feed stays whole as new entries come in while it is scrolled back", async ({ page }) => {
  let newest = 150;
  let broken = false;
  await page.route("**/api/activity*", (route) => {
    const before = new URL(route.request().url()).searchParams.get("before");
    if (broken && before) return route.fulfill({ status: 500, body: "database is locked" });
    const from = before ? Number(before) - 1 : newest;
    const at = Math.floor(Date.now() / 1000);
    const entries = Array.from({ length: Math.min(50, from) }, (_, i) => ({ id: from - i, at, kind: "cleanup", login: "vexa", history_id: null, text: `event ${from - i}.` }));
    return route.fulfill({ json: entries });
  });
  await page.clock.install();
  await page.goto("/activity");
  const events = page.getByText(/^event \d+\.$/);
  const ids = async () => (await events.allTextContents()).map((text) => Number(text.match(/\d+/)));
  const downTo = (from: number, to: number) => Array.from({ length: from - to + 1 }, (_, i) => from - i);
  await expect(events.first()).toHaveText("event 150.");
  // a page further back that fails is asked for again, without scrolling
  broken = true;
  const failed = page.waitForResponse((r) => r.status() === 500);
  await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
  await failed;
  await expect(page.getByText("database is locked")).toBeVisible();
  broken = false;
  await page.clock.runFor(5000);
  await expect.poll(ids).toHaveLength(100);
  await expect(page.getByText("database is locked")).toHaveCount(0);
  await expect(async () => {
    await page.clock.runFor(200);
    await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
    expect(await ids()).toEqual(downTo(150, 1));
  }).toPass();
  newest = 160;
  await page.clock.runFor(31_000);
  await expect(events.first()).toHaveText("event 160.");
  expect(await ids()).toEqual(downTo(160, 1));
  // more at once than a page has
  newest = 300;
  await page.clock.runFor(31_000);
  await expect(events.first()).toHaveText("event 300.");
  const shown = await ids();
  expect(shown).toEqual(downTo(300, shown.at(-1)!));
});

test("a further page of the activity feed that comes after another filter was picked is dropped", async ({ page }) => {
  const { promise: released, resolve: release } = Promise.withResolvers<void>();
  let late = false;
  await page.route("**/api/activity*", async (route) => {
    const query = new URL(route.request().url()).searchParams;
    const before = Number(query.get("before") ?? 101);
    // the newest 50 are raids, the ones before them cleanups; the filtered list goes on with raids
    const kind = before > 51 || query.has("kinds") ? "raid" : "cleanup";
    if (kind === "cleanup") {
      late = true;
      await released;
    }
    const at = Math.floor(Date.now() / 1000);
    const entries = Array.from({ length: Math.min(50, before - 1) }, (_, i) => ({ id: before - 1 - i, at, kind, login: "vexa", history_id: null, text: `${kind} ${before - 1 - i}.` }));
    return route.fulfill({ json: entries });
  });
  await page.goto("/activity");
  await expect(page.getByText("raid 100.")).toBeVisible();
  await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
  await expect.poll(() => late).toBe(true);
  await page.evaluate(() => scrollTo(0, 0));
  const listed = page.waitForResponse((r) => r.url().includes("kinds="));
  await page.getByRole("button", { name: "All events" }).click();
  await page.getByRole("checkbox", { name: "Cleanup" }).uncheck();
  await listed;
  await expect(page.locator("[aria-busy=false]").getByText("raid 100.")).toBeVisible();
  const answered = page.waitForResponse((r) => r.url().endsWith("?before=51"));
  release();
  await (await answered).finished();
  await nextFrame(page);
  await expect(page.getByText(/^cleanup \d+\.$/)).toHaveCount(0);
});

test.describe("on a touch screen", () => {
  test.use({ hasTouch: true, viewport: { width: 412, height: 915 } });

  test("the activity filter scrolls to its last kind", async ({ page }) => {
    await page.goto("/activity");
    await page.getByRole("button", { name: "All events" }).tap();
    const last = page.getByRole("checkbox").last();
    await last.scrollIntoViewIfNeeded();
    await expect(last).toBeInViewport({ ratio: 0.99 });
  });
});

test("the activity filter hides kinds, also further back, and stays after a reload", async ({ page }) => {
  const at = Math.floor(Date.now() / 1000);
  const all = [
    { id: 4, at, kind: "recording_failed", login: "vexa", history_id: 41, text: "Vexa: recording failed" },
    { id: 3, at, kind: "raid", login: "vexa", history_id: null, text: "Mossy raided Vexa: recording Vexa's stream" },
    { id: 2, at, kind: "cleanup", login: "vexa", history_id: null, text: "Vexa: cleanup moved 1 recording to the trash" },
    { id: 1, at, kind: "raid", login: "vexa", history_id: null, text: "Fern raided Vexa: recording Vexa's stream" },
  ];
  const asked: string[] = [];
  await page.route("**/api/activity*", (route) => {
    const url = new URL(route.request().url());
    asked.push(url.search);
    const kinds = url.searchParams.get("kinds")?.split(",");
    const before = Number(url.searchParams.get("before") ?? Infinity);
    route.fulfill({ json: all.filter((a) => (!kinds || kinds.includes(a.kind)) && a.id < before) });
  });
  await page.goto("/activity");
  await expect(page.getByText("Vexa: cleanup moved 1 recording to the trash")).toBeVisible();
  // a recording that failed is a link away
  const failed = page.getByRole("listitem").filter({ hasText: "Vexa: recording failed" });
  await expect(failed.getByRole("link", { name: "Open recording" })).toHaveAttribute("href", /\/watch\/?\?id=41$/);
  await page.getByRole("button", { name: "All events" }).click();
  await page.getByRole("button", { name: "None" }).click();
  await expect(page.getByText("No activity matches the filter.")).toBeVisible();
  await page.getByRole("checkbox", { name: "Raid" }).check();
  await expect(page.getByText("Mossy raided Vexa: recording Vexa's stream")).toBeVisible();
  await expect(page.getByText("Vexa: cleanup moved 1 recording to the trash")).toBeHidden();
  expect(asked.at(-1)).toBe("?kinds=raid");
  await page.reload();
  await expect(page.getByRole("button", { name: "1 of 29 events" })).toBeVisible();
  await expect(page.getByText("Fern raided Vexa: recording Vexa's stream")).toBeVisible();
  await expect(page.getByText("Vexa: cleanup moved 1 recording to the trash")).toBeHidden();
  expect(asked.every((q) => q === "" || q.startsWith("?kinds=raid"))).toBe(true);
  // the hidden kinds are in the address, and an address that names them wins over what the browser kept
  await expect(page).toHaveURL(/\/activity\?hidden=.*cleanup/);
  await page.goto("/activity?hidden=raid");
  await expect(page.getByRole("button", { name: "28 of 29 events" })).toBeVisible();
  await expect(page.getByText("Vexa: cleanup moved 1 recording to the trash")).toBeVisible();
  await expect(page.getByText("Fern raided Vexa: recording Vexa's stream")).toBeHidden();
});

test("a job under Activity says how far it is, how fast, and what it waits for", async ({ page }) => {
  const encoding = { percent: 42, speed: 3.5, left_secs: 720, bytes: 840 * 2 ** 20, final_bytes: 2 * 2 ** 30 };
  const jobs = [
    job(1, "transcode", { encoding }),
    job(2, "archive", { percent: 37, bytes_per_sec: 112 * 2 ** 20 }),
    job(3, "trim_end", { percent: 41 }),
    job(4, "vod", { state: "queued", queue: "downloads" }),
    job(5, "transcode", { state: "queued" }),
  ];
  await page.route("**/api/jobs", (route) => route.fulfill({ json: jobs }));
  await page.goto("/activity");
  for (const text of ["42% · 3.5×, 12m left", "840.0 MB of ~2.0 GB", "37% · 112.0 MB/s", "41%", "Queued: downloads", "Queued: video files"])
    await expect(page.getByText(text, { exact: true })).toBeVisible();
});

test("on a phone what is wrong with a service or a job can be read in full", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const why = "Kick didn't answer: curl: (28) Failed to connect to kick.com port 443 after 21044 ms: Could not connect to server";
  await answerWith(page, "**/api/settings", { kick_error: why });
  await page.route("**/api/jobs", (route) => route.fulfill({ json: [job(1, "transcribe", { state: "failed", error: why })] }));
  for (const path of ["/settings?section=kick", "/activity"]) {
    await page.goto(path);
    const text = page.getByRole("main").getByText(why).filter({ visible: true });
    await expect(text).toBeVisible();
    expect(await text.evaluate((el) => el.scrollWidth - el.clientWidth), path).toBeLessThanOrEqual(0);
  }
  await page.goto("/settings?section=overview");
  // two lines of it here; the section has the rest
  expect((await page.getByRole("main").getByText(why).filter({ visible: true }).boundingBox())!.width).toBeGreaterThan(250);
});

test("Reset filters puts each page back to all of it", async ({ page }) => {
  seedRecording({ title: "Reset me" });
  const reset = page.getByRole("button", { name: "Reset filters" });
  // the Library: search, a switch and a hidden service, from the address; the trash isn't a filter
  await page.goto("/library?q=nothing+like+it&starred=true&hidden=kick");
  await reset.click();
  await expect(page).toHaveURL(/\/library$/);
  await expect(page.getByRole("textbox", { name: "Search titles and channels" })).toHaveValue("");
  await expect(page.getByText("Reset me")).toBeVisible();
  expect(await page.evaluate(() => localStorage.getItem("library_hidden"))).toBeNull();
  await expect(reset).toBeHidden();
  await page.goto("/library?trash=true");
  await expect(page.getByRole("button", { name: "Empty trash" }).or(page.getByText("The trash is empty."))).toBeVisible();
  await expect(reset).toBeHidden();
  // Activity's event kinds
  await page.goto("/activity?hidden=raid");
  await reset.click();
  await expect(page).toHaveURL(/\/activity$/);
  await expect(reset).toBeHidden();
  // a channel's recordings by status
  await page.goto("/channel?name=vexaplays");
  await page.getByRole("button", { name: /^Recording status/ }).click();
  await page.locator("[popover]:popover-open").getByRole("checkbox", { name: "Done" }).uncheck();
  await page.keyboard.press("Escape");
  await expect(page.getByText("No recordings match the filter.")).toBeVisible();
  await reset.click();
  await expect(page.getByText("Reset me")).toBeVisible();
  await expect(reset).toBeHidden();
});

test("the sidebar says who is logged in, a long name cut short", async ({ page }) => {
  let name = "alice";
  await meAs(page, () => ({ role: "viewer", protected: true, name }));
  await page.goto("/library");
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav.getByText("Logged in as alice (viewer)")).toBeVisible();
  const width = (await nav.boundingBox())!.width;
  name = "a".repeat(60);
  await page.reload();
  const who = nav.getByText(`Logged in as ${name} (viewer)`);
  await expect(who).toBeVisible();
  // only the name is cut: the role stays in view
  const cut = who.getByText(name);
  expect(await cut.evaluate((e) => e.scrollWidth > e.clientWidth && getComputedStyle(e).textOverflow === "ellipsis")).toBe(true);
  expect(await who.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
  await expect(nav.getByRole("button", { name: "Log out" })).toBeVisible();
  expect((await nav.boundingBox())!.width).toBe(width);
});

test("Log out stays in reach on a small screen, however many disks the sidebar shows", async ({ page }) => {
  await meAs(page, { protected: true });
  const disk = (name: string, kind = "download") => ({ kind, folders: [`/mnt/${name}`], recordings: 1e12, trash: 1e9, free: 500 * 2 ** 30, total: 4e12, days_left: 30 });
  await page.route("**/api/storage", (route) => route.fulfill({ json: { disks: [disk("a"), disk("b"), disk("c"), disk("nas", "archive")] } }));
  await page.setViewportSize({ width: 1366, height: 657 });
  await page.goto("/channels");
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav.getByText("500.0 GB free")).toHaveCount(4);
  await expect(nav.getByRole("button", { name: "Log out" })).toBeInViewport({ ratio: 0.99 });
  await expect(nav.getByRole("link", { name: /^Services|need/ })).toBeInViewport({ ratio: 0.99 });
  // a phone held sideways is lower than the navigation itself: it scrolls
  await page.setViewportSize({ width: 844, height: 390 });
  await nav.evaluate((nav) => nav.scrollTo(0, nav.scrollHeight));
  await expect(nav.getByRole("button", { name: "Log out" })).toBeInViewport({ ratio: 0.99 });
});

test("a dialog left with Cancel gives the focus back to the menu that opened it", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  await page.goto("/channels");
  const more = page.getByRole("button", { name: "Actions for Vexa" });
  const dialog = page.getByRole("dialog");
  for (const item of ["Change schedule…", "Remove channel…"]) {
    await more.click();
    await page.getByRole("button", { name: item }).click();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(more).toBeFocused();
  }
});

test("an action that fails in a dialog says so in the dialog, and still does once that is closed", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  await page.route("**/api/channels/vexa", (route) => route.fulfill({ status: 409, body: "No such service" }));
  await page.goto("/channels");
  // there before anything is said in it, or a screen reader may miss that
  await expect(page.locator("#toasts")).toHaveAttribute("aria-live", "polite");
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await page.getByRole("button", { name: "Remove channel…" }).click();
  const dialog = page.getByRole("dialog", { name: "Remove Vexa?" });
  const error = page.getByRole("alert").filter({ hasText: "No such service" });
  // not its box, which grows while it opens
  const height = () => dialog.evaluate((d: HTMLElement) => d.offsetHeight);
  await expect(dialog.getByRole("button", { name: "Remove channel" })).toBeEnabled();
  const before = await height();
  await dialog.getByRole("button", { name: "Remove channel" }).click();
  await expect(dialog.getByRole("alert")).toHaveText("No such service");
  expect(await height()).toBe(before);
  // within reach, as nothing outside an open dialog is
  await error.getByRole("button", { name: "Dismiss" }).click();
  await expect(error).toHaveCount(0);
  await dialog.getByRole("button", { name: "Remove channel" }).click();
  await expect(error).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(error).toBeVisible();
});

test("a dialog asks before a click outside drops what was changed in it", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  await page.goto("/channels");
  const open = async () => {
    await page.getByRole("button", { name: "Actions for Vexa" }).click();
    await page.getByRole("button", { name: "Change schedule…" }).click();
    return page.getByRole("dialog", { name: "Change schedule" });
  };
  // unchanged, it just closes; a click on its own padding doesn't
  let dialog = await open();
  const box = (await dialog.boundingBox())!;
  await page.mouse.click(box.x + 6, box.y + box.height / 2);
  await expect(dialog).toBeVisible();
  await page.mouse.click(8, 8);
  await expect(dialog).toBeHidden();
  // changed, it asks
  dialog = await open();
  await dialog.getByRole("radio", { name: "Next stream" }).click();
  await page.mouse.click(8, 8);
  const ask = page.getByRole("dialog", { name: "Discard your changes?" });
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(ask).toBeHidden();
  await expect(dialog.getByRole("radio", { name: "Next stream" })).toBeChecked();
  // a click outside the question keeps editing too: only the top one closes
  await page.mouse.click(8, 8);
  await expect(ask).toBeVisible();
  await page.mouse.click(8, 8);
  await expect(ask).toBeHidden();
  await expect(dialog).toBeVisible();
  await page.mouse.click(8, 8);
  await ask.getByRole("button", { name: "Discard" }).click();
  await expect(dialog).toBeHidden();
});

test("a service that can't check its channels says so on Now and Channels, on a phone too, but not to a viewer", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await stubChannels(page, schedule("vexa", "Vexa", 1), schedule("yt:UC1", "Tube", 1));
  const connected = { client_id: "id", client_secret_set: true, twitch_account: null, youtube_error: null, kick_error: null };
  await answerWith(page, "**/api/settings", { ...connected, twitch_error: "The Twitch login expired; connect the account again in Settings" });
  const said = page.getByText("Twitch can't be checked, so its streams may be missed. The Twitch login expired; connect the account again in Settings");
  for (const path of ["/", "/channels"]) {
    await page.goto(path);
    await expect(said).toBeVisible();
  }
  await page.getByRole("alert").getByRole("link", { name: "Settings" }).click();
  await expect(page).toHaveURL(/section=twitch/);
  await expect(page.locator("header").getByText("The Twitch login expired")).toBeVisible();

  await meAs(page, { role: "viewer", protected: true });
  await page.goto("/channels");
  await expect(page.getByRole("link", { name: "Vexa" })).toBeVisible();
  await expect(said).toHaveCount(0);
});

test("Now says what to change while the Docker image comes from its old address", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const note = page.getByRole("alert").filter({ hasText: "ghcr.io/ferrichrome/tapedeck" });
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Recently recorded" })).toBeVisible();
  await expect(note).toHaveCount(0);

  await meAs(page, { old_image: true });
  await page.reload();
  await expect(note).toContainText("Tapedeck's Docker image has moved");
  await expect(note).toContainText("image: ghcr.io/ferrichrome/tapedeck:latest");
  await expect(note).toContainText("docker compose pull && docker compose up -d");
  await pickLanguage(page, "de");
  await page.reload();
  await expect(note).toContainText("Tapedecks Docker-Image ist umgezogen");
  // the line to copy fits on a phone
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("Twitch without credentials is no trouble where no channel is on it", async ({ page }) => {
  const without = { client_id: "", client_secret_set: false, twitch_account: null, twitch_error: null, youtube_error: null, kick_error: null };
  await answerWith(page, "**/api/settings", without);
  const channels = [schedule("kick:moss", "Moss", 1)];
  await page.route("**/api/channels", (route) => route.fulfill({ json: channels }));
  await page.goto("/");
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav.getByRole("link", { name: "Services connected" })).toBeVisible();
  await expect(page.getByText("Twitch can't be checked")).toHaveCount(0);
  channels.push(schedule("vexa", "Vexa", 1));
  await page.reload();
  await expect(nav.getByRole("link", { name: "1 service needs attention" })).toBeVisible();
  await expect(page.getByText("Twitch can't be checked, so its streams may be missed. Not set up")).toBeVisible();
});

test("an address without a page says so and leads back", async ({ page }) => {
  for (const path of ["/nowhere", "/library/"]) {
    const answer = (await page.goto(path))!;
    expect(answer.status()).toBe(404);
    // a browser that asked again with either would get it without the page
    expect(answer.headers()).not.toHaveProperty("etag");
    expect(answer.headers()).not.toHaveProperty("last-modified");
    await expect(page.getByText("There is no page at this address.")).toBeVisible();
  }
  await page.locator("main").getByRole("link", { name: "Now" }).click();
  await expect(page.getByRole("heading", { name: "Now", level: 1 })).toBeVisible();
  expect((await page.request.get("/api/nowhere")).headers()["content-type"]).toBeUndefined();
});

test("going back to Now, Channels, a channel or Activity finds the place it was scrolled to", async ({ page }) => {
  const channels = Array.from({ length: 30 }, (_, i) => schedule(`place${i}`, `Place ${i}`, 0));
  await stubChannels(page, ...channels);
  for (let n = 1; n <= 9; n++) seedRecording({ login: "scrollmoss", name: "ScrollMoss", title: `Place source ${n}.` });
  await page.route("**/api/activity*", (route) =>
    route.fulfill({
      json: Array.from({ length: 40 }, (_, i) => ({ id: 100 - i, at: 1_790_000_000, kind: "recording_saved", login: "scrollmoss", history_id: 1, text: `Place ${i}: recording saved` })),
    }),
  );
  await page.route("**/api/jobs", (route) => route.fulfill({ json: [] }));
  await page.setViewportSize({ width: 390, height: 844 });
  const scrolled = () => page.evaluate(() => scrollY);
  const pages: [string, () => Locator][] = [
    ["/", () => page.getByRole("link", { name: /Place source/ }).nth(3)],
    ["/channels", () => page.getByRole("link", { name: "Place 25", exact: true })],
    ["/channel?name=scrollmoss", () => page.getByRole("link", { name: /Place source 3\./ })],
    ["/activity", () => page.getByRole("link", { name: "Watch", exact: true }).nth(30)],
  ];
  for (const [path, link] of pages) {
    await page.goto(path);
    // in the middle of the screen, clear of the bars at its edges
    await expect(link()).toBeAttached();
    await link().evaluate((el) => el.scrollIntoView({ block: "center" }));
    expect(await scrolled()).toBeGreaterThan(300);
    // where it stands on the screen: what still loads above it moves the page, not the link
    const top = () => link().evaluate((el) => Math.round(el.getBoundingClientRect().top));
    const at = await top();
    await link().click();
    await expect(page).not.toHaveURL((url) => url.pathname + url.search === path);
    await page.goBack();
    await expect(link()).toBeInViewport();
    await expect.poll(top, path).toBe(at);
  }
});

test("a server that doesn't answer is told in the reader's words, not the browser's or a proxy's", async ({ page }) => {
  await page.goto("/library");
  await expect(page.getByRole("heading", { name: "Library" })).toBeVisible();
  const said = page.getByText("Can't reach the server. Try again in a moment.");
  await page.route("**/api/history?*", (route) => route.abort());
  await page.getByRole("button", { name: "Starred", exact: true }).click();
  await expect(said).toBeVisible();
  await page.unroute("**/api/history?*");
  await page.route("**/api/history?*", (route) => route.fulfill({ status: 502, contentType: "text/html", body: "<html><h1>502 Bad Gateway</h1></html>" }));
  await page.reload();
  await expect(said).toBeVisible();
  await expect(page.getByText("Bad Gateway")).toHaveCount(0);
});

test("a channel whose planned days are over doesn't look as if it would record", async ({ page }) => {
  const plan = { dates: ["2026-01-05"], weekly: null, monthly: null };
  const planned = schedule("vexa", "Vexa", 1, [], { kind: "planned", plan });
  await stubChannels(page, planned);
  await page.route("**/api/usual", (route) => route.fulfill({ json: { vexa: { weekdays: [1], at: "20:00" } } }));
  await page.goto("/");
  await expect(page.getByText("No planned day soon")).toBeVisible();
  // another schedule of it records when it usually streams
  await stubChannels(page, planned, schedule("vexa", "Vexa", 1));
  await page.reload();
  await expect(page.getByText("Usually Mon around 20:00")).toBeVisible();
});

test("a disk that is full tomorrow says a day, not 1 days", async ({ page }) => {
  await page.route("**/api/storage", async (route) => {
    const response = await route.fetch();
    const { disks } = await response.json();
    await route.fulfill({ response, json: { disks: [{ ...disks[0], free: 30 * 2 ** 30, total: 2 ** 40, days_left: 1.2 }] } });
  });
  await page.goto("/settings");
  await expect(page.getByText("Full in about a day at this rate")).toBeVisible();
  await expect(page.locator("main").getByText("30.0 GB free · full in about a day").first()).toBeVisible();
});
