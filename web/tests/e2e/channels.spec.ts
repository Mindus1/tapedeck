// System tests: the channels, a channel's page with its rules and schedules, imports and past streams.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import type { Page, Route } from "@playwright/test";
import {
  ADDRESS, answerWith, connectDrive, dir, expect, found, menuOf, probed, recordDialog, saveRules, schedule, seedRecording, stubChannels, test, vod,
  YOUTUBE,
} from "./fixtures";

test("channel live state refreshes without reloading the page", async ({ page }) => {
  let checks = 0;
  await answerWith(page, "**/api/settings", { poll_interval_secs: 60 });
  await page.route("**/api/live?*", async (route) => {
    const live = ++checks > 1;
    await route.fulfill({ json: { login: "kick:test", live,
      user: { display_name: "test", profile_image_url: "" },
      stream: live ? { title: "Fresh channel title", game_name: "" } : null } });
  });
  await page.clock.install();
  await page.goto("/channel?name=kick:test");
  await expect.poll(() => checks).toBe(1);
  await expect(page.getByText("Fresh channel title")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "test", exact: true })).toBeVisible();
  await page.clock.fastForward(60_000);
  await expect(page.getByText("Fresh channel title")).toBeVisible();
  expect(checks).toBe(2);
});

test("a page with unsaved rules asks before it is left", async ({ page }) => {
  const skip = page.getByLabel("Skip titles containing (comma-separated)");
  const ask = page.getByRole("dialog", { name: "Unsaved changes" });
  const answer = (name: string) => ask.getByRole("button", { name, exact: true }).click();
  const rulesUrl = "/api/channels/unsavedchannel/rules";
  const saved = async () => (await (await page.request.get(rulesUrl)).json()).exclude;
  const nav = page.getByRole("navigation").first();
  // as on a busy machine: the browser's close event comes well after Escape closed the dialog, and after the next question
  await page.addInitScript(() =>
    addEventListener(
      "close",
      (e) => {
        if (!e.isTrusted) return;
        e.stopImmediatePropagation();
        setTimeout(() => e.target!.dispatchEvent(new Event("close")), 300);
      },
      true,
    ),
  );
  await page.goto("/channel?name=unsavedchannel");
  await page.getByText("What to record").click();
  // the note beside Save takes the edits back, and nothing asks any more
  await skip.fill("rerun");
  await page.getByRole("button", { name: "Discard" }).click();
  await expect(skip).toHaveValue("");
  await nav.getByRole("link", { name: "Calendar" }).click();
  await expect(page).toHaveURL(/calendar/);
  await page.goBack();
  await page.getByText("What to record").click();
  await skip.fill("rerun");

  // a link: staying keeps the edits, as Escape does
  await nav.getByRole("link", { name: "Calendar" }).click();
  await expect(ask).toContainText("What you changed in Rules is lost if you leave now.");
  await expect(ask.getByRole("button", { name: "Save and leave" })).toBeFocused();
  await answer("Keep editing");
  await expect(ask).toBeHidden();
  await nav.getByRole("link", { name: "Calendar" }).click();
  await page.keyboard.press("Escape");
  await expect(ask).toBeHidden();
  await expect(skip).toHaveValue("rerun");
  await expect(page).toHaveURL(/unsavedchannel/);

  // Back and Forward ask as well, and go there once answered
  await page.evaluate(() => history.forward());
  await expect(ask).toBeVisible();
  await expect(page).toHaveURL(/unsavedchannel/);
  await answer("Discard");
  await expect(page).toHaveURL(/calendar/);
  expect(await saved()).toEqual([]);

  // what can't be saved keeps the page
  await page.goto("/channel?name=unsavedchannel");
  await page.getByText("What to record").click();
  await skip.fill("rerun");
  await page.route(`**${rulesUrl}`, (route) => (route.request().method() === "PUT" ? route.fulfill({ status: 500, body: "disk full" }) : route.fallback()));
  await nav.getByRole("link", { name: "Calendar" }).click();
  await answer("Save and leave");
  await expect(ask.getByText("disk full")).toBeVisible();
  await expect(page).toHaveURL(/unsavedchannel/);
  await page.unroute(`**${rulesUrl}`);
  await answer("Save and leave");
  await expect(page).toHaveURL(/calendar/);
  expect(await saved()).toEqual(["rerun"]);

  // closing or reloading the tab: the browser's own question
  await page.goto("/channel?name=unsavedchannel");
  await page.getByText("What to record").click();
  await skip.fill("rerun, vod");
  const asked = page.waitForEvent("dialog");
  const reload = page.evaluate(() => location.reload());
  const question = await asked;
  expect(question.type()).toBe("beforeunload");
  await question.dismiss();
  await reload;
  await expect(skip).toHaveValue("rerun, vod");
});

test("a channel gets a priority in its rules", async ({ page }) => {
  const priority = page.getByRole("combobox", { name: "Priority" });
  await page.goto("/settings?section=twitch");
  await page.getByText("What to record").click();
  await expect(priority).toHaveValue(""); // a service's Normal is unset
  await priority.selectOption({ label: "Low" });
  await saveRules(page);

  await page.goto("/channel?name=firstinline");
  await page.getByText("What to record").click();
  await expect(priority.locator("option:checked")).toHaveText("Default: Low");
  await priority.selectOption({ label: "High" });
  await saveRules(page);
  await page.reload();
  await expect(page.getByText("1 set")).toBeVisible();
  await page.getByText("What to record").click();
  await expect(priority).toHaveValue("1");

  // another channel shows the service's, and saving its rules doesn't make it its own
  await page.goto("/channel?name=backoftheline");
  await page.getByText("What to record").click();
  await expect(priority.locator("option:checked")).toHaveText("Default: Low");
  await saveRules(page);
  expect(await page.evaluate(() => fetch("/api/channels/backoftheline/rules").then((r) => r.json()))).toMatchObject({ priority: null, defaults: { priority: -1 } });
});

