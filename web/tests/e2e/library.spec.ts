// System tests: the Library, its statistics and trash, a recording's card and menu, several at once.
import type { Locator } from "@playwright/test";
import { confirm, dir, endRecording, expect, forgetRecording, job, meAs, menuOf, nextFrame, panelOf, PIXEL, seedClip, seedRecording, setSetting, test, YOUTUBE } from "./fixtures";

test("the Library heads older recordings with their month, and dates their cards", async ({ page }) => {
  const at = (iso: string) => new Date(iso).getTime() / 1000;
  for (const [title, day] of [["Month one", "2024-03-20"], ["Month two", "2024-03-04"], ["Month three", "2024-02-11"]])
    seedRecording({ login: "monthly", name: "Monthly", title, started: at(`${day}T20:00:00`) });
  seedRecording({ login: "monthly", name: "Monthly", title: "Month today", started: Math.floor(Date.now() / 1000) });
  await page.goto("/library?q=Month");
  const month = (name: string) => page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
  await expect(month("March 2024").getByRole("link")).toHaveCount(2);
  await expect(month("March 2024")).toContainText(/Mar 20, 2024|20 Mar 2024/);
  await expect(month("February 2024").getByRole("link")).toHaveCount(1);
  // under its day, a card only says the time
  await expect(month("Today").getByRole("link", { name: /Month today/ })).not.toContainText("Today");
});

test("a card shows its service above its menu, clear of it, and so does the services filter", async ({ page }) => {
  // one name on two services, with titles of one line, where the icon and the menu are closest
  seedRecording({ login: "samename", name: "Same Name", title: "Service icon" });
  seedRecording({ login: "kick:samename", name: "Same Name", title: "Service icon" });
  await page.goto("/library?q=Service+icon");
  for (const service of ["Twitch", "Kick"]) {
    const card = page.getByRole("listitem").filter({ has: page.getByRole("link", { name: new RegExp(`Same Name.*${service}$`) }) });
    const icon = card.getByRole("img", { name: service });
    await expect(icon).toHaveAttribute("title", service);
    const [mark, menu] = [(await icon.boundingBox())!, (await card.getByRole("button", { name: "Actions for Service icon" }).boundingBox())!];
    expect(mark.x + mark.width / 2).toBeCloseTo(menu.x + menu.width / 2, 0);
    expect(mark.y + mark.height).toBeLessThanOrEqual(menu.y);
  }
  // the filter says what the icons stand for
  await page.getByRole("button", { name: "All services" }).click();
  const options = page.locator("[popover]:popover-open label");
  await expect(options).toHaveText(["Twitch", "YouTube", "Kick", "Other sites"]);
  for (const option of await options.all()) await expect(option.locator("svg")).toHaveCount(1);
});

test("on a phone the Library's filters fold behind a button that counts them", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await page.goto("/library");
  const main = page.getByRole("main");
  const filters = main.getByRole("button", { name: /^Filters/ });
  const starred = main.getByRole("button", { name: "Starred", exact: true });
  await expect(filters).toHaveAttribute("aria-expanded", "false");
  await expect(starred).toBeHidden();
  await expect(main.getByRole("link", { name: "Statistics" })).toBeVisible();
  // the title and the search are all that stands above the recordings
  const search = (await main.getByRole("textbox", { name: "Search titles and channels" }).boundingBox())!;
  expect(Math.abs(search.y + search.height / 2 - (await filters.boundingBox())!.y - (await filters.boundingBox())!.height / 2)).toBeLessThan(2);
  await filters.click();
  await starred.click();
  await expect(filters).toHaveText("Filters (1)");
  await filters.click();
  await expect(starred).toBeHidden();
  await page.reload();
  await expect(filters).toHaveText("Filters (1)");
  // wider, they all show
  await page.setViewportSize({ width: 1280, height: 900 });
  await expect(filters).toBeHidden();
  await expect(starred).toHaveAttribute("aria-pressed", "true");
});

test("on a small phone the Library's pages stand in one line with its title", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await page.goto("/library");
  const main = page.getByRole("main");
  const middle = async (part: Locator) => (await part.boundingBox().then((box) => box!.y + box!.height / 2));
  const title = await middle(main.getByRole("heading", { name: "Mediathek" }));
  const buttons = [main.getByRole("button", { name: "Papierkorb" }), ...["Clips und Lesezeichen", "Statistik", "Kalender", "Freigaben"].map((name) => main.getByRole("link", { name }))];
  for (const button of buttons) expect(Math.abs((await middle(button)) - title)).toBeLessThan(2);
});

test("the Library's list and buttons stay where they are as filters come and go", async ({ page }) => {
  seedRecording({ title: "Stays in place", starredBy: "admin" });
  const main = page.getByRole("main");
  // whichever recording comes first: without a filter, other tests' may
  const card = main.locator("section a").first();
  const trash = main.getByRole("button", { name: "Trash", exact: true });
  for (const lang of ["en", "de"]) {
    await page.addInitScript((lang) => localStorage.setItem("lang", lang), lang);
    const at = async (query: string) => {
      await page.goto(`/library${query}`);
      await expect(card).toBeVisible();
      const places = [];
      for (const width of [390, 960, 1366, 1440, 1920]) {
        await page.setViewportSize({ width, height: 1080 });
        places.push([width, (await card.boundingBox())!.y, (await main.getByRole("link", { name: /^Statisti/ }).boundingBox())!.x]);
      }
      return places;
    };
    expect(await at("?starred=true"), lang).toEqual(await at(""));
  }
  await page.addInitScript(() => localStorage.setItem("lang", "en"));
  await page.goto("/library");
  const before = await trash.boundingBox();
  await trash.click();
  await expect(main.getByText(/deleted for good after 7 days/)).toBeVisible();
  expect(await trash.boundingBox()).toEqual(before);
});

test("the library lists what is no longer available online on request, whatever the service", async ({ page }) => {
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Kept everywhere" });
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Gone from YouTube", onlyCopy: true });
  seedRecording({ title: "VOD ran out", onlyCopy: true });
  await page.goto("/library?q=e");
  await expect(page.getByText("Kept everywhere")).toBeVisible();
  await page.getByRole("button", { name: "No longer online" }).click();
  await expect(page.getByText("Kept everywhere")).toBeHidden();
  const badge = (title: string) => page.locator("a", { hasText: title }).getByText("No longer available online");
  await expect(badge("Gone from YouTube")).toHaveAttribute("title", "The video is gone from YouTube. This recording is the only copy, so cleanup keeps it.");
  await expect(badge("VOD ran out")).toHaveAttribute("title", "The VOD is gone from Twitch. This recording is the only copy.");
});

