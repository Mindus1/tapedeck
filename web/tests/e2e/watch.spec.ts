// System tests: the watch page beside its player: clips, cuts, bookmarks, chat, highlights, transcript.
import type { Locator, Page } from "@playwright/test";
import {
  confirm, expect, meAs, mediaSrc, menuOf, nextFrame, openPlayer, panelOf, recordDialog, recordingAs, searchFinds, seedClip, seedRecording,
  test,
} from "./fixtures";

test("a recording that isn't there leaves the way back to the Library", async ({ page }) => {
  await page.goto("/watch?id=999999");
  await expect(page.getByRole("main").getByText("Recording not found")).toBeVisible();
  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Library" }).click();
  await expect(page).toHaveURL(/\/library/);
});

test("a clip being cut shows how far it is", async ({ page }) => {
  const id = seedRecording({ title: "Clip source" });
  await recordingAs(page, id, { progress: { step: "clipping", percent: 42 } });
  await page.goto(`/watch?id=${id}`);
  const bar = page.getByRole("progressbar");
  await expect(bar).toHaveText("Cutting the clip 42%");
  await expect(bar).toHaveAttribute("aria-valuenow", "42");
});

test("a clip marked while another one is cut keeps its marks", async ({ page }) => {
  const id = seedRecording({ title: "Two clips" });
  const { promise: cut, resolve: done } = Promise.withResolvers<void>();
  await page.route(`**/api/history/${id}/clips`, async (route) => {
    if (route.request().method() === "GET") return route.fallback();
    await cut;
    return route.fulfill({ json: { id: 1 } });
  });
  const { seek } = await openPlayer(page, id);
  const slider = page.getByRole("slider", { name: "Seek" });
  const mark = async (from: number, to: number) => {
    for (const [at, name] of [[from, "Start here"], [to, "End here"]] as const) {
      await seek(at);
      await expect(slider).toHaveAttribute("aria-valuenow", String(at));
      await page.getByRole("button", { name }).click();
    }
  };
  await mark(10, 20);
  await page.getByRole("button", { name: "Save clip" }).click();
  await expect(page.getByText("Cutting the clip 0%")).toBeVisible();
  await mark(50, 70);
  done();
  await expect(page.getByText("Clip saved")).toBeVisible();
  await expect(page.getByText("0:50 – 1:10")).toBeVisible();
});

test("a clip gets a name, plays in a dialog and is renamed", async ({ page }) => {
  const id = seedRecording({ title: "Named clips source" });
  const clipId = seedClip(id, { start: 30, end: 45 });
  const goneId = seedClip(id, { start: 60, end: 70, name: "Gone one", missing: true });
  // the test video can't be cut: the request is caught and answered as the server would
  let sent: unknown = null;
  await page.route(`**/api/history/${id}/clips`, (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    sent = route.request().postDataJSON();
    return route.fulfill({ json: { file: "cut.mp4" } });
  });
  const { video, seek } = await openPlayer(page, id);

  await page.getByRole("button", { name: "Start here" }).click();
  await seek(20);
  await expect(page.getByRole("button", { name: "End here" })).toBeEnabled();
  await page.getByRole("button", { name: "End here" }).click();
  // Enter in the name saves it, as Save clip does
  await page.getByRole("textbox", { name: "Clip name" }).fill("First goal");
  await page.getByRole("textbox", { name: "Clip name" }).press("Enter");
  await expect.poll(() => sent).toEqual({ start: 0, end: 20, name: "First goal" });
  await expect(page.getByRole("textbox", { name: "Clip name" })).toHaveCount(0);

  const list = panelOf(page, "Clips");
  const unnamed = list.getByRole("button", { name: /^0:30 – 0:45/ });
  await expect(unnamed).toContainText("15s");
  const gone = list.getByRole("button", { name: /^Gone one/ });
  await expect(gone).toContainText("1:00 – 1:10 · 10s · File missing");
  await expect(gone).toBeDisabled();

  // renamed in place: Escape and Cancel keep the name, Enter saves the new one; Rename has the focus back after each
  const row = list.getByRole("listitem").filter({ hasText: "0:30 – 0:45" });
  const rename = row.getByRole("button", { name: "Rename" });
  await rename.click();
  await list.getByRole("textbox", { name: "Clip name" }).fill("Not this");
  await page.keyboard.press("Escape");
  await expect(unnamed).toBeVisible();
  await expect(rename).toBeFocused();
  await rename.click();
  await list.getByRole("textbox", { name: "Clip name" }).fill("Not this either");
  await list.getByRole("button", { name: "Cancel" }).click();
  await expect(unnamed).toBeVisible();
  await expect(rename).toBeFocused();
  await rename.click();
  await list.getByRole("textbox", { name: "Clip name" }).fill("Big save");
  await page.keyboard.press("Enter");
  const named = list.getByRole("button", { name: /^Big save/ });
  await expect(named).toContainText("0:30 – 0:45 · 15s");
  await expect(rename).toBeFocused();
  await page.reload();
  await expect(named).toBeVisible();

  // it plays in a dialog, the recording paused behind it, and the address says which
  await video.evaluate((v: HTMLVideoElement) => v.play());
  await named.click();
  const dialog = page.getByRole("dialog", { name: "Big save" });
  await expect(dialog.locator("video")).toHaveAttribute("src", new RegExp(`/clips/${clipId}/file$`));
  await expect(page).toHaveURL(new RegExp(`[?&]clip=${clipId}`));
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
  // the player has the focus, so Space pauses the clip rather than pressing Close
  const clipVideo = dialog.locator("video");
  await expect.poll(() => clipVideo.evaluate((v: HTMLVideoElement) => v.paused)).toBe(false);
  await page.keyboard.press(" ");
  await expect.poll(() => clipVideo.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Close" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page).not.toHaveURL(/clip=/);

  await page.goto(`/watch?id=${id}&clip=${clipId}`);
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  // a clip of another recording, or one without its file, opens nothing
  for (const other of [clipId + 1000, goneId]) {
    await page.goto(`/watch?id=${id}&clip=${other}`);
    await expect(named).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }

  // a viewer plays clips too, but doesn't rename them
  await meAs(page, { role: "viewer" });
  await page.goto(`/watch?id=${id}`);
  await expect(named).toBeVisible();
  await expect(list.getByRole("button", { name: "Rename" })).toHaveCount(0);
  await expect(list.getByRole("button", { name: "Delete" })).toHaveCount(0);
  await named.click();
  await expect(dialog.locator("video")).toHaveAttribute("src", new RegExp(`/clips/${clipId}/file$`));

  // a file the browser can't decode says so in place of the player
  await page.keyboard.press("Escape");
  await page.route(`**/api/clips/${clipId}/file`, (route) => route.fulfill({ contentType: "video/mp4", body: "not a video" }));
  await named.click();
  await expect(dialog).toContainText("This file can't be played in the browser.");
});

test("a clip is deleted with a second click, as its file goes for good", async ({ page }) => {
  const id = seedRecording({ title: "Clip to delete" });
  const clip = seedClip(id, { start: 10, end: 25, name: "Keep me a moment" });
  await page.goto(`/watch?id=${id}`);
  const row = panelOf(page, "Clips").getByRole("listitem");
  await row.getByRole("button", { name: "Delete" }).click();
  await expect(row.getByRole("button", { name: "Confirm?" })).toBeVisible();
  expect((await page.request.get(`/api/clips/${clip}/file`)).status()).toBe(200);
  await confirm(row.getByRole("button", { name: "Confirm?" }));
  await expect(row).toHaveCount(0);
});

test("a clip's row keeps its buttons in on a phone, in German too", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  const id = seedRecording({ title: "Clips on a phone" });
  seedClip(id, { start: 30, end: 45, name: "Kleiner Clip" });
  await page.goto(`/watch?id=${id}`);
  const row = page.getByRole("listitem").filter({ hasText: "Kleiner Clip" });
  const buttons = row.getByRole("button", { name: /^(Umbenennen|Teilen|Löschen)/ }).or(row.getByRole("link", { name: "Herunterladen" }));
  await expect(buttons).toHaveCount(4);
  // all at once: the page may still move between two readings
  const boxes = await row.or(buttons).evaluateAll((all) => all.map((el) => el.getBoundingClientRect().toJSON() as DOMRect));
  const [edge, ...inside] = boxes;
  for (const box of inside) {
    expect(box.left).toBeGreaterThanOrEqual(edge.left);
    expect(box.right).toBeLessThanOrEqual(edge.right);
    expect(box.top).toBe(inside[0].top);
  }
});

