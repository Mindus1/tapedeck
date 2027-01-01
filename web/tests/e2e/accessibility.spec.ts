// By keyboard, screen reader, zoom and high contrast: what every page and shared control has to do.
import { expect, job, meAs, menuOf, openPlayer, panelOf, pickLanguage, recordDialog, recordingAs, schedule, searchFinds, seedClip, seedRecording, stubChannels, test } from "./fixtures";
import type { Locator, Page } from "@playwright/test";

const press = async (control: Locator, key = "Enter") => {
  await control.focus();
  await control.press(key);
};
const onBody = (page: Page) => page.evaluate(() => document.activeElement === document.body);
// the focused element is under something fixed or sticky, at five spots of it
const covered = (page: Page) =>
  page.evaluate(() => {
    const el = document.activeElement!;
    const box = el.getBoundingClientRect();
    return ![[0.1, 0.2], [0.9, 0.2], [0.5, 0.5], [0.1, 0.8], [0.9, 0.8]].some(([x, y]) => {
      const top = document.elementFromPoint(box.left + box.width * x, box.top + box.height * y);
      return top && (el.contains(top) || top.contains(el));
    });
  });

test.describe("the focus", () => {
  test("stays on a control while its action runs and after, and a second press does nothing", async ({ page }) => {
    const id = seedRecording({ title: "Star by keyboard" });
    let [asked, answer] = [0, () => {}];
    await page.route(`**/api/history/${id}/star`, async (route) => {
      asked++;
      await new Promise<void>((done) => (answer = done));
      await route.fallback();
    });
    await page.goto(`/watch?id=${id}`);
    const star = page.getByRole("button", { name: /^Star(red)?$/ });
    await press(star);
    await expect(star).toHaveAttribute("aria-busy", "true");
    await expect(star).toBeDisabled();
    for (const key of ["Enter", " "]) await page.keyboard.press(key);
    await star.click({ force: true });
    await expect(star).toBeFocused();
    answer();
    await expect(star).toHaveText("Starred");
    await expect(star).toBeFocused();
    expect(asked).toBe(1);

    // so does the button of a menu whose item runs, and its menu stays shut
    await page.goto("/library?q=Star+by");
    const more = page.getByRole("button", { name: "Actions for Star by keyboard" });
    await press(more);
    await press(page.locator(":popover-open").getByText("Unstar"));
    await expect(more).toHaveAttribute("aria-busy", "true");
    await more.press("Enter");
    await expect(page.locator(":popover-open")).toHaveCount(0);
    answer();
    await expect(more).toHaveAttribute("aria-busy", "false");
    await expect(more).toBeFocused();
  });

  test("stays in a form being sent, which is sent once", async ({ page }) => {
    let [asked, answer] = [0, () => {}];
    await page.route("**/api/auth/login", async (route) => {
      asked++;
      await new Promise<void>((done) => (answer = done));
      await route.fulfill({ status: 401, body: "Wrong password" });
    });
    await page.goto("/login");
    const field = page.getByRole("textbox", { name: "Password" });
    await field.fill("nope");
    await field.press("Enter");
    await expect.poll(() => asked).toBe(1);
    await field.press("Enter");
    const send = page.getByRole("button", { name: "Log in" });
    await press(send);
    answer();
    await expect(field).toHaveAccessibleDescription("Wrong password");
    await expect(field).toHaveAttribute("aria-invalid", "true");
    await expect(send).toBeFocused();
    expect(asked).toBe(1);
  });

  test("goes to what is nearest when its control goes away", async ({ page }) => {
    const id = seedRecording({ title: "Focus source" });
    for (const [start, name] of [[10, "First"], [30, "Second"]] as const) seedClip(id, { start, end: start + 5, name });
    await openPlayer(page, id);
    // a form that closes
    await press(page.getByRole("button", { name: "Start here" }));
    await press(page.getByRole("button", { name: "Cancel" }));
    await expect(page.getByRole("button", { name: "Start here" })).toBeFocused();
    // a row that is deleted: the one after it, but not the button that would delete that too
    const clips = panelOf(page, "Clips");
    await press(clips.getByRole("button", { name: "Delete: First" }));
    await confirmByKey(clips.getByRole("button", { name: "Confirm?: First" }));
    await expect(clips.getByRole("listitem")).toHaveCount(1);
    await expect(clips.getByRole("button", { name: /^Second/ })).toBeFocused();

    // a form built anew once it is saved: the same button
    await page.goto("/channel?name=focusrules");
    await page.getByText("After recording").click();
    await page.getByLabel("Throw away recordings shorter than").fill("7");
    const save = page.getByRole("button", { name: "Save rules" });
    await press(save);
    await expect(page.getByText("Rules saved")).toBeVisible();
    await expect(save).toBeFocused();

    // a button that is disabled by what it did
    await page.goto("/settings?section=appearance");
    const up = page.getByRole("button", { name: "Move Up next and activity up" });
    await press(up);
    await expect(up).toBeDisabled();
    await expect(page.getByRole("button", { name: "Move Up next and activity down" })).toBeFocused();

    // a filter's reset, and a card opened: the page it leads to
    await page.goto("/library?q=Focus+source&starred=true");
    await press(page.getByRole("button", { name: "Reset filters" }));
    await expect(page.getByRole("link", { name: /Focus source/ })).toBeVisible();
    expect(await onBody(page)).toBe(false);
    await press(page.getByRole("link", { name: /Focus source/ }));
    await expect(page.getByRole("heading", { name: "Focus source" })).toBeVisible();
    await expect(page.getByRole("main")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link").first()).toBeFocused();
  });

  test("is kept from the first key on, also where the mouse had put it", async ({ page }) => {
    await page.goto("/channel?name=focusmouse");
    await page.getByText("After recording").click();
    await page.getByLabel("Throw away recordings shorter than").fill("7");
    const save = page.getByRole("button", { name: "Save rules" });
    // a click that was taken back: the button has the focus, and nothing shows it
    await save.hover();
    await page.mouse.down();
    await page.mouse.move(0, 0);
    await page.mouse.up();
    await expect(save).toBeFocused();
    const form = await save.elementHandle();
    await page.keyboard.press("Enter");
    await expect.poll(() => form!.evaluate((el) => el.isConnected)).toBe(false);
    await expect(save).toBeFocused();
  });

  test("moves for the keyboard only", async ({ page }) => {
    await page.goto("/library?starred=true");
    await page.getByRole("button", { name: "Reset filters" }).first().click();
    await expect(page).toHaveURL(/library$/);
    expect(await onBody(page)).toBe(true);
  });

  test("goes from the settings' search to the setting that was picked", async ({ page }) => {
    await page.goto("/settings");
    const search = page.getByRole("searchbox", { name: "Search settings" });
    for (const [text, control] of [
      ["limit downloads", page.getByRole("spinbutton", { name: "Limit downloads to" })],
      ["accent", page.getByLabel("Pick a color")],
    ] as const) {
      await search.fill(text);
      await search.press("Enter");
      await expect(control).toBeFocused();
    }
  });

  test("goes with the settings' list and its sections where they take turns", async ({ page }) => {
    await page.setViewportSize({ width: 640, height: 400 });
    await page.goto("/settings");
    await press(page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: /^Appearance/ }));
    const back = page.getByRole("main").getByRole("link", { name: "Settings", exact: true });
    await expect(back).toBeFocused();
    await back.press("Enter");
    await expect(page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: /^Overview/ })).toBeFocused();
  });

  test("goes back from a bar to where it was", async ({ page }) => {
    for (const n of [1, 2, 3]) seedRecording({ title: `Let go ${n}` });
    await page.goto("/library?q=Let+go");
    const box = page.getByRole("checkbox", { name: "Select Let go 3" });
    await press(box, " ");
    await press(page.getByRole("button", { name: "Clear" }));
    await expect(box).toBeFocused();
  });

  test("is never behind the bars at the page's edges", async ({ page }) => {
    test.slow(); // some 200 steps, each looked at
    for (const n of [1, 2, 3, 4]) seedRecording({ title: `Edge ${n}` });
    const walk = async (steps: number) => {
      const hidden: string[] = [];
      for (const key of ["Tab", "Shift+Tab"])
        for (let i = 0; i < steps; i++) {
          await page.keyboard.press(key);
          if (!(await onBody(page)) && (await covered(page))) hidden.push(`${key} ${i}: ${await page.evaluate(() => document.activeElement!.outerHTML.slice(0, 120))}`);
        }
      return hidden;
    };
    // a laptop's window at 200 %, then at its own size
    for (const [width, height] of [[640, 400], [1280, 720]]) {
      await page.setViewportSize({ width, height });
      await page.goto("/library?q=Edge");
      await press(page.getByRole("checkbox", { name: "Select Edge 4" }), " ");
      await expect(page.getByRole("region", { name: "Selection" })).toBeVisible();
      expect(await covered(page)).toBe(false);
      expect(await walk(25)).toEqual([]);
      await page.goto("/settings?section=recording");
      await page.getByRole("spinbutton", { name: "Limit downloads to" }).fill("9");
      await expect(page.getByText("Unsaved changes in Recordings")).toBeVisible();
      expect(await walk(40)).toEqual([]);
    }
  });

  test("skips the navigation, from the first stop of a page", async ({ page }) => {
    await page.goto("/calendar");
    await expect(page.getByRole("heading", { name: "Calendar" })).toBeVisible();
    await page.keyboard.press("Tab");
    const skip = page.getByRole("link", { name: "Skip to content" });
    await expect(skip).toBeFocused();
    expect((await skip.boundingBox())!.width).toBeGreaterThan(80);
    await page.keyboard.press("Enter");
    await page.keyboard.press("Tab");
    await expect(page.getByRole("button", { name: "Previous month" })).toBeFocused();
    await expect(page).toHaveURL(/calendar$/);
  });

  test("leaves a menu closed behind it", async ({ page }) => {
    for (const n of [1, 2]) seedRecording({ title: `Tab through ${n}` });
    await page.goto("/library?q=Tab+through");
    const more = page.getByRole("button", { name: "Actions for Tab through 2" });
    const menu = page.locator(":popover-open");
    await press(more);
    await page.keyboard.press("Shift+Tab");
    await expect(menu).toHaveCount(0);
    await press(more);
    for (let n = await menu.locator("a, button").count(); n >= 0; n--) await page.keyboard.press("Tab");
    await expect(menu).toHaveCount(0);
    // back to its button it stays, and a click there closes it instead of opening it again
    await press(more);
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    await expect(more).toBeFocused();
    await expect(menu).toHaveCount(1);
    await page.keyboard.press("Tab");
    await more.click();
    await expect(menu).toHaveCount(0);
  });
});