test("a channel turns off a rule its service sets", async ({ page }) => {
  const off = (rule: string) => page.getByRole("button", { name: `${rule}: Off` });
  await page.request.put("/api/services/twitch/rules", { data: { exclude: ["rerun"], min_minutes: 30 } });
  await page.goto("/channel?name=vexaplays");
  await page.getByText("What to record").click();
  await off("Skip titles containing (comma-separated)").click();
  await page.getByText("After recording").click();
  await off("Throw away recordings shorter than").click();
  await saveRules(page);
  const rules = await (await page.request.get("/api/channels/vexaplays/rules")).json();
  expect([rules.no_exclude, rules.min_minutes]).toEqual([true, 0]);
  // after a fresh load it shows as off, not as the service's default
  await page.reload();
  await page.getByText("After recording").click();
  await expect(off("Throw away recordings shorter than")).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("spinbutton", { name: "Throw away recordings shorter than" })).toHaveAttribute("placeholder", "Keep all");
  // typing a value turns it back on
  await page.getByRole("spinbutton", { name: "Throw away recordings shorter than" }).fill("10");
  await expect(off("Throw away recordings shorter than")).toHaveAttribute("aria-pressed", "false");
});

test("a rule's time window with one end set runs from or to what the other one shows", async ({ page }) => {
  const saved = async () => (await (await page.request.get("/api/channels/vexaplays/rules")).json()).hours;
  await page.request.put("/api/services/twitch/rules", { data: { hours: [8, 23] } });
  await page.goto("/channel?name=vexaplays");
  await page.getByText("What to record").click();
  const from = page.getByRole("spinbutton", { name: "Only streams starting between" });
  const before = page.getByRole("spinbutton", { name: "Only streams starting before" });
  await expect(before).toHaveAttribute("placeholder", "23");
  await from.fill("18");
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect.poll(saved).toEqual([18, 23]);
  await expect(before).toHaveValue("23");
  await from.fill("");
  await before.fill("12");
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect.poll(saved).toEqual([8, 12]);
  // neither: whatever the service sets
  await expect(from).toHaveValue("8");
  await from.fill("");
  await before.fill("");
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect.poll(saved).toBe(null);
});

test("a channel transcodes with its own codec, encoder and arguments, and shows what its service sets", async ({ page }) => {
  // the same encoders whatever this machine's ffmpeg has
  await answerWith(page, "**/api/storage/settings", {
    encoders: { av1: ["libsvtav1"], hevc: ["libx265"] },
    encoder_args: { libsvtav1: "-crf 35 -preset 8", libx265: "-crf 26 -preset medium" },
  });
  await page.request.put("/api/services/twitch/rules", { data: { transcode_codec: "hevc", transcode_encoder: "libx265", transcode_args: "-crf 30" } });
  await page.goto("/channel?name=vexaplays");
  await page.getByText("Transcoding").click();
  const codec = page.getByRole("combobox", { name: "Codec", exact: true });
  const encoder = page.getByRole("combobox", { name: "Encoder", exact: true });
  const args = page.getByRole("textbox", { name: "Quality arguments for ffmpeg" });
  await expect(codec.getByRole("option").first()).toHaveText("Default: HEVC (H.265)");
  await expect(encoder.getByRole("option").first()).toHaveText("Default: libx265");
  await expect(args).toHaveAttribute("placeholder", "Default: -crf 30");
  // another codec starts with its first encoder that works; picking one brings the arguments back
  // and decides the encoder, so there's no default to take
  await codec.selectOption("av1");
  await expect(encoder).toHaveValue("");
  await expect(encoder.getByRole("option").first()).toHaveText("Automatic");
  await expect(args).toBeHidden();
  // the service's arguments are for its libx265: this encoder gets its own
  await encoder.selectOption("libsvtav1");
  await expect(args).toHaveAttribute("placeholder", "-crf 35 -preset 8");
  await args.fill("-crf 40 -fpsmax 30");
  await saveRules(page);
  const rules = await (await page.request.get("/api/channels/vexaplays/rules")).json();
  expect([rules.transcode_codec, rules.transcode_encoder, rules.transcode_args, rules.transcode_same]).toEqual(["av1", "libsvtav1", "-crf 40 -fpsmax 30", null]);
  await page.reload();
  await page.getByText("Transcoding").click();
  await expect(args).toHaveValue("-crf 40 -fpsmax 30");
  // arguments that aren't quality options are refused, as in Settings
  await args.fill("-crf 40 -f mp4");
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect(page.getByText("-f isn't a quality option ffmpeg takes here")).toBeVisible();
  // the arguments go with the encoder they were written for
  await encoder.selectOption("");
  await expect(args).toBeHidden();
  // an encoder picked under the default codec keeps that codec, so a change above can't leave it with another
  await codec.selectOption("default");
  await encoder.selectOption("libx265");
  await expect(codec).toHaveValue("hevc");
  await expect(args).toHaveValue("");
  await saveRules(page);
  const saved = await (await page.request.get("/api/channels/vexaplays/rules")).json();
  expect([saved.transcode_codec, saved.transcode_encoder, saved.transcode_args]).toEqual(["hevc", "libx265", null]);
});