// the recording's own file instead of the test video every other one plays
const playOwnFile = (page: Page, id: number) => page.route(`**/api/history/${id}/media*`, (route) => route.continue());

// opens the watch page's menu with the player at `at` seconds, once no job keeps the recording busy
async function cutMenu(page: Page, at: number) {
  await expect(page.getByRole("slider", { name: "Seek" })).not.toHaveAttribute("aria-valuemax", "0");
  await page.locator("video").first().evaluate((v: HTMLVideoElement, to) => (v.currentTime = to), at);
  await page.getByRole("button", { name: "More actions" }).click();
}

test("the start of a recording is trimmed from the watch page", async ({ page }) => {
  test.slow();
  const id = seedRecording({ title: "Trimmed start", video: true });
  seedClip(id, { start: 10, end: 25 });
  await playOwnFile(page, id);
  // a moment in the old file: the new one doesn't start there
  const { at } = await openPlayer(page, id, { query: "&t=100" });
  const seek = page.getByRole("slider", { name: "Seek" });
  const clips = panelOf(page, "Clips");
  await expect(clips).toContainText("0:10 – 0:25");

  // under 10 s before it or after it
  await cutMenu(page, 9);
  const why = "Both sides of a cut must be at least 10 seconds long";
  for (const name of ["Trim start to 0:09…", "Trim end from 0:09…", "Split at 0:09…"]) {
    await expect(page.getByRole("button", { name })).toBeDisabled();
    await expect(page.getByRole("button", { name })).toHaveAccessibleDescription(why);
  }
  // said once for the three, and the keyboard gets there: pressing one does nothing
  await expect(page.getByText(why)).toBeVisible();
  const split = page.getByRole("button", { name: "Split at 0:09…" });
  await split.focus();
  await expect(split).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(split).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await cutMenu(page, 145);
  await expect(page.getByRole("button", { name: "Split at 2:25…" })).toBeDisabled();
  await page.keyboard.press("Escape");

  await cutMenu(page, 40);
  await page.getByRole("button", { name: "Trim start to 0:40…" }).click();
  const dialog = page.getByRole("dialog", { name: "Trim start to 0:40" });
  await expect(dialog).toContainText("Removes the first 40s for good. This can't be undone.");
  const sent = page.waitForRequest(`**/api/history/${id}/trim`);
  await dialog.getByRole("button", { name: "Trim start" }).click();
  expect((await sent).postDataJSON()).toEqual({ side: "start", at: 40 });
  await expect(dialog).toHaveCount(0);

  await expect(seek).toHaveAttribute("aria-valuemax", "110", { timeout: 30_000 });
  await expect(page.locator("video").first()).toHaveAttribute("src", /\?v=1790000040-1790000150-0$/);
  await expect(page.getByText(/ · 1m 50s/).first()).toBeVisible();
  // where it was left, 40 s earlier, not at ?t=
  await expect.poll(at).toBeLessThan(1);
  // its clip is from before the video's new start: its length, no range, and it still plays
  const clip = clips.getByRole("listitem");
  await expect(clip).toContainText("15s");
  await expect(clip).not.toContainText(/\d:\d|-/);
  await clip.getByRole("button", { name: /^15s/ }).click();
  await expect(page.getByRole("dialog", { name: "15s" }).locator("video")).toBeVisible();
});

