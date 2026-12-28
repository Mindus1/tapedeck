// System tests: the Record dialog and what it finds (Ctrl K).
import type { Page } from "@playwright/test";
import {
  ADDRESS, expect, found, panelOf, probed, recordDialog, saveSettings, schedule, searchFinds, seedClip, seedRecording, test, vod, YOUTUBE,
} from "./fixtures";

test("Ctrl K finds channels on both platforms", async ({ page }) => {
  const { promise: answered, resolve: answer } = Promise.withResolvers<void>();
  await page.route("**/api/search/channels?*", async (route) => {
    await answered;
    const live = { is_live: true, game_name: "Music", title: "lofi radio" };
    await route.fulfill({ json: [found(YOUTUBE, "@LofiGirl", live), found("lofigirl", "LofiGirl")] });
  });
  await page.goto("/");
  const dialog = await recordDialog(page, "lofi");
  const searching = dialog.getByRole("status", { name: "Searching" });
  await expect(searching).toBeVisible();
  answer();
  const option = (name: string) => dialog.getByRole("option").filter({ has: page.getByText(name, { exact: true }) });
  await expect(searching).toBeHidden();
  await expect(option("@LofiGirl")).toBeVisible(); // YouTube
  await expect(option("LofiGirl")).toBeVisible(); // Twitch
  // the arrow keys move through them from the field, which tells a screen reader where they are
  const field = dialog.getByRole("combobox", { name: /^Channel name/ });
  await expect(field).toHaveAttribute("aria-expanded", "true");
  const chosen = dialog.getByRole("listbox", { name: "Channels" }).getByRole("option", { selected: true });
  for (const [key, name] of [["ArrowDown", "LofiGirl"], ["ArrowUp", "@LofiGirl"]]) {
    await page.keyboard.press(key);
    await expect(chosen).toContainText(name);
    await expect(field).toHaveAttribute("aria-activedescendant", (await option(name).getAttribute("id"))!);
  }
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
});

test("Ctrl K puts the channel with exactly the typed name first", async ({ page }) => {
  await searchFinds(page, found("bonnie_fan"), found("bonniex"), found("bonnie"));
  await page.goto("/");
  const dialog = await recordDialog(page, "Bonnie");
  const options = dialog.getByRole("listbox", { name: "Channels" }).getByRole("option");
  await expect(options).toHaveCount(3);
  await expect(options.first()).toContainText("bonnie");
  await expect(options.first()).not.toContainText("bonnie_fan");
});

test("the Record dialog fits the screen however much is found: the results scroll, the choices and Record stay", async ({ page }) => {
  await searchFinds(page, ...Array.from({ length: 16 }, (_, i) => found(`chan${i}`, `Chan${i}`)));
  for (const [width, height] of [[1366, 657], [390, 844]]) {
    await page.setViewportSize({ width, height });
    await page.goto("/");
    const dialog = await recordDialog(page, "chan");
    const options = dialog.getByRole("listbox", { name: "Channels" }).getByRole("option");
    await expect(options).toHaveCount(17); // and the typed name
    await expect(dialog.getByRole("button", { name: "Record" })).toBeInViewport({ ratio: 0.99 });
    await expect(dialog.getByRole("radio", { name: "Every stream" })).toBeInViewport({ ratio: 0.99 });
    // the one the arrow keys reach comes into view
    for (let i = 0; i < 12; i++) await page.keyboard.press("ArrowDown");
    await expect(options.nth(12)).toHaveAttribute("aria-selected", "true");
    await expect(options.nth(12)).toBeInViewport({ ratio: 0.99 });
    // another search starts at its top again
    await dialog.getByPlaceholder("Channel, @handle or link").fill("chan1");
    await expect(options.first()).toBeInViewport({ ratio: 0.99 });
  }
});