test("a channel's simulcast twin is saved with its rules", async ({ page }) => {
  await page.route("**/api/live?*", (route) => route.fulfill({ json: { login: YOUTUBE, live: false, stream: null, user: { display_name: "@LofiGirl", profile_image_url: "" } } }));
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Card with a twin" });
  await page.goto(`/channel?name=${YOUTUBE}`);
  const header = page.locator("section").first();
  const card = page.getByRole("listitem").filter({ has: page.getByRole("link", { name: /Card with a twin/ }) });
  await expect(card).toBeVisible();
  await expect(card.getByRole("img", { name: "YouTube" })).toHaveCount(0);
  // without twins: its own link, no platform mark (the link's only icon is the external one)
  // what the links read (the external icon's joiner aside)
  const links = (...texts: string[]) => texts.map((text) => new RegExp(`^${RegExp.escape(text)}\\W?$`));
  await expect(header.getByRole("link")).toHaveText(links("youtube.com/@LofiGirl"));
  await expect(header.getByRole("link").locator("svg")).toHaveCount(1);
  await page.getByText("Chat", { exact: true }).click();
  await page.getByLabel("Same streams on Twitch (simulcast)").fill("https://www.twitch.tv/LofiGirl");
  await saveRules(page);
  await page.reload();
  await expect(page.getByLabel("Same streams on Twitch (simulcast)")).toHaveValue("twitch.tv/lofigirl");
  await expect(header.getByRole("link")).toHaveText(links("youtube.com/@LofiGirl", "twitch.tv/lofigirl"));
  await expect(card.getByRole("img", { name: "YouTube" })).toBeVisible();
  await expect(header.getByRole("link", { name: "twitch.tv/lofigirl" })).toHaveAttribute("href", "https://www.twitch.tv/lofigirl");
  await expect(header.getByRole("link").first().locator("svg")).toHaveCount(2); // the YouTube mark, then the external icon
  // linked both ways, the YouTube twin by its handle
  await page.goto("/channel?name=lofigirl");
  await expect(header.getByRole("link")).toHaveText(links("twitch.tv/lofigirl", "youtube.com/@LofiGirl"));
  await expect(header.getByRole("link", { name: "youtube.com/@LofiGirl" })).toHaveAttribute("href", `https://www.youtube.com/channel/${YOUTUBE.slice(3)}`);
  await expect(page.getByText("1 set")).toBeVisible(); // its group, closed, says something is set
  await expect(page.getByLabel("Same streams on YouTube (simulcast)")).toHaveValue(/youtube\.com\/channel\//);
});

test("a simulcast field searches its platform for the channel and fills in the one picked", async ({ page }) => {
  const asked: URLSearchParams[] = [];
  const { promise: slow, resolve: answerSlow } = Promise.withResolvers<void>();
  await page.route("**/api/search/channels?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    asked.push(params);
    if (params.get("q") === "slowmoss") await slow;
    if (params.get("platform") === "youtube") return route.fulfill({ status: 502, body: "YouTube didn't answer" });
    // a Twitch channel in the answer isn't the Kick field's
    return route.fulfill({ json: [found("kick:searchmoss", "SearchMoss"), found("searchmoss", "SearchMoss on Twitch")] });
  });
  await page.goto("/channel?name=searchmoss");
  await page.getByText("Chat", { exact: true }).click();
  // typed into and emptied again, a field leaves nothing unsaved
  const youtube = page.getByLabel("Same streams on YouTube (simulcast)");
  await youtube.fill("x");
  await expect(page.getByRole("button", { name: "Discard" })).toBeVisible();
  await youtube.fill("");
  await expect(page.getByRole("button", { name: "Discard" })).toHaveCount(0);
  // empty: this channel's name, on that platform only
  await page.getByRole("button", { name: "Search Kick" }).click();
  const results = page.getByRole("list", { name: "Channels" });
  await expect(results.getByRole("button")).toHaveCount(1);
  expect([asked[0].get("q"), asked[0].get("platform")]).toEqual(["searchmoss", "kick"]);
  await results.getByRole("button", { name: /SearchMoss/ }).click();
  await expect(results).toBeHidden();
  await expect(page.getByLabel("Same streams on Kick (simulcast)")).toHaveValue("kick.com/searchmoss");
  // YouTube: a name is looked up as a handle, and a failure says why
  await youtube.fill("MossBeard");
  await page.getByRole("button", { name: "Search YouTube" }).click();
  await expect(page.getByText("Search failed: YouTube didn't answer")).toBeVisible();
  expect(asked[1].get("q")).toBe("@MossBeard");
  await youtube.fill("");
  // an answer that comes after the text changed shows nothing
  const kick = page.getByLabel("Same streams on Kick (simulcast)");
  await kick.fill("slowmoss");
  await page.getByRole("button", { name: "Search Kick" }).click();
  await expect.poll(() => asked.length).toBe(3);
  await kick.fill("kick.com/searchmoss");
  answerSlow();
  await expect(page.getByRole("button", { name: "Search Kick" })).toBeEnabled();
  await expect(results).toBeHidden();
  await saveRules(page);
  await page.reload();
  await expect(kick).toHaveValue("kick.com/searchmoss");
});

test("a channel's rules can pause a running recording while its title has a skip word", async ({ page }) => {
  await page.goto("/channel?name=pauser");
  await page.getByText("What to record").click();
  // the fields of a group line up, whatever stands above them
  const top = async (name: string) => (await page.getByRole("textbox", { name }).boundingBox())!.y;
  expect(await top("Only these categories (comma-separated)")).toBe(await top("Skip titles containing (comma-separated)"));
  const option = page.getByLabel("Pause while the title has one of these words");
  await page.getByLabel("Skip titles containing (comma-separated)").fill("VOD");
  await option.selectOption("on");
  await page.getByLabel("Pause after").fill("3");
  await saveRules(page);
  await expect(page.getByLabel("Pause after")).toBeVisible(); // the group stays open once saved
  await page.reload();
  await expect(page.getByText("3 set")).toBeVisible();
  await expect(option).toHaveValue("on");
  await expect(page.getByLabel("Pause after")).toHaveValue("3");
});