test("a cut goes by the file's length where it is shorter than the recording's", async ({ page }) => {
  // 10 minutes by the tables, 2:30 of video
  const id = seedRecording({ title: "Shorter than it says" });
  await page.goto(`/watch?id=${id}`);
  await cutMenu(page, 145);
  await expect(page.getByRole("button", { name: "Split at 2:25…" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await cutMenu(page, 60);
  await page.getByRole("button", { name: "Trim end from 1:00…" }).click();
  await expect(page.getByRole("dialog", { name: "Trim end from 1:00" })).toContainText("Removes the last 1m 30s for good.");
});

test("a recording is split in two", async ({ page }) => {
  test.slow();
  const id = seedRecording({ login: "splitter", name: "Splitter", title: "Split evening", video: true });
  await playOwnFile(page, id);
  await page.goto(`/watch?id=${id}`);
  await cutMenu(page, 60);
  await page.getByRole("button", { name: "Split at 1:00…" }).click();
  const dialog = page.getByRole("dialog", { name: "Split at 1:00" });
  await expect(dialog).toContainText("Makes two recordings: 1m and 1m 30s.");
  await dialog.getByRole("button", { name: "Split" }).click();
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "60", { timeout: 30_000 });
  await expect(page).toHaveURL(`/watch?id=${id}`);
  await page.goto("/library?q=Split+evening");
  await expect(page.getByRole("main").getByRole("link", { name: /Split evening/ })).toHaveCount(2);
});

test("a recording being cut shows how far it is, keeps playing the old file and can't be cut again", async ({ page }) => {
  const id = seedRecording({ title: "Cut in progress" });
  let cut = {};
  await recordingAs(page, id, () => cut);
  await page.goto(`/watch?id=${id}`);
  const video = page.locator("video").first();
  await expect(video).toHaveAttribute("src", mediaSrc(id));
  // the tables are cut before the file is swapped
  cut = { started_at: 1_790_000_100, progress: { step: "trimming", percent: 42 } };
  await page.getByRole("button", { name: "Star", exact: true }).click(); // an action reloads the page's data
  await expect(page.getByText("Cutting 42%")).toBeVisible();
  await expect(video).toHaveAttribute("src", mediaSrc(id));
  await cutMenu(page, 60);
  await expect(page.getByRole("button", { name: "Split at 1:00…" })).toBeDisabled();
  await page.keyboard.press("Escape");
  // a swap that waits to be tried again, its job no longer among those /jobs lists
  cut = { started_at: 1_790_000_100, cut_pending: true };
  await page.getByRole("button", { name: "Starred", exact: true }).click();
  await expect(page.getByText("Cutting 42%")).toHaveCount(0);
  await expect(video).toHaveAttribute("src", mediaSrc(id));
  await cutMenu(page, 60);
  await expect(page.getByRole("button", { name: "Split at 1:00…" })).toBeDisabled();
});

test("a moment gets a bookmark with a note, shows on the seek bar and survives a reload", async ({ page }) => {
  const id = seedRecording({ title: "Bookmarked stream" });
  const { video, seek } = await openPlayer(page, id);
  const list = panelOf(page, "Bookmarks");
  await expect(list).toHaveCount(0);
  await seek(42);

  // Escape drops a draft, and the panel with it
  await page.keyboard.press("b");
  const note = list.getByRole("textbox", { name: "Bookmark note" });
  await expect(note).toBeFocused();
  await page.keyboard.press("x");
  await page.keyboard.press("Escape");
  await expect(list).toHaveCount(0);
  // the focus doesn't go with the panel
  await expect(page.locator("[data-player]")).toBeFocused();

  // what is typed into the note stays there: Space doesn't play, f doesn't go fullscreen, t doesn't open theater mode
  await page.keyboard.press("b");
  await expect(note).toHaveValue("");
  await page.keyboard.type("boss fight");
  await expect(note).toHaveValue("boss fight");
  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
  expect(await page.evaluate(() => document.fullscreenElement)).toBeNull();
  await expect(page.locator("[data-theater]")).toHaveCount(0);
  await page.keyboard.press("Enter");
  const row = list.getByRole("button", { name: /^0:42.*boss fight/ });
  await expect(row).toHaveText("0:42boss fight");
  await expect(note).toHaveCount(0);
  await expect(page.locator("[data-bookmark]")).toHaveCount(1);

  await page.reload();
  await expect(row).toBeVisible();
  await expect(page.locator("[data-bookmark]")).toHaveCount(1);
  // a click plays from there
  await seek(0);
  await row.click();
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => !v.paused && v.currentTime >= 42)).toBe(true);
  await expect(row).toHaveAttribute("aria-current", "true");
  await video.evaluate((v: HTMLVideoElement) => v.pause());

  // the note is edited in place; Edit has the focus back afterwards
  const edit = list.getByRole("button", { name: "Edit note" });
  await edit.click();
  await expect(note).toHaveValue("boss fight");
  await note.fill("boss");
  await note.press("Enter");
  await expect(list.getByRole("button", { name: /^0:42.*boss/ })).toHaveText("0:42boss");
  await expect(edit).toBeFocused();

  await list.getByRole("button", { name: "Delete bookmark" }).click();
  await expect(list).toHaveCount(0);
  await expect(page.locator("[data-bookmark]")).toHaveCount(0);
  await expect(page.locator("[data-player]")).toBeFocused();

  // a second one at the same moment keeps the first as it stands, and is typed into next
  await page.keyboard.press("b");
  await page.keyboard.type("one");
  await note.blur();
  await page.keyboard.press("b");
  await expect(list.getByRole("button", { name: /^\d.*one/ })).toBeVisible();
  await expect(note).toHaveValue("");
  await expect(note).toBeFocused();
});

test("a recording of a service without chat has no chat panel", async ({ page }) => {
  for (const login of ["zx:anna", "web:concerts"]) {
    const id = seedRecording({ login, name: "Anna", title: "Nobody chats here" });
    await page.goto(`/watch?id=${id}`);
    await expect(page.getByRole("heading", { name: "Nobody chats here" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "Chat replay" })).toHaveCount(0);
  }
});