test("a confirm button takes a quick second click, but not a double-click", async ({ page }) => {
  seedRecording({ title: "Trashed source", trashed: true });
  await page.goto("/library");
  await page.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(page.getByText("Trashed source")).toBeVisible();
  await page.getByRole("button", { name: "Empty trash" }).dblclick();
  const confirm = page.getByRole("button", { name: "Confirm?" });
  await expect(confirm).toBeVisible();
  await expect(page.getByText("Trashed source")).toBeVisible();
  // a moment later, but within the system's double-click time: the browser counts it as a double-click's second click
  await page.waitForTimeout(400);
  await confirm.hover();
  await page.mouse.down({ clickCount: 2 });
  await page.mouse.up({ clickCount: 2 });
  await expect(page.getByText("Trash emptied")).toBeVisible();
  await expect(page.getByText("The trash is empty.")).toBeVisible();
});

test("the library keeps its search and filters in the address", async ({ page }) => {
  seedRecording({ title: "Address filter: Twitch" });
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Address filter: gone", onlyCopy: true });
  seedRecording({ login: "kick:mossbeard", name: "mossbeard", title: "Address filter: Kick" });
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Outside the search" });
  const titles = page.locator("a p", { hasText: "Address filter" });
  const search = page.getByRole("textbox", { name: "Search titles and channels" });
  const gone = page.getByRole("button", { name: "No longer online" });
  await page.goto("/");
  // an address restores the view it was copied from
  await page.goto("/library?q=Address+filter&gone=true");
  await expect(titles).toHaveText(["Address filter: gone"]);
  await expect(search).toHaveValue("Address filter");
  await expect(gone).toHaveAttribute("aria-pressed", "true");
  // a change shows in the address, and what is back at its default leaves it
  await gone.click();
  await expect(page).toHaveURL(/\/library\?q=Address\+filter$/);
  await expect(titles).toHaveCount(3);
  await page.getByRole("button", { name: "All statuses" }).click();
  await page.getByRole("button", { name: "None", exact: true }).click();
  await expect(page).toHaveURL(/\/library\?q=Address\+filter&status=none$/);
  await page.getByRole("group", { name: "Recording status" }).getByRole("checkbox", { name: "Failed" }).check();
  await expect(page).toHaveURL(/\/library\?q=Address\+filter&status=failed$/);
  await expect(page.getByText("No recordings match.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Recording status: 1 of 4 statuses" })).toBeVisible();
  await page.getByRole("button", { name: "All", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(/\/library\?q=Address\+filter$/);
  // the services switched off are in the address too, and in the browser for a plain one
  await page.getByRole("button", { name: "All services" }).click();
  await page.getByRole("checkbox", { name: "Kick", exact: true }).uncheck();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(/\/library\?q=Address\+filter&hidden=kick$/);
  await expect(titles).toHaveText(["Address filter: gone", "Address filter: Twitch"]);
  await search.fill("");
  await expect(page).toHaveURL(/\/library\?hidden=kick$/);
  // Back leaves the page: no change added a step
  await page.goBack();
  await expect(page).toHaveURL(/127\.0\.0\.1:\d+\/$/);
  await page.goto("/library");
  await expect(page).toHaveURL(/\/library\?hidden=kick$/);
  // an address that names the hidden ones wins over what the browser kept, here: none
  await page.goto("/library?q=Address+filter&hidden=");
  await expect(titles).toHaveCount(3);
  // the sidebar's link is the plain Library again: nothing of the view before stays, in the box or in the list
  await page.goto("/library");
  await search.fill("Address filter");
  await expect(page).toHaveURL(/\/library\?hidden=kick&q=Address\+filter$/);
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Library" }).click();
  await expect(search).toHaveValue("");
  await expect(page).toHaveURL(/\/library\?hidden=kick$/);
  await expect(page.getByText("Outside the search")).toBeVisible();
  // no service switched on shows nothing, not everything
  await page.getByRole("button", { name: "3 of 4 services" }).click();
  await page.getByRole("button", { name: "None", exact: true }).click();
  await expect(page.getByText("No recordings match.")).toBeVisible();
  await expect(page.getByRole("button", { name: "No services" })).toBeVisible();
});

test("the Library's statistics count a saved recording under its channel", async ({ page }) => {
  seedRecording({ login: "statsonly", name: "StatsOnly", title: "Counted once" });
  await page.goto("/library");
  await page.getByRole("link", { name: "Statistics" }).click();
  await expect(page).toHaveURL("/library/stats");
  await expect(page.getByRole("heading", { name: "Statistics" })).toBeVisible();
  // it is part of the Library: that stays marked in the navigation, and leads back
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Library" })).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Library" })).toHaveAttribute("href", "/library");
  // the seeded recording: 10 minutes, 1000 bytes, not watched; before the name, its picture's initial
  const channels = panelOf(page, "Channels");
  await channels.getByRole("combobox", { name: "Order" }).selectOption({ label: "By recordings" });
  const all = channels.getByRole("button", { name: /^Show all/ });
  if (await all.isVisible()) await all.click();
  const row = channels.getByRole("row").filter({ has: page.getByRole("link", { name: "StatsOnly" }) });
  await expect(row.getByRole("cell")).toHaveText(["SStatsOnly", "1", "10m", "1000 B", "0 of 1"]);
  await expect(row.getByRole("link", { name: "StatsOnly" })).toHaveAttribute("href", "/channel?name=statsonly");
});

test("clips and bookmarks are browsed on one page, and each opens its recording at the moment", async ({ page }) => {
  const older = seedRecording({ login: "momentful", name: "Momentful", title: "Moments older", started: 1_780_000_000 });
  const newer = seedRecording({ login: "momentful", name: "Momentful", title: "Moments newer", started: 1_780_100_000, previews: 1 });
  const jump = seedClip(older, { start: 60, end: 94, name: "The jump" });
  const unnamed = seedClip(newer, { start: 120, end: 150 });
  const cutOff = seedClip(older, { start: -30, end: -10 });
  // the recording is 600 s long since its end was trimmed
  const pastEnd = seedClip(newer, { start: 700, end: 730 });
  for (const [at, note] of [[42, "Soup recipe"], [300, ""]] as const) await page.request.post(`/api/history/${newer}/bookmarks`, { data: { at, note } });
  await page.goto("/library");
  // a recording without preview sheets shows its own picture
  const picture = page.waitForRequest((request) => request.url().includes(`/history/${older}/thumbnail`));
  await page.getByRole("link", { name: "Clips and bookmarks" }).click();
  await expect(page).toHaveURL("/library/moments");
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Library" })).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Library" })).toHaveAttribute("href", "/library");

  // by the recording's channel: the newest recording first, each one's moments in video order
  const search = page.getByRole("textbox", { name: "Search moments" });
  const place = (await search.boundingBox())!;
  await search.fill("momentful");
  await expect(page).toHaveURL("/library/moments?q=momentful");
  await picture;
  const cards = page.getByRole("main").getByRole("listitem");
  const names = cards.getByRole("paragraph").filter({ hasText: /^(Soup|The jump|Clip|Bookmark)/ });
  await expect(names).toHaveText(["Soup recipe", "Clip at 2:00", "Bookmark at 5:00", "Clip", "Clip", "The jump"]);
  const links = cards.getByRole("link");
  const hrefs = [`/watch?id=${newer}&t=42`, `/watch?id=${newer}&clip=${unnamed}`, `/watch?id=${newer}&t=300`, `/watch?id=${newer}&clip=${pastEnd}`, `/watch?id=${older}&clip=${cutOff}`, `/watch?id=${older}&clip=${jump}`];
  for (const [i, href] of hrefs.entries()) await expect(links.nth(i)).toHaveAttribute("href", href);
  // a clip says how long it is, a bookmark where
  await expect(cards.nth(0)).toContainText("0:42");
  await expect(cards.nth(5)).toContainText("0:34");
  await expect(cards.nth(5)).toContainText(/Moments older\s*Momentful/);
  // one with them shows the frame at the moment
  await expect(cards.nth(0).locator(`img[src*="/history/${newer}/previews/1"]`)).toHaveCount(1);
  // but no frame for what the video no longer has
  await expect(cards.nth(3).locator('img[src*="/previews/"]')).toHaveCount(0);

  // the way back to all of them comes without moving the search away from under the typing
  await expect(page.getByRole("button", { name: "Reset filters" })).toBeVisible();
  expect((await search.boundingBox())!.x).toBe(place.x);

  await page.getByRole("radio", { name: "Clips" }).click();
  await expect(page).toHaveURL("/library/moments?q=momentful&kind=clip");
  await expect(names).toHaveText(["Clip at 2:00", "Clip", "Clip", "The jump"]);
  await page.getByRole("radio", { name: "Bookmarks" }).click();
  await expect(names).toHaveText(["Soup recipe", "Bookmark at 5:00"]);
  await page.reload();
  await expect(names).toHaveText(["Soup recipe", "Bookmark at 5:00"]);

  await search.fill("nothing like it");
  await expect(page.getByText("No clips or bookmarks match.")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(page).toHaveURL("/library/moments");
  await expect(search).toHaveValue("");
  await search.fill("The jump");
  await expect(names).toHaveText(["The jump"]);
  await links.first().click();
  await expect(page.getByRole("dialog", { name: "The jump" })).toBeVisible();
});