test("a channel's page lists its past streams, marks what the library has, and queues the ones picked", async ({ page }) => {
  seedRecording({ title: "Already here" });
  const posted: { link: string }[] = [];
  await page.route("**/api/vods*", async (route) => {
    if (route.request().method() === "POST") {
      posted.push(route.request().postDataJSON());
      return route.fulfill({ json: { id: 1 } });
    }
    expect(new URL(route.request().url()).searchParams.get("channel")).toBe("vexaplays");
    await route.fulfill({ json: [vod("4", { live: true }), vod("3"), vod("2", { history_id: 1 }), vod("1"), vod("0", { unfinished: true })] });
  });
  await page.goto("/channel?name=vexaplays");
  await page.getByRole("button", { name: "Actions for VexaPlays" }).click();
  await page.getByRole("button", { name: "Download past streams…" }).click();
  const dialog = page.getByRole("dialog", { name: "Past streams" });
  const row = (id: string) => dialog.locator("li", { hasText: `Past stream ${id}` });
  // nothing is picked for you; the running stream and one that is downloading can't be
  await expect(dialog.getByRole("checkbox", { checked: true })).toHaveCount(0);
  await expect(row("4").getByRole("checkbox")).toBeDisabled();
  await expect(row("4").getByText("Live")).toBeVisible();
  await expect(row("0").getByRole("checkbox")).toBeDisabled();
  await expect(row("2").getByRole("link", { name: "In your library" })).toHaveAttribute("href", "/watch?id=1");
  await expect(dialog.getByRole("button", { name: "Download", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: "Select what's missing" }).click();
  await expect(dialog.getByRole("checkbox", { checked: true })).toHaveCount(2);
  await dialog.getByRole("button", { name: "Download 2 streams" }).click();
  await expect(page.getByText("2 downloads queued. They show under Activity › Jobs.")).toBeVisible();
  expect(posted.map((p) => p.link)).toEqual(["https://www.twitch.tv/videos/3", "https://www.twitch.tv/videos/1"]);
  // other sites keep no past streams Tapedeck knows of: no such entry there
  seedRecording({ login: "web:anna", name: "anna", title: "A room" });
  await page.goto("/channel?name=web:anna");
  // the channel's own menu comes before those of its recordings
  await page.getByRole("button", { name: /^Actions for/ }).first().click();
  await expect(page.getByRole("button", { name: "Change picture…" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Download past streams…" })).toHaveCount(0);
});

test("a YouTube channel's past streams are offered, dated as near as YouTube says", async ({ page }) => {
  seedRecording({ login: YOUTUBE, name: "@LofiGirl", title: "Recorded live" });
  const ago = Math.floor(Date.now() / 1000) - 3 * 3600;
  await page.route("**/api/vods*", (route) =>
    route.fulfill({ json: [vod("qL0wnGz_-wg", { login: YOUTUBE, display_name: "@LofiGirl", started_at: ago, approximate: true })] }),
  );
  await page.goto(`/channel?name=${YOUTUBE}`);
  await page.getByRole("button", { name: /^Actions for/ }).first().click();
  await page.getByRole("button", { name: "Download past streams…" }).click();
  const dialog = page.getByRole("dialog", { name: "Past streams" });
  // "3 hours ago" says the day, not a time it doesn't know
  await expect(dialog.getByText(/^(Today|Yesterday) · 1h 2m$/)).toBeVisible();
});

test("the import dialog reads a Takeout subscriptions file", async ({ page }) => {
  await page.goto("/channels");
  await page.getByRole("button", { name: "Import followed channels" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: "YouTube" }).click();
  // another file of the archive says so, and the right one can still be picked
  await dialog.locator("input[type=file]").setInputFiles({ name: "comments.csv", mimeType: "text/csv", buffer: Buffer.from("Comment Id,Text\n1,hi\n") });
  await expect(dialog.getByText("No subscriptions in this file. Pick subscriptions.csv from the Takeout archive.")).toBeVisible();
  await dialog.locator("input[type=file]").setInputFiles({
    name: "subscriptions.csv",
    mimeType: "text/csv",
    buffer: Buffer.from(`Channel Id,Channel Url,Channel Title\nUC1DCedRgGHBdm81E1llLhOQ,http://www.youtube.com/channel/UC1DCedRgGHBdm81E1llLhOQ,"Pekora, ""usagi"""\n`),
  });
  await expect(dialog.getByText('Pekora, "usagi"')).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Record" })).toBeDisabled();
  await dialog.getByText('Pekora, "usagi"').click();
  await expect(dialog.getByRole("button", { name: "Record 1" })).toBeEnabled();
});

// Imports three followed channels, of which "gone" can't be added; `answer` holds each one's answer back.
async function importThree(page: Page, answer: () => Promise<unknown> = async () => {}) {
  const asked: string[] = [];
  await page.route("**/api/channels", async (route) => {
    if (route.request().method() !== "POST") return route.fulfill({ json: [] });
    const { channel } = route.request().postDataJSON();
    asked.push(channel);
    await answer();
    return channel === "gone" ? route.fulfill({ status: 404, body: "Twitch channel 'gone' not found" }) : route.fulfill({ json: { login: channel, display_name: channel } });
  });
  await answerWith(page, "**/api/settings", { twitch_account: "me" });
  await page.route("**/api/twitch/follows", (route) =>
    route.fulfill({ json: ["vexaplays", "gone", "mossbeard"].map((login) => ({ broadcaster_login: login, broadcaster_name: login })) }),
  );
  await page.goto("/channels");
  await page.getByRole("button", { name: "Import followed channels" }).click();
  const dialog = page.getByRole("dialog", { name: "Import followed channels" });
  await dialog.getByRole("radio", { name: "Twitch" }).click();
  for (const name of ["vexaplays", "gone", "mossbeard"]) await dialog.getByRole("checkbox", { name }).check();
  await dialog.getByRole("button", { name: "Record 3" }).click();
  return { dialog, asked };
}

test("closing the import of followed channels ends it with the channel being added", async ({ page }) => {
  const { promise: waiting, resolve: answer } = Promise.withResolvers<void>();
  const { dialog, asked } = await importThree(page, () => waiting);
  await expect(dialog.getByText("Adding 0 of 3")).toBeVisible();
  // what is being added stays as it was picked
  await expect(dialog.getByRole("radio", { name: "Kick" })).toBeDisabled();
  await expect(dialog.getByRole("checkbox", { name: "gone" })).toBeDisabled();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  answer();
  await expect(page.getByText("Recording every stream of 1 channel", { exact: true })).toBeVisible();
  expect(asked).toEqual(["vexaplays"]);
});

test("a followed channel that can't be added doesn't keep the others out", async ({ page }) => {
  const { dialog, asked } = await importThree(page);
  await expect.poll(() => asked).toEqual(["vexaplays", "gone", "mossbeard"]);
  await expect(dialog.getByRole("alert")).toHaveText("1 channel couldn't be added: Twitch channel 'gone' not found");
  // what is left is still picked, to be tried again or let go
  await expect(dialog.getByRole("checkbox", { checked: true })).toHaveCount(1);
  await expect(dialog.getByRole("checkbox", { name: "gone" })).toBeChecked();
});

test("a channel's recordings move to the current folders after a preview", async ({ page }) => {
  connectDrive();
  const id = seedRecording({ login: "relayout_e2e", name: "RelayoutE2E", title: "Old place" });
  const file = join(dir, "recordings", "RelayoutE2E", "Old_place.mp4");
  writeFileSync(file, "video");
  const dialog = page.getByRole("dialog", { name: "Move recordings to the current folders" });
  const open = async () => {
    await page.goto("/channel?name=relayout_e2e");
    const menu = await menuOf(page, "Actions for RelayoutE2E");
    await menu.getByRole("button", { name: "Move recordings to the current folders…" }).click();
  };
  await open();
  await expect(dialog.getByText("To move")).toBeVisible();
  await expect(dialog.getByText(join(dir, "recordings", "Twitch", "RelayoutE2E"), { exact: true })).toBeVisible();
  await expect(dialog.getByText(/Plex may take moved files for new ones/)).toBeVisible();
  await dialog.getByRole("button", { name: "Move recordings" }).click();
  await expect(page.getByText("Moving recordings to the current folders")).toBeVisible();
  const moved = async () => (await (await page.request.get(`/api/history/${id}`)).json()).file as string;
  await expect.poll(moved).toContain(join("recordings", "Twitch", "RelayoutE2E"));
  // the empty folder goes right after the recording points to its new place
  await expect.poll(() => existsSync(file) || existsSync(dirname(file))).toBe(false);
  expect(readFileSync(await moved(), "utf8")).toBe("video");
  // its job ends a moment after the recording says where it is, and until then it can't move again
  const waiting = async () => (await (await page.request.get("/api/storage/relayout?channel=relayout_e2e")).json()).left_out;
  await expect.poll(waiting).toEqual([]);

  await open();
  await expect(dialog.getByText("Every recording is where the current settings put it.")).toBeVisible();
  await dialog.getByRole("button", { name: "Close" }).click();

  // it goes by the saved settings: not while names are changed and unsaved
  await page.goto("/settings?section=recording");
  const button = page.getByRole("button", { name: "Move recordings…" });
  await expect(button).toBeEnabled();
  await page.getByRole("textbox", { name: "File names" }).fill("{title}");
  await expect(button).toBeDisabled();
  await expect(page.getByText("Save your changes first.")).toBeVisible();
  await page.getByRole("button", { name: "Discard" }).click();
  await button.click();
  await expect(dialog.getByRole("heading", { name: "Move recordings to the current folders" })).toBeVisible();
});

test("the channel list shows services like the Library, and Reset filters shows all", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3), schedule("kick:anna", "anna", 1, [], { paused: true }));
  await page.goto("/channels");
  const reset = page.getByRole("button", { name: "Reset filters" });
  await expect(reset).toBeHidden();
  await page.getByRole("button", { name: /^Shown services/ }).click();
  await page.locator("[popover]:popover-open").getByRole("checkbox", { name: "Twitch", exact: true }).uncheck();
  await page.keyboard.press("Escape");
  await expect(page.getByText("Vexa", { exact: true })).toBeHidden();
  // kept in the browser like the Library's
  await page.reload();
  await expect(page.getByText("anna", { exact: true })).toBeVisible();
  await expect(page.getByText("Vexa", { exact: true })).toBeHidden();
  // nothing under a filter says so, and the address keeps it
  await page.getByRole("button", { name: /^Recording/ }).click();
  await expect(page.getByText("No channels match the filter.")).toBeVisible();
  await page.getByRole("button", { name: /^Paused/ }).click();
  await page.getByRole("link", { name: "anna" }).click();
  await expect(page).toHaveURL(/\/channel\/?\?name=/);
  await page.goBack();
  await expect(page.getByRole("button", { name: /^Paused/ })).toHaveAttribute("aria-pressed", "true");
  await reset.click();
  await expect(page.getByText("Vexa", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: /^All/ })).toHaveAttribute("aria-pressed", "true");
  await expect(reset).toBeHidden();
});

