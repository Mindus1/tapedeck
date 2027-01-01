import { test as base, type BrowserContext, expect, type Locator, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { SHARE_BOXES } from "../../app/_lib/shares";

// this worker's backend (playwright.config.ts starts one for each)
const WORKER = Number(process.env.TEST_PARALLEL_INDEX);
export const dir = join(process.env.TAPEDECK_E2E!, String(WORKER));
// 2:30 of test pattern, 96x54 at 5 fps
const VIDEO_FILE = join(process.cwd(), "tests", "e2e", "video.webm");
const VIDEO = readFileSync(VIDEO_FILE);

export const YOUTUBE = "yt:UCSJ4gkVC6NrvII8umztf0Ow";

const database = () => new DatabaseSync(join(dir, "config", "tapedeck.db"), { timeout: 5000 });

// Nothing outside the test backend: no run depends on Twitch, YouTube or the emote services. Seeded recordings have
// no video of their own, so they all play a short one; Playwright's Chromium plays no H.264, so it is VP9.
async function shield(context: BrowserContext) {
  await context.route((url) => url.hostname !== "127.0.0.1", (route) => route.abort());
  // nor a thumbnail: the backend would start an ffmpeg for each card, and links wait for the connections those hold
  await context.route(/\/api\/history\/\d+\/thumbnail/, (route) => route.fulfill({ status: 404 }));
  await context.route(/\/api\/(history\/\d+|play\/[^/]+)\/media/, (route) => route.fulfill(byteRange(route.request().headers().range)));
}

export const test = base.extend<{ errors: string[]; policy: void; restored: void; visitor: BrowserContext }>({
  baseURL: `http://127.0.0.1:${Number(process.env.E2E_PORT) + WORKER}`,
  context: async ({ context }, provide) => {
    await shield(context);
    await provide(context);
  },
  // The tests of a worker share its backend: the settings, rules, layouts and devices one of them leaves go with it, and
  // the running recordings, which every page shows, and those of a service that isn't built in, which would be one more in
  // every list of services. What the server keeps for itself among the settings stays.
  restored: [
    // oxlint-disable-next-line no-empty-pattern -- Playwright wants a pattern there
    async ({}, provide) => {
      const db = database();
      db.exec("CREATE TEMP TABLE kept AS SELECT * FROM settings");
      await provide();
      db.exec(`BEGIN IMMEDIATE;
        DELETE FROM settings WHERE key NOT IN ('maintained_on', 'push_key', 'eventsub_conduit');
        INSERT OR IGNORE INTO settings SELECT * FROM kept;
        DELETE FROM channel_rules; DELETE FROM now_layouts; DELETE FROM appearances; DELETE FROM push_subscriptions;
        DELETE FROM history WHERE status = 'recording' OR substr(login, 1, instr(login, ':')) NOT IN ('', 'yt:', 'kick:', 'web:');
        DELETE FROM share_items WHERE history_id NOT IN (SELECT id FROM history);
        COMMIT`);
      db.close();
    },
    { auto: true },
  ],
  // A request can still be in flight when a test ends. The context's routes go first: the page's alone would end the
  // video's request under shield's handler.
  page: async ({ page }, provide) => {
    await provide(page);
    await page.context().unrouteAll({ behavior: "ignoreErrors" });
    await page.unrouteAll({ behavior: "ignoreErrors" });
  },
  // someone without an account: a browser of their own, no cookie, kept to the pages' policy as well
  visitor: async ({ browser, baseURL }, provide) => {
    const context = await browser.newContext({ baseURL, viewport: { width: 1920, height: 1080 }, locale: "en-US" });
    await shield(context);
    const refused: string[] = [];
    context.on("console", (m) => m.text().includes("Content Security Policy") && refused.push(m.text()));
    await provide(context);
    await context.close();
    expect(refused).toEqual([]);
  },
  // script errors of the page; blocked images and missing videos don't count
  errors: async ({ page }, provide) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => m.type() === "error" && !m.text().startsWith("Failed to load resource") && errors.push(m.text()));
    await provide(errors);
  },
  // every page keeps to its Content-Security-Policy: a refusal means lib.rs's page_policy misses a source
  policy: [
    async ({ page }, provide) => {
      const refused: string[] = [];
      page.on("console", (m) => m.text().includes("Content Security Policy") && refused.push(m.text()));
      await provide();
      expect(refused).toEqual([]);
    },
    { auto: true },
  ],
});
export { expect };