test("the page of clips and bookmarks loads more toward its end, and says what goes there while it is empty", async ({ page }) => {
  // each in a recording of its own, which has preview sheets; the first one's is being saved and has no picture yet
  const moment = (i: number) => ({
    kind: "bookmark", history_id: 9000 + i, bookmark_id: i, at: i, text: `Moment ${i}`, login: "a", display_name: "A", title: "T", started_at: 1_780_000_000,
    end: null, ended_at: 1_780_000_600, status: i ? "done" : "processing", previews: i ? 1 : 0, previews_at: 0, thumbnail_at: 0,
  });
  let n = 70;
  const pictures: string[] = [];
  page.on("request", (request) => pictures.push(new URL(request.url()).pathname));
  await page.route("**/api/moments?*", (route) => {
    const limit = Number(new URL(route.request().url()).searchParams.get("limit"));
    return route.fulfill({ json: Array.from({ length: Math.min(n, limit) }, (_, i) => moment(i)) });
  });
  // one card a row, so the last is many screens down
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/library/moments");
  await expect(page.getByText("Moment 59", { exact: true })).toBeAttached();
  await expect.poll(() => pictures).toContain("/api/history/9001/previews/1");
  // a sheet is large: one far below waits until its card is near
  expect(pictures).not.toContain("/api/history/9059/previews/1");
  expect(pictures).not.toContain("/api/history/9000/thumbnail");
  await page.getByText("Moment 59", { exact: true }).scrollIntoViewIfNeeded();
  await expect.poll(() => pictures).toContain("/api/history/9059/previews/1");
  await expect(page.getByText("Moment 69", { exact: true })).toBeAttached();
  n = 0;
  await page.reload();
  await expect(page.getByText("No clips or bookmarks yet")).toBeVisible();
});

test("statistics show what the numbers say, follow the time span and the services, and say when there is nothing", async ({ page }) => {
  const sum = (recordings: number, hours: number) => ({ recordings, seconds: hours * 3600, bytes: hours * 2 ** 30, watched: 0 });
  const stats = {
    ...sum(40, 59), watched: 10, missing: 3600, causes: { ad: 3000, interrupted: 600 }, filled: 7200,
    by: "month", periods: [{ key: "2026-10", ...sum(10, 20) }, { key: "2026-11", ...sum(0, 0) }, { key: "2026-12", ...sum(30, 39) }],
    channels: Array.from({ length: 10 }, (_, i) => ({ login: `channel${i}`, display_name: `Channel ${i}`, profile_image_url: null, ...sum(i + 1, 20 - i) })),
    categories: [["Elden Ring", 40 * 3600], ["Just Chatting", 1800]],
    hours: Array.from({ length: 168 }, (_, i) => (i === 4 * 24 + 20 ? 7200 : 0)),
    transcoded: 1, saved_bytes: 5 * 2 ** 30, archived: null,
  };
  const asked: string[] = [];
  await page.route("**/api/stats?*", (route) => {
    const query = new URL(route.request().url()).search;
    asked.push(query);
    return route.fulfill({ json: query.includes("services=") ? { ...stats, ...sum(0, 0), channels: [], categories: [], periods: [] } : { ...stats, by: query.includes("days=30") ? "day" : "month" } });
  });
  await page.goto("/library/stats");
  const card = (name: string) => page.locator("section", { has: page.getByRole("heading", { name }) });

  // the totals, each with what puts it in proportion
  const totals = page.locator("dl").first();
  await expect(totals.locator("div")).toHaveText(["Recordings40", "Total length59h", "Total size59.0 GB1.0 GB per hour", "Watched25%10 of 40 recordings", "Captured98.3%1h missing"]);
  // a column per month, also the empty one, named for those who can't see it and on hover
  const columns = card("Recorded per month").getByRole("listitem");
  await expect(columns).toHaveText(["October 2026: 20h · 10 recordings · 20.0 GB", "November 2026: 0s · 0 recordings · 0 B", "December 2026: 39h · 30 recordings · 39.0 GB"]);
  await columns.last().hover();
  await expect(card("Recorded per month").getByText("December 2026", { exact: true })).toBeVisible();

  // the channels with the most recorded time first, eight of them until asked for all; another order on request
  const channels = card("Channels");
  await expect(channels.getByRole("row")).toHaveCount(9);
  await expect(channels.getByRole("row").nth(1)).toContainText("Channel 0");
  await channels.getByRole("combobox", { name: "Order" }).selectOption({ label: "By recordings" });
  await expect(channels.getByRole("row").nth(1)).toContainText("Channel 9");
  await channels.getByRole("button", { name: "Show all 10 channels" }).click();
  await expect(channels.getByRole("row")).toHaveCount(11);

  await expect(card("Categories").getByRole("listitem")).toHaveText(["Elden Ring40h", "Just Chatting30m"]);
  await expect(card("When it records").getByText("Most in the hour from Friday 20:00, in the server's time.")).toBeVisible();
  // the grid is a table to a screen reader: a row per day, a cell per hour that says how much
  const friday = card("When it records").getByRole("row").filter({ has: page.getByRole("rowheader", { name: "Friday" }) });
  await expect(friday.getByRole("cell")).toHaveCount(24);
  await expect(friday.getByRole("cell").nth(20)).toHaveText("20:00: 2h");
  await expect(friday.getByRole("cell").nth(20)).toHaveAttribute("title", "Friday 20:00: 2h");
  await expect(card("Gaps").locator("dl > div")).toHaveText(["Captured98.3%", "Filled in afterwards2h", "Missing1h", "Ad break50m", "Capture interrupted10m"]);
  await expect(card("Storage").locator("dl > div")).toHaveText(["Saved by transcoding5.0 GB · 1 recording"]);

  // the time span is in the address, and asked of the server
  await page.getByRole("radio", { name: "30 days" }).click();
  await expect(page).toHaveURL(/days=30/);
  await expect(page.getByRole("heading", { name: "Recorded per day" })).toBeVisible();
  expect(asked.at(-1)).toBe("?days=30");
  // a service switched off: what is left has nothing, which the page says
  await page.getByRole("button", { name: "All services" }).click();
  await page.getByRole("checkbox", { name: "Kick" }).uncheck();
  await expect(page.getByText("No saved recording is from this time span and these services.")).toBeVisible();
  expect(asked.at(-1)).toBe("?days=30&services=twitch,youtube,other");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(page.getByRole("heading", { name: "Recorded per month" })).toBeVisible();
  await expect(page.getByRole("radio", { name: "All", exact: true })).toBeChecked();
});