test("a cleanup limit being typed stays when the count of tonight's recordings changes", async ({ page }) => {
  seedRecording({ title: "Kept for now" });
  let tonight = 0;
  await answerWith(page, "**/api/channels/vexaplays/retention", () => ({ expired_now: tonight }));
  await page.clock.install();
  await page.goto("/channel?name=vexaplays");
  const days = page.getByRole("spinbutton", { name: "Delete recordings older than" });
  await days.fill("30");
  // the page reads the channel again every 30 s
  tonight = 1;
  await page.clock.fastForward(30_000);
  await expect(page.getByText("Tonight: 1 recording.")).toBeVisible();
  await expect(days).toHaveValue("30");
});

test("tonight's count on a channel's page opens the list of its recordings that go", async ({ page }) => {
  seedRecording({ login: "tidymoss", name: "TidyMoss", title: "Goes tonight", started: 1_790_000_000, video: true });
  seedRecording({ login: "tidymoss", name: "TidyMoss", title: "Newest stays", started: 1_790_100_000, video: true });
  seedRecording({ login: "tidyother", name: "TidyOther", title: "Goes on another channel", started: 1_790_000_000, video: true });
  const rules = (login: string, data: object) => page.request.put(`/api/channels/${login}/retention`, { data });
  await rules("tidymoss", { keep_last: 1 });
  await rules("tidyother", { keep_days: 1 });
  await page.goto("/channel?name=tidymoss");
  await page.getByRole("button", { name: "Tonight: 1 recording." }).click();
  const dialog = page.getByRole("dialog", { name: "Cleanup tonight" });
  await expect(dialog.getByRole("listitem")).toHaveCount(1);
  await expect(dialog.getByRole("link", { name: "Goes tonight" })).toBeVisible();
  // once nothing goes any more, the button is still there for the focus to come back to
  await dialog.getByRole("button", { name: "Star: Goes tonight" }).click();
  await expect(dialog.getByText("Nothing moves to the trash tonight.")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Tonight: 0 recordings." })).toBeFocused();
  for (const login of ["tidymoss", "tidyother"]) await rules(login, {});
});

test("several channels are removed together", async ({ page }) => {
  const rest = (login: string, display_name: string) => ({
    login, display_name, profile_image_url: null, recordings: 2, bytes: 2 ** 30, seconds: 3600, video_seconds: 3600, twins: [], removing: null,
  });
  await page.route("**/api/channels", (route) => route.fulfill({ json: [] }));
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [rest("moss", "MossBeard"), rest("kick:xqc", "xQc")] }));
  await page.route("**/api/history?login=*", (route) => route.fulfill({ json: [] }));
  await page.goto("/channels");
  await page.getByRole("checkbox", { name: "Select MossBeard" }).check();
  await page.getByRole("checkbox", { name: "Select xQc" }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Remove channels…" }).click();
  await expect(page.getByRole("dialog", { name: "Remove 2 channels?" })).toBeVisible();
});