// The Record dialog, opened by its shortcut: that works once the page has hydrated, which can be just after the
// first paint. `text` is typed into its field.
export async function recordDialog(page: Page, text?: string) {
  const dialog = page.getByRole("dialog", { name: "Record a channel" });
  await expect(async () => {
    await page.keyboard.press("Control+k");
    await expect(dialog).toBeVisible({ timeout: 1000 });
  }).toPass();
  if (text != null) await dialog.getByPlaceholder("Channel, @handle or link").fill(text);
  return dialog;
}

// A recording's page, once its player knows the test video's length.
export async function openPlayer(page: Page, id: number, { query = "", origin = "" } = {}) {
  await page.goto(`${origin}/watch?id=${id}${query}`);
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  const video = page.locator("video").first();
  return {
    video,
    at: () => video.evaluate((v: HTMLVideoElement) => v.currentTime),
    src: () => video.evaluate((v: HTMLVideoElement) => v.src),
    seek: (to: number) => video.evaluate((v: HTMLVideoElement, to) => void (v.currentTime = to), to),
  };
}

// Another tab comes in front of the page's, or goes again.
export const showTab = (page: Page, shown: boolean) =>
  page.evaluate((hidden) => {
    Object.defineProperty(document, "hidden", { value: hidden, configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  }, !shown);

// The menu this button opens.
export async function menuOf(page: Page, name = "More actions") {
  await page.getByRole("button", { name }).click();
  return page.locator("[popover]:popover-open");
}

export async function saveSettings(page: Page) {
  await page.keyboard.press("Control+s");
  await expect(page.getByText("Unsaved changes")).toBeHidden();
}

export async function saveRules(page: Page) {
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect(page.getByText("Rules saved")).toBeVisible();
}

// The server's own answer to `url`, with `change` over it; a function is asked for it each time.
export const answerWith = (page: Page, url: string, change: object | (() => object)) =>
  page.route(url, async (route) => {
    // the name player.spec.ts opens the app at exists only in the browser
    const response = await route.fetch({ url: route.request().url().replace("//nas:", "//127.0.0.1:") });
    await route.fulfill({ response, json: { ...(await response.json()), ...(typeof change === "function" ? change() : change) } });
  });
// a login that is only played has to end somewhere: the login page sends on whoever is logged in
export const meAs = (page: Page, change: object | (() => object)) =>
  answerWith(page, "**/api/auth/me", () => ({
    ...(typeof change === "function" ? change() : change),
    ...(new URL(page.url()).pathname === "/login" && { role: null }),
  }));
export const recordingAs = (page: Page, id: number, change: object | (() => object)) => answerWith(page, `**/api/history/${id}`, change);

// The schedules the pages get, and none of the channels other tests left with recordings only.
export async function stubChannels(page: Page, ...schedules: object[]) {
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [] }));
  await page.route("**/api/channels", (route) => route.fulfill({ json: schedules }));
}
export const schedule = (login: string, display_name: string, recordings: number, twins: string[] = [], more: object = {}) => ({
  login, display_name, profile_image_url: null, kind: "always", quality: "best", plan: null, recording: false, paused: false,
  recordings, bytes: recordings * 2 ** 30, seconds: recordings * 3600, video_seconds: recordings * 3600, twins, ...more,
});

// What a search for channels finds.
export const searchFinds = (page: Page, ...json: object[]) => page.route("**/api/search/channels?*", (route) => route.fulfill({ json }));
export const found = (broadcaster_login: string, display_name = broadcaster_login, more: object = {}) => ({
  broadcaster_login, display_name, is_live: false, thumbnail_url: "", game_name: "", title: "", ...more,
});

// The test backend reaches no site and runs no tool: what Streamlink and yt-dlp say comes from a stub.
export const ADDRESS = "https://example.tv/news";
export const probed = (more: object = {}) => ({
  streamlink: true, ytdlp: true, live: true, finished: false, name: "Example News", title: "Morning show", url: ADDRESS, ...more,
});

export const vod = (id: string, more: object = {}) => ({
  login: "vexaplays", display_name: "VexaPlays", id, link: `https://www.twitch.tv/videos/${id}`, title: `Past stream ${id}`,
  started_at: 1_793_527_200, secs: 3723, thumbnail_url: "", live: false, history_id: null, unfinished: false, ...more,
});

// a job as /jobs lists it
export const job = (id: number, kind: string, more: object = {}) => ({
  id, kind, history_id: id, title: `Job ${id}`, display_name: "VexaPlays", state: "running", progress: 0, total: null, attempts: 0, error: null,
  cost_usd: 0, not_before: 0, updated_at: 0, encoding: null, percent: null, bytes_per_sec: null, queue: "files", ...more,
});