test("the Library lists the recordings of one category, picked there or in the statistics, and says where it begins", async ({ page }) => {
  seedRecording({ title: "Category: all of it", categories: [[20, "Tiny Harbor"]] });
  seedRecording({ login: "kick:mossbeard", name: "mossbeard", title: "Category: a part", categories: [[0, "Just Chatting"], [125, "Tiny Harbor"]] });
  seedRecording({ title: "Category: another", categories: [[0, "Just Chatting"]] });
  seedRecording({ title: "Category: in the trash", trashed: true, categories: [[0, "Thrown Away"]] });
  const cards = page.getByRole("main").locator("a", { hasText: "Category:" });
  const picker = page.getByRole("combobox", { name: "Category" });
  await page.goto("/library/stats");
  await page.getByRole("link", { name: "Tiny Harbor" }).click();
  await expect(page).toHaveURL(/\/library\?category=Tiny\+Harbor$/);
  await expect(picker).toHaveValue("Tiny Harbor");
  await expect(cards).toHaveCount(2);
  await expect(cards.filter({ hasText: "all of it" })).toContainText("Tiny Harbor from the start");
  await expect(cards.filter({ hasText: "a part" })).toContainText("Tiny Harbor from 2:05");
  // the other recordings' categories are there to pick, those of the trash only in it
  await expect(picker.getByRole("option", { name: "Thrown Away" })).toHaveCount(0);
  await picker.selectOption("Just Chatting");
  await expect(page).toHaveURL(/\/library\?category=Just\+Chatting$/);
  await expect(cards.filter({ hasText: "another" })).toBeVisible();
  await expect(cards.filter({ hasText: "all of it" })).toBeHidden();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(picker).toHaveValue("");
  await expect(cards).toHaveCount(3);
  await expect(page.getByText("from the start")).toHaveCount(0);
  await page.getByRole("button", { name: "Trash", exact: true }).click();
  await picker.selectOption("Thrown Away");
  await expect(cards).toHaveText([/in the trash/]);
  // an address with a category no recording has says so
  await page.goto("/library?category=Nowhere");
  await expect(page.getByText("No recordings match.")).toBeVisible();
  await expect(picker).toHaveValue("Nowhere");
  // a Library without categories has no such filter, also while it asks for them
  let answer = () => {};
  const asked = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/api/categories", async (route) => {
    await asked;
    await route.fulfill({ json: [] });
  });
  await page.goto("/library");
  await expect(cards).toHaveCount(3);
  await expect(picker).toBeHidden();
  const answered = page.waitForResponse("**/api/categories");
  answer();
  await answered;
  await nextFrame(page);
  await expect(picker).toBeHidden();
});

test("the trash is emptied only while all of it shows, every service with it, and has its own actions for what is picked", async ({ page }) => {
  seedRecording({ login: "kick:mossbeard", name: "mossbeard", title: "Trashed on Kick", trashed: true });
  await page.goto("/library?trash=true&hidden=kick");
  await expect(page.getByText("Trashed on Kick")).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toBeVisible();
  await expect(page.getByRole("button", { name: /services$/ })).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Select Trashed on Kick" }).check();
  const bar = page.getByRole("region", { name: "Selection" });
  await expect(bar.getByRole("button", { name: "Restore" })).toBeVisible();
  await expect(bar.getByRole("button", { name: /^(Remove entry from Tapedeck|Move to trash)$/ })).toHaveCount(0);
  // back in the Library the filter is there, and applies
  await page.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(page.getByRole("button", { name: "3 of 4 services" })).toBeVisible();
  await page.goto("/library?trash=true&q=Trashed+on+Kick");
  await expect(page.getByText("Trashed on Kick")).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toHaveCount(0);
  // nor does a search that finds nothing say that it is empty
  await page.goto("/library?trash=true&q=nothing+like+it");
  await expect(page.getByText("No recordings match.")).toBeVisible();
});

test("the trash shows what cleanup brings tonight and why, and a star keeps a recording from it", async ({ page }) => {
  const old = seedRecording({ login: "tidyvexa", name: "TidyVexa", title: "Old evening", started: 1_790_000_000, video: true });
  seedRecording({ login: "tidyvexa", name: "TidyVexa", title: "Latest evening", started: 1_790_100_000, video: true });
  // no file: its drive isn't connected
  seedRecording({ login: "tidyvexa", name: "TidyVexa", title: "On another drive", started: 1_789_900_000 });
  const rules = (data: object) => page.request.put("/api/channels/tidyvexa/retention", { data });
  await rules({ keep_last: 1 });
  await page.goto("/library?trash=true");
  await page.getByRole("button", { name: "Cleanup tonight…" }).click();
  const dialog = page.getByRole("dialog", { name: "Cleanup tonight" });
  const row = dialog.getByRole("listitem").filter({ hasText: "Old evening" });
  await expect(row).toContainText("Not the newest");
  await expect(dialog.getByText("Latest evening")).toHaveCount(0);
  await expect(dialog.getByRole("listitem").filter({ hasText: "On another drive" })).toContainText("File not there");
  await expect(dialog.getByRole("status")).toContainText("1 recording (");
  await expect(dialog.getByRole("status")).toContainText("The file of 1 recording isn't there.");

  // it stays in the list, so the star can be taken back
  const star = row.getByRole("button", { name: /: Old evening$/ });
  await star.click();
  await expect(star).toHaveAttribute("aria-pressed", "true");
  await expect(row).toContainText("Stays");
  const tonight = async () => (await (await page.request.get("/api/cleanup")).json()).map((h: { title: string }) => h.title);
  expect(await tonight()).not.toContain("Old evening");
  await star.click();
  await expect(star).toHaveAttribute("aria-pressed", "false");
  await expect(row).toContainText("Not the newest");
  expect(await tonight()).toContain("Old evening");

  // its star taken back elsewhere: the list says that it goes again
  await star.click();
  await expect(row).toContainText("Stays");
  await page.request.put(`/api/history/${old}/star`, { data: { starred: false } });
  await expect(row).toContainText("Not the newest");
  await rules({});
});