test("a viewer bookmarks too, and B in theater mode does it without a note", async ({ page }) => {
  const id = seedRecording({ title: "Theater bookmarks" });
  await meAs(page, { role: "viewer", protected: true });
  const { seek } = await openPlayer(page, id);
  await seek(75);
  await page.keyboard.press("t");
  await expect(page.locator("[data-theater]")).toBeVisible();
  // what is said over the picture has its place before it comes, for screen readers
  const said = page.locator("[data-player]").getByRole("status");
  await expect(said).toHaveText("");
  await page.keyboard.press("b");
  await expect(said).toHaveText("Bookmark added");
  await expect(page.locator("[data-bookmark]")).toHaveCount(1);
  await page.keyboard.press("Escape");
  const list = panelOf(page, "Bookmarks");
  await expect(list.getByRole("button", { name: /No note/ })).toHaveText("1:15No note");
  await expect(list.getByRole("textbox")).toHaveCount(0);
  await expect(list.getByRole("button", { name: "Edit note" })).toBeVisible();
  await expect(list.getByRole("button", { name: "Delete bookmark" })).toBeVisible();
});

test("a running recording's last chapter and title stay highlighted past the time the page asked for them", async ({ page }) => {
  const id = seedRecording({ title: "Still running" });
  // the server cuts the last one at the time it answers, and playback goes on past that
  const cut = [{ start: 0, end: 1, title: "Just Chatting" }, { start: 1, end: 2, title: "Valheim" }];
  await recordingAs(page, id, { ended_at: null, chapters: cut, titles: cut });
  await page.goto(`/watch?id=${id}&t=5`);
  for (const name of ["Chapters", "Titles"]) {
    const list = page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
    await expect(list.getByRole("button")).toHaveText(["0:00Just Chatting", "0:01Valheim"]);
    await expect(list.getByRole("button", { name: /Valheim/ })).toHaveAttribute("aria-current", "true");
  }
});

test("hovering the viewers graph shows the count and the time in the video", async ({ page }) => {
  const id = seedRecording({ title: "Viewers source" });
  // the graph runs along the stream's 10 minutes; the video leaves out the unfilled gap before 5:00
  const gaps = [{ from: 100, to: 200, cause: "interrupted", filled: false, at: 100 }];
  await recordingAs(page, id, { viewers: [[0, 10], [300, 1234], [600, 20]], gaps });
  await page.goto(`/watch?id=${id}`);
  const graph = page.getByRole("img", { name: "Viewers over the stream" });
  await graph.hover();
  await expect(page.getByText("1,234 viewers · 3:20")).toBeVisible();
  // within the gap: no count was taken there, so the time where the video cuts and what the gap was
  const box = (await graph.boundingBox())!;
  await graph.hover({ position: { x: box.width * 0.25, y: box.height / 2 } });
  await expect(page.getByText("Capture interrupted · 1m 40s")).toBeVisible();
  await expect(page.locator("p", { hasText: /^1:40$/ })).toBeVisible();
});

test("a recording's highlights are listed, jumped between and marked as a clip", async ({ page }) => {
  const id = seedRecording({ title: "Highlights source", chat: [{ at: 60, user: "moss_beard", text: "what a save" }] });
  const highlights = [{ at: 45, from: 60, to: 70, strength: 4 }, { at: 100, from: 115, to: 125, strength: 3 }];
  await page.route(`**/api/history/${id}/heatmap`, (route) => route.fulfill({ json: { bucket: 30, counts: [1, 2, 9, 8, 3], paid: [], highlights } }));
  const { at } = await openPlayer(page, id);
  const list = panelOf(page, "Highlights");
  await expect(list.getByRole("button", { name: /busier/ })).toHaveText(["0:45Chat 4× busier", "1:40Chat 3× busier"]);
  // without preview sheets a row has no frame
  await expect(list.locator("[style*=background-image]")).toHaveCount(0);
  // of the seek bar's five chat bars, the three a burst reaches into are in the accent color: 1:00–1:10 lies in the
  // third, 1:55–2:05 in the fourth and fifth
  const bars = page.getByRole("slider", { name: "Seek" }).locator("[aria-hidden] > span");
  await expect(bars).toHaveCount(5);
  await expect(bars.and(page.locator(".bg-accent"))).toHaveCount(3);

  await page.keyboard.press("h");
  await expect.poll(at).toBeCloseTo(45, 0);
  await expect(list.getByRole("button", { name: /4× busier/ })).toHaveAttribute("aria-current", "true");
  await page.keyboard.press("h");
  await expect.poll(at).toBeCloseTo(100, 0);
  await page.keyboard.press("Shift+H");
  await expect.poll(at).toBeCloseTo(45, 0);
  await list.getByRole("button", { name: /3× busier/ }).click();
  await expect.poll(at).toBeGreaterThanOrEqual(100);

  // into the clip bar: from where the highlight starts to a little after its burst
  await list.getByRole("button", { name: "Mark as clip" }).first().click();
  await expect(page.getByText("0:45 – 1:15 · 30s")).toBeVisible();
  await expect.poll(at).toBeLessThan(100);
  await page.keyboard.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toContainText("Next highlight");
});

test("a looping clip lets a seek past its end through, to make it longer", async ({ page }) => {
  const id = seedRecording({ title: "Looped clip" });
  const { video, seek } = await openPlayer(page, id);
  const seekTo = async (to: number) => {
    await seek(to);
    await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuenow", String(to));
  };
  await seekTo(10);
  await page.keyboard.press("a");
  await seekTo(12);
  await page.keyboard.press("a");
  // it loops: the time steps back twice (looked at now and then, a clip of 2 s can seem to stand still)
  const looped = video.evaluate(
    (v: HTMLVideoElement) =>
      new Promise<void>((done) => {
        let [last, back] = [v.currentTime, 0];
        v.addEventListener("timeupdate", () => {
          if (v.currentTime < last && ++back === 2) done();
          last = v.currentTime;
        });
      }),
  );
  await page.keyboard.press("k");
  await looped;
  await page.keyboard.press("k");
  await seekTo(30);
  await page.getByRole("button", { name: "End here" }).click();
  await expect(page.getByText("0:10 – 0:30")).toBeVisible();
});