test("deleting a schedule keeps the channel listed, as not scheduled", async ({ page }) => {
  seedRecording({ title: "Kept" });
  let deleted = false;
  await page.route("**/api/channels", (route) => route.fulfill({ json: deleted ? [] : [schedule("vexaplays", "VexaPlays", 1)] }));
  await page.route("**/api/channels/vexaplays/always", (route) => ((deleted = true), route.fulfill({ status: 204 })));
  await page.goto("/channels");
  const row = page.getByRole("main").getByRole("listitem").filter({ hasText: "VexaPlays" });
  // listed once, though its schedule isn't in the database the list of unscheduled ones comes from
  await expect(row.getByText("Waiting for a stream")).toBeVisible();
  await expect(row).toHaveCount(1);
  await page.getByRole("button", { name: "Actions for VexaPlays" }).click();
  await page.getByRole("button", { name: "Delete schedule" }).click();
  await page.getByRole("button", { name: "Delete schedule: click to confirm" }).click();
  await expect(row.getByText("Not scheduled")).toBeVisible();
  await page.getByRole("button", { name: /^Not scheduled \d+$/ }).click();
  await expect(row).toBeVisible();
  await page.getByRole("button", { name: "Actions for VexaPlays" }).click();
  await expect(page.getByRole("button", { name: "Schedule channel…" })).toBeVisible();
});

test("removing a channel asks first, then its recordings go to the trash, one only a viewer starred too", async ({ page }) => {
  seedRecording({ login: "leaver", name: "Leaver", title: "First of two", starredBy: "viewer" });
  seedRecording({ login: "leaver", name: "Leaver", title: "Second of two" });
  await page.goto("/channel?name=leaver");
  await page.getByRole("button", { name: /^Actions for/ }).first().click();
  await page.getByRole("button", { name: "Remove channel…" }).click();
  const dialog = page.getByRole("dialog", { name: "Remove Leaver?" });
  await expect(dialog.getByText(/^Its 2 recordings \(.+\) move to the trash/)).toBeVisible();
  await expect(dialog.getByText("1 of them is starred.")).toBeVisible();
  await dialog.getByRole("button", { name: "Remove channel" }).click();
  await expect(page).toHaveURL(/\/channels$/);
  await expect(page.getByText("Leaver removed. Its recordings go to the trash.")).toBeVisible();
  await expect(page.getByRole("main").getByText("Leaver", { exact: true })).toBeHidden();
  await page.goto("/library?trash=true");
  await expect(page.getByText("First of two")).toBeVisible();
  await expect(page.getByText("Second of two")).toBeVisible();
});

test("a channel can't be removed while it isn't known what goes with it", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  await page.route("**/api/history?login=vexa", (route) => route.fulfill({ status: 500, body: "database is locked" }));
  await page.goto("/channels");
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await page.getByRole("button", { name: "Remove channel…" }).click();
  const dialog = page.getByRole("dialog", { name: "Remove Vexa?" });
  await expect(dialog.getByText("database is locked")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Remove channel" })).toBeDisabled();
});

test("a channel's page shows its recordings a few at a time, and keeps its filters when coming back to it", async ({ page }) => {
  for (let n = 1; n <= 70; n++) seedRecording({ login: "dawnwren", name: "Dawnwren", title: `Dawn ${n}`, watched: n === 70 ? undefined : 570 });
  await page.goto("/channel?name=dawnwren");
  const cards = page.locator("a", { hasText: /Dawn \d/ });
  await expect(cards).toHaveCount(60);
  await expect(page.getByRole("heading", { name: "Recordings 70" })).toBeVisible();
  await expect(async () => {
    await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
    await expect(cards).toHaveCount(70, { timeout: 1000 });
  }).toPass();

  const filter = page.getByRole("combobox", { name: "Watched" });
  await filter.selectOption({ label: "Not watched" });
  await expect(cards).toHaveCount(1);
  await cards.click();
  await expect(page).toHaveURL(/\/watch/);
  await page.goBack();
  await expect(page).toHaveURL(/name=dawnwren&watched=no/);
  await expect(filter).toHaveValue("no");
  await expect(cards).toHaveCount(1);
});

test("a channel that can't be loaded isn't called unscheduled and empty", async ({ page }) => {
  await page.route("**/api/history?*", (route) => route.fulfill({ status: 500, body: "database is locked" }));
  await page.goto("/channel?name=vexaplays");
  await expect(page.getByText("database is locked")).toBeVisible();
  for (const claim of ["No recordings of this channel yet.", "Not scheduled", "Total size"]) await expect(page.getByText(claim)).toHaveCount(0);
  // what can be done about it stays
  await expect(page.getByRole("button", { name: "Actions for vexaplays" })).toBeVisible();
});

test("a channel opened from another one's page shows nothing of that one while it loads", async ({ page }) => {
  await page.route("**/api/channels", (route) => route.fulfill({ json: [schedule("vexa", "Vexa", 0), schedule("web:cam", "Harbor cam", 0)] }));
  // the other one's recordings never come
  await page.route("**/api/history?login=*", (route) => (route.request().url().includes("vexa") ? route.fulfill({ json: [] }) : undefined));
  await page.route("**/api/sites/probe", (route) => route.fulfill({ json: probed({ key: "web:cam", name: "Harbor cam" }) }));
  await page.goto("/channel?name=vexa");
  await expect(page.getByRole("heading", { name: "Vexa", level: 1 })).toBeVisible();
  // an address that is a channel already leads to its page
  const dialog = await recordDialog(page, ADDRESS);
  await dialog.getByRole("link", { name: "Open channel" }).click();
  await expect(page).toHaveURL(/name=web%3Acam/);
  await expect(page.getByRole("heading", { name: "Vexa", level: 1 })).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Actions for/ })).toHaveCount(0);
});