test("emptying the trash shows how far it is, also after a reload", async ({ page }) => {
  seedRecording({ title: "Trashed for emptying", trashed: true });
  await page.route("**/api/trash", (route) => route.fulfill({ json: { running: true, run: 1, done: 12, total: 48, failed: 0, error: null } }));
  await page.goto("/library?trash=true");
  const progress = page.getByRole("status").filter({ hasText: "Deleting 12 of 48" });
  await expect(progress).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toHaveCount(0);
  await page.reload();
  await expect(progress).toBeVisible();
});

test("the library loads older recordings as it is scrolled to its end, and coming back to it finds the place", async ({ page }) => {
  for (let n = 1; n <= 130; n++) seedRecording({ login: "mossbeard", name: "MossBeard", title: `Scroll source ${n}.` });
  const open = (name: string) => page.getByRole("navigation", { name: "Main" }).getByRole("link", { name }).click();
  const search = page.getByRole("textbox", { name: "Search titles and channels" });
  const cards = page.locator("a", { hasText: "Scroll source" });
  const scrolled = () => page.evaluate(() => scrollY);
  // the page is scrolled, not a card: cards re-render as the list reloads. And again until the next ones are there: a
  // reload that comes in between can leave the end out of reach of the first scroll
  const scrollUntil = (count: number) =>
    expect(async () => {
      await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
      await expect(cards).toHaveCount(count, { timeout: 1000 });
    }).toPass();
  // from another page, whose entry in the history is still the current one while the Library first renders
  await page.goto("/");
  await open("Library");
  await search.fill("scroll source");
  await expect(cards).toHaveCount(60);
  await scrollUntil(120);
  await scrollUntil(130);
  await expect(page.getByRole("button", { name: /Show older/ })).toHaveCount(0);
  await search.fill("scroll source 1");
  await expect(cards).toHaveCount(42); // 1, 10–19, 100–130
  // another search starts again at the first page
  await search.fill("scroll source");
  await expect(cards).toHaveCount(60);

  await scrollUntil(120);
  const card = cards.filter({ hasText: "Scroll source 20." }); // of the second page
  await card.scrollIntoViewIfNeeded();
  const at = await scrolled();
  await card.click();
  await expect(page.getByRole("heading", { name: "Scroll source 20." })).toBeVisible();
  await page.goBack();
  await expect(card).toBeInViewport();
  await expect.poll(scrolled).toBe(at);
  // opened anew, it starts at the top with the first ones
  await open("Now");
  await open("Library");
  await expect(page.getByRole("checkbox", { name: /^Select / })).toHaveCount(60);
  await expect.poll(scrolled).toBe(0);
});