test("highlights show the frame they start on once the recording has preview sheets, and viewers can't clip them", async ({ page }) => {
  const id = seedRecording({ title: "Highlights with frames", previews: 1 });
  const highlights = [{ at: 45, from: 60, to: 70, strength: 4 }];
  await page.route(`**/api/history/${id}/heatmap`, (route) => route.fulfill({ json: { bucket: 30, counts: [1, 2, 9], paid: [], highlights } }));
  await meAs(page, { role: "viewer" });
  await page.goto(`/watch?id=${id}`);
  const list = panelOf(page, "Highlights");
  await expect(list.getByRole("button", { name: /4× busier/ })).toBeVisible();
  // the frame at 0:45: the fifth of its sheet's first row
  await expect(list.locator("[style*=background-image]")).toHaveAttribute("style", /background-position: 44\.4\d*% 0%/);
  await expect(list.getByRole("button", { name: "Mark as clip" })).toHaveCount(0);
});

test("after a jump the chat replay shows what was said before, however long ago", async ({ page }) => {
  const id = seedRecording({
    title: "Quiet chat source",
    chat: [
      { at: 10, user: "moss_beard", text: "early one" },
      { at: 50, user: "quietwolf", text: "later one" },
    ],
  });
  await openPlayer(page, id);
  const chat = panelOf(page, "Chat replay");
  await page.keyboard.press("8"); // 2:00, over a minute after the last message
  await expect(chat.getByText("early one")).toBeVisible();
  await expect(chat.getByText("later one")).toBeVisible();
  await page.keyboard.press("Home");
  await expect(chat.getByText("No chat at this point")).toBeVisible();
});

test("a running recording's chat is read again only where it still grows", async ({ page }) => {
  await page.clock.install();
  const id = seedRecording({ title: "Chat still running", chat: [{ at: 2, user: "moss_beard", text: "hello there" }] });
  await page.route("**/live.m3u8*", () => {});
  let read = 0;
  page.on("request", (request) => new URL(request.url()).pathname === `/api/history/${id}/chat` && read++);
  await recordingAs(page, id, { status: "recording", ended_at: null });
  await page.goto(`/watch?id=${id}`);
  await expect(panelOf(page, "Chat").getByText("No chat at this point")).toBeVisible();
  for (const [length, again] of [[3600, false], [60, true]] as const) {
    await page.locator("video").evaluate((v, length) => void Object.defineProperty(v, "duration", { value: length, configurable: true }), length);
    read = 0;
    await page.clock.runFor(11_000);
    // give what was asked for the time to arrive here
    await nextFrame(page);
    expect(read > 0, `${length} s of video so far`).toBe(again);
  }
});

test("the chat shows each platform's own badges, and names those without a picture", async ({ page }) => {
  const id = seedRecording({
    title: "Badge source",
    chat: [
      { at: 0, user: "moss_beard", text: "one", badges: "subscriber/12,premium/1" },
      { at: 0.1, user: "quietwolf", text: "two", badges: "moderator/1,constructor/1" },
      { at: 0.2, user: "gone_pic", text: "three", badges: "vip/1" },
      { at: 0.3, user: "@member", text: "four", src: "yt", badges: "moderator/1,member/1", badge: { url: "https://yt3.ggpht.com/m=s32", title: "Member (1 year)" } },
      { at: 0.4, user: "@before", text: "five", src: "yt", badges: "member/1" },
    ],
  });
  const picture = (name: string, title: string) => ({ url: `https://static-cdn.jtvnw.net/badges/v1/${name}/2`, title });
  await page.route(`**/api/history/${id}/chat/badges`, (route) =>
    route.fulfill({
      json: {
        "subscriber/12": picture("sub", "1-Year Subscriber"),
        "premium/1": picture("prime", "Prime Gaming"),
        "vip/1": picture("gone", "VIP"),
      },
    }),
  );
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="36" height="36"><rect width="36" height="36" rx="6" fill="#9147ff"/></svg>';
  await page.route(/static-cdn\.jtvnw\.net\/badges\/v1\/(sub|prime)|yt3\.ggpht\.com/, (route) => route.fulfill({ contentType: "image/svg+xml", body: svg }));
  await page.goto(`/watch?id=${id}&t=2`);
  const line = (text: string) => page.getByRole("listitem").filter({ hasText: `: ${text}` });
  await expect(line("one").getByRole("img")).toHaveCount(2);
  await expect(line("one").getByRole("img", { name: "1-Year Subscriber" })).toBeVisible();
  // Twitch's without a picture, or whose picture doesn't load, keep their label
  await expect(line("two")).toContainText("Mod");
  await expect(line("three")).toContainText("VIP");
  await expect(line("three").getByRole("img")).toHaveCount(0);
  // YouTube's have Tapedeck's icons, and a member the channel's picture if it was saved with the message
  await expect(line("four")).toContainText("Moderator");
  await expect(line("four").getByRole("img", { name: "Member (1 year)" })).toBeVisible();
  await expect(line("five")).toContainText("Member");
});

test("a chat full of badges doesn't make the page longer, nor do the messages a search finds", async ({ page }) => {
  // YouTube's have an icon, and its name only for screen readers
  const chat = Array.from({ length: 300 }, (_, i) => ({ at: i / 2, user: `@viewer_${i % 40}`, text: `line ${i}`, src: "yt" as const, badges: "moderator/1" }));
  const id = seedRecording({ title: "Badges all over", chat });
  await openPlayer(page, id, { query: "&t=140" });
  const panel = panelOf(page, "Chat replay");
  const lines = panel.getByRole("listitem");
  // past the page's end, the sidebar would leave the window
  const sidebarStays = async () => {
    await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
    await nextFrame(page);
    expect((await page.getByRole("navigation", { name: "Main" }).boundingBox())!.y).toBe(0);
  };
  await expect(lines).toHaveCount(150);
  await sidebarStays();
  await panel.getByRole("button", { name: "Search the chat" }).click();
  await panel.getByPlaceholder("Search what was written").fill("line");
  await expect(lines.first()).toContainText("line 0");
  await sidebarStays();
});