test("Ctrl K shows only what the current text found, and drops lookups typed over", async ({ page }) => {
  const { promise: beta, resolve: answerBeta } = Promise.withResolvers<void>();
  await page.route("**/api/search/channels?*", async (route) => {
    const name = new URL(route.request().url()).searchParams.get("q")!.slice("kick:".length);
    if (name !== "alpha") await (name === "beta" ? beta : new Promise(() => {}));
    await route.fulfill({ json: [found(`kick:${name}`, name)] });
  });
  const aborted: string[] = [];
  page.on("requestfailed", (r) => r.url().includes("/api/search/channels") && aborted.push(new URL(r.url()).searchParams.get("q")!));
  await page.goto("/");
  const dialog = await recordDialog(page);
  const input = dialog.getByPlaceholder("Channel, @handle or link");
  const option = (name: string) => dialog.getByRole("option").filter({ hasText: name });
  const record = dialog.getByRole("button", { name: "Record" });

  await input.fill("kick:alpha");
  await expect(option("alpha")).toBeVisible();
  await page.keyboard.press("Escape");
  await recordDialog(page);
  await input.fill("kick:beta");
  await expect(dialog.getByRole("status", { name: "Searching" })).toBeVisible();
  await expect(option("alpha")).toHaveCount(0); // not the earlier channel, and Record can't record it
  await expect(record).toBeDisabled();
  answerBeta();
  await expect(option("beta")).toBeVisible();
  await expect(record).toBeEnabled();

  await input.fill("kick:gamma");
  await expect(dialog.getByRole("status", { name: "Searching" })).toBeVisible();
  await page.waitForRequest((r) => r.url().includes("q=kick%3Agamma"));
  await input.fill("kick:alpha");
  await expect(option("alpha")).toBeVisible();
  await expect.poll(() => aborted).toContain("kick:gamma");
});

test("Ctrl K offers YouTube and Kick channels with their qualities", async ({ page }) => {
  const youtube = ["best", "1080p", "720p", "480p", "360p", "240p", "144p", "worst"];
  const kick = ["best", "1080p", "720p", "480p", "360p", "160p", "worst"];
  await page.goto("/");
  const dialog = await recordDialog(page);
  for (const [address, login, name, qualities] of [
    ["https://www.youtube.com/@LofiGirl", YOUTUBE, "@LofiGirl", youtube],
    ["https://kick.com/xqc", "kick:xqc", "xQc", kick],
  ] as const) {
    await searchFinds(page, found(login, name));
    await dialog.getByPlaceholder("Channel, @handle or link").fill(address);
    await expect(dialog.getByRole("option").filter({ hasText: name })).toBeVisible();
    await expect(dialog.getByLabel("Quality").locator("option")).toHaveText(qualities);
  }
  // the days picker keeps Kick's qualities after the search is cleared
  await dialog.getByRole("radio", { name: "On days…" }).click();
  await dialog.getByRole("button", { name: "Pick days…" }).click();
  const plan = page.getByRole("dialog").filter({ hasText: "Planned days" });
  await expect(plan.getByLabel("Quality").locator("option")).toHaveText(kick);
  await expect(plan.getByText("Days the channel announced")).toBeHidden(); // Kick announces nothing
});

test("recording a channel whose simulcast twin records already opens the twin's page", async ({ page }) => {
  await searchFinds(page, found("kick:simulmoss", "simulmoss"));
  await page.route("**/api/channels/*/rules", (route) =>
    route.request().url().includes("kick%3Asimulmoss") ? route.fulfill({ json: { twins: ["simulmoss"] } }) : route.fallback(),
  );
  const posted: string[] = [];
  const schedule = { login: "simulmoss", display_name: "SimulMoss", profile_image_url: null, kind: "always", quality: "best", plan: null };
  await page.route("**/api/channels", (route) => {
    if (route.request().method() === "POST") posted.push(route.request().postData() ?? "");
    return route.fulfill({ json: [{ ...schedule, recording: false, paused: false, recordings: 0, bytes: 0, seconds: 0, video_seconds: 0 }] });
  });
  await page.goto("/");
  const dialog = await recordDialog(page, "https://kick.com/simulmoss");
  await expect(dialog.getByRole("option").filter({ hasText: "simulmoss" })).toBeVisible();
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect(page).toHaveURL(/\/channel\?name=simulmoss$/);
  await expect(page.getByText("SimulMoss already records these streams. This channel's chat is saved with it.")).toBeVisible();
  await expect(dialog).toBeHidden();
  expect(posted).toEqual([]);

  // from that page itself its unsaved rules stay, whatever is answered, and are asked about again
  await page.getByText("What to record").click();
  const skip = page.getByLabel("Skip titles containing (comma-separated)");
  await skip.fill("rerun");
  await recordDialog(page, "https://kick.com/simulmoss");
  await expect(dialog.getByRole("option").filter({ hasText: "simulmoss" })).toBeVisible();
  await dialog.getByRole("button", { name: "Record" }).click();
  const ask = page.getByRole("dialog", { name: "Unsaved changes" });
  await ask.getByRole("button", { name: "Discard" }).click();
  await expect(ask).toBeHidden();
  await expect(skip).toHaveValue("rerun");
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Library" }).click();
  await expect(ask).toBeVisible();
});