// a week-long link to recording `history` or one of its clips, which shows everything unless `more` says otherwise
export const shareToken = async (page: Page, history: number, clip?: number, more: object = {}) => {
  const data = { items: [{ history, clip }], expires_at: Math.floor(Date.now() / 1000) + 7 * 86400, boxes: SHARE_BOXES, ...more };
  return (await (await page.request.post("/api/shares", { data })).json()).token as string;
};

// where the watch page plays a seeded recording from: its range says which file it is, since a cut replaces it
export const mediaSrc = (id: number) => `/api/history/${id}/media?v=1790000000-1790000600-0`;

// a 1×1 PNG, standing in for a preview sheet
export const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

// the watch page's panel under this heading
export const panelOf = (page: Page, heading: string) => page.locator("section").filter({ has: page.getByRole("heading", { name: heading }) });

// The second click of a button that asks "Confirm?": one that comes at once counts as a double-click's.
export const confirm = (button: Locator) => button.click({ delay: 350 });

// once what the page does about something it was just told is on the screen
export const nextFrame = (page: Page) => page.evaluate(() => new Promise((shown) => requestAnimationFrame(() => setTimeout(shown))));

// A video (the test video) as the backend serves files: in the byte ranges a player asks for, so it can seek.
export function byteRange(range: string | undefined, video = VIDEO, contentType = "video/webm") {
  const [, from, to] = /bytes=(\d+)-(\d*)/.exec(range ?? "") ?? [];
  const [start, end] = [Number(from ?? 0), to ? Math.min(Number(to), video.length - 1) : video.length - 1];
  const headers = { "accept-ranges": "bytes", "content-range": `bytes ${start}-${end}/${video.length}` };
  return { status: from == null ? 200 : 206, contentType, headers, body: video.subarray(start, end + 1) };
}

// The files of the HLS sample: 40 s of VP9.
export const sample = (name: string) => readFileSync(join(process.cwd(), "tests", "e2e", name));

// A setting written straight into the test backend's database.
export function setSetting(key: string, value: string) {
  const db = database();
  db.prepare("INSERT OR REPLACE INTO settings(key, value) VALUES (?, ?)").run(key, value);
  db.close();
}

// A browser logged in with the role's password, or as the single sign-on user `user`.
export async function logIn(context: BrowserContext, role: "admin" | "viewer", user?: string) {
  setSetting("admin_password", "set");
  const token = randomUUID();
  const db = database();
  db.prepare("INSERT INTO sessions(token_hash, role, user, expires_at) VALUES (?, ?, ?, ?)").run(
    createHash("sha256").update(token).digest("base64"), role, user ?? null, Math.floor(Date.now() / 1000) + 3600,
  );
  db.close();
  await context.addCookies([{ name: "session", value: token, domain: "127.0.0.1", path: "/" }]);
}

// The pages in this language from the next load on: it is kept on the server, which the browser's storage gives way to.
export const pickLanguage = (page: Page, language: string) => page.request.put("/api/appearance", { data: { language } });

// What the server keeps of Settings › Appearance, by person.
export function keptAppearance() {
  const db = database();
  const rows = db.prepare("SELECT viewer, settings FROM appearances").all() as { viewer: string; settings: string }[];
  db.close();
  return Object.fromEntries(rows.map((r) => [r.viewer, JSON.parse(r.settings)]));
}

type ChatLine = {
  at: number;
  user: string;
  text: string;
  badges?: string;
  badge?: { url: string; title: string };
  src?: "yt" | "demo";
  kind?: "superchat" | "gift";
  amount?: string;
};