test("two messages of one person in the same second stay two as the chat goes on", async ({ page }) => {
  const chat = Array.from({ length: 300 }, (_, i) => ({ at: i / 2, user: `viewer_${i % 40}`, text: `line ${i}` }));
  const twice = ["first of two", "second of two"].map((text) => ({ at: 60, user: "oslo", text }));
  const id = seedRecording({ login: "kick:oslo", name: "oslo", title: "Twice a second", chat: [...chat.slice(0, 121), ...twice, ...chat.slice(121)] });
  const { seek } = await openPlayer(page, id, { query: "&t=62" });
  const lines = panelOf(page, "Chat replay").getByRole("listitem");
  await expect(lines.filter({ hasText: "of two" })).toHaveCount(2);
  // the list is full: each message that comes pushes one out at its top
  for (const at of [90, 95, 100, 105]) {
    await seek(at);
    await expect(lines.last()).toContainText(`line ${at * 2}`);
    await expect(lines.filter({ hasText: "of two" })).toHaveCount(2);
    await expect(lines).toHaveCount(150);
  }
});

test("the chat stays where it was scrolled to, and follows again at its end or after a jump", async ({ page }) => {
  const chat = Array.from({ length: 300 }, (_, i) => ({ at: i / 2, user: `viewer_${i % 40}`, text: `line ${i}` }));
  const id = seedRecording({ title: "Reading back", chat });
  const { seek } = await openPlayer(page, id, { query: "&t=60" });
  const lines = panelOf(page, "Chat replay").getByRole("listitem");
  await expect(lines.last()).toContainText("line 120");
  await expect(lines.last()).toBeInViewport();
  // the page hears of a scroll with the next frame
  const scrollTo = async (line: Locator) => {
    await line.scrollIntoViewIfNeeded();
    await nextFrame(page);
  };
  const above = lines.filter({ hasText: "line 80" });
  await scrollTo(above);
  await expect(lines.last()).not.toBeInViewport();
  await seek(62);
  await expect(lines.last()).toContainText("line 124");
  await expect(above).toBeInViewport();
  await expect(lines.last()).not.toBeInViewport();
  // back at its end it goes on
  await scrollTo(lines.last());
  await seek(64);
  await expect(lines.last()).toContainText("line 128");
  await expect(lines.last()).toBeInViewport();
  // scrolled up again, then to another spot of the video
  await scrollTo(above);
  await expect(lines.last()).not.toBeInViewport();
  await seek(110);
  await expect(lines.last()).toContainText("line 220");
  await expect(lines.last()).toBeInViewport();
});

test("with the focus in the chat the keys that scroll it leave the video alone", async ({ page }) => {
  const chat = Array.from({ length: 200 }, (_, i) => ({ at: i / 2, user: `viewer_${i % 40}`, text: `line ${i}` }));
  const id = seedRecording({ title: "Chat by keyboard", chat });
  const { at } = await openPlayer(page, id, { query: "&t=60" });
  const panel = panelOf(page, "Chat replay");
  const lines = panel.getByRole("listitem");
  await expect(lines.last()).toBeInViewport();
  await panel.getByRole("button", { name: "Search the chat" }).focus();
  await page.keyboard.press("Tab");
  await expect(panel.locator("ol")).toBeFocused();
  for (const key of ["ArrowUp", "Home"]) await page.keyboard.press(key);
  await expect(lines.first()).toBeInViewport();
  expect(await at()).toBeCloseTo(60, 0);
  // what doesn't scroll it is still the player's
  await page.keyboard.press("ArrowRight");
  await expect.poll(at).toBeCloseTo(65, 0);
});

test("a recording opened from another one's page starts without the clip marked there", async ({ page }) => {
  const first = seedRecording({ title: "Clip left behind" });
  const second = seedRecording({ title: "Opened from the first" });
  await page.request.post(`/api/history/${second}/bookmarks`, { data: { at: 42, note: "Secret passage" } });
  await searchFinds(page);
  await page.goto(`/watch?id=${first}`);
  await page.getByRole("button", { name: "Start here" }).click();
  await expect(page.getByRole("textbox", { name: "Clip name" })).toBeVisible();

  const dialog = await recordDialog(page, "passage");
  await dialog.getByRole("link", { name: /Secret passage/ }).click();
  await expect(page).toHaveURL(`/watch?id=${second}`);
  await expect(page.getByRole("heading", { name: "Opened from the first" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Start here" })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Clip name" })).toHaveCount(0);
});

test("a link's t=0 starts at the beginning, not where it was left", async ({ page }) => {
  const id = seedRecording({ title: "Resume or not", watched: 100 });
  const { at } = await openPlayer(page, id);
  await expect.poll(at).toBeGreaterThanOrEqual(100);
  await openPlayer(page, id, { query: "&t=0" });
  expect(await at()).toBe(0);
});

test("a recording's chat is searched from its panel, by text or by name, and the replay comes back", async ({ page }) => {
  const id = seedRecording({
    title: "Chat panel search",
    chat: [
      { at: 5, user: "moss_beard", text: "hello there" },
      { at: 20, user: "quietwolf", text: "what a save" },
    ],
  });
  await page.goto(`/watch?id=${id}&t=30`);
  const chat = panelOf(page, "Chat replay");
  await expect(chat.getByText("what a save")).toBeVisible();
  const toggle = chat.getByRole("button", { name: "Search the chat" });
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await toggle.click();
  const field = chat.getByPlaceholder("Search what was written");
  await expect(field).toBeFocused();
  await field.fill("moss");
  await expect(chat.getByRole("listitem")).toHaveText(["0:05moss_beard: hello there"]);
  await expect(chat.getByText("1 message", { exact: true })).toBeVisible();
  await field.fill("nothing like it");
  await expect(chat.getByText("No message has these words")).toBeVisible();
  // a key typed into the field is no shortcut of the player's
  await field.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toHaveCount(0);
  await field.press("Escape");
  await expect(field).toHaveCount(0);
  await expect(toggle).toBeFocused();
  await expect(chat.getByText("what a save")).toBeVisible();
});