test("a failed channel search says why, even without results", async ({ page }) => {
  await page.route("**/api/search/channels?*", (route) => route.fulfill({ status: 502, body: "Kick refused the request (403)" }));
  await page.goto("/");
  const dialog = await recordDialog(page, "https://kick.com/xqc");
  await expect(dialog.getByText("Search failed: Kick refused the request (403)")).toBeVisible();
});

async function pasteAddress(page: Page, answer: object) {
  const asked: string[] = [];
  await page.route("**/api/sites/probe", (route) => (asked.push(route.request().postDataJSON().url), route.fulfill({ json: answer })));
  await page.goto("/");
  const dialog = await recordDialog(page, ADDRESS);
  return { dialog, asked };
}

test("an address is probed and recorded with the chosen tool", async ({ page }) => {
  const searched: string[] = [];
  page.on("request", (r) => r.url().includes("/api/search/channels") && searched.push(r.url()));
  let posted: unknown = null;
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [] }));
  await page.route("**/api/channels", (route) => {
    if (route.request().method() !== "POST") return route.fulfill({ json: posted ? [schedule("web:example-tv-news", "Example News", 0)] : [] });
    posted = route.request().postDataJSON();
    return route.fulfill({ json: { login: "web:example-tv-news", display_name: "Example News" } });
  });
  const { dialog, asked } = await pasteAddress(page, probed());
  await expect(dialog.getByRole("option").filter({ hasText: "Example News" })).toContainText("example.tv/news");
  const tools = dialog.getByRole("radiogroup", { name: "Record with" });
  await expect(tools.getByRole("radio", { name: "Streamlink" })).toHaveAttribute("aria-checked", "true");
  await tools.getByRole("radio", { name: "yt-dlp" }).click();
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect.poll(() => posted).toEqual({ channel: ADDRESS, tool: "yt-dlp", quality: "best", mode: "always", video: null });
  await expect(page.getByText("Example News: will record every stream")).toBeVisible();
  // asked once, and not searched for as a channel name
  expect(asked).toEqual([ADDRESS]);
  expect(searched).toEqual([]);
  await page.goto("/channels");
  const channel = page.getByRole("main").getByRole("listitem").filter({ hasText: "Example News" });
  await expect(channel.getByRole("img", { name: "Other sites" })).toBeVisible();
});

test("an address only yt-dlp can record disables Streamlink", async ({ page }) => {
  const { dialog } = await pasteAddress(page, probed({ streamlink: false }));
  const tools = dialog.getByRole("radiogroup", { name: "Record with" });
  await expect(tools.getByRole("radio", { name: "Streamlink" })).toBeDisabled();
  await expect(tools.getByRole("radio", { name: "Streamlink" })).toHaveAttribute("title", "Can't record this address");
  await expect(tools.getByRole("radio", { name: "yt-dlp" })).toHaveAttribute("aria-checked", "true");
  await expect(dialog.getByRole("button", { name: "Record" })).toBeEnabled();
});

test("an address only Streamlink can record may be live: nobody asked whether it is", async ({ page }) => {
  let posted: { mode?: string } = {};
  const rules: string[] = [];
  page.on("request", (r) => /\/api\/channels\/.+\/rules/.test(r.url()) && rules.push(r.url()));
  await page.route("**/api/channels", (route) => {
    if (route.request().method() !== "POST") return route.fulfill({ json: [] });
    posted = route.request().postDataJSON();
    return route.fulfill({ json: { login: "web:example-tv-news", display_name: "Example News" } });
  });
  const { dialog } = await pasteAddress(page, probed({ ytdlp: false, live: false }));
  const option = dialog.getByRole("option").filter({ hasText: "Example News" });
  await expect(option).toBeVisible();
  await expect(option.getByText("Live", { exact: true })).toHaveCount(0);
  await dialog.getByRole("radio", { name: "This stream" }).click();
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect.poll(() => posted.mode).toBe("current");
  // a new site has no rules to ask for
  expect(rules).toEqual([]);
});