test("a channel without a schedule gets one again from its page", async ({ page }) => {
  seedRecording({ title: "From before" });
  const posted: unknown[] = [];
  await page.route("**/api/channels", async (route) => {
    if (route.request().method() === "GET") return route.fulfill({ json: posted.length ? [schedule("vexaplays", "VexaPlays", 1)] : [] });
    posted.push(route.request().postDataJSON());
    await route.fulfill({ json: { display_name: "VexaPlays" } });
  });
  await page.goto("/channel?name=vexaplays");
  await expect(page.getByText("Not scheduled")).toBeVisible();
  await page.getByRole("button", { name: "Actions for VexaPlays" }).click();
  await page.getByRole("button", { name: "Schedule channel…" }).click();
  const dialog = page.getByRole("dialog", { name: "Schedule channel" });
  await expect(dialog.getByRole("radio", { name: "Every stream" })).toBeChecked();
  await expect(dialog.getByRole("combobox")).toHaveValue("best");
  await dialog.getByRole("radio", { name: "Next stream" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  // nothing to replace: just the new schedule, and the page shows it
  await expect(page.getByText("Every stream · best")).toBeVisible();
  expect(posted).toEqual([{ channel: "vexaplays", quality: "best", mode: "next" }]);
});

test("the channel list filters by service and a schedule changes in place", async ({ page }) => {
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [] }));
  const calls: string[] = [];
  await page.route("**/api/channels", async (route) => {
    if (route.request().method() === "GET") return route.fulfill({ json: [schedule("vexa", "Vexa", 3), schedule("kick:anna", "anna", 1)] });
    calls.push(`POST ${route.request().postDataJSON().mode}`);
    await route.fulfill({ json: { display_name: "Vexa" } });
  });
  await page.route("**/api/channels/vexa/always", (route) => (calls.push("DELETE always"), route.fulfill({ status: 204 })));
  await page.goto("/channels");
  await expect(page.getByText("3 recordings")).toBeVisible();
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await page.getByRole("button", { name: "Change schedule…" }).click();
  const dialog = page.getByRole("dialog", { name: "Change schedule" });
  await dialog.getByRole("radio", { name: "Next stream" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  // the new schedule first, so a running recording it wants goes on
  await expect.poll(() => calls).toEqual(["POST next", "DELETE always"]);
});

test("a schedule that couldn't be changed keeps the dialog and what was picked, until all of it is saved", async ({ page }) => {
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [] }));
  let broken = "POST";
  const done: string[] = [];
  const answer = (route: Route, call: string, json: object) => {
    if (call.startsWith(broken)) return route.fulfill({ status: 500, body: `${broken} refused` });
    done.push(call);
    return route.fulfill({ json });
  };
  await page.route("**/api/channels", (route) =>
    route.request().method() === "GET"
      ? route.fulfill({ json: [schedule("vexa", "Vexa", 3)] })
      : answer(route, `POST ${route.request().postDataJSON().mode}`, { display_name: "Vexa" }),
  );
  await page.route("**/api/channels/vexa/always", (route) => answer(route, "DELETE always", {}));
  await page.goto("/channels");
  const open = async (kind: string) => {
    await page.getByRole("button", { name: "Actions for Vexa" }).click();
    await page.getByRole("button", { name: "Change schedule…" }).click();
    await dialog.getByRole("radio", { name: kind }).click();
  };
  const dialog = page.getByRole("dialog");
  await open("Next stream");
  for (const next of ["DELETE", "nothing"]) {
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog.getByText(`${broken} refused`)).toBeVisible();
    await expect(dialog.getByRole("radio", { name: "Next stream" })).toBeChecked();
    broken = next;
  }
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toHaveCount(0);
  expect(done).toEqual(["POST next", "POST next", "DELETE always"]);

  // planned days too: the old schedule would go on recording every stream
  broken = "DELETE";
  await open("On days…");
  await dialog.getByRole("button", { name: "Pick days…" }).click();
  await dialog.getByRole("checkbox", { name: "Repeat weekly" }).check();
  await dialog.getByRole("button", { name: "Mon", exact: true }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByText("DELETE refused")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Mon", exact: true })).toHaveAttribute("aria-pressed", "true");
  broken = "nothing";
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByText("Vexa: will record on the planned days")).toBeVisible();
});

test("a plan's days that couldn't be worked out say so only until they are", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  let broken = true;
  await page.route("**/api/plan/days", (route) => (broken ? route.fulfill({ status: 500, body: "database is locked" }) : route.continue()));
  await page.goto("/channels");
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await page.getByRole("button", { name: "Change schedule…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: "On days…" }).click();
  await dialog.getByRole("button", { name: "Pick days…" }).click();
  await expect(dialog.getByText("database is locked")).toBeVisible();
  broken = false;
  await dialog.getByRole("button", { name: "Next month" }).click();
  await expect(dialog.getByText("No days picked yet")).toBeVisible();
  await expect(dialog.getByText("database is locked")).toHaveCount(0);
});

test("a schedule in a quality that is gone shows and saves best", async ({ page }) => {
  // no OAuth token here, so no 1440p
  const plan = { dates: ["2099-01-01"], weekly: null, monthly: null, announced: false };
  await page.route("**/api/unscheduled", (route) => route.fulfill({ json: [] }));
  const saved: string[] = [];
  await page.route("**/api/channels", (route) => {
    if (route.request().method() === "GET") return route.fulfill({ json: [schedule("vexa", "Vexa", 3, [], { kind: "planned", quality: "1440p60", plan })] });
    saved.push(route.request().postDataJSON().quality);
    return route.fulfill({ json: { display_name: "Vexa" } });
  });
  await page.route("**/api/channels/vexa/planned", (route) => route.fulfill({ status: 204 }));
  await page.goto("/channels");
  const dialog = page.getByRole("dialog");
  for (const [item, pick] of [["Edit planned days", null], ["Change schedule…", "Every stream"]] as const) {
    await page.getByRole("button", { name: "Actions for Vexa" }).click();
    await page.getByRole("button", { name: item }).click();
    await expect(dialog.getByLabel("Quality")).toHaveValue("best");
    // that alone is no change to ask about
    await page.mouse.click(8, 8);
    await expect(dialog).toHaveCount(0);
    await page.getByRole("button", { name: "Actions for Vexa" }).click();
    await page.getByRole("button", { name: item }).click();
    if (pick) await dialog.getByRole("radio", { name: pick }).click();
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog).toHaveCount(0);
  }
  expect(saved).toEqual(["best", "best"]);

  // what a service that isn't installed offers nobody knows, so nothing of it counts as gone
  await stubChannels(page, schedule("zx:one", "One", 3, [], { kind: "planned", quality: "1080p", plan }));
  await page.reload();
  await page.getByRole("button", { name: "Actions for One" }).click();
  await page.getByRole("button", { name: "Edit planned days" }).click();
  await expect(dialog.getByLabel("Quality")).toHaveValue("1080p");
});