// the second press of a button that asks "Confirm?", as far from the first as a double-click never is
const confirmByKey = async (button: Locator) => {
  await expect(button).toBeFocused();
  await button.page().waitForTimeout(350);
  await button.press("Enter");
};

test.describe("time", () => {
  test("a confirm button waits as long as it has the focus", async ({ page }) => {
    const id = seedRecording({ title: "Slow confirm" });
    seedClip(id, { start: 10, end: 25, name: "Slow" });
    await page.clock.install();
    await page.goto(`/watch?id=${id}`);
    await press(page.getByRole("button", { name: /^Delete/ }));
    await page.clock.runFor(60_000);
    const armed = page.getByRole("button", { name: /^Confirm/ });
    await expect(armed).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(armed).toHaveCount(0);
  });

  test("a toast stays while it is pointed at or has the focus, which goes back where it was", async ({ page }) => {
    seedRecording({ title: "Trashed slowly" });
    await page.clock.install();
    await page.goto("/library?q=Trashed+slowly");
    await (await menuOf(page, "Actions for Trashed slowly")).getByText("Move to trash").click();
    const undo = page.getByRole("button", { name: "Undo" });
    await expect(undo).toBeVisible();
    await page.clock.runFor(15_000);
    const search = page.getByRole("textbox", { name: "Search titles and channels" });
    // a key, as the focus is only kept for the keyboard
    await search.press("Home");
    await undo.focus();
    await page.clock.runFor(60_000);
    await expect(undo).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("link", { name: /Trashed slowly/ })).toBeVisible();
    await expect(undo).toHaveCount(0);
    await expect(search).toBeFocused();

    await (await menuOf(page, "Actions for Trashed slowly")).getByText("Move to trash").click();
    await undo.hover();
    await page.clock.runFor(60_000);
    await expect(undo).toBeVisible();
    await page.mouse.move(5, 5);
    await page.clock.runFor(1000);
    await expect(undo).toHaveCount(0);
  });
});

