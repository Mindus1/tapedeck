// System tests: Settings, this device's notifications and the system.
import { join } from "node:path";
import type { Page } from "@playwright/test";
import {
  answerWith, confirm, dir, expect, meAs, panelOf, recordDialog, saveRules, saveSettings, searchFinds, seedRecording, setSetting, test,
} from "./fixtures";

test("the settings fit beside the sidebar on a tablet, each control beside or under its label", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await meAs(page, { protected: true, viewer_password_set: true });
  for (const section of ["recording", "twitch", "library", "ai", "notifications", "access", "appearance", "system"]) {
    await page.goto(`/settings?section=${section}`);
    await expect(page.locator("main section").first()).toBeVisible();
    await expect(page.locator("main .animate-wait")).toHaveCount(0);
    for (const width of [768, 1024, 1200]) {
      await page.setViewportSize({ width, height: 1024 });
      const { overflow, squeezed } = await page.evaluate(() => ({
        overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        // rows whose label has less room than a few words need, or runs into the control
        squeezed: [...document.querySelectorAll<HTMLElement>("main label > span:first-child, main [role=group] > span:first-child")]
          .filter((label) => label.nextElementSibling?.tagName === "DIV" && (label.offsetWidth < Math.min(150, label.scrollWidth) || label.scrollWidth > label.clientWidth))
          .map((label) => label.innerText.split("\n")[0]),
      }));
      expect({ overflow, squeezed }, `${section} at ${width}`).toEqual({ overflow: 0, squeezed: [] });
    }
  }
  // a service's rules: two hours and a word don't fit half of a narrow card
  await page.goto("/settings?section=twitch");
  await page.setViewportSize({ width: 768, height: 1024 });
  await page.getByText("Was aufgenommen wird").click();
  expect((await page.getByLabel("Nur Streams mit Start vor").boundingBox())!.width).toBeGreaterThan(60);
});

test("settings collect edits in one draft until saved", async ({ page }) => {
  await page.goto("/settings?section=recording");
  const interval = page.getByLabel("Interval");
  const before = await interval.inputValue();
  await interval.fill("7");
  await expect(page.getByText("Unsaved changes in Recordings")).toBeVisible();
  await page.getByRole("button", { name: "Discard" }).click();
  await expect(interval).toHaveValue(before);

  await interval.fill("3");
  await page.getByLabel("Unit").selectOption({ label: "minutes" });
  await saveSettings(page);
  await page.reload();
  await expect(page.getByLabel("Interval")).toHaveValue("3");
});

test("what is typed while the settings are being saved stays, unsaved", async ({ page }) => {
  const { promise: waiting, resolve: answer } = Promise.withResolvers<void>();
  await page.route("**/api/settings", async (route) => {
    if (route.request().method() === "PUT") await waiting;
    await route.fallback();
  });
  await page.goto("/settings?section=recording");
  const names = page.getByRole("textbox", { name: "File names" });
  const most = page.getByRole("spinbutton", { name: "Record at most" });
  const before = await names.inputValue();
  await most.fill("7");
  await page.keyboard.press("Control+s");
  await names.fill("{channel} {title}");
  answer();
  await expect(page.getByText("Settings saved")).toBeVisible();
  await expect(names).toHaveValue("{channel} {title}");
  await expect(page.getByText("Unsaved changes in Recordings")).toBeVisible();
  await page.getByRole("button", { name: "Discard" }).click();
  await expect(names).toHaveValue(before);
  await expect(most).toHaveValue("7");
});

test("unsaved settings wait while another page is open, and the navigation marks them", async ({ page }) => {
  await page.goto("/settings?section=recording");
  await page.getByLabel("Interval").fill("7");
  await expect(page.getByText("Unsaved changes in Recordings")).toBeVisible();
  const nav = page.getByRole("navigation", { name: "Main" });
  const mark = nav.getByRole("link", { name: "Settings" }).getByRole("img", { name: "Unsaved changes" });
  await expect(mark).toBeVisible();

  await nav.getByRole("link", { name: "Activity" }).click();
  await expect(page.getByRole("heading", { name: "Activity", level: 1 })).toBeVisible();
  await expect(mark).toBeVisible();
  // the tab bar's
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(mark).toBeVisible();
  await page.setViewportSize({ width: 1920, height: 1080 });

  await page.goBack();
  await expect(page.getByLabel("Interval")).toHaveValue("7");
  await expect(page.getByText("Unsaved changes in Recordings")).toBeVisible();
  await page.getByRole("button", { name: "Discard" }).click();
  await expect(mark).toBeHidden();
});