test("the chat replay is back at its newest line after a search, and each search starts at its first one", async ({ page }) => {
  const chat = Array.from({ length: 200 }, (_, i) => ({ at: i / 2, user: `viewer_${i % 40}`, text: `line ${i}` }));
  const id = seedRecording({ title: "Searched and back", chat });
  await page.goto(`/watch?id=${id}&t=60`);
  const panel = panelOf(page, "Chat replay");
  const lines = panel.getByRole("listitem");
  await expect(lines.last()).toContainText("line 120");
  await expect(lines.last()).toBeInViewport();
  const toggle = panel.getByRole("button", { name: "Search the chat" });
  await toggle.click();
  const field = panel.getByPlaceholder("Search what was written");
  await field.fill("line");
  await expect(panel.getByText("200 messages")).toBeVisible();
  await expect(lines.first()).toBeInViewport();
  await lines.last().scrollIntoViewIfNeeded();
  // another search starts at its first message
  await field.fill("viewer_1");
  await expect(panel.getByText("200 messages")).toHaveCount(0);
  await expect(panel.locator("ol")).not.toHaveClass(/opacity-50/);
  await expect(lines.first()).toBeInViewport();
  await toggle.click();
  await expect(lines.last()).toContainText("line 120");
  await expect(lines.last()).toBeInViewport();
});

test("what couldn't be read says so instead of looking empty, in the reader's language", async ({ page }) => {
  const id = seedRecording({ title: "Unreadable", chat: [{ at: 5, user: "moss_beard", text: "hello there" }] });
  await recordingAs(page, id, { transcript: true });
  await page.route(`**/api/history/${id}/transcript`, (route) => route.fulfill({ status: 500, body: "database is locked" }));
  await page.route(`**/api/history/${id}/chat/search?*`, (route) => route.fulfill({ status: 400, body: "Search term not understood" }));
  await page.route("**/api/folders?*", (route) => route.fulfill({ status: 400, body: "Cannot open /mnt/nas: Permission denied" }));
  await page.goto(`/watch?id=${id}&chat=hello`);
  await expect(panelOf(page, "Chat replay").getByText("Search failed: Search term not understood")).toBeVisible();
  await expect(panelOf(page, "Transcript").getByText("database is locked")).toBeVisible();
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await page.goto("/settings?section=recording");
  await page.getByRole("button", { name: "Durchsuchen…" }).first().click();
  await expect(page.getByText("/mnt/nas lässt sich nicht öffnen: Permission denied")).toBeVisible();
});

test("a chat that couldn't be read says so and is asked for again, also while the video is paused", async ({ page }) => {
  const id = seedRecording({ title: "Chat after a while", chat: [{ at: 0, user: "moss_beard", text: "hello there" }] });
  let broken = true;
  await page.route(`**/api/history/${id}/chat?*`, (route) => (broken ? route.fulfill({ status: 500, body: "database is locked" }) : route.continue()));
  await page.goto(`/watch?id=${id}`);
  const chat = panelOf(page, "Chat replay");
  await expect(chat.getByText("database is locked")).toBeVisible();
  broken = false;
  await expect(chat.getByText("hello there")).toBeVisible({ timeout: 10_000 });
  await expect(chat.getByText("database is locked")).toHaveCount(0);
});

test("the chat activity of the file before doesn't replace the new one's when it comes late", async ({ page }) => {
  const id = seedRecording({ title: "Late activity" });
  let gaps: object[] = [];
  await recordingAs(page, id, () => ({ gaps }));
  const { promise: held, resolve: release } = Promise.withResolvers<void>();
  let asked = 0;
  await page.route(`**/api/history/${id}/heatmap`, async (route) => {
    const at = ++asked === 1 ? 20 : 80;
    if (at === 20) await held;
    await route.fulfill({ json: { bucket: 30, counts: [1, 9], paid: [], highlights: [{ at, from: at + 5, to: at + 10, strength: 4 }] } });
  });
  await page.goto(`/watch?id=${id}`);
  await expect.poll(() => asked).toBe(1);
  await expect(page.getByRole("heading", { name: "Late activity" })).toBeVisible();
  // a gap filled in makes it another file than the one the page has seen
  gaps = [{ from: 0, to: 30, cause: "head", held: null, filled: true, at: 0 }];
  // told again if the page wasn't listening yet
  await expect(async () => {
    await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
    await expect.poll(() => asked, { timeout: 2000 }).toBe(2);
  }).toPass();
  const highlights = panelOf(page, "Highlights");
  await expect(highlights.getByText("1:20")).toBeVisible();
  const late = page.waitForResponse(/\/heatmap$/);
  release();
  await (await late).finished();
  await nextFrame(page);
  await expect(highlights.getByText("1:20")).toBeVisible();
});

test("BTTV's emotes show where BTTV runs: on Twitch and YouTube, not on Kick", async ({ page }) => {
  await page.route("https://api.betterttv.net/3/cached/emotes/global", (route) =>
    route.fulfill({ json: [{ id: "1", code: "D:" }], headers: { "access-control-allow-origin": "*" } }),
  );
  await page.route("https://7tv.io/v3/emote-sets/global", (route) =>
    route.fulfill({ json: { emotes: [{ name: "peepoHappy", data: { host: { url: "//cdn.7tv.app/emote/2" } } }] }, headers: { "access-control-allow-origin": "*" } }),
  );
  for (const [login, shown] of [["vexaplays", 1], ["kick:oslo", 0]] as const) {
    const id = seedRecording({ login, title: `Emotes of ${login}`, chat: [{ at: 0, user: "moss_beard", text: "D: peepoHappy" }] });
    await page.goto(`/watch?id=${id}`);
    const line = panelOf(page, "Chat replay").getByRole("listitem");
    await expect(line.locator('img[alt="peepoHappy"]')).toHaveCount(1);
    await expect(line.locator('img[alt="D:"]')).toHaveCount(shown);
  }
});