test("an error shows once however often it comes, above the bar at the page's foot", async ({ page }) => {
  await page.route("**/api/settings", (route) => (route.request().method() === "PUT" ? route.fulfill({ status: 400, body: "The folder isn't there" }) : route.fallback()));
  for (const [width, height] of [[1366, 768], [390, 844]]) {
    await page.setViewportSize({ width, height });
    await page.goto("/settings?section=recording");
    await page.getByRole("spinbutton", { name: "Limit downloads to" }).fill("9");
    const save = page.getByRole("button", { name: "Save", exact: false }).last();
    const error = page.getByRole("alert").filter({ hasText: "The folder isn't there" });
    for (let i = 0; i < 3; i++) {
      const answered = page.waitForResponse((r) => r.request().method() === "PUT");
      await save.click();
      await answered;
      await expect(save).toHaveAttribute("aria-busy", "false");
    }
    await expect(error).toHaveCount(1);
    const [toast, button] = [(await error.boundingBox())!, (await save.boundingBox())!];
    expect(toast.y + toast.height).toBeLessThan(button.y);
  }
});

test.describe("a screen reader", () => {
  test("hears what a bar at the page's foot is about, from a region that was there before", async ({ page }) => {
    seedRecording({ title: "Said aloud" });
    await page.goto("/library?q=Said+aloud");
    await expect(page.getByRole("link", { name: /Said aloud/ })).toBeVisible();
    const said = page.getByRole("main").getByRole("status").last();
    await expect(said).toBeEmpty();
    const region = await said.elementHandle();
    await page.getByRole("checkbox", { name: "Select Said aloud" }).check();
    await expect(said).toHaveText("1 selected");
    expect(await region!.evaluate((el) => el.isConnected && el.textContent)).toBe("1 selected");
  });

  test("gets a setting's label as its control's name and the hint as its description", async ({ page }) => {
    for (const section of ["recording", "library", "ai", "appearance", "system"]) {
      await page.goto(`/settings?section=${section}`);
      await expect(page.locator("main label").first()).toBeVisible();
      const rows = page.locator("main label").filter({ has: page.locator("span + span") });
      for (const row of await rows.all()) {
        const [label, hint] = await row.locator("> span").first().locator("> span").allInnerTexts();
        const control = row.locator("input, select, button").first();
        await expect(control).toHaveAccessibleName(label);
        await expect(control).toHaveAccessibleDescription(new RegExp(hint.slice(0, 30).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
      }
    }
    await page.goto("/settings?section=recording");
    await expect(page.getByRole("spinbutton", { name: "Record at most" })).toHaveAccessibleDescription(/^streams at once Empty: no limit\./);
    await expect(page.getByRole("group", { name: "Download path" })).toHaveAccessibleDescription(/^Recordings go here/);
  });

  test("tells a list's buttons apart", async ({ page }) => {
    const id = seedRecording({ title: "Named buttons" });
    for (const [start, name] of [[10, "One"], [30, "Two"]] as const) seedClip(id, { start, end: start + 5, name });
    for (const [at, note] of [[5, "kick-off"], [50, ""]] as const) await page.request.post(`/api/history/${id}/bookmarks`, { data: { at, note } });
    await page.route("**/api/jobs", (route) => route.fulfill({ json: [job(1, "transcribe", { state: "failed", error: "x" }), job(2, "previews", { state: "queued" })] }));
    for (const [path, list] of [[`/watch?id=${id}`, "Clips"], [`/watch?id=${id}`, "Bookmarks"], ["/activity", "Jobs"]]) {
      await page.goto(path);
      const buttons = panelOf(page, list).getByRole("button");
      await expect(buttons.first()).toBeVisible();
      const names = await buttons.evaluateAll((all) => all.map((b) => b.getAttribute("aria-label") ?? b.textContent));
      expect(names).toEqual([...new Set(names)]);
    }
  });

  test("gets the calendar's dates, and which recordings failed or are planned", async ({ page }) => {
    const today = new Date();
    const at = Math.floor(today.getTime() / 1000) - 60;
    await page.route("**/api/history?limit=500*", (route) =>
      route.fulfill({ json: [{ id: 1, login: "vexa", display_name: "Vexa", title: "Gone wrong", status: "failed", started_at: at }, { id: 2, login: "emi", display_name: "Emi", title: "Fine", status: "done", started_at: at }] }),
    );
    await stubChannels(page, schedule("anna", "Anna", 1, [], { kind: "planned", plan: { dates: [], weekly: null, monthly: null } }));
    await page.route("**/api/plan/days", (route) => route.fulfill({ json: [new Date().toLocaleDateString("sv")] }));
    await page.goto("/calendar");
    await expect(page.getByRole("link", { name: /^Failed ?Vexa/ })).toBeVisible();
    await expect(page.getByRole("link", { name: /^Emi/ })).toBeVisible();
    await expect(page.getByText("Anna Twitch planned")).toBeVisible();
    await expect(page.locator("[aria-current=date]")).toContainText(today.toLocaleDateString("en-GB", { dateStyle: "full" }));
  });

  test("gets a running recording's state with its picture's link", async ({ page }) => {
    const now = Math.floor(Date.now() / 1000);
    await page.route("**/api/recordings", (route) =>
      route.fulfill({
        json: [{ login: "emi", stream_id: "1", display_name: "Emi", quality: "best", started_at: now - 60, history_id: 1, bytes: 1, title: "On air", game_name: null, viewer_count: null, stream_started_at: null, missing: 0, chapters: [], progress: null, profile_image_url: null, capturing: false, held: null, idle_since: null, saved_at: null, limited: false, disk_full: true, pause_word: null, pause_at: null }],
      }),
    );
    await page.goto("/");
    await expect(page.getByRole("link", { name: /^Watch Emi live.*Disk almost full/ })).toBeVisible();
  });

  test("hears that a search found nothing", async ({ page }) => {
    await searchFinds(page);
    await page.goto("/");
    const dialog = await recordDialog(page, "no such thing");
    await expect(dialog.getByRole("status").filter({ hasText: "Nothing found" })).toBeVisible();
    await dialog.getByRole("combobox", { name: /^Channel name/ }).fill("");
    await expect(dialog.getByText("Nothing found")).toHaveCount(0);
  });

  test("isn't read the server's log, and gets the chat as a list it can go to", async ({ page }) => {
    await page.goto("/settings?section=system");
    await expect(page.getByRole("log")).toHaveAttribute("aria-live", "off");
    const id = seedRecording({ title: "Chat to go to", chat: [{ at: 0, user: "mika", text: "hello" }] });
    await page.goto(`/watch?id=${id}`);
    await expect(page.getByRole("list", { name: "Chat replay" })).toHaveAttribute("tabindex", "0");
  });

  test("gets the cards as a list, with how far each was watched, and a muted volume as 0%", async ({ page }) => {
    const id = seedRecording({ title: "Seen a third", watched: 200 });
    await page.goto("/library?q=Seen+a+third");
    await expect(page.getByRole("listitem").getByRole("link", { name: /33% watched/ })).toBeVisible();
    await openPlayer(page, id);
    await page.getByRole("button", { name: "Mute" }).click();
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveAttribute("aria-valuetext", "0%");
  });

  test("gets a title for each section of the settings and for a dead link", async ({ page }) => {
    await page.goto("/settings");
    await expect(page).toHaveTitle("Settings · Tapedeck");
    await page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Appearance" }).click();
    await expect(page).toHaveTitle("Appearance · Settings · Tapedeck");
    await page.goto("/share");
    await expect(page).toHaveTitle("This link no longer works · Tapedeck");
  });
});

test("the arrow keys and Page Down scroll the page with the focus on a control under the player", async ({ page }) => {
  const id = seedRecording({ title: "Scrolls by key" });
  for (let start = 10; start < 100; start += 10) seedClip(id, { start, end: start + 5 });
  // with chapters Page Down goes to the next one, but not from here
  await recordingAs(page, id, { chapters: [{ start: 0, end: 60, title: "One" }, { start: 60, end: 150, title: "Two" }] });
  await page.setViewportSize({ width: 1280, height: 700 });
  const { at } = await openPlayer(page, id);
  await page.getByRole("button", { name: /^Star(red)?$/ }).focus();
  const from = await page.evaluate(() => scrollY);
  await page.keyboard.press("PageDown");
  await expect.poll(() => page.evaluate(() => scrollY)).toBeGreaterThan(from + 100);
  await page.keyboard.press("ArrowDown");
  expect(await at()).toBe(0);
  // sideways nothing scrolls: the video's
  await page.keyboard.press("ArrowRight");
  await expect.poll(at).toBeCloseTo(5, 0);
});

test("a notification gets the channel that is picked once it is added, not the first an arrow key reaches", async ({ page }) => {
  await stubChannels(page, schedule("anna", "Anna", 1), schedule("vexa", "Vexa", 1));
  await page.goto("/settings?section=notifications");
  await page.getByRole("button", { name: "Add a notification" }).click();
  const channel = page.getByRole("combobox", { name: "Channel" });
  const add = page.getByRole("button", { name: "Add", exact: true });
  await expect(add).toBeDisabled();
  await channel.selectOption("Anna");
  await expect(page.getByRole("button", { name: "Remove Anna" })).toHaveCount(0);
  await channel.selectOption("Vexa");
  await channel.press("Tab");
  await expect(add).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Remove Vexa" })).toBeVisible();
  await expect(channel).toHaveValue("");
  await expect(channel).toBeFocused();
});

test("zoomed in or on a phone, the Library leads to the calendar, whose header fits", async ({ page }) => {
  for (const lang of ["en", "de"]) {
    await page.setViewportSize({ width: 320, height: 640 });
    await page.goto("/library");
    await pickLanguage(page, lang);
    await page.reload();
    await page.getByRole("main").getByRole("link", { name: /^(Calendar|Kalender)$/ }).click();
    await expect(page.getByRole("heading", { name: /^(Calendar|Kalender)$/ })).toBeVisible();
    await expect(page.getByRole("navigation").getByRole("link", { name: /^(Library|Mediathek)$/ })).toHaveAttribute("aria-current", "page");
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  }
  await expect(page.getByRole("banner")).toContainText("Tapedeck");
});

test("a card's checkbox is large enough to hit, and its chips make room", async ({ page }) => {
  seedRecording({ title: "Roomy", onlyCopy: true });
  await page.goto("/library?q=Roomy");
  const box = page.getByRole("checkbox", { name: "Select Roomy" });
  const fill = () => box.evaluate((e) => getComputedStyle(e).backgroundColor);
  const empty = await fill();
  await box.check();
  expect(await fill()).not.toBe(empty);
  // also with the mouse still on it
  expect(await box.locator("..").locator("svg").evaluate((e) => getComputedStyle(e).color)).toBe("rgb(255, 255, 255)");
  const area = (await box.locator("..").boundingBox())!;
  expect([area.width, area.height]).toEqual([24, 24]);
  // it looks as large as the chips, and has the same space to them as they have between each other
  const shape = (await box.boundingBox())!;
  expect([shape.width, shape.height]).toEqual([20, 20]);
  const chip = (await page.getByRole("link", { name: /Roomy/ }).getByText("No longer available online").boundingBox())!;
  expect(chip.x).toBeGreaterThanOrEqual(shape.x + shape.width + 4);
});

test("links in a sentence are underlined, those on their own aren't", async ({ page }) => {
  await meAs(page, { protected: false });
  const line = (link: Locator) => link.evaluate((a) => getComputedStyle(a).textDecorationLine);
  await page.goto("/link");
  expect(await line(page.getByRole("main").getByRole("link", { name: /Login and access/ }))).toBe("underline");
  await page.goto("/");
  expect(await line(page.getByRole("link", { name: "All channels" }))).toBe("none");
});

test("in high contrast what is on, picked or current still stands out", async ({ page }) => {
  await page.emulateMedia({ forcedColors: "active" });
  const fill = (el: Locator) => el.evaluate((e) => getComputedStyle(e).backgroundColor);
  await page.goto("/settings?section=appearance");
  const theme = page.getByRole("radiogroup", { name: "Theme" });
  expect(await fill(theme.getByRole("radio", { checked: true }))).not.toBe(await fill(theme.getByRole("radio", { checked: false }).first()));
  const nav = page.getByRole("navigation", { name: "Main" });
  expect(await fill(nav.getByRole("link", { name: "Settings" }))).not.toBe(await fill(nav.getByRole("link", { name: "Library" })));
  const toggle = page.getByRole("switch", { name: "Allow volume above 100%" });
  const on = await fill(toggle);
  await toggle.click();
  await expect(toggle).not.toBeChecked();
  expect(await fill(toggle)).not.toBe(on);
  expect(await fill(toggle)).not.toBe(await fill(toggle.locator("span")));

  const id = seedRecording({ title: "Seen in contrast" });
  const { seek } = await openPlayer(page, id);
  await seek(75);
  const played = page.locator("[data-played]");
  expect(await fill(played)).toBe(on);
});