test("an address that already is a channel is recorded as that channel", async ({ page }) => {
  let posted: unknown = null;
  await page.route("**/api/channels", (route) => {
    if (route.request().method() !== "POST") return route.fulfill({ json: [schedule("web:example-tv-news", "Example News", 0)] });
    posted = route.request().postDataJSON();
    return route.fulfill({ json: { login: "web:example-tv-news", display_name: "Example News" } });
  });
  const { dialog } = await pasteAddress(page, probed({ key: "web:example-tv-news" }));
  await expect(dialog.getByText("Already one of your channels.")).toBeVisible();
  await expect(dialog.getByRole("link", { name: "Open channel" })).toHaveAttribute("href", /\/channel\/?\?name=web%3Aexample-tv-news$/);
  await expect(dialog.getByRole("radiogroup", { name: "Record with" })).toBeHidden();
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect.poll(() => posted).toEqual({ channel: "web:example-tv-news", quality: "best", mode: "always", video: null });
});

test("an address that can't be recorded says why", async ({ page }) => {
  const refusals: [object, string][] = [
    [{ status: 400, body: "Cloud metadata addresses aren't allowed" }, "Cloud metadata addresses aren't allowed"],
    [{ json: probed({ streamlink: false, ytdlp: false, live: false }) }, "Neither Streamlink nor yt-dlp can record this address"],
    [{ json: probed({ live: false, finished: true }) }, "Tapedeck records live streams from other sites, not finished videos"],
  ];
  let answer = {};
  await page.route("**/api/sites/probe", (route) => route.fulfill(answer));
  await page.goto("/");
  const dialog = await recordDialog(page);
  for (const [i, [refusal, why]] of refusals.entries()) {
    answer = refusal;
    await dialog.getByPlaceholder("Channel, @handle or link").fill(`${ADDRESS}/${i}`);
    await expect(dialog.getByText(why)).toBeVisible();
    await expect(dialog.getByRole("radiogroup", { name: "Record with" })).toBeHidden();
    await expect(dialog.getByRole("button", { name: "Record" })).toBeDisabled();
  }
});

test("typing a name sends no probe, and an address typed by hand one", async ({ page }) => {
  const asked: string[] = [];
  await page.route("**/api/sites/probe", (route) => (asked.push(route.request().postDataJSON().url), route.fulfill({ json: probed() })));
  await searchFinds(page);
  await page.goto("/");
  const dialog = await recordDialog(page);
  const field = dialog.getByPlaceholder("Channel, @handle or link");
  await field.pressSequentially("vexaplays");
  await expect(dialog.getByRole("option").filter({ hasText: "vexaplays" })).toBeVisible();
  expect(asked).toEqual([]);
  await field.fill("");
  // slower than the 250 ms a name waits: each prefix of the address would be asked about
  await field.pressSequentially("https://ex.tv", { delay: 350 });
  await expect(dialog.getByRole("option").filter({ hasText: "Example News" })).toBeVisible();
  expect(asked).toEqual(["https://ex.tv"]);
});

test("a link to a past stream shows it and queues its download", async ({ page }) => {
  const asked: string[] = [];
  const posted: unknown[] = [];
  await page.route("**/api/vods*", async (route) => {
    if (route.request().method() === "POST") {
      posted.push(route.request().postDataJSON());
      return route.fulfill({ json: { id: 1 } });
    }
    asked.push(new URL(route.request().url()).searchParams.get("link") ?? "");
    await route.fulfill({ json: [vod("2923224397")] });
  });
  const searched: string[] = [];
  await page.route("**/api/search/channels*", (route) => (searched.push(route.request().url()), route.fulfill({ json: [] })));
  await page.goto("/");
  const dialog = await recordDialog(page, "https://www.twitch.tv/videos/2923224397");
  await expect(dialog.getByText("Past stream 2923224397")).toBeVisible();
  await expect(dialog.getByText(/VexaPlays · .* · 1h 2m/)).toBeVisible();
  // it is the stream that gets downloaded: no channel to schedule, so no search for one and no Record button
  await expect(dialog.getByRole("button", { name: /^Record/ })).toHaveCount(0);
  await expect(dialog.getByRole("checkbox")).toBeChecked();
  await dialog.getByRole("button", { name: "Download", exact: true }).click();
  await expect(page.getByText("Download queued. It shows under Activity › Jobs.")).toBeVisible();
  await expect(dialog).toBeHidden();
  expect(asked).toEqual(["https://www.twitch.tv/videos/2923224397"]);
  expect(posted).toEqual([{ link: "https://www.twitch.tv/videos/2923224397", quality: "best" }]);
  expect(searched).toEqual([]);
});