test("the days of a plan say their date, and which ones a rule repeats on", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3));
  await page.goto("/channels");
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await page.getByRole("button", { name: "Change schedule…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: "On days…" }).click();
  await dialog.getByRole("button", { name: "Pick days…" }).click();
  await dialog.getByRole("button", { name: "Next month" }).click();
  await dialog.getByRole("checkbox", { name: "Repeat weekly" }).check();
  await dialog.getByRole("button", { name: "Mon", exact: true }).click();
  const repeated = dialog.getByRole("button", { name: /Repeating rule$/ });
  await expect(repeated).toHaveCount(6); // one in each week shown
  await expect(repeated.first()).toHaveAccessibleName(/^Monday,? \d+ \w+ \d{4}, Repeating rule$/);
});

test("the channels show as a list or a grid, with their linked chats' services, and the browser keeps the choice", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 3, ["kick:vexa", YOUTUBE]), schedule("web:anna", "anna", 1));
  await page.goto("/channels");
  const view = (name: string) => page.getByRole("button", { name });
  await expect(view("List")).toHaveAttribute("aria-pressed", "true");
  const channels = page.getByRole("main").getByRole("listitem");
  const services = () => channels.evaluateAll((all) => all.map((c) => [...c.querySelectorAll("[role=img]")].map((mark) => mark.getAttribute("aria-label"))));
  for (const name of ["List", "Grid"]) {
    await view(name).click();
    await expect(view(name)).toHaveAttribute("aria-pressed", "true");
    await expect(channels).toContainText(["3 recordings", "anna"]);
    expect(await services()).toEqual([["Twitch", "Kick: vexa", "YouTube"], ["Other sites"]]);
  }
  // a card is a box of its own, side by side with the next
  const [first, second] = await channels.evaluateAll((all) => all.map((card) => card.getBoundingClientRect().y));
  expect(second).toBe(first);
  await page.reload();
  await expect(view("Grid")).toHaveAttribute("aria-pressed", "true");
});

test("a live channel that isn't recorded says which rule leaves its stream out", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 0));
  const live = { login: "vexa", live: true, stream: { title: "Weekend talk", game_name: "Just Chatting" }, user: { display_name: "Vexa", profile_image_url: "" } };
  let left_out: string | null = "category";
  await page.route("**/api/live?*", (route) => route.fulfill({ json: { ...live, left_out } }));
  await page.goto("/channel?name=vexa");
  await expect(page.getByText("Not recorded: the rules leave out this category.")).toBeVisible();
  left_out = null;
  await page.reload();
  await expect(page.getByText("Weekend talk")).toBeVisible();
  await expect(page.getByText(/^Not recorded/)).toHaveCount(0);
});

test("a paused channel's page says in words what it waits for", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 0, [], { paused: true }));
  await page.goto("/channel?name=vexa");
  await expect(page.getByText("Stopped by you. Records again after the channel has been offline for 5 minutes.")).toBeVisible();
});

test("a rule with a wrong value in a folded group is shown when it is saved", async ({ page }) => {
  await page.goto("/channel?name=foldedrule");
  const group = page.locator("summary").filter({ hasText: "After recording" });
  const min = page.getByRole("spinbutton", { name: "Throw away recordings shorter than" });
  await group.click();
  await min.fill("1.5");
  await group.click();
  await expect(min).toBeHidden();
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect(min).toBeFocused();
  await min.fill("2");
  await saveRules(page);
});

test("deleting the schedule of a running recording says that it stops, unless another one goes on with it", async ({ page }) => {
  const running = { recording: true };
  await stubChannels(page, schedule("vexa", "Vexa", 0, [], running));
  await page.goto("/channel?name=vexa");
  const menu = await menuOf(page, "Actions for Vexa");
  await menu.getByRole("button", { name: "Delete schedule" }).click();
  await expect(menu.getByText("Its running recording stops and is saved.")).toBeVisible();
  await stubChannels(page, schedule("vexa", "Vexa", 0, [], running), schedule("vexa", "Vexa", 0, [], { ...running, kind: "current" }));
  await page.reload();
  await menuOf(page, "Actions for Vexa");
  await menu.getByRole("button", { name: "Delete schedule: every stream" }).click();
  await expect(menu.getByText("click to confirm")).toBeVisible();
  await expect(menu.getByText("Its running recording stops and is saved.")).toHaveCount(0);
});

test("a long list of followed channels can be searched, and keeps what is picked in view", async ({ page }) => {
  await answerWith(page, "**/api/settings", { twitch_account: "me" });
  await page.route("**/api/twitch/follows", (route) =>
    route.fulfill({ json: Array.from({ length: 40 }, (_, i) => ({ broadcaster_login: `follow${i}`, broadcaster_name: `Follow${i}` })) }),
  );
  await page.goto("/channels");
  await page.getByRole("button", { name: "Import followed channels" }).click();
  const dialog = page.getByRole("dialog", { name: "Import followed channels" });
  await dialog.getByRole("checkbox", { name: "Follow3", exact: true }).check();
  const search = dialog.getByRole("searchbox", { name: "Search channels" });
  await search.fill("follow27");
  await expect(dialog.getByRole("listitem")).toHaveText(["Follow3", "Follow27"]);
  // let go, it is left out like the others
  await dialog.getByRole("checkbox", { name: "Follow3", exact: true }).click();
  await expect(dialog.getByRole("listitem")).toHaveText(["Follow27"]);
  await search.fill("nobody");
  await expect(dialog.getByText("Nothing found")).toBeVisible();
});