test("a download in progress shows on its card and under Activity, where it can be cancelled", async ({ page }) => {
  const id = seedRecording({ title: "Coming down" });
  const downloading = { status: "processing", progress: { step: "downloading", percent: 40 } };
  await page.route("**/api/history?*", async (route) => {
    const list: { id: number }[] = await (await route.fetch()).json();
    await route.fulfill({ json: list.map((h) => (h.id === id ? { ...h, ...downloading } : h)) });
  });
  const title = `Coming down ${"and a long way still to go ".repeat(10)}`;
  let cancelled = false;
  await page.route("**/api/jobs", (route) => route.fulfill({ json: cancelled ? [] : [job(9, "vod", { history_id: id, title, percent: 40 })] }));
  await page.route("**/api/jobs/9", (route) => ((cancelled = true), route.fulfill({ status: 204 })));
  await page.goto("/library?q=Coming+down");
  const card = page.locator("a", { hasText: "Coming down" });
  await expect(card.getByText("Downloading the VOD 40%")).toBeVisible();
  // nothing to stop converting yet
  await page.getByRole("button", { name: "Actions for Coming down" }).click();
  await expect(page.getByRole("link", { name: "Watch", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop converting" })).toHaveCount(0);
  await page.goto("/activity");
  const row = page.locator("li", { hasText: "VOD download" });
  await expect(row.getByText("40%")).toBeVisible();
  // the long title gives way, the channel's name stays whole and inside the line
  const [cut, channel] = [row.getByText(title.trim()), row.getByText("· VexaPlays")];
  expect(await cut.evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true);
  expect(await channel.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
  const [line, name] = [(await row.getByRole("link").boundingBox())!, (await channel.boundingBox())!];
  expect(name.x + name.width).toBeLessThanOrEqual(line.x + line.width + 0.5);
  // hours of a download go with one click no more, nor with a double click
  await row.getByRole("button", { name: "Cancel" }).click();
  const armed = row.getByRole("button", { name: "What it has downloaded so far is deleted. Confirm?" });
  await expect(armed).toBeVisible();
  expect(cancelled).toBe(false);
  await confirm(armed);
  await expect(row).toHaveCount(0);
});

test("a card's menu marks a recording as watched, and as unwatched again", async ({ page }) => {
  seedRecording({ login: "mossbeard", name: "Mossbeard", title: "Seen elsewhere" });
  seedRecording({ login: "mossbeard", name: "Mossbeard", title: "Opened by mistake", watched: 300 });
  await page.goto("/library?q=mossbeard");
  const menu = page.locator("[popover]:popover-open");
  const open = (title: string) => page.getByRole("button", { name: `Actions for ${title}` }).click();
  const badge = (title: string) => page.getByRole("link", { name: new RegExp(title) }).getByRole("img", { name: "Watched" });
  // half seen isn't watched
  await expect(badge("Opened by mistake")).toHaveCount(0);
  // not started: only watched; started: both; watched: only unwatched
  await open("Opened by mistake");
  await expect(menu.getByText("Mark as watched", { exact: true })).toBeVisible();
  await expect(menu.getByText("Mark as unwatched", { exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await open("Seen elsewhere");
  await expect(menu.getByText("Mark as unwatched", { exact: true })).toHaveCount(0);
  await menu.getByText("Mark as watched", { exact: true }).click();
  await expect(badge("Seen elsewhere")).toBeVisible();
  await open("Seen elsewhere");
  await expect(menu.getByText("Mark as watched", { exact: true })).toHaveCount(0);
  await menu.getByText("Mark as unwatched", { exact: true }).click();
  await expect(badge("Seen elsewhere")).toHaveCount(0);
});

test("the Library and a channel's page list only what was watched, started or not watched", async ({ page }) => {
  seedRecording({ login: "fernquill", name: "Fernquill", title: "Fern never opened" });
  seedRecording({ login: "fernquill", name: "Fernquill", title: "Fern halfway", watched: 300 });
  seedRecording({ login: "fernquill", name: "Fernquill", title: "Fern seen through", watched: 570 });
  const titles = ["Fern never opened", "Fern halfway", "Fern seen through"];
  const shows = async (...visible: string[]) => {
    for (const title of titles) await expect(page.getByText(title), title).toHaveCount(visible.includes(title) ? 1 : 0);
  };
  const filter = page.getByRole("combobox", { name: "Watched" });
  await page.goto("/library?q=fern");
  await filter.selectOption({ label: "Not watched" });
  await expect(page).toHaveURL(/watched=no/);
  await shows("Fern never opened", "Fern halfway");
  await filter.selectOption({ label: "Started watching" });
  await shows("Fern halfway");
  await page.reload(); // the address keeps it
  await expect(filter).toHaveValue("started");
  await shows("Fern halfway");
  await page.getByRole("button", { name: "Reset filters" }).click();
  await shows(...titles);

  // a channel's page filters the list it has; its numbers still count all of them
  await page.goto("/channel?name=fernquill");
  await filter.selectOption({ label: "Watched" });
  await shows("Fern seen through");
  await expect(page.getByText("1/3", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await shows(...titles);
});

test("a saved recording's card plays frames from across it while the mouse rests on it", async ({ page }) => {
  const id = seedRecording({ login: "mossbeard", name: "MossBeard", title: "Card preview source", previews: 1 });
  const plain = seedRecording({ login: "mossbeard", name: "MossBeard", title: "Card without previews" });
  const sheets: string[] = [];
  await page.route("**/api/history/*/previews/*", (route) => {
    sheets.push(new URL(route.request().url()).pathname);
    return route.fulfill({ contentType: "image/png", body: Buffer.from(PIXEL, "base64") });
  });
  await page.clock.install();
  await page.goto("/library");
  const card = (title: string) => page.getByRole("link", { name: new RegExp(title) });
  const frames = page.locator(`a[href$="id=${id}"] span[aria-hidden][style*="previews"]`);
  await card("Card preview source").hover();
  await expect(frames).toHaveCount(8);
  expect(sheets).toEqual(expect.arrayContaining([`/api/history/${id}/previews/1`]));
  await page.mouse.move(0, 0);
  await expect(frames).toHaveCount(0);
  await card("Card without previews").hover();
  await page.clock.fastForward(600);
  await nextFrame(page);
  await expect(page.locator(`a[href$="id=${plain}"] span[style*="previews"]`)).toHaveCount(0);
});

test("removing a recording's entry asks first and says the video file stays", async ({ page }) => {
  const id = seedRecording({ title: "Entry source" });
  let removed = false;
  // `delete_file=false`: it keeps the files also when the recording went to the trash meanwhile
  await page.route(`**/api/history/${id}?delete_file=false`, (route) =>
    route.request().method() === "DELETE" ? ((removed = true), route.fulfill({ status: 204 })) : route.fallback(),
  );
  await page.goto(`/watch?id=${id}`);
  const menu = await menuOf(page);
  await menu.getByText("Remove entry from Tapedeck", { exact: true }).click();
  await expect(menu.getByText("The video file stays on disk.", { exact: false })).toBeVisible();
  expect(removed).toBe(false);
  await menu.getByText("Remove entry from Tapedeck: click to confirm").click();
  await expect.poll(() => removed).toBe(true);
});

test("a recording's menu is the same on its card and its page, and moves it to the trash with one click", async ({ page }) => {
  const id = seedRecording({ title: "Menu source" });
  const shared = ["Transcribe", "Transcode now", "Remove entry from Tapedeck", "Move to trash"];
  await page.goto(`/watch?id=${id}`);
  const menu = await menuOf(page);
  for (const item of shared) await expect(menu.getByText(item, { exact: true })).toBeVisible();
  for (const item of ["Watch", "Download", "Star"]) await expect(menu.getByText(item, { exact: true })).toHaveCount(0);
  await page.goto("/library");
  await page.getByRole("button", { name: "Actions for Menu source" }).click();
  for (const item of ["Watch", "Download", "Star", ...shared]) await expect(menu.getByText(item, { exact: true })).toBeVisible();
  // no second click: it can be undone
  await menu.getByText("Move to trash", { exact: true }).click();
  await expect(page.getByText("Moved to the trash")).toBeVisible();
  await expect(page.getByText("Menu source")).toBeHidden();
});

test("a saved recording goes to the archive folder from its menu, once there is one", async ({ page }) => {
  const id = seedRecording({ title: "Archive source" });
  const asked: string[] = [];
  await page.route("**/api/history/*/archive", (route) => (asked.push(new URL(route.request().url()).pathname), route.fulfill({ status: 204 })));
  const open = async () => {
    await page.goto("/library");
    return menuOf(page, "Actions for Archive source");
  };
  const menu = await open();
  await expect(menu.getByRole("button", { name: "Move to trash" })).toBeVisible();
  await expect(menu.getByRole("button", { name: "Move to archive" })).toHaveCount(0);

  setSetting("archive_path", `${dir}/archive`);
  await open();
  const items = await menu.getByRole("button").allTextContents();
  expect(items.indexOf("Move to archive")).toBe(items.indexOf("Move to trash") - 1);
  await menu.getByRole("button", { name: "Move to archive" }).click();
  await expect(page.getByText("Queued for the archive folder")).toBeVisible();
  expect(asked).toEqual([`/api/history/${id}/archive`]);
});

test("a failed recording that kept its parts can be saved again, from its card and beside the error on its page", async ({ page }) => {
  const id = seedRecording({ title: "Parts kept" });
  const empty = seedRecording({ title: "Parts never came" });
  const failed = (h: { id: number }) =>
    h.id === id
      ? { ...h, status: "failed", file: "/recordings/vexa/parts", bytes: 0, error: "a note\n\nffmpeg remux failed: the video isn't on the disk: Access is denied" }
      : h.id === empty
        ? { ...h, status: "failed", bytes: null, error: "No data recorded" }
        : h;
  await page.route("**/api/history?*", async (route) => route.fulfill({ json: (await (await route.fetch()).json()).map(failed) }));
  await page.route(/\/api\/history\/\d+$/, async (route) => route.fulfill({ json: failed(await (await route.fetch()).json()) }));
  const asked: string[] = [];
  await page.route("**/api/history/*/join", (route) => (asked.push(new URL(route.request().url()).pathname), route.fulfill({ status: 204 })));
  await page.goto("/library?q=Parts");
  await expect(page.getByText("Converting to MP4 failed. The recorded parts are kept.")).toBeVisible();
  const menu = await menuOf(page, "Actions for Parts never came");
  await expect(menu.getByRole("button", { name: "Move to trash" })).toBeVisible();
  await expect(menu.getByRole("button", { name: "Try saving again" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Actions for Parts kept" }).click();
  await expect(menu.getByRole("link", { name: "Download" })).toHaveCount(0); // its file is a folder
  await menu.getByRole("button", { name: "Try saving again" }).click();
  await expect(page.getByText("Saving the recording again")).toBeVisible();

  await page.goto(`/watch?id=${id}`);
  await expect(page.getByText("This recording has no file to play.")).toBeVisible();
  await expect(page.getByText("Copy mpv command")).toHaveCount(0);
  await page.getByRole("main").getByRole("button", { name: "Try saving again" }).click();
  await expect.poll(() => asked).toEqual([`/api/history/${id}/join`, `/api/history/${id}/join`]);
  await meAs(page, { role: "viewer" });
  await page.reload();
  await expect(page.getByText("Converting to MP4 failed. The recorded parts are kept.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Try saving again" })).toHaveCount(0);
});

test("a transcoded recording says how, and isn't offered for transcoding again", async ({ page }) => {
  const id = seedRecording({ title: "Transcoded source", transcodedFrom: 5 * 1024 ** 3 });
  await page.goto("/library");
  const how = "Transcoded with hevc_qsv (-global_quality 30): 1080p60 \u2192 1080p30 \u00b7 5.0\u00a0GB \u2192 1.3\u00a0GB";
  await expect(page.getByTitle(how)).toHaveAccessibleName("Transcoded");
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByText(how)).toBeVisible();
  const menu = await menuOf(page);
  await expect(menu.getByText("Transcribe", { exact: true })).toBeVisible();
  await expect(menu.getByText("Transcode now", { exact: true })).toHaveCount(0);
});

test("a viewer stars a recording, which the Library's starred filter shows, but can't remove everyone's stars", async ({ page }) => {
  const id = seedRecording({ title: "Viewer favourite", starredBy: "sso:vic" });
  await meAs(page, { role: "viewer", protected: true });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("button", { name: "Star", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "More actions" })).toHaveCount(0);
  await page.goto("/library?q=Viewer+favourite");
  const menu = await menuOf(page, "Actions for Viewer favourite");
  await expect(menu.getByText("Star", { exact: true })).toBeVisible();
  await expect(menu.getByText("Remove everyone's stars")).toHaveCount(0);
  await menu.getByText("Star", { exact: true }).click();
  await expect(page.getByRole("img", { name: "Starred" })).toBeVisible();
  await page.getByRole("button", { name: "Starred" }).click();
  await expect(page).toHaveURL(/starred=true/);
  await expect(page.getByRole("link", { name: /Viewer favourite/ })).toBeVisible();
});

test("a viewer stars a running recording on the Now page, and the star stays once it is saved", async ({ page }) => {
  const started = Math.floor(Date.now() / 1000) - 600;
  const id = seedRecording({ title: "Keep this one", running: true, started });
  await meAs(page, { role: "viewer", protected: true });
  // of what runs here and was recorded today, only this test's; what a seeded one's stream is called only its row says
  const titles: Record<number, string> = { [id]: "Keep this one" };
  await page.route("**/api/recordings", async (route) => {
    const running: { history_id: number }[] = await (await route.fetch()).json();
    await route.fulfill({ json: running.filter((r) => titles[r.history_id]).map((r) => ({ ...r, title: titles[r.history_id] })) });
  });
  await page.route("**/api/history?limit=500*", async (route) => {
    const recorded: { id: number }[] = await (await route.fetch()).json();
    await route.fulfill({ json: recorded.filter((h) => titles[h.id]) });
  });
  await page.goto("/");
  const star = page.getByRole("img", { name: "Starred" });
  const menu = await menuOf(page, "More for VexaPlays");
  await menu.getByRole("button", { name: "Star", exact: true }).click();
  await expect(page.locator("article").getByRole("img", { name: "Starred" })).toBeVisible();

  // beside another one it is a plain card
  const other = seedRecording({ title: "Not this one", running: true, started });
  titles[other] = "Not this one";
  await page.goto("/");
  const card = page.getByRole("listitem").filter({ hasText: "Keep this one" });
  await expect(card.getByRole("img", { name: "Starred" })).toBeVisible();
  await expect(page.getByRole("listitem").filter({ hasText: "Not this one" }).getByRole("img", { name: "Starred" })).toHaveCount(0);
  await menuOf(page, "Actions for Keep this one");
  await menu.getByRole("button", { name: "Unstar" }).click();
  await expect(card.getByRole("img", { name: "Starred" })).toHaveCount(0);

  // on its page, which the calendar and the Library's filter go by as well
  await page.goto(`/watch?id=${id}`);
  await page.getByRole("button", { name: "Star", exact: true }).click();
  const starred = page.getByRole("button", { name: "Starred", exact: true });
  await expect(starred).toHaveAttribute("aria-pressed", "true");
  await page.goto("/calendar");
  await expect(page.getByTitle("VexaPlays (Twitch): Keep this one").locator("svg.text-warn")).toBeVisible();
  await expect(page.getByTitle("VexaPlays (Twitch): Not this one").locator("svg.text-warn")).toHaveCount(0);
  await page.goto("/library?starred=true&q=this+one");
  await expect(page.getByRole("link", { name: /Keep this one/ })).toBeVisible();
  await expect(page.getByRole("link", { name: /Not this one/ })).toHaveCount(0);

  for (const status of ["processing", "done"] as const) {
    endRecording(id, status);
    await page.goto("/library?q=Keep+this+one");
    await expect(star).toBeVisible();
    await menuOf(page, "Actions for Keep this one");
    await expect(menu.getByRole("button", { name: "Unstar" })).toBeVisible();
    await page.goto(`/watch?id=${id}`);
    await expect(starred).toBeVisible();
  }
  for (const seeded of [id, other]) forgetRecording(seeded);
});

test("an admin removes the stars a viewer gave a recording, so cleanup may let it go", async ({ page }) => {
  const id = seedRecording({ title: "Starred by a viewer", starredBy: "viewer" });
  const history = async () => (await page.request.get(`/api/history/${id}`)).json();
  expect((await history()).starred_by_anyone).toBe(true);
  await page.goto(`/watch?id=${id}`);
  const menu = await menuOf(page);
  const remove = menu.getByRole("button", { name: "Remove everyone's stars" });
  await expect(remove).toBeVisible();
  await page.goto("/library?q=Starred+by+a+viewer");
  // the admin's own star isn't on the card: only the viewer's keeps it
  await expect(page.getByRole("img", { name: "Starred" })).toHaveCount(0);
  await page.getByRole("button", { name: "Actions for Starred by a viewer" }).click();
  await expect(remove).toHaveAttribute("title", "Starred recordings are kept when cleaning up");
  await remove.click();
  await menu.getByRole("button", { name: "Remove everyone's stars: click to confirm" }).click();
  await expect(page.getByText("Stars removed")).toBeVisible();
  expect((await history()).starred_by_anyone).toBe(false);
  await page.getByRole("button", { name: "Actions for Starred by a viewer" }).click();
  await expect(menu.getByText("Star", { exact: true })).toBeVisible();
  await expect(remove).toHaveCount(0);
});

test("an action on several says what failed and still undoes what it did", async ({ page }) => {
  seedRecording({ title: "Partly fine" });
  const busy = seedRecording({ title: "Partly busy" });
  await page.route(`**/api/history/${busy}?delete_file=true`, (route) =>
    route.fulfill({ status: 409, body: "The recording's files are being moved or deleted right now" }),
  );
  await page.goto("/library?q=Partly");
  await page.getByRole("checkbox", { name: "Select Partly fine" }).check();
  await page.getByRole("checkbox", { name: "Select Partly busy" }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Move to trash" }).click();
  await expect(page.getByText("Move to trash: 1 failed: The recording's files are being moved or deleted right now")).toBeVisible();
  await expect(page.getByText("Move to trash: 1 done")).toBeVisible();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(page.getByRole("link", { name: /Partly fine/ })).toBeVisible();
});

test("several recordings go to the trash at once, each once, and come back with one Undo", async ({ page }) => {
  for (const n of [1, 2, 3]) seedRecording({ title: `Batch ${n}` });
  const deletes: string[] = [];
  page.on("request", (r) => r.method() === "DELETE" && r.url().includes("delete_file=true") && deletes.push(r.url()));
  await page.goto("/library?q=Batch");
  const box = (n: number) => page.getByRole("checkbox", { name: `Select Batch ${n}` });
  await box(1).check();
  await box(2).check();
  // a checkbox lies over the thumbnail, which the card's link starts with, not in a row above it
  const top = await box(1).or(page.getByRole("link", { name: /Batch 1/ })).evaluateAll((all) => Object.fromEntries(all.map((el) => [el.tagName, el.getBoundingClientRect().y])));
  expect(top.INPUT).toBeGreaterThan(top.A);
  const bar = page.getByRole("region", { name: "Selection" });
  await expect(bar.getByText("2 selected")).toBeVisible();
  await bar.getByRole("button", { name: "Move to trash" }).dblclick();
  await expect(page.getByText("Move to trash: 2 done")).toBeVisible();
  expect(deletes).toHaveLength(2);
  await expect(page.getByText("Batch 1")).toBeHidden();
  await expect(page.getByText("Batch 3")).toBeVisible();
  await expect(bar).toBeHidden();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(page.getByText("Batch 1")).toBeVisible();
  await expect(page.getByText("Batch 2")).toBeVisible();
});

test("an action on several leaves out the ones it doesn't fit", async ({ page }) => {
  seedRecording({ title: "Fit saved" });
  const running = seedRecording({ title: "Fit running" });
  await page.route("**/api/history?*", async (route) => {
    const list: { id: number }[] = await (await route.fetch()).json();
    await route.fulfill({ json: list.map((h) => (h.id === running ? { ...h, status: "recording", ended_at: null } : h)) });
  });
  const asked: string[] = [];
  await page.route("**/api/history/*/transcribe", (route) => (asked.push(route.request().url()), route.fulfill({ status: 204 })));
  await page.goto("/library?q=Fit");
  await page.getByRole("checkbox", { name: "Select Fit saved" }).check();
  await page.getByRole("checkbox", { name: "Select Fit running" }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Transcribe" }).click();
  await expect(page.getByText("Transcribe: 1 done, 1 left out")).toBeVisible();
  expect(asked).toHaveLength(1);
});

test("Shift picks a range, Select all takes what is shown, Escape lets go, and a search what it leaves out", async ({ page }) => {
  for (const n of [1, 2, 3, 4]) seedRecording({ title: `Range ${n}` });
  await page.goto("/library?q=Range");
  const bar = page.getByRole("region", { name: "Selection" });
  const box = (n: number) => page.getByRole("checkbox", { name: `Select Range ${n}` });
  // newest first: 4, 3, 2, 1
  await box(4).check();
  await box(2).click({ modifiers: ["Shift"] });
  await expect(bar.getByText("3 selected")).toBeVisible();
  await expect(box(1)).not.toBeChecked();
  await bar.getByRole("button", { name: "Select all 4 shown" }).click();
  await expect(bar.getByText("4 selected")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(bar).toBeHidden();
  await box(4).check();
  await box(1).check();
  await page.getByRole("textbox", { name: "Search titles and channels" }).fill("Range 1");
  await expect(bar.getByText("1 selected")).toBeVisible();
});

test("on a phone the bar over picked recordings leaves the list in view", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  seedRecording({ login: "barphone", name: "BarPhone", title: "Picked on a phone" });
  await page.goto("/library?q=Picked+on+a");
  await page.getByRole("checkbox", { name: /Picked on a phone/ }).check();
  const bar = page.getByRole("region", { name: "Auswahl" });
  expect((await bar.boundingBox())!.height).toBeLessThan(110);
  const last = bar.getByRole("button", { name: /Papierkorb/ });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 0.99 });
  // one that asks comes into view as far from the bar's edge as the row's content
  await bar.getByRole("button", { name: "Eintrag aus Tapedeck entfernen" }).click();
  const armed = (await bar.getByRole("button", { name: "Sicher?" }).boundingBox())!;
  const edge = (await bar.boundingBox())!;
  expect(armed.x).toBeGreaterThanOrEqual(edge.x + 16);
  expect(armed.x + armed.width).toBeLessThanOrEqual(edge.x + edge.width - 16);
});

test("removing the entries of several recordings speaks of all of them", async ({ page }) => {
  for (const title of ["Plural one", "Plural two"]) seedRecording({ title });
  await page.goto("/library?q=Plural");
  for (const title of ["Plural one", "Plural two"]) await page.getByRole("checkbox", { name: `Select ${title}` }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Remove entry from Tapedeck" }).click();
  await expect(page.getByText(/^Their chapters, transcripts and watch positions are removed too\. The video files stay on disk\./)).toBeVisible();
});

test("resetting the Library's filters the moment its search would be written doesn't bring the search back", async ({ page }) => {
  const id = seedRecording({ title: "Reset at once" });
  // the search is written 250 ms after typing: held here, to be let go in the same moment as the click
  await page.addInitScript(() => {
    const [set, clear, held] = [window.setTimeout, window.clearTimeout, new Map<number, () => void>()];
    const stub = (run: () => void, ms?: number) => {
      const id = set(ms === 250 ? () => {} : run, ms);
      if (ms === 250) held.set(id, run);
      return id;
    };
    Object.assign(window, { held, setTimeout: stub, clearTimeout: (id: number) => (held.delete(id), clear(id)) });
  });
  await page.goto("/library?q=Reset+at+once&starred=true");
  const reset = page.getByRole("button", { name: "Reset filters" });
  await expect(reset).toBeVisible();
  await reset.evaluate(async (button: HTMLButtonElement) => {
    button.click();
    // the page has the new address, but nothing that waits for its next task has run
    for (let i = 0; i < 20; i++) await null;
    for (const run of [...(window as unknown as { held: Map<number, () => void> }).held.values()]) run();
  });
  await expect(page.locator(`a[href="/watch?id=${id}"]`).first()).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Search titles and channels" })).toHaveValue("");
  await expect(page).toHaveURL(/\/library$/);
});