test("a link to a YouTube stream that has ended offers its download", async ({ page }) => {
  const link = "https://youtu.be/qL0wnGz_-wg";
  await searchFinds(page, found(YOUTUBE, "@LofiGirl", { past: true }));
  await page.route("**/api/vods*", (route) => route.fulfill({ json: [vod("qL0wnGz_-wg", { login: YOUTUBE, display_name: "@LofiGirl", link })] }));
  await page.goto("/");
  const dialog = await recordDialog(page, link);
  await expect(dialog.getByText("Past stream qL0wnGz_-wg")).toBeVisible();
  await expect(dialog.getByRole("button", { name: /^Record/ })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Download", exact: true })).toBeEnabled();
});

test("Ctrl K finds a clip by its name and a bookmark by its note, and opens the recording there", async ({ page }) => {
  const id = seedRecording({ title: "Search source" });
  const clip = seedClip(id, { start: 30, end: 45, name: "Flawless parry" });
  await page.request.post(`/api/history/${id}/bookmarks`, { data: { at: 42, note: "Hidden lever" } });
  await searchFinds(page);
  for (const [heading, name, text, address, opened] of [
    ["Clips", "parry", "0:30Flawless parrySearch source", `/watch?id=${id}&clip=${clip}`, page.getByRole("dialog", { name: /Flawless parry/ })],
    ["Bookmarks", "lever", "0:42Hidden leverSearch source", `/watch?id=${id}`, panelOf(page, "Bookmarks").getByRole("button", { name: /^0:42.*Hidden lever/ })],
  ] as const) {
    await page.goto("/");
    const dialog = await recordDialog(page, name);
    await expect(dialog.getByText(heading, { exact: true })).toBeVisible();
    const hit = dialog.getByRole("link", { name });
    await expect(hit).toHaveText(text);
    await hit.click();
    await expect(page).toHaveURL(address);
    await expect(opened).toBeVisible();
  }
  await expect.poll(() => page.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime)).toBeGreaterThanOrEqual(42);
});

test("a search result picked again goes to its moment again", async ({ page }) => {
  const id = seedRecording({ title: "Heard twice" });
  await page.request.post(`/api/history/${id}/bookmarks`, { data: { at: 42, note: "Again please" } });
  await searchFinds(page);
  await page.goto("/");
  const video = page.locator("video");
  const at = () => video.evaluate((v: HTMLVideoElement) => v.currentTime);
  // a few seconds later, further on, and in theater mode
  for (const [i, to] of [46, 100, 100, 46].entries()) {
    const dialog = await recordDialog(page, "again please");
    await dialog.getByRole("link", { name: /Again please/ }).click();
    await expect(page).toHaveURL(`/watch?id=${id}`);
    await expect.poll(async () => Math.floor(await at()), { message: `pick ${i + 1}` }).toBe(42);
    await video.evaluate((v: HTMLVideoElement, to) => (v.pause(), (v.currentTime = to)), to);
    await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuenow", String(to));
    if (i === 1) await page.keyboard.press("t");
  }
  // none of the picks is a step on the way back: out of theater mode, then to where the recording was opened
  await page.goBack();
  await expect(page.locator("[data-theater]")).toHaveCount(0);
  await page.goBack();
  await expect(page.getByRole("heading", { name: "Now", exact: true })).toBeVisible();
});