// A saved recording as a finished capture leaves it, written straight into the test backend's database; of VexaPlays on
// Twitch unless `login` and `name` say otherwise. Its chat lines are seconds into the video. The video file itself isn't
// there. `transcodedFrom`: the size before a transcode with hevc_qsv replaced it with a quarter of it, and 1080p60 with
// 1080p30; `previews`: how many preview sheets it has (none are on disk); `trashed`: it is in the trash; `watched`:
// where the admin stopped watching, in seconds of its 600; `starredBy`: whose star it has (`admin`, `viewer`,
// `sso:<sub>` …); `video`: its file is there, the test video as an MP4, and it is as long; `running`: it is still being
// recorded, without a part, so that nothing goes on with it.
export function seedRecording(r: {
  login?: string;
  name?: string;
  title: string;
  chat?: ChatLine[];
  onlyCopy?: boolean;
  transcodedFrom?: number;
  previews?: number;
  trashed?: boolean;
  watched?: number;
  starredBy?: string;
  video?: boolean;
  running?: boolean;
  started?: number;
  categories?: [at: number, name: string][]; // seconds into it
}) {
  const started = r.started ?? 1_790_000_000;
  const { login = "vexaplays", name = "VexaPlays" } = r;
  const file = join(dir, "recordings", name, `${r.title.replace(/\W+/g, "_")}.mp4`);
  mkdirSync(dirname(file), { recursive: true });
  if (r.video) execFileSync("ffmpeg", ["-v", "error", "-y", "-i", VIDEO_FILE, "-c", "copy", file]);
  const lines = (r.chat ?? []).map(({ at, ...m }) => JSON.stringify({ t: (started + at) * 1000, color: "", emotes: "", badges: "", ...m }));
  writeFileSync(file.replace(/\.mp4$/, ".chat.jsonl"), lines.join("\n"));
  const db = database();
  const { lastInsertRowid } = db
    .prepare(
      `INSERT INTO history(login, display_name, started_at, ended_at, status, file, stream_id, title, bytes, source_gone_at,
                           transcoded, transcode_encoder, transcode_args, original_bytes, resolution, original_resolution, previews, deleted_at)
       VALUES (?, ?, ?, ?, 'done', ?, 'v1', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .run(
      login, name, started, started + (r.video ? 150 : 600), file, r.title, r.transcodedFrom ? r.transcodedFrom / 4 : 1000,
      r.onlyCopy ? started + 86400 : null,
      r.transcodedFrom ? 1 : 0, r.transcodedFrom ? "hevc_qsv" : null, r.transcodedFrom ? "-global_quality 30" : null, r.transcodedFrom ?? null,
      r.transcodedFrom ? "1080p30" : null, r.transcodedFrom ? "1080p60" : null, r.previews ?? 0, r.trashed ? started + 3600 : null,
    );
  if (r.running) db.prepare("UPDATE history SET status = 'recording', ended_at = NULL, bytes = NULL WHERE id = ?").run(lastInsertRowid);
  if (r.watched != null)
    db.prepare("INSERT INTO watch_progress(viewer, history_id, position, updated_at) VALUES ('admin', ?, ?, ?)").run(lastInsertRowid, r.watched, started + 7200);
  for (const [at, name] of r.categories ?? [])
    db.prepare("INSERT INTO stream_events(history_id, at, game_name) VALUES (?, ?, ?)").run(lastInsertRowid, started + at, name);
  if (r.starredBy != null) db.prepare("INSERT INTO stars(viewer, history_id) VALUES (?, ?)").run(r.starredBy, lastInsertRowid);
  db.close();
  return Number(lastInsertRowid);
}

// A running recording on its way to being saved: its stream is over, then its file is there.
export function endRecording(id: number, status: "processing" | "done") {
  const db = database();
  db.prepare("UPDATE history SET status = ?, ended_at = started_at + 600, bytes = 1000 WHERE id = ?").run(status, id);
  db.close();
}

// Deletes a recording, a running one too, as the server does with one that turns out to be too short.
export function forgetRecording(id: number) {
  const db = database();
  for (const [table, column] of [["share_items", "history_id"], ["history", "id"]]) db.prepare(`DELETE FROM ${table} WHERE ${column} = ?`).run(id);
  db.close();
}

// Takes a channel's seeded recordings out again: one of a service that isn't installed changes every page's list of services.
export function forgetChannel(login: string) {
  const db = database();
  db.prepare("DELETE FROM history WHERE login = ?").run(login);
  db.close();
}

// Gives every recording a file: most of the tests' never had one, and a folder with more of those than of others passes for one
// whose drive is away.
export function connectDrive() {
  const db = database();
  const files = db.prepare("SELECT file FROM history WHERE file IS NOT NULL").all() as { file: string }[];
  db.close();
  for (const { file } of files.filter(({ file }) => !existsSync(file))) {
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, "");
  }
}

// A clip of a seeded recording, its file the test video; `missing`: its file is gone.
export function seedClip(historyId: number, c: { start: number; end: number; name?: string; missing?: boolean }) {
  const file = join(dir, "recordings", "clips", `clip-${historyId}-${c.start}.webm`);
  mkdirSync(dirname(file), { recursive: true });
  if (!c.missing) writeFileSync(file, VIDEO);
  const db = database();
  const { lastInsertRowid } = db
    .prepare("INSERT INTO clips(history_id, start, end, file, name, created_at) VALUES (?, ?, ?, ?, ?, 0)")
    .run(historyId, c.start, c.end, file, c.name ?? "");
  db.close();
  return Number(lastInsertRowid);
}