test("a transcript being made fills up on the open page, subtitles included, which stay on", async ({ page }) => {
  const id = seedRecording({ title: "Transcript in parts" });
  // what the server has after each ten minutes of sound; here a part is a minute of the video
  let parts = 1;
  const lines = ["the first part", "the second part"].map((text, i) => ({ start_ms: i * 60_000, end_ms: (i + 1) * 60_000, text }));
  await recordingAs(page, id, { transcript: true });
  await page.route("**/api/jobs", (route) =>
    route.fulfill({ json: [{ id: 7, kind: "transcribe", history_id: id, state: parts < 2 ? "running" : "done", progress: parts, total: 2, error: null }] }),
  );
  await page.route(`**/api/history/${id}/transcript`, (route) => route.fulfill({ json: lines.slice(0, parts) }));
  await page.route(`**/api/history/${id}/subtitles.vtt*`, (route) =>
    route.fulfill({
      contentType: "text/vtt",
      body: `WEBVTT\n\n${lines.slice(0, parts).map((l, i) => `${i + 1}\n00:0${i}:00.000 --> 00:0${i + 1}:00.000\n${l.text}\n`).join("\n")}`,
    }),
  );
  await page.goto(`/watch?id=${id}&t=70`);
  const panel = panelOf(page, "Transcript");
  await expect(panel.getByRole("listitem")).toHaveText(["0:00the first part"]);
  const subtitles = page.getByRole("button", { name: "Transcript as subtitles" });
  await expect(subtitles).toHaveAttribute("aria-pressed", "false");
  await page.keyboard.press("c");
  await expect(subtitles).toHaveAttribute("aria-pressed", "true");
  const said = page.locator("[data-player]").getByText("the second part");
  await expect(said).toHaveCount(0);
  parts = 2;
  // any change makes the page ask again
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(panel.getByRole("listitem")).toHaveText(["0:00the first part", "1:00the second part"]);
  await expect(said).toBeVisible();
  await page.reload();
  await expect(said).toBeVisible();
});

test("a transcript and its summary can each be made again or removed", async ({ page }) => {
  const id = seedRecording({ title: "Transcript source" });
  await recordingAs(page, id, { transcript: true, summary: { summary: "Boss down", moments: [] } });
  let removed = false;
  await page.route(`**/api/history/${id}/transcript`, (route) =>
    route.request().method() === "DELETE" ? ((removed = true), route.fulfill({ status: 204 })) : route.fulfill({ json: [] }),
  );
  await page.goto(`/watch?id=${id}`);
  const menu = await menuOf(page);
  for (const item of ["Transcribe again", "Summarize again", "Remove summary"]) await expect(menu.getByText(item, { exact: true })).toBeVisible();
  await menu.getByText("Remove transcript", { exact: true }).click();
  await menu.getByText("Remove transcript: click to confirm").click();
  await expect.poll(() => removed).toBe(true);
});

test("a recording of a channel without a schedule shows its picture from the platform", async ({ page }) => {
  const id = seedRecording({ title: "Picture source" });
  await page.route("**/api/live?channel=vexaplays", (route) =>
    route.fulfill({ json: { login: "vexaplays", live: false, stream: null, user: { display_name: "VexaPlays", profile_image_url: "/vexa.png" } } }),
  );
  await page.goto(`/watch?id=${id}`);
  await expect(page.locator("main img[src='/vexa.png']")).toHaveCount(1);
});

test("removing a recording from its page goes back to the list it was opened from", async ({ page }) => {
  for (let n = 1; n <= 30; n++) seedRecording({ title: `Leaving source ${n}.` });
  await page.goto("/library?q=leaving+source&watched=no");
  const card = page.getByRole("link", { name: /Leaving source 5\./ });
  await card.scrollIntoViewIfNeeded();
  await card.click();
  await expect(page.getByRole("heading", { name: "Leaving source 5." })).toBeVisible();
  await (await menuOf(page)).getByText("Move to trash", { exact: true }).click();
  await expect(page).toHaveURL(/\/library\?q=leaving\+source&watched=no$/);
  await expect(page.getByText("Moved to the trash")).toBeVisible();
  await expect(card).toHaveCount(0);
  await expect(page.getByRole("link", { name: /Leaving source 6\./ })).toBeInViewport();

  // opened by its address there is no list to go back to
  const id = seedRecording({ title: "Leaving alone" });
  await page.goto("about:blank");
  await page.goto(`/watch?id=${id}`);
  await (await menuOf(page)).getByText("Move to trash", { exact: true }).click();
  await expect(page).toHaveURL(/\/library$/);
});

test("a running recording is stopped from its own page, which says in words why it is paused", async ({ page }) => {
  const id = seedRecording({ title: "Stopped here" });
  const live = { capturing: false, held: null, idle_since: null, saved_at: null, limited: false, disk_full: false, pause_word: "rerun", pause_at: null };
  await recordingAs(page, id, { status: "recording", ended_at: null, file: null, live });
  const asked: string[] = [];
  await page.route("**/api/channels/*/stop*", (route) => (asked.push(new URL(route.request().url()).search), route.fulfill({ status: 204 })));
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByText("The title contains “rerun”: the recording goes on once the word is gone.")).toBeVisible();
  const menu = await menuOf(page);
  await menu.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(page.getByText(/^Recording stopped\. “Every stream”/)).toBeVisible();
  await menuOf(page);
  await menu.getByRole("button", { name: "Stop and remove schedule" }).click();
  await menu.getByRole("button", { name: /click to confirm/ }).click();
  await expect(page.getByText("Recording stopped, schedule removed")).toBeVisible();
  expect(asked).toEqual(["", "?remove=true"]);
});

test("a deleted bookmark comes back with its note", async ({ page }) => {
  const id = seedRecording({ title: "Bookmark undone" });
  await page.request.post(`/api/history/${id}/bookmarks`, { data: { at: 42, note: "boss fight" } });
  await page.goto(`/watch?id=${id}`);
  const list = panelOf(page, "Bookmarks");
  await list.getByRole("button", { name: "Delete bookmark" }).click();
  await expect(list).toHaveCount(0);
  await expect(page.getByText("Bookmark deleted")).toBeVisible();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(list.getByRole("button", { name: "0:42 boss fight", exact: true })).toBeVisible();
});

test("the only copy of a recording says so in words on its page", async ({ page }) => {
  const id = seedRecording({ title: "Only copy", onlyCopy: true });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByText("The VOD is gone from Twitch. This recording is the only copy.")).toBeVisible();
});