test("Ctrl K finds what was written in chat and opens the recording with its chat searching for it", async ({ page }) => {
  const id = seedRecording({
    title: "Chat search source",
    chat: [
      { at: 20, user: "moss_beard", text: "Zweihander is down" },
      { at: 30, user: "quietwolf", text: "what a fight" },
      { at: 80, user: "quietwolf", text: "zweihander again, LUL" },
    ],
  });
  // recordings seeded into the database aren't in the index yet: turned off and on again, chat search reads them in
  await page.goto("/settings?section=library");
  const toggle = page.getByRole("switch", { name: "Search across all chats" });
  await expect(toggle).toBeChecked();
  for (const [checked, says] of [[false, /^Ctrl K doesn't search the chats/], [true, /^Ctrl K also finds what was written in chat\./]] as const) {
    await toggle.click();
    await saveSettings(page);
    await page.reload();
    await expect(toggle).toBeChecked({ checked });
    await expect(page.getByText(says)).toBeVisible();
  }
  await expect.poll(async () => (await (await page.request.get("/api/search/chat?q=zweihander")).json()).length).toBe(1);
  await searchFinds(page);
  await page.goto("/");
  const dialog = await recordDialog(page, "zweihander");
  await expect(dialog.getByText("Written in chat")).toBeVisible();
  const hit = dialog.getByRole("link", { name: /moss_beard/ });
  await expect(hit).toHaveText("0:20moss_beard: Zweihander is downChat search source+1");
  await expect(hit.locator("mark")).toHaveText("Zweihander");
  await hit.click();
  await expect(page).toHaveURL(`/watch?id=${id}&chat=zweihander`);

  // the chat lists the recording's messages with the word, in place of the replay
  const chat = panelOf(page, "Chat replay");
  await expect(chat.getByPlaceholder("Search what was written")).toHaveValue("zweihander");
  await expect(chat.getByText("2 messages")).toBeVisible();
  await expect(chat.getByRole("listitem")).toHaveText(["0:20moss_beard: Zweihander is down", "1:20quietwolf: zweihander again, LUL"]);
  await expect(chat.locator("mark")).toHaveText(["Zweihander", "zweihander"]);
  // one of them plays the video from there
  const video = page.locator("video");
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await chat.getByRole("button", { name: /zweihander again/ }).click();
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.currentTime)).toBeGreaterThanOrEqual(80);
});

test("a click outside or Cancel closes the Record dialog, which opens empty again, but a press that only ends outside doesn't", async ({ page }) => {
  await page.goto("/");
  const dialog = await recordDialog(page);
  const field = dialog.getByPlaceholder("Channel, @handle or link");
  for (const close of [() => page.mouse.click(8, 8), () => dialog.getByRole("button", { name: "Cancel" }).click()]) {
    await field.fill("vexa");
    await close();
    await expect(dialog).toBeHidden();
    await recordDialog(page);
    await expect(field).toHaveValue("");
  }
  await field.fill("selected with the mouse");
  const box = (await field.boundingBox())!;
  await page.mouse.move(box.x + 10, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(8, 8);
  await page.mouse.up();
  await expect(dialog).toBeVisible();
});

test("a channel that can't be added leaves the Record dialog as it was filled in", async ({ page }) => {
  await searchFinds(page, found("vexa", "Vexa"));
  let refuse = true;
  await page.route("**/api/channels", (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    const why = "Twitch isn't set up yet: enter its Client ID and Secret under Settings › Services › Twitch";
    return refuse ? route.fulfill({ status: 400, body: why }) : route.fulfill({ json: { login: "vexa", display_name: "Vexa" } });
  });
  await page.goto("/");
  const dialog = await recordDialog(page, "vexa");
  await dialog.getByRole("radio", { name: "Next stream" }).click();
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect(dialog.getByText(/^Twitch isn't set up yet/)).toBeVisible();
  await expect(dialog.getByPlaceholder("Channel, @handle or link")).toHaveValue("vexa");
  await expect(dialog.getByRole("radio", { name: "Next stream" })).toBeChecked();
  refuse = false;
  await dialog.getByRole("button", { name: "Record" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("Vexa: will record the next stream")).toBeVisible();
});

test("a schedule the Record dialog added can be undone, one that was there can't", async ({ page }) => {
  await searchFinds(page, found("kick:undomoss", "undomoss"));
  const asked: string[] = [];
  const schedules: object[] = [];
  await page.route("**/api/channels", (route) =>
    route.fulfill({ json: route.request().method() === "POST" ? { login: "kick:undomoss", display_name: "undomoss" } : schedules }),
  );
  await page.route("**/api/channels/*/always", (route) => (asked.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`), route.fulfill({ status: 204 })));
  await page.goto("/");
  await recordDialog(page, "undomoss");
  await expect(page.getByRole("option").filter({ hasText: "undomoss" }).first()).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByText("undomoss: will record every stream")).toBeVisible();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => asked).toEqual(["DELETE /api/channels/kick%3Aundomoss/always"]);

  schedules.push(schedule("kick:undomoss", "undomoss", 0));
  await recordDialog(page, "undomoss");
  await expect(page.getByRole("option").filter({ hasText: "undomoss" }).first()).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByText("undomoss: will record every stream")).toBeVisible();
  await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(0);
});