test("the recording limit and the download limit are saved in Settings", async ({ page }) => {
  await page.goto("/settings?section=recording");
  const most = page.getByLabel("Record at most");
  const rate = page.getByLabel("Limit downloads to");
  await expect(most).toHaveValue("");
  await most.fill("2");
  await rate.fill("2.5");
  await saveSettings(page);
  await page.reload();
  await expect(most).toHaveValue("2");
  await expect(rate).toHaveValue("2.5");
  expect(await page.evaluate(() => fetch("/api/settings").then((r) => r.json()))).toMatchObject({ max_recordings: 2, download_rate_mb: 2.5 });

  await most.fill("0");
  await page.keyboard.press("Control+s");
  await expect(page.getByText("Record at least 1 stream at once, or leave the limit empty")).toBeVisible();
  // emptied: no limit
  await most.fill("");
  await rate.fill("");
  await saveSettings(page);
  await page.reload();
  await expect(most).toHaveValue("");
  expect(await page.evaluate(() => fetch("/api/settings").then((r) => r.json()))).toMatchObject({ max_recordings: null, download_rate_mb: null });
});

test("logging out asks about unsaved rules and settings while they can still be saved", async ({ page }) => {
  await meAs(page, { protected: true });
  let out = 0;
  await page.route("**/api/auth/logout", (route) => (out++, route.fulfill({ status: 204 })));
  // the browser's own question, which must not follow the app's
  let asked = 0;
  page.on("dialog", (d) => (asked++, d.accept()));
  const nav = page.getByRole("navigation", { name: "Main" });
  const ask = page.getByRole("dialog", { name: "Unsaved changes" });
  await page.goto("/channel?name=loggingout");
  await page.getByText("What to record").click();
  await page.getByLabel("Skip titles containing (comma-separated)").fill("rerun");
  await nav.getByRole("button", { name: "Log out" }).click();
  await expect(ask).toContainText("What you changed in Rules is lost");
  expect(out).toBe(0);
  await ask.getByRole("button", { name: "Discard" }).click();
  await page.waitForURL("**/login");
  expect([out, asked]).toEqual([1, 0]);

  // Settings' draft, which outlives its page: only that one can save it
  await page.goto("/settings?section=recording");
  await page.getByLabel("Interval").fill("7");
  await nav.getByRole("link", { name: "Activity" }).click();
  await expect(page.getByRole("heading", { name: "Activity", level: 1 })).toBeVisible();
  await nav.getByRole("button", { name: "Log out" }).click();
  await expect(ask).toContainText("What you changed in Settings is lost");
  await expect(ask.getByRole("button", { name: "Save and leave" })).toBeHidden();
  await expect(ask.getByRole("button", { name: "Keep editing" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(ask).toBeHidden();
  expect(out).toBe(1);
  await nav.getByRole("button", { name: "Log out" }).click();
  await ask.getByRole("button", { name: "Discard" }).click();
  await page.waitForURL("**/login");
  expect([out, asked]).toEqual([2, 0]);
});

test("a service's unsaved rules are asked about when another settings section is opened", async ({ page }) => {
  const ask = page.getByRole("dialog", { name: "Unsaved changes" });
  await page.goto("/settings?section=kick");
  await page.getByText("What to record").click();
  await page.getByLabel("Skip titles containing (comma-separated)").fill("rerun");
  await page.getByRole("link", { name: "Appearance" }).click();
  await expect(ask).toContainText("Default rules");
  await ask.getByRole("button", { name: "Keep editing" }).click();
  // a setting of the same section leaves nothing
  await page.getByRole("searchbox", { name: "Search settings" }).fill("session token");
  await page.keyboard.press("Enter");
  await expect(page.locator("#kick_token[data-flash]")).toBeVisible();
  await expect(ask).toHaveCount(0);
  // the search leads elsewhere too
  await page.getByRole("searchbox", { name: "Search settings" }).fill("accent");
  await page.keyboard.press("Enter");
  await expect(ask).toBeVisible();
  await ask.getByRole("button", { name: "Discard" }).click();
  await expect(page).toHaveURL(/section=appearance/);
  expect((await (await page.request.get("/api/services/kick/rules")).json()).exclude).toEqual([]);
});

test("names and folders show an example and are saved", async ({ page }) => {
  await page.goto("/settings?section=recording");
  const youtube = page.getByRole("textbox", { name: "YouTube folders" });
  const file = page.getByRole("textbox", { name: "File names" });
  await youtube.fill("{service}/");
  await page.getByRole("button", { name: "{year}" }).click(); // into the field used last
  await expect(page.getByText(new RegExp(`^YouTube/${new Date().getFullYear()}/@LofiGirl_`))).toBeVisible();
  await file.fill("{titel}");
  await expect(page.getByText(/^Unknown tags: \{titel\}/)).toBeVisible();
  await file.fill("{title}");
  await file.press("Home");
  await page.getByRole("button", { name: "{channel}" }).click(); // at the cursor, which stays after it
  await expect(file).toBeFocused();
  await page.keyboard.type(" ");
  await expect(page.getByText("Twitch/VexaPlays/VexaPlays Boss rush, no hits.mp4")).toBeVisible();
  await saveSettings(page);
  await page.reload();
  await expect(youtube).toHaveValue("{service}/{year}");
  await expect(file).toHaveValue("{channel} {title}");
});

test("more root folders are set under the download path, and a service or a channel records into one", async ({ page }) => {
  const root = join(dir, "more-roots", "twitch");
  await page.goto("/settings?section=recording");
  await page.getByRole("button", { name: "Add a root folder" }).click();
  await page.getByRole("textbox", { name: "Root folder 1" }).fill(root);
  await page.getByRole("button", { name: "Save Ctrl S" }).click();
  await expect(page.getByText("Settings saved")).toBeVisible();
  await page.reload();
  await expect(page.getByRole("textbox", { name: "Root folder 1" })).toHaveValue(root);

  // Twitch records into it unless a channel says otherwise
  await page.goto("/settings?section=twitch");
  await page.getByText("While recording").click();
  const picker = page.getByRole("combobox", { name: "Root folder" });
  await expect(picker.getByRole("option")).toHaveCount(3); // the default, the download path, the new one
  await picker.selectOption(root);
  await saveRules(page);
  await page.goto("/channel?name=vexaplays");
  await page.getByText("While recording").click();
  const own = page.getByRole("combobox", { name: "Root folder" });
  await expect(own.getByRole("option").first()).toHaveText(`Default: ${root}`);
  // a channel's own root shows after a fresh load of its page, and saving another rule keeps it
  await own.selectOption(root);
  await saveRules(page);
  await page.reload();
  await page.getByText("While recording").click();
  await expect(own).toHaveValue(root);
  await page.getByText("After recording").click();
  await page.getByRole("spinbutton", { name: "Throw away recordings shorter than" }).fill("3");
  await page.getByRole("button", { name: "Save rules" }).click();
  await expect.poll(async () => (await (await page.request.get("/api/channels/vexaplays/rules")).json()).root).toBe(root);
  await expect.poll(async () => (await (await page.request.get("/api/channels/vexaplays/rules")).json()).min_minutes).toBe(3);

  // one taken off the list keeps its recordings: the form says how many are in it
  seedRecording({ login: "rootholder", name: "RootHolder", title: "In a root" });
  setSetting("root_folders", JSON.stringify([join(dir, "recordings", "RootHolder")]));
  await page.goto("/settings?section=recording");
  await page.getByRole("button", { name: "Remove root folder 1" }).click();
  await expect(page.getByText(/1 recording is in .*RootHolder\. It stays there and keeps playing/)).toBeVisible();
});

test("removing a root folder closes the picker open on another one", async ({ page }) => {
  await page.goto("/settings?section=recording");
  for (const [i, path] of ["/a", "/b", "/c"].entries()) {
    await page.getByRole("button", { name: "Add a root folder" }).click();
    await page.getByRole("textbox", { name: `Root folder ${i + 1}` }).fill(path);
  }
  const use = page.getByRole("button", { name: "Use this folder" });
  await page.locator("#root_folders").getByRole("button", { name: "Browse…" }).nth(1).click();
  await expect(use).toBeVisible();
  // the picker was /b's, and what is second now is /c
  await page.getByRole("button", { name: "Remove root folder 1" }).click();
  await expect(page.getByRole("textbox", { name: "Root folder 2" })).toHaveValue("/c");
  await expect(use).toHaveCount(0);
});

test("a choice between a few is one stop for Tab, and the arrow keys pick", async ({ page }) => {
  await page.goto("/settings?section=appearance");
  const theme = page.getByRole("radiogroup", { name: "Theme" });
  const option = (name: string) => theme.getByRole("radio", { name });
  await option("System").focus();
  await page.keyboard.press("ArrowRight");
  await expect(option("Light")).toBeFocused();
  await expect(option("Light")).toBeChecked();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  // round to the last and back to the first
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect(option("Dark")).toBeChecked();
  await page.keyboard.press("ArrowRight");
  await expect(option("System")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(theme.locator(":focus")).toHaveCount(0);
  await page.keyboard.press("Shift+Tab");
  await expect(option("System")).toBeFocused();
  // one that can't be picked is passed over
  await searchFinds(page);
  await page.goto("/");
  const dialog = await recordDialog(page, "mossbeard");
  const modes = dialog.getByRole("radiogroup", { name: "What to record" });
  await modes.getByRole("radio", { name: "Next stream" }).click();
  await expect(modes.getByRole("radio", { name: "This stream" })).toBeDisabled();
  await page.keyboard.press("ArrowLeft");
  await expect(modes.getByRole("radio", { name: "On days…" })).toBeChecked();
});

test("the accent color and the length shown are kept over a reload, and the color is reset", async ({ page }) => {
  const accent = () => page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--accent").trim());
  await page.goto("/settings?section=appearance");
  const row = page.getByRole("group", { name: "Accent color" });
  await row.getByRole("textbox", { name: "Hex or RGB value" }).fill("#2563eb");
  await expect.poll(accent).toBe("#2563eb");
  // a pale one can't carry white text: it is darkened, and the row says so
  await row.getByRole("textbox", { name: "Hex or RGB value" }).fill("rgb(255, 255, 0)");
  await expect(row.getByText("Adjusted so text on it stays readable.")).toBeVisible();
  await row.getByRole("textbox", { name: "Hex or RGB value" }).fill("#2563eb");
  const video = page.getByRole("radiogroup", { name: "Length shown" }).getByRole("radio", { name: "Video" });
  await video.click();
  await expect(video).toBeChecked();
  // applied before the first paint, not after the page has loaded
  await page.goto("/library", { waitUntil: "commit" });
  await page.waitForFunction(() => document.body);
  expect(await accent()).toBe("#2563eb");
  await page.goto("/settings?section=appearance");
  await expect(video).toBeChecked();
  await row.getByRole("button", { name: "Reset" }).click();
  await expect.poll(accent).toBe("#7c3aed");
  // whatever else is stored is left out
  await page.evaluate(() => localStorage.setItem("accent", JSON.stringify({ vars: { "--accent-pick": "red;x", "--bg": "#ff0000" } })));
  await page.reload();
  expect(await accent()).toBe("#7c3aed");
  await expect(row.getByRole("button", { name: "Reset" })).toBeHidden();
});

test("the Now page's sections are arranged in Settings, the same in another browser", async ({ page, visitor }) => {
  const headings = (p: Page) => p.getByRole("main").getByRole("heading", { level: 2 });
  // an empty install shows how to start instead of the sections
  seedRecording({ title: "Layout source" });
  await page.goto("/settings?section=appearance");
  const row = page.getByRole("group", { name: "Now page" });
  await expect(row.getByRole("button", { name: "Move Recording now up" })).toBeDisabled();
  for (let i = 0; i < 3; i++) await row.getByRole("button", { name: "Move Recently recorded up" }).click();
  await expect(row.getByRole("button", { name: "Move Recently recorded up" })).toBeDisabled();
  await row.getByRole("switch", { name: "Show Up next and activity" }).click();
  await expect(row.getByRole("switch", { name: "Show Up next and activity" })).toHaveAttribute("aria-checked", "false");

  await page.goto("/");
  await expect(headings(page).first()).toHaveText("Recently recorded");
  await expect(page.getByRole("heading", { name: "Up next" })).toHaveCount(0);
  // saved on the server, not in this browser
  const other = await visitor.newPage();
  await other.goto("/");
  await expect(headings(other).first()).toHaveText("Recently recorded");
  await expect(other.getByRole("heading", { name: "Activity" })).toHaveCount(0);
});

// A browser that was asked and allows notifications, with a push service of its own: headless Chromium reaches none.
// What it subscribed with survives a reload, as in a real one.
const fakePush = (page: Page) =>
  page.addInitScript(() => {
    const device = {
      endpoint: "https://web.push.apple.com/this-device",
      toJSON: () => ({
        endpoint: "https://web.push.apple.com/this-device",
        keys: { p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4", auth: "BTBZMqHH6r4Tts7J_aSIgg" },
      }),
      unsubscribe: async () => {
        localStorage.removeItem("fake-push");
        return true;
      },
    } as unknown as PushSubscription;
    PushManager.prototype.getSubscription = async () => (localStorage.getItem("fake-push") ? device : null);
    PushManager.prototype.subscribe = async () => {
      localStorage.setItem("fake-push", "1");
      return device;
    };
    Object.defineProperty(Notification, "permission", { get: () => "granted" });
    Notification.requestPermission = async () => "granted";
  });

// the next PUT of this device, once the server has answered it
const devicePut = async (page: Page) => {
  const res = await page.waitForResponse((r) => r.request().method() === "PUT" && r.url().endsWith("/api/push/subscription"));
  return res.request().postDataJSON();
};
const subscribed = (page: Page) => page.evaluate(() => localStorage.getItem("fake-push") != null);

const deviceCard = (page: Page) => panelOf(page, "This device");

test("this device subscribes with its events and remembers it", async ({ page }) => {
  await fakePush(page);
  await page.goto("/settings?section=notifications");
  const card = deviceCard(page);
  const toggle = card.getByRole("switch", { name: "Notify on this device" });
  await expect(toggle).not.toBeChecked();
  await expect(card.getByRole("checkbox")).toHaveCount(0);
  const [first] = await Promise.all([devicePut(page), toggle.click()]);
  expect(first).toMatchObject({ endpoint: "https://web.push.apple.com/this-device", events: ["live", "saved", "problems"] });
  await expect(toggle).toBeChecked();
  const [changed] = await Promise.all([devicePut(page), card.getByRole("checkbox", { name: /^Problems/ }).click()]);
  expect(changed.events).toEqual(["live", "saved"]);
  await page.reload();
  await expect(toggle).toBeChecked();
  await expect(card.getByRole("checkbox", { checked: true })).toHaveCount(2);
  await expect(card.getByRole("checkbox", { name: /^Problems/ })).not.toBeChecked();

  const line = page.getByRole("main").locator("header").getByText("This device");
  await expect(line).toBeVisible();
  await toggle.click();
  await expect(toggle).not.toBeChecked();
  await expect(line).toBeHidden();
  const state = await page.request.post("/api/push/state", { data: { endpoint: "https://web.push.apple.com/this-device" } });
  expect(state.status()).toBe(404);
});

test("a subscription the server forgot ends on any page and shows as off, but not for another error", async ({ page }) => {
  await fakePush(page);
  const toggle = deviceCard(page).getByRole("switch", { name: "Notify on this device" });
  const turnOn = async () => {
    await toggle.click();
    await expect(toggle).toBeChecked();
  };
  const forget = () => page.request.delete("/api/push/subscription", { data: { endpoint: "https://web.push.apple.com/this-device" } });
  await page.goto("/settings?section=notifications");
  await turnOn();
  await forget();
  await page.reload();
  await expect(toggle).not.toBeChecked();
  await turnOn();

  // the Library's own question, not a late one of the settings
  const asked = () => page.waitForResponse((r) => r.url().endsWith("/api/push/state") && r.frame().url().endsWith("/library"));
  // a proxy's own 404, while the server behind it restarts, says nothing about this device
  for (const [status, body] of [[500, "no"], [404, "404 page not found"]] as const) {
    await page.route("**/api/push/state", (route) => route.fulfill({ status, body }));
    await Promise.all([asked(), page.goto("/library")]);
    // the page holds this lock until it is done with the answer
    await page.evaluate(() => navigator.locks.request("push", () => {}));
    expect(await subscribed(page)).toBe(true);
    await page.unroute("**/api/push/state");
  }
  // the browser's half ends too: it would go on showing what another login's messages say
  await forget();
  await Promise.all([asked(), page.goto("/library")]);
  await expect.poll(() => subscribed(page)).toBe(false);
});

test("this device's events and switch wait for each other, and a subscription that is gone shows as off", async ({ page }) => {
  await fakePush(page);
  await page.goto("/settings?section=notifications");
  const card = deviceCard(page);
  const toggle = card.getByRole("switch");
  await toggle.click();
  await expect(toggle).toBeChecked();
  const asked: string[] = [];
  let release = () => {};
  await page.route("**/api/push/subscription", async (route) => {
    asked.push(route.request().method());
    await new Promise<void>((done) => (release = done));
    await route.fallback();
  });
  await card.getByRole("checkbox", { name: /^Problems/ }).click();
  await expect(card.getByRole("checkbox", { disabled: true })).toHaveCount(3);
  await toggle.click();
  await expect.poll(() => asked).toEqual(["PUT"]);
  release();
  await expect(card.getByRole("checkbox", { disabled: true })).toHaveCount(0);
  await expect(toggle).toBeChecked();
  await expect(card.getByRole("checkbox", { name: /^Problems/ })).not.toBeChecked();
  expect(asked).toEqual(["PUT"]);

  // in one step: the card reads its state again on every settings event, also the one of the PUT just answered, and once
  // it sees that the subscription is gone there is no checkbox left to click
  await card.getByRole("checkbox", { name: /^Problems/ }).evaluate((box: HTMLInputElement) => {
    localStorage.removeItem("fake-push");
    box.click();
  });
  await expect(toggle).not.toBeChecked();
  // Next's own announcer is an empty one
  await expect(page.getByRole("alert").filter({ hasText: /\S/ })).toHaveCount(0);
  expect(asked).toEqual(["PUT"]);
});

test("a dismissed prompt leaves this device off and says what to do", async ({ page }) => {
  await fakePush(page);
  await page.addInitScript(() => {
    Notification.requestPermission = async () => "default";
  });
  await page.goto("/settings?section=notifications");
  await deviceCard(page).getByRole("switch").click();
  await expect(page.getByText("To turn this on, allow notifications when the browser asks.")).toBeVisible();
  await expect(deviceCard(page).getByRole("switch")).not.toBeChecked();
});

test("a viewer gets the card with two events", async ({ page }) => {
  await fakePush(page);
  await meAs(page, { role: "viewer", protected: true });
  await page.goto("/settings");
  const card = deviceCard(page);
  const [put] = await Promise.all([devicePut(page), card.getByRole("switch", { name: "Notify on this device" }).click()]);
  expect(put.events).toEqual(["live", "saved"]);
  await expect(card.getByRole("checkbox")).toHaveCount(2);
  await expect(card.getByRole("checkbox", { name: /^Problems/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Add a notification" })).toHaveCount(0);
});

test("on plain http the card says why", async ({ page }) => {
  // 127.0.0.1 is always a secure context, so the browser is made to say it isn't and to hide what it hides there
  await page.addInitScript(() => {
    Object.defineProperty(window, "isSecureContext", { value: false });
    delete (Navigator.prototype as { serviceWorker?: unknown }).serviceWorker;
    delete (window as { PushManager?: unknown }).PushManager;
  });
  await page.goto("/settings?section=notifications");
  await expect(deviceCard(page).getByText("Browsers allow push notifications only over HTTPS.")).toBeVisible();
  await expect(deviceCard(page).getByRole("switch")).toHaveCount(0);
});

test("logging out ends this device's notifications first, and goes on when that fails", async ({ page }) => {
  await fakePush(page);
  await meAs(page, { protected: true });
  const asked: string[] = [];
  let status = 204;
  await page.route("**/api/push/subscription", (route) => {
    if (route.request().method() !== "DELETE") return route.fallback();
    asked.push("push");
    return status === 204 ? route.fallback() : route.fulfill({ status, body: "no" });
  });
  await page.route("**/api/auth/logout", (route) => {
    asked.push("logout");
    return route.fulfill({ status: 204 });
  });
  const toggle = deviceCard(page).getByRole("switch", { name: "Notify on this device" });
  for (status of [204, 500]) {
    await page.goto("/settings?section=notifications");
    await toggle.click();
    await expect(toggle).toBeChecked();
    await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: "Log out" }).click();
    await page.waitForURL("**/login");
  }
  expect(asked).toEqual(["push", "logout", "push", "logout"]);
  expect(await page.evaluate(() => localStorage.getItem("fake-push"))).toBeNull();
});

test("settings search leads to the setting", async ({ page }) => {
  await page.goto("/settings");
  await page.getByLabel("Search settings").fill("cookies");
  await page.getByRole("navigation", { name: "Settings" }).getByText("A member's cookies").click();
  await expect(page).toHaveURL(/section=youtube/);
  await expect(page.getByText("Members-only streams")).toBeVisible();
  // marked also where the browser can't get push notifications: headless Chromium's are blocked
  await page.getByLabel("Search settings").fill("this device");
  await page.getByRole("navigation", { name: "Settings" }).getByText("Notify on this device").click();
  await expect(page.locator("#this_device[data-flash]")).toBeVisible();
  await expect(page.getByText("Notifications are blocked for this site.")).toBeVisible();
  // the hours are there without a codec too: a channel's rules may set one
  await page.getByLabel("Search settings").fill("transcode hours");
  await page.getByRole("navigation", { name: "Settings" }).getByText("Transcode hours").click();
  await expect(page.locator("#transcode_hours[data-flash]")).toBeVisible();
  // one that shows only once another one is set leads to that one
  await page.getByLabel("Search settings").fill("encoder");
  await page.getByRole("navigation", { name: "Settings" }).getByText("Encoder", { exact: true }).click();
  await expect(page.locator("#transcode_codec[data-flash]")).toBeVisible();
  await page.getByLabel("Search settings").fill("whisper");
  await page.getByRole("navigation", { name: "Settings" }).getByText("Whisper model").click();
  await expect(page.locator("#engine[data-flash]")).toBeVisible();
});

test("the services sit in one dropdown", async ({ page }) => {
  await page.goto("/settings?section=recording");
  const nav = page.getByRole("navigation", { name: "Settings" });
  await expect(nav.getByRole("link", { name: "Kick" })).toBeHidden();
  await nav.getByText("Services").click();
  await nav.getByRole("link", { name: "Kick" }).click();
  await expect(page).toHaveURL(/section=kick/);
  // open with the page of one of them
  await page.reload();
  await expect(nav.getByRole("link", { name: "Kick" })).toHaveAttribute("aria-current", "page");
});

test("Kick's account token is kept out of sight, and lists the followed channels", async ({ page }) => {
  await page.route("**/api/kick/follows", (route) => route.fulfill({ json: [{ broadcaster_login: "kick:xqc", broadcaster_name: "xQc" }] }));
  await page.goto("/channels");
  await page.getByRole("button", { name: "Import followed channels" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: "Kick" }).click();
  await dialog.getByRole("link", { name: "Settings › Kick" }).click();
  await expect(page).toHaveURL(/section=kick/);
  const token = page.getByRole("textbox", { name: "Session token" });
  await token.fill("tok%7Cen");
  await saveSettings(page);
  await page.reload();
  await expect(token).toHaveCount(0); // saved: shown as set, not as its value
  // so it does once replaced; what is typed and deleted by hand leaves the field open
  await page.getByRole("button", { name: "Session token: Replace" }).click();
  for (const text of ["second", "", "third"]) await token.fill(text);
  await page.keyboard.press("Control+s");
  await expect(page.locator("#kick_token").getByText("Saved")).toBeVisible();
  await expect(token).toHaveCount(0);
  await page.goto("/channels");
  await page.getByRole("button", { name: "Import followed channels" }).click();
  await dialog.getByRole("radio", { name: "Kick" }).click();
  await expect(dialog.getByText("xQc")).toBeVisible();
});

test("the log shows the server's lines and keeps the level it is set to", async ({ page }) => {
  const level = async () => (await (await page.request.get("/api/settings")).json()).log_level;
  await page.goto("/settings?section=system");
  await expect(page.getByRole("log", { name: "Latest log lines" })).toContainText("listening on");
  await expect(page.getByRole("link", { name: "Download log" })).toHaveAttribute("href", "/api/logs/download");
  for (const wanted of ["debug", "info"]) {
    await page.getByLabel("Log level").selectOption(wanted);
    await page.getByRole("button", { name: "Save" }).click();
    // saved once the page has the answer; another edit before that would be dropped with the draft
    await expect(page.getByText("Unsaved changes")).toBeHidden();
    expect(await level()).toBe(wanted);
  }
});

// Settings › Backup and system of an install with streamlink 8.6.3, PyPI having 8.7.0; what was asked to be updated
async function toolUpdates(page: Page, { updatable = true, inImage = false } = {}) {
  const asked: unknown[] = [];
  let version = "8.6.3";
  await answerWith(page, "**/api/system", () => ({
    in_image: inImage,
    tools: [
      { name: "streamlink", installed: true, version, updatable },
      { name: "yt-dlp", installed: true, version: "2026.11.23", updatable },
      { name: "ffmpeg", installed: true, version: "8.0", updatable: false },
    ],
  }));
  await page.route("**/api/system/tools/check", (route) =>
    route.fulfill({
      json: [
        { name: "streamlink", installed: version, latest: "8.7.0", newer: version !== "8.7.0" },
        { name: "yt-dlp", installed: "2026.11.23", latest: "2026.11.23", newer: false },
      ],
    }),
  );
  await page.route("**/api/system/tools/update", (route) => {
    asked.push(route.request().postDataJSON());
    version = "8.7.0";
    return route.fulfill({ json: { version } });
  });
  await page.goto("/settings?section=system");
  return asked;
}

test("an update is found and installed", async ({ page }) => {
  const asked = await toolUpdates(page);
  const row = page.getByRole("group", { name: "streamlink" });
  await expect(row).toContainText("8.6.3");
  await expect(page.getByText("Up to date")).toHaveCount(0); // nothing is looked up before the click
  await page.getByRole("button", { name: "Check for updates" }).click();
  await expect(row).toContainText("8.7.0 available");
  await expect(page.getByRole("group", { name: "yt-dlp" })).toContainText("Up to date");
  await expect(page.getByRole("button", { name: "Update", exact: true })).toHaveCount(1);
  await row.getByRole("button", { name: "Update" }).click();
  await expect(row).toContainText("A running recording may start a new part.");
  await confirm(row.getByRole("button", { name: "Confirm?" }));
  await expect(row).toContainText("Up to date");
  await expect(row).toContainText("8.7.0");
  await expect(row).not.toContainText("available");
  await expect(row.getByRole("button")).toHaveCount(0);
  expect(asked).toEqual([{ tool: "streamlink" }]);
});

test("a tool Tapedeck can't update gets a hint, and the image offers no updates", async ({ page }) => {
  await toolUpdates(page, { updatable: false });
  await page.getByRole("button", { name: "Check for updates" }).click();
  const row = page.getByRole("group", { name: "streamlink" });
  await expect(row).toContainText("8.7.0 available");
  await expect(page.getByText("Installed outside Tapedeck's Python environment: update it the way it was installed.")).toHaveCount(1);
  await expect(row.getByRole("button")).toHaveCount(0);
  await toolUpdates(page, { updatable: false, inImage: true });
  await expect(page.getByText("Streamlink and yt-dlp are updated with the image.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Check for updates" })).toHaveCount(0);
});

test("a check or an update that fails says why, and what is installed now shows", async ({ page }) => {
  await toolUpdates(page);
  const error = "Can't reach PyPI to check for updates";
  await page.route("**/api/system/tools/check", (route) => route.fulfill({ status: 502, body: error }), { times: 1 });
  await page.getByRole("button", { name: "Check for updates" }).click();
  await expect(page.getByText(error)).toBeVisible();
  await expect(page.getByText("Up to date")).toHaveCount(0);
  await page.getByRole("button", { name: "Check for updates" }).click();
  // pip got as far as another version than it was asked for
  await answerWith(page, "**/api/system", { in_image: false, tools: [{ name: "streamlink", installed: true, version: "8.6.4", updatable: true }] });
  await page.route("**/api/system/tools/update", (route) => route.fulfill({ status: 502, body: "ERROR: no space left" }));
  const row = page.getByRole("group", { name: "streamlink" });
  await row.getByRole("button", { name: "Update" }).click();
  await confirm(row.getByRole("button", { name: "Confirm?" }));
  await expect(page.getByText("ERROR: no space left")).toBeVisible();
  await expect(row).toContainText("8.6.4");
  await expect(row).toContainText("8.7.0 available");
});
