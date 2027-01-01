// System tests: the login, viewers and share links.
import type { Page, Route } from "@playwright/test";
import {
  answerWith, confirm, expect, forgetRecording, job, meAs, menuOf, nextFrame, byteRange, panelOf, PIXEL, sample, schedule, seedClip, seedRecording, shareToken, stubChannels, test,
} from "./fixtures";
import { SHARE_BOXES } from "../../app/_lib/shares";

test("a phone logs out under Settings, which the sidebar isn't there for", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  for (const role of ["admin", "viewer"]) {
    await meAs(page, { protected: true, role, name: "Vic" });
    let out = false;
    await page.route("**/api/auth/logout", (route) => ((out = true), route.fulfill({ status: 204 })));
    await page.goto("/settings");
    const logOut = page.getByRole("main").getByRole("button", { name: "Log out" });
    await expect(page.getByRole("main").getByText(/Logged in as/)).toBeVisible();
    await logOut.click();
    await expect(page).toHaveURL(/\/login/);
    expect(out).toBe(true);
  }
});

test("signing out the other browsers takes the linked devices off the list", async ({ page }) => {
  await meAs(page, { protected: true });
  await answerWith(page, "**/api/system", { sessions: 2 });
  let devices = [{ id: 1, name: "Living room TV", role: "viewer", user: null, created_at: 1, last_used: null }];
  await page.route("**/api/security/devices", (route) => route.fulfill({ json: devices }));
  await page.route("**/api/security/sessions", (route) => ((devices = []), route.fulfill({ status: 204 })));
  await page.goto("/settings?section=access");
  await expect(page.getByText("Living room TV")).toBeVisible();
  await page.getByRole("button", { name: "Sign out other browsers" }).click();
  await confirm(page.getByRole("button", { name: "Confirm?" }));
  await expect(page.getByText("No device is linked.")).toBeVisible();
});

test("a password that is saved leaves what was typed for the other one", async ({ page }) => {
  await meAs(page, { protected: true });
  await page.route("**/api/security/passwords", (route) => route.fulfill({ status: 204 }));
  await page.goto("/settings?section=access");
  const [admin, viewer] = ["New admin password", "Viewer password"].map((name) => page.getByRole("textbox", { name, exact: true }));
  await viewer.fill("for the viewers");
  await admin.fill("for the admin");
  await page.getByRole("button", { name: "Change", exact: true }).click();
  await expect(page.getByText("Admin password changed")).toBeVisible();
  await expect(admin).toHaveValue("");
  await expect(viewer).toHaveValue("for the viewers");
});

test("turning single sign-on off saves none of the edits beside it", async ({ page }) => {
  await meAs(page, { protected: true });
  const saved = { issuer: "https://auth.example", client_id: "tapedeck", client_secret_set: true, name: "SSO", groups_claim: "groups", admin_group: "admins", viewer_group: "" };
  const sent: object[] = [];
  await page.route("**/api/security/oidc", (route) => {
    if (route.request().method() === "PUT") sent.push(route.request().postDataJSON());
    return route.fulfill({ json: { ...saved, ...sent.at(-1) } });
  });
  await page.goto("/settings?section=access");
  await page.getByRole("textbox", { name: "Admin group" }).fill("everyone");
  const off = page.getByRole("button", { name: "Turn off single sign-on" });
  await off.click();
  await confirm(page.getByRole("button", { name: "Confirm?" }));
  await expect(page.getByText("Single sign-on turned off")).toBeVisible();
  expect(sent).toEqual([{ ...saved, issuer: "", client_secret: "" }]);
});

test("the login page offers single sign-on and shows why it failed", async ({ page }) => {
  await page.route("**/api/auth/me", (route) =>
    route.fulfill({ json: { role: null, protected: true, viewer_password_set: false, oidc: "Authentik" } }),
  );
  await page.goto("/login?error=Your+account+is+in+neither+the+admin+nor+the+viewer+group");
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("Your account is in neither the admin nor the viewer group");
  await expect(page.getByRole("link", { name: "Log in with Authentik" })).toHaveAttribute("href", "/api/auth/oidc/start");
  // a device's QR code, scanned before the login, isn't lost to it
  await page.goto("/login?next=%2Flink%3Fcode%3DKQ7F-M2XD");
  const toLink = "/api/auth/oidc/start?next=%2Flink%3Fcode%3DKQ7F-M2XD";
  await expect(page.getByRole("link", { name: "Log in with Authentik" })).toHaveAttribute("href", toLink);
  // a link's own text isn't shown
  for (const text of ["Your+account+is+locked%2C+call+555-0100", "__proto__"]) {
    await page.goto(`/login?error=${text}`);
    await expect(page.getByRole("main").getByRole("alert")).toHaveText("Single sign-on failed. The server's log says why.");
  }
});

test("the login page says in German why a password was refused", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("lang", "de"));
  await page.route("**/api/auth/login", (route) => route.fulfill({ status: 401, body: "Wrong password" }));
  await page.goto("/login");
  await page.getByLabel("Passwort").fill("nope");
  await page.getByRole("button", { name: "Anmelden" }).click();
  await expect(page.getByRole("main").getByRole("alert")).toHaveText("Falsches Passwort");
});

test("a device's code that ran out makes way for its new one", async ({ page }) => {
  await meAs(page, { protected: true });
  await page.route("**/api/auth/device/check", (route) => route.fulfill({ json: { name: "Living room TV" } }));
  await page.route("**/api/auth/device/approve", (route) => route.fulfill({ status: 404, body: "No device is waiting with this code" }));
  await page.goto("/link?code=KQ7F-M2XD");
  await page.getByRole("button", { name: "Allow" }).click();
  await expect(page.getByText("No device is waiting with this code")).toBeVisible();
  await expect(page.getByLabel("Code shown on the device")).toBeEditable();
  await expect(page.getByRole("button", { name: "Allow" })).toHaveCount(0);
});

// the recording's share links that still work
const sharesOf = async (page: Page, history: number) =>
  (await (await page.request.get(`/api/shares?history=${history}`)).json()) as { id: number; token: string; items: { clip_id: number | null }[] }[];

// what a page of the visitor's asked the API for, other than the shared link's own routes
function otherRequests(page: Page) {
  const sent: string[] = [];
  page.on("request", (r) => {
    const { pathname } = new URL(r.url());
    if (pathname.startsWith("/api/") && !pathname.startsWith("/api/play/")) sent.push(pathname);
  });
  return sent;
}

test("a share link plays its recording on a page of its own", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Shared with a friend" });
  const clipId = seedClip(id, { start: 30, end: 45, name: "The best bit" });
  const share = (clip?: number) => shareToken(page, id, clip);

  const stranger = await visitor.newPage();
  const asked = otherRequests(stranger);
  // as some type it, or a chat app shortens it
  await stranger.goto(`/share.html#${await share()}`);
  await expect(stranger).toHaveURL(/\/share#/);
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Shared with a friend");
  await expect(stranger.getByText("VexaPlays ·")).toBeVisible();
  await expect(stranger.locator("video")).toHaveAttribute("src", /\/media$/);
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await expect(stranger.getByText(/^This link is valid until /)).toBeVisible();
  await expect(stranger.locator("[data-nav]")).toHaveCount(0);

  // a clip's link: its name, the recording's title under it
  await stranger.goto(`/share#${await share(clipId)}`);
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("The best bit");
  await expect(stranger.getByText("Shared with a friend")).toBeVisible();
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  expect(asked).toEqual([]);

  // a browser that is logged in asks no more of the API than a stranger's
  const own = otherRequests(page);
  await page.goto(`/share#${await share()}`);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Shared with a friend");
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  expect(own).toEqual([]);
});

test("a share page keeps to the link in its address and says when it has ended", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Pasted over" });
  const clipId = seedClip(id, { start: 30, end: 45, name: "Pasted later" });
  const share = (clip?: number) => shareToken(page, id, clip);
  const [first, second] = [await share(), await share(clipId)];
  const stranger = await visitor.newPage();
  const heading = stranger.getByRole("heading", { level: 1 });

  // another link pasted while the first one's answer is on its way: the late answer doesn't replace the new link's
  const { promise: held, resolve: release } = Promise.withResolvers<void>();
  await stranger.route(`**/api/play/${first}/info`, async (route) => (await held, route.continue()));
  const late = stranger.waitForResponse(`**/api/play/${first}/info`);
  // Next.js writes the address it started with back once it takes over the page, so the change comes after that
  const asked = stranger.waitForRequest(`**/api/play/${first}/info`);
  await stranger.goto(`/share#${first}`);
  await asked;
  await stranger.evaluate((token) => (location.hash = token), second);
  await expect(heading).toHaveText("Pasted later");
  release();
  await (await late).finished();
  await nextFrame(stranger);
  await expect(heading).toHaveText("Pasted later");

  // a video error of a link that still works changes nothing, nor does one while the server can't be reached or fails; once
  // the link has ended it says so
  const video = stranger.locator("video");
  const info = `**/api/play/${second}.*/info`;
  const answers = [(route: Route) => route.continue(), (route: Route) => route.abort(), (route: Route) => route.fulfill({ status: 502, body: "Bad gateway" })];
  for (const answer of answers) {
    await stranger.route(info, answer);
    const [asked] = await Promise.all([stranger.waitForRequest(info), video.dispatchEvent("error")]);
    await (await asked.response())?.finished();
    await nextFrame(stranger);
    await expect(heading).toHaveText("Pasted later");
    await stranger.unroute(info);
  }
  const [{ id: linkId }] = (await sharesOf(page, id)).filter((l) => l.items[0].clip_id === clipId);
  await page.request.delete(`/api/shares/${linkId}`);
  await video.dispatchEvent("error");
  await expect(stranger.getByText("This link has expired or was revoked.")).toBeVisible();
});

test("the name on a share page leads to Tapedeck's website, in a tab of its own", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Shared with someone new" });
  const stranger = await visitor.newPage();
  await stranger.goto(`/share#${await shareToken(page, id)}`);
  const name = stranger.getByRole("link", { name: "Tapedeck" });
  await expect(name).toHaveAttribute("href", "https://ferrichrome.github.io/tapedeck/");
  // the video goes on
  await expect(name).toHaveAttribute("target", "_blank");
});

test("a dead share link says so", async ({ page, visitor }) => {
  const stranger = await visitor.newPage();
  const asked = otherRequests(stranger);
  // behind a proxy's own login it is dead as well, not a way to Tapedeck's
  await stranger.route("**/api/play/behind-a-proxy/info", (route) => route.fulfill({ status: 401, body: "Unauthorized" }));
  for (const path of ["/share#not-a-token", "/share", "/share#behind-a-proxy"]) {
    await stranger.goto(path);
    await expect(stranger.getByText("This link has expired or was revoked.")).toBeVisible();
    await expect(stranger.locator("video")).toHaveCount(0);
    await expect(stranger.getByRole("heading")).toHaveText(["This link no longer works"]);
    await expect(stranger).toHaveURL(path);
  }
  expect(asked).toEqual([]);
  // the same for a browser that is logged in
  await page.goto("/share#not-a-token");
  await expect(page.getByText("This link has expired or was revoked.")).toBeVisible();
  await expect(page.locator("[data-nav]")).toHaveCount(0);
});

const shareDialog = (page: Page) => page.getByRole("dialog", { name: "Share" });

// the Share dialog of the recording the watch page shows, from its menu
async function openShare(page: Page) {
  await (await menuOf(page)).getByText("Share…", { exact: true }).click();
}

// creates a link in the open Share dialog, which then has the focus on its Copy button, and copies it
async function createLink(page: Page) {
  const dialog = shareDialog(page);
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await dialog.getByRole("button", { name: "Create link" }).click();
  const copy = dialog.getByRole("button", { name: /^Copy: / }).first();
  await expect(copy).toBeFocused();
  await copy.press("Enter");
  await expect(dialog.getByRole("button", { name: /^Copied: / })).toBeVisible();
}

test("an admin shares a recording, the link plays, and revoking ends it", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Shared from its page" });
  await page.goto(`/watch?id=${id}`);
  await openShare(page);
  const dialog = shareDialog(page);
  await expect(dialog).toContainText("Shared from its page");
  const valid = dialog.getByRole("combobox", { name: "Valid for" });
  await expect(valid).toHaveValue("7");
  await valid.selectOption("30 days");
  await dialog.getByRole("textbox", { name: "Internal note" }).fill("For Ann");
  // the recording has nothing to show beside the video
  await expect(dialog.getByText("Shown beside the video")).toHaveCount(0);
  await createLink(page);
  const link = await page.evaluate(() => navigator.clipboard.readText());
  expect(link).toMatch(/\/share#.+/);
  const listed = dialog.getByRole("listitem");
  await expect(listed).toHaveCount(1);
  await expect(listed).toContainText(/Whole recording.*For Ann.*not opened yet/);

  const stranger = await visitor.newPage();
  await stranger.goto(link);
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Shared from its page");

  // the menu says that there is one and leads to it, wherever the recording is listed
  await page.keyboard.press("Escape");
  await page.goto("/library?q=Shared+from+its+page");
  await (await menuOf(page, "Actions for Shared from its page")).getByText("Share links (1)…").click();
  await expect(listed).toContainText("opened once");
  await listed.getByRole("button", { name: /^Revoke: / }).click();
  await confirm(listed.getByRole("button", { name: /^Confirm\?: / }));
  await expect(listed).toHaveCount(0);
  await stranger.reload();
  await expect(stranger.getByText("This link has expired or was revoked.")).toBeVisible();
});

test("a link is changed: its end, password, download and what it shows", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Changed later", chat: [{ at: 0, user: "moss_beard", text: "hello there" }] });
  const token = await shareToken(page, id);
  const stranger = await visitor.newPage();
  await stranger.goto(`/share#${token}`);
  const chat = stranger.getByRole("heading", { name: "Chat replay" });
  await expect(chat).toBeVisible();
  await expect(stranger.getByText("hello there")).toBeVisible();
  await expect(stranger.getByRole("link", { name: "Download" })).toHaveCount(0);

  await page.goto("/shares");
  const row = page.getByRole("main").getByRole("listitem").filter({ has: page.getByRole("button", { name: "Edit: Changed later" }) });
  await expect(row).toContainText("valid until");
  await row.getByRole("button", { name: "Edit: Changed later" }).click();
  const dialog = page.getByRole("dialog", { name: "Edit link" });
  const kept = dialog.getByText("Cleanup keeps what the link opens until you revoke it.");
  await expect(kept).toHaveCount(0);
  await dialog.getByRole("combobox", { name: "Valid for" }).selectOption("Without an end");
  await expect(kept).toBeVisible();
  await dialog.getByRole("textbox", { name: "Password" }).fill("hunter2");
  await dialog.getByRole("switch", { name: "Allow download" }).click();
  await dialog.getByRole("checkbox", { name: "Chat replay" }).uncheck();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(row).toContainText("without an end");
  await expect(row.getByText("Download allowed")).toBeVisible();

  // nothing of it shows before the password
  await stranger.reload();
  await expect(stranger.getByRole("heading", { name: "This link needs a password" })).toBeVisible();
  await expect(stranger.getByText("Changed later")).toHaveCount(0);
  expect(await stranger.title()).not.toContain("Changed later");
  const field = stranger.getByLabel("Password");
  await field.fill("hunter3");
  await field.press("Enter");
  await expect(stranger.getByRole("main").getByRole("alert")).toHaveText("Wrong password");
  await field.fill("hunter2");
  await field.press("Enter");
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Changed later");
  await expect(stranger.getByRole("link", { name: "Download" })).toHaveAttribute("href", /\/media\?download=true$/);
  await expect(chat).toHaveCount(0);
  await expect(stranger.getByText(/^This link is valid until/)).toHaveCount(0);
  // given once for this browser
  await stranger.reload();
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Changed later");

  // a new password isn't needed to change the rest, and it can be taken off
  await row.getByRole("button", { name: "Edit: Changed later" }).click();
  await dialog.getByRole("button", { name: "Password: Remove" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(row.getByText("Password")).toHaveCount(0);
});

test("one link has several recordings, which play one after the other", async ({ page, visitor }) => {
  const titles = ["First of three", "Second of three", "Third of three"];
  for (const [i, title] of titles.entries()) seedRecording({ title, started: 1_780_000_000 - i * 1000 });
  await page.goto("/library?q=of+three");
  for (const title of titles.slice(0, 2)) await page.getByRole("checkbox", { name: `Select ${title}` }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Share…" }).click();
  const dialog = shareDialog(page);
  const videos = dialog.getByRole("region", { name: "Videos" }).getByRole("list").first().getByRole("listitem");
  await expect(videos).toHaveText([/First of three/, /Second of three/]);
  await dialog.getByRole("button", { name: "Move Second of three up" }).click();
  await dialog.getByRole("textbox", { name: "Add a recording" }).fill("third of");
  await dialog.getByRole("button", { name: "Add: Third of three" }).click();
  await expect(videos).toHaveText([/Second of three/, /First of three/, /Third of three/]);
  await dialog.getByRole("button", { name: "Remove: First of three" }).click();
  await dialog.getByRole("button", { name: "Create link" }).click();
  await expect(dialog.getByRole("button", { name: "Edit: Second of three and 1 more" })).toBeVisible();

  const id = Number(new URL((await page.getByRole("link", { name: /Third of three/ }).getAttribute("href"))!, "http://x").searchParams.get("id"));
  const [{ token }] = await sharesOf(page, id);
  const stranger = await visitor.newPage();
  await stranger.goto(`/share#${token}`);
  const heading = stranger.getByRole("heading", { level: 1 });
  await expect(heading).toHaveText("Second of three");
  const list = stranger.getByRole("list").first().getByRole("button");
  await expect(list).toHaveText([/Second of three/, /Third of three/]);
  await expect(list.nth(0)).toHaveAttribute("aria-current", "true");
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await stranger.locator("video").evaluate((v: HTMLVideoElement) => v.dispatchEvent(new Event("ended")));
  await expect(heading).toHaveText("Third of three");
  await expect(list.nth(1)).toHaveAttribute("aria-current", "true");
  await list.nth(0).click();
  await expect(heading).toHaveText("Second of three");
  // the keyboard stays in the list
  await list.nth(1).focus();
  await stranger.keyboard.press("Enter");
  await expect(heading).toHaveText("Third of three");
  await expect(list.nth(1)).toBeFocused();
  // one that goes to the trash meanwhile leaves the others
  await page.request.delete(`/api/history/${id}?delete_file=true`);
  await stranger.locator("video").dispatchEvent("error");
  await expect(heading).toHaveText("Second of three");
  await expect(stranger.getByRole("heading", { name: "Videos" })).toHaveCount(0);
  await page.request.post(`/api/history/${id}/restore`);
  await page.goto("/shares");
  await expect(page.getByRole("listitem").filter({ hasText: "Third of three" }).first()).toContainText(/opened (once|2 times)/);
});

test("what a link shows beside the video follows it and moves it", async ({ page, visitor }) => {
  const id = seedRecording({ title: "With all its boxes", chat: [{ at: 100, user: "moss_beard", text: "right here" }] });
  seedClip(id, { start: 30, end: 45, name: "Shared along" });
  const stranger = await visitor.newPage();
  const asked = otherRequests(stranger);
  await stranger.goto(`/share#${await shareToken(page, id)}`);
  await stranger.getByRole("button", { name: "Search the chat" }).click();
  await stranger.getByRole("textbox", { name: "Search the chat" }).fill("right");
  await stranger.getByRole("button", { name: /right here/ }).click();
  await expect.poll(() => stranger.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime)).toBeGreaterThanOrEqual(100);
  // the clip plays in a dialog; nothing there changes anything
  const clip = stranger.getByRole("listitem").filter({ hasText: "Shared along" });
  await expect(clip.getByRole("button")).toHaveCount(1);
  await expect(clip.getByRole("link")).toHaveCount(0);
  await clip.getByRole("button").click();
  await expect(stranger.getByRole("dialog", { name: "Shared along" }).locator("video")).toHaveAttribute("src", /\/clips\/\d+$/);
  expect(asked).toEqual([]);
});

test("the player of a shared video stays as it is when its chat comes later", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Chat comes late", chat: [{ at: 0, user: "moss_beard", text: "here now" }] });
  const stranger = await visitor.newPage();
  const { promise: held, resolve: release } = Promise.withResolvers<void>();
  await stranger.route("**/heatmap", async (route) => (await held, route.continue()));
  await stranger.goto(`/share#${await shareToken(page, id)}`);
  const video = stranger.locator("video");
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await video.evaluate((v: HTMLVideoElement) => void (v.currentTime = 60));
  release();
  await expect(stranger.getByText("here now")).toBeVisible();
  expect(await video.evaluate((v: HTMLVideoElement) => v.currentTime)).toBe(60);
});

// a link's first video as the server tells it, with `change` over it
const infoAs = (page: Page, change: object | (() => object)) => answerWith(page, "**/api/play/*/info", change);

test("the player of a shared video has what the link shows in its seek bar, with previews", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Shown in the bar", previews: 1 });
  const stranger = await visitor.newPage();
  const asked = otherRequests(stranger);
  const sheets: string[] = [];
  await stranger.route("**/api/play/*/previews/*", (route) => {
    sheets.push(new URL(route.request().url()).pathname);
    return route.fulfill({ contentType: "image/png", body: Buffer.from(PIXEL, "base64") });
  });
  await infoAs(stranger, {
    chapters: [{ start: 0, end: 60, title: "Just Chatting" }, { start: 60, end: 150, title: "Elden Ring" }],
    gaps: [{ from: 120, to: 180, cause: "offline", held: null, filled: false, at: 120 }],
  });
  const highlights = [{ at: 30, from: 40, to: 55, strength: 4 }, { at: 90, from: 100, to: 110, strength: 3 }];
  let heat: object = { bucket: 30, counts: [1, 9, 2, 8, 3], paid: [], highlights };
  await stranger.route("**/api/play/*/heatmap", (route) => route.fulfill({ json: heat }));
  const token = await shareToken(page, id);
  await stranger.goto(`/share#${token}`);
  const seek = stranger.getByRole("slider", { name: "Seek" });
  await expect(seek).toHaveAttribute("aria-valuemax", "150");

  const bars = seek.locator("[aria-hidden] > span");
  await expect(bars).toHaveCount(5);
  await expect(bars.and(stranger.locator(".bg-accent"))).toHaveCount(2);
  await expect(stranger.locator("[data-controls]").getByText("· Just Chatting")).toBeVisible();
  await stranger.getByRole("button", { name: "Next chapter" }).click();
  await expect(seek).toHaveAttribute("aria-valuetext", "1:00 of 2:30 · Elden Ring");
  await stranger.keyboard.press("Shift+H");
  await expect(seek).toHaveAttribute("aria-valuenow", "30");
  const box = (await seek.boundingBox())!;
  await seek.hover({ position: { x: box.width * 0.8, y: box.height / 2 } });
  await expect(seek.getByText("Stream offline")).toBeVisible();
  await expect(seek.locator("[style*=background-image]")).toBeVisible();
  // the frames beside the highlights as well
  await expect(panelOf(stranger, "Highlights").locator("[style*=background-image]")).toHaveCount(2);
  await expect.poll(() => sheets).toContainEqual(expect.stringMatching(new RegExp(`^/api/play/${token}\\.\\d+/previews/1$`)));

  // shared without the chat, the bar says when the highlights were and not how busy the chat was
  heat = { bucket: 30, counts: [], paid: [], highlights };
  await stranger.reload();
  await expect(bars).toHaveCount(2);
  await expect(bars.and(stranger.locator(".bg-accent"))).toHaveCount(2);
  expect(asked).toEqual([]);
});

test("the player of a shared video offers nothing that needs a login", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Only to watch" });
  const stranger = await visitor.newPage();
  await stranger.addInitScript(() => Object.defineProperty(Document.prototype, "pictureInPictureEnabled", { get: () => true }));
  const asked = otherRequests(stranger);
  const player = stranger.locator("[data-player]");
  const menu = player.locator("[popover]:popover-open");
  for (const download of [false, true]) {
    await stranger.goto(`/share#${await shareToken(page, id, undefined, { download })}`);
    await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
    await expect(player.getByRole("button", { name: "Picture in picture" })).toBeVisible();
    await player.getByRole("button", { name: "Settings" }).click();
    await expect(menu.getByText("Keyboard shortcuts")).toBeVisible();
    await expect(menu.getByText(/mpv|VLC/)).toHaveCount(0);
    await expect(menu.getByRole("link", { name: "Download" })).toHaveCount(download ? 1 : 0);
    // a bookmark's key and a clip's do nothing, and the help doesn't have them
    await stranger.keyboard.press("Escape");
    await stranger.keyboard.press("b");
    await stranger.keyboard.press("a");
    await stranger.keyboard.press("?");
    const help = stranger.getByRole("dialog", { name: "Keyboard shortcuts" });
    await expect(help).toContainText("Theater mode");
    await expect(help).not.toContainText(/Bookmark|clip/);
  }
  expect(asked).toEqual([]);
});

test("a shared video's theater mode has the chat beside it if the link shows it", async ({ page, visitor }) => {
  const id = seedRecording({ title: "Theater for a friend", chat: [{ at: 0, user: "moss_beard", text: "hi" }] });
  const stranger = await visitor.newPage();
  const theater = stranger.locator("[data-theater]");
  const button = stranger.getByRole("button", { name: "Theater mode", exact: true });
  const player = stranger.locator("[data-player]");
  const chat = panelOf(stranger, "Chat replay");
  await stranger.goto(`/share#${await shareToken(page, id)}`);
  await expect(chat).toBeVisible();
  await button.click();
  const box = (await player.boundingBox())!;
  expect([box.x, box.y, box.height, box.x + box.width]).toEqual([0, 0, 1080, (await chat.boundingBox())!.x]);
  await expect(stranger.getByRole("heading", { level: 1 })).toBeHidden();
  // out of it as on the watch page: Escape, T, the chat's button and going back
  const ways = [
    () => stranger.keyboard.press("Escape"),
    () => stranger.keyboard.press("t"),
    () => chat.getByRole("button", { name: "Leave theater mode" }).click(),
    () => stranger.goBack(),
  ];
  for (const leave of ways) {
    await expect(theater).toHaveCount(1);
    await leave();
    await expect(theater).toHaveCount(0);
    await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Theater for a friend");
    await button.click();
  }

  await stranger.goto(`/share#${await shareToken(page, id, undefined, { boxes: [] })}`);
  await expect(chat).toHaveCount(0);
  await button.click();
  expect((await player.boundingBox())!.width).toBe(1920);
});

test("the sleep timer ends with a shared video's last chapter, and the link's next one doesn't start", async ({ page, visitor }) => {
  const [first, second] = ["Asleep in a list 1", "Asleep in a list 2"].map((title) => seedRecording({ title }));
  const token = await shareToken(page, first, undefined, { items: [{ history: first }, { history: second }] });
  const stranger = await visitor.newPage();
  await infoAs(stranger, { chapters: [{ start: 0, end: 60, title: "Just Chatting" }, { start: 60, end: 150, title: "Elden Ring" }] });
  await stranger.goto(`/share#${token}`);
  const video = stranger.locator("video");
  const heading = stranger.getByRole("heading", { level: 1 });
  await stranger.getByRole("button", { name: "Settings", exact: true }).click();
  const timer = stranger.getByRole("radiogroup", { name: "Sleep timer" });
  await timer.getByRole("radio", { name: "End of chapter" }).click();
  await video.dispatchEvent("ended");
  await expect(timer.getByRole("radio", { name: "Off" })).toBeChecked();
  await expect(heading).toHaveText("Asleep in a list 1");
  // the minutes go on into the next one
  await timer.getByRole("radio", { name: "30 min" }).click();
  await video.dispatchEvent("ended");
  await expect(heading).toHaveText("Asleep in a list 2");
  await expect(stranger.locator("[data-controls]").getByTitle("Sleep timer")).toHaveText(/(30:00|29:\d\d)$/);
  // the end of a chapter is only this video's: another one picked turns it off
  await stranger.locator("[data-player]").getByRole("button", { name: "Settings", exact: true }).click();
  await timer.getByRole("radio", { name: "End of chapter" }).click();
  await stranger.keyboard.press("Escape");
  await stranger.getByRole("button", { name: /Asleep in a list 1/ }).click();
  await expect(heading).toHaveText("Asleep in a list 1");
  await expect(stranger.locator("[data-controls]").getByTitle("Sleep timer")).toBeHidden();
});

test("a sleep timer that is over between two of a link's videos pauses the next one", async ({ page, visitor }) => {
  const [first, second] = ["Asleep in between 1", "Asleep in between 2"].map((title) => seedRecording({ title }));
  const token = await shareToken(page, first, undefined, { items: [{ history: first }, { history: second }] });
  const stranger = await visitor.newPage();
  await stranger.clock.install();
  await stranger.goto(`/share#${token}`);
  const video = stranger.locator("video");
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await stranger.getByRole("button", { name: "Settings", exact: true }).click();
  await stranger.getByRole("radiogroup", { name: "Sleep timer" }).getByRole("radio", { name: "15 min" }).click();
  await stranger.keyboard.press("Escape");
  // what the next one is takes its time to come
  const held = Promise.withResolvers<void>();
  await stranger.route("**/api/play/*/info", async (route) => {
    await held.promise;
    await route.fallback();
  });
  await video.evaluate((v: HTMLVideoElement) => { v.currentTime = 149; v.play().catch(() => {}); });
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.ended)).toBe(true);
  await stranger.clock.fastForward("15:00");
  held.resolve();
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Asleep in between 2");
  await expect(stranger.locator("[data-player]").getByText("Paused by the sleep timer")).toBeVisible();
  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
});

test("theater mode and fullscreen stay when a link's next video starts", async ({ page, visitor }) => {
  const [first, second] = ["Next in theater 1", "Next in theater 2"].map((title) => seedRecording({ title }));
  const token = await shareToken(page, first, undefined, { items: [{ history: first }, { history: second }] });
  const stranger = await visitor.newPage();
  const video = stranger.locator("video");
  const heading = stranger.getByRole("heading", { level: 1, includeHidden: true });
  const ended = () => video.dispatchEvent("ended");
  const fullscreen = () => stranger.evaluate(() => !!document.fullscreenElement?.querySelector("video"));
  await stranger.goto(`/share#${token}`);
  await stranger.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(stranger.getByRole("heading", { name: "Videos" })).toBeHidden();
  await ended();
  await expect(heading).toHaveText("Next in theater 2");
  await expect(stranger.locator("[data-theater] video")).toHaveCount(1);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(false);
  await stranger.keyboard.press("Escape");
  await expect(stranger.locator("[data-theater]")).toHaveCount(0);

  await stranger.getByRole("button", { name: /Next in theater 1/ }).click();
  await expect(heading).toHaveText("Next in theater 1");
  await stranger.keyboard.press("f");
  await expect.poll(fullscreen).toBe(true);
  await ended();
  await expect(heading).toHaveText("Next in theater 2");
  expect(await fullscreen()).toBe(true);
  await expect(stranger.getByRole("button", { name: "Leave fullscreen" })).toBeVisible();
});

test("a link's list of videos is on the left, and under the player where that would take from its width", async ({ page, visitor }) => {
  const chat = [{ at: 0, user: "moss_beard", text: "beside it" }];
  const titles = Array.from({ length: 30 }, (_, i) => `Listed on the left ${i + 1}`);
  const ids = titles.map((title) => seedRecording({ title, chat }));
  const stranger = await visitor.newPage();
  const boxOf = async (selector: string) => (await stranger.locator(selector).boundingBox())!;
  const widths: Record<number, number> = {};
  for (const several of [false, true]) {
    const items = several ? ids.map((history) => ({ history })) : [{ history: ids[0] }];
    await stranger.goto(`/share#${await shareToken(page, ids[0], undefined, { items })}`);
    await expect(stranger.getByText("beside it")).toBeVisible();
    const list = stranger.locator("section").filter({ has: stranger.getByRole("heading", { name: "Videos" }) });
    await expect(list).toHaveCount(several ? 1 : 0);
    for (const [width, height] of [[1920, 1080], [1366, 768], [390, 844]]) {
      await stranger.setViewportSize({ width, height });
      const [player, aside] = [await boxOf("[data-player]"), await boxOf("aside")];
      if (!several) {
        widths[width] = player.width;
        continue;
      }
      expect(player.width, `at ${width}`).toBe(widths[width]);
      const listed = (await list.boundingBox())!;
      if (width === 1920) {
        expect([listed.x, listed.y + listed.height]).toEqual([0, 1080]);
        expect(listed.x + listed.width).toBeLessThanOrEqual(player.x);
      } else {
        expect(listed.y, `at ${width}`).toBeGreaterThanOrEqual(player.y + player.height);
        expect(listed.width).toBe(player.width);
        if (width === 390) expect(aside.y).toBeGreaterThanOrEqual(listed.y + listed.height);
      }
    }
  }
  // it scrolls on its own, also to the video that plays next
  await stranger.setViewportSize({ width: 1920, height: 1080 });
  const [last, before] = [30, 29].map((n) => stranger.getByRole("button", { name: `Listed on the left ${n}` }));
  await before.click();
  await expect(before).toHaveAttribute("aria-current", "true");
  await stranger.getByRole("list").first().evaluate((list) => list.scrollTo(0, 0));
  await expect(last).not.toBeInViewport();
  await stranger.locator("video").dispatchEvent("ended");
  await expect(last).toHaveAttribute("aria-current", "true");
  await expect(last).toBeInViewport();
  await expect(stranger.locator("[data-player]")).toBeInViewport({ ratio: 1 });
});

test("a running recording is shared from its menu, on its own and with a saved one", async ({ page }) => {
  const id = seedRecording({ title: "Still going", running: true });
  seedRecording({ title: "Going since yesterday" });
  const dialog = shareDialog(page);
  const note = dialog.getByText("Everyone watching live loads the video from this server", { exact: false });
  // the wide card of the only one that is running
  await page.goto("/");
  await (await menuOf(page, "More for VexaPlays")).getByText("Share…", { exact: true }).click();
  await expect(note).toBeVisible();
  // whatever it may get
  await expect(dialog.getByRole("checkbox")).toHaveCount(SHARE_BOXES.length);
  await createLink(page);
  const [{ token }] = await sharesOf(page, id);
  const shown = await (await page.request.get(`/api/play/${token}/info`)).json();
  expect([shown.status, shown.boxes]).toEqual(["recording", [...SHARE_BOXES]]);

  await page.goto("/library?q=going");
  for (const title of ["Still going", "Going since yesterday"]) await page.getByRole("checkbox", { name: `Select ${title}` }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Share…" }).click();
  const videos = dialog.getByRole("region", { name: "Videos" }).getByRole("list").first().getByRole("listitem");
  await expect(videos).toHaveCount(2);
  await expect(videos.filter({ hasText: "Still going" })).toContainText("Recording");
  await expect(videos.filter({ hasText: "Going since yesterday" })).not.toContainText("Recording");
  await expect(note).toBeVisible();
  await dialog.getByRole("button", { name: "Create link" }).click();
  await expect(dialog.getByRole("button", { name: /^Edit: .+ and 1 more$/ })).toBeVisible();

  // the list says so too, and the search for more finds running ones
  await page.goto("/shares");
  const both = page.getByRole("main").getByRole("listitem").filter({ hasText: "Still going" }).filter({ has: page.getByRole("button", { name: /^Edit: .+ and 1 more$/ }) });
  await expect(both.getByRole("listitem").filter({ hasText: "Still going" })).toContainText("Recording");
  await both.getByRole("button", { name: /^Edit: / }).click();
  const edit = page.getByRole("dialog", { name: "Edit link" });
  const affects = edit.getByText("a slow upload affects all of them", { exact: false });
  await expect(affects).toBeVisible();
  await edit.getByRole("button", { name: "Remove: Still going" }).click();
  await expect(affects).toHaveCount(0);
  await edit.getByRole("textbox", { name: "Add a recording" }).fill("still");
  await edit.getByRole("button", { name: "Add: Still going" }).click();
  await expect(affects).toBeVisible();

  // and so does its page
  await page.goto(`/watch?id=${id}`);
  await expect((await menuOf(page)).getByText("Share links (2)…")).toBeVisible();
});

// The playlist a shared running recording plays from: the sample's 40 s, or the first `state.segments` of its 4 s segments;
// with `state.ended` its last ones, and with `state.gone` it was joined and its parts are gone.
async function sharedLive(page: Page) {
  const state = { segments: 10, ended: false, gone: false };
  await page.route("**/api/play/*/live.m3u8*", (route) => {
    if (state.gone) return route.fulfill({ status: 404, body: "Not being recorded" });
    const lines = sample("live.m3u8").toString().trimEnd().split(/\r?\n/);
    const body = [...lines.slice(0, 6 + state.segments * 3), state.ended ? "#EXT-X-ENDLIST" : "# more to come", ""].join("\n");
    return route.fulfill({ contentType: "application/vnd.apple.mpegurl", body });
  });
  await page.route("**/api/play/*/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  return state;
}
const playedTo = (page: Page) => page.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime);

test("a guest watches a running recording live, and goes on in the saved video under the same link", async ({ page, visitor }) => {
  test.slow();
  const id = seedRecording({ title: "Live for a friend", running: true });
  const token = await shareToken(page, id, undefined, { password: "hunter2", download: true });
  const stranger = await visitor.newPage();
  const asked = otherRequests(stranger);
  let now: object = { capturing: true };
  await stranger.route("**/api/play/*/info", async (route) => {
    const response = await route.fetch();
    const info = await response.json();
    await route.fulfill({ response, json: info.locked ? info : { ...info, ...now } });
  });
  const playlist = await sharedLive(stranger);
  await stranger.goto(`/share#${token}`);
  await stranger.getByLabel("Password").fill("hunter2");
  await stranger.getByRole("button", { name: "Open" }).click();

  const main = stranger.getByRole("main");
  const head = main.locator("div").filter({ has: stranger.getByRole("heading", { level: 1 }) }).last();
  await expect(head.getByText("Live", { exact: true })).toBeVisible();
  await expect(main.getByRole("link", { name: "Download" })).toHaveCount(0);
  // at its newest video
  await expect.poll(() => playedTo(stranger)).toBeGreaterThan(36);

  // the capture ended, and the stream may come back
  now = { capturing: false };
  await expect(head.getByText("Interrupted")).toBeVisible({ timeout: 10_000 });
  await expect(main.getByText("The recording is interrupted.", { exact: false })).toBeVisible();
  // someone further back needn't know
  const video = stranger.locator("video");
  await video.evaluate((v: HTMLVideoElement) => (v.currentTime = 8));
  await expect(main.getByText("The recording is interrupted.", { exact: false })).toHaveCount(0);
  now = { capturing: true };
  await expect(head.getByText("Live", { exact: true })).toBeVisible({ timeout: 10_000 });

  // the stream is over: what there is plays on while it is saved
  playlist.ended = true;
  now = { status: "processing", length: 40 };
  await expect(head.getByText("Being saved")).toBeVisible({ timeout: 10_000 });
  await expect(video).toHaveAttribute("src", /^blob:/);
  await video.evaluate((v: HTMLVideoElement) => (v.pause(), (v.currentTime = 39)));
  await expect(main.getByText("The stream is over", { exact: false })).toBeVisible();
  await video.evaluate((v: HTMLVideoElement) => (v.currentTime = 20));
  await expect.poll(() => playedTo(stranger)).toBeCloseTo(20, 0);
  await stranger.keyboard.press("f");
  await expect.poll(() => stranger.evaluate(() => !!document.fullscreenElement)).toBe(true);
  now = { status: "done", length: 150, download: true };
  await expect(video).toHaveAttribute("src", /\/media$/, { timeout: 10_000 });
  await expect.poll(() => playedTo(stranger)).toBeCloseTo(20, 0);
  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
  expect(await stranger.evaluate(() => !!document.fullscreenElement)).toBe(true);
  await expect(main.getByRole("link", { name: "Download" })).toBeAttached();
  await expect(head.getByText("Being saved")).toHaveCount(0);
  expect(asked).toEqual([]);
});

test("a shared recording saved before its page heard of it plays on at the same moment", async ({ page, visitor }) => {
  const token = await shareToken(page, seedRecording({ title: "Saved in a moment", running: true }));
  const stranger = await visitor.newPage();
  await stranger.addInitScript(() => {
    // a video whose source goes says that it is at 0, by the HTML standard; Chromium leaves that out
    addEventListener("emptied", (e) => e.target!.dispatchEvent(new Event("timeupdate")), true);
    // the page doesn't ask by itself: the player notices first
    const every = window.setInterval;
    window.setInterval = ((run: () => void, ms: number) => (ms === 5000 ? 0 : every(run, ms))) as typeof window.setInterval;
  });
  let now: object = { capturing: true };
  await infoAs(stranger, () => now);
  const playlist = await sharedLive(stranger);
  await stranger.goto(`/share#${token}`);
  await expect.poll(() => playedTo(stranger)).toBeGreaterThan(36);
  const video = stranger.locator("video");
  await video.evaluate((v: HTMLVideoElement) => ((v.currentTime = 20), v.play()));
  await expect.poll(() => playedTo(stranger)).toBeGreaterThan(20);
  now = { status: "done", length: 150 };
  playlist.gone = true;
  await expect(video).toHaveAttribute("src", /\/media$/, { timeout: 15_000 });
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => !v.paused && v.currentTime >= 20 && v.currentTime < 36)).toBe(true);
});

test("a shared recording that couldn't be saved says so, and plays once it was after all", async ({ page, visitor }) => {
  const token = await shareToken(page, seedRecording({ title: "Not at the moment", running: true }), undefined, { download: true });
  const stranger = await visitor.newPage();
  await stranger.clock.install();
  let now: object = { status: "failed", length: 40 };
  await infoAs(stranger, () => now);
  await stranger.goto(`/share#${token}`);
  const note = stranger.getByText("This video isn't available at the moment.");
  await expect(note).toBeVisible();
  await expect(stranger.getByRole("heading", { level: 1 })).toHaveText("Not at the moment");
  await expect(stranger.locator("video")).toHaveCount(0);
  await expect(stranger.getByRole("link", { name: "Download" })).toHaveCount(0);
  now = { status: "done", length: 150, download: true };
  await stranger.clock.fastForward(30_000);
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  await expect(note).toHaveCount(0);
  await expect(stranger.getByRole("link", { name: "Download" })).toBeVisible();
});

test("a link's running recording is watched live from its list, and one that is deleted leaves the others", async ({ page, visitor }) => {
  const [saved, running] = [seedRecording({ title: "Saved of two" }), seedRecording({ title: "Running of two", running: true })];
  const token = await shareToken(page, saved, undefined, { items: [{ history: saved }, { history: running }] });
  const stranger = await visitor.newPage();
  await sharedLive(stranger);
  await stranger.goto(`/share#${token}`);
  const heading = stranger.getByRole("heading", { level: 1 });
  await expect(heading).toHaveText("Saved of two");
  const listed = stranger.getByRole("button", { name: /Running of two/ });
  await expect(listed).toContainText("Live");
  await listed.click();
  await expect(heading).toHaveText("Running of two");
  await expect.poll(() => playedTo(stranger)).toBeGreaterThan(36);
  forgetRecording(running);
  await expect(heading).toHaveText("Saved of two", { timeout: 10_000 });
  await expect(stranger.locator("video")).toHaveAttribute("src", /\/media$/);
});

test("a browser that only plays after a click joins a shared recording live then", async ({ page, visitor }) => {
  const token = await shareToken(page, seedRecording({ title: "Pressed later", running: true }));
  const stranger = await visitor.newPage();
  await stranger.addInitScript(() => {
    const play = HTMLMediaElement.prototype.play;
    let clicked = false;
    addEventListener("click", () => (clicked = true), true);
    HTMLMediaElement.prototype.play = function () {
      return clicked ? play.call(this) : Promise.reject(new DOMException("", "NotAllowedError"));
    };
  });
  await infoAs(stranger, { capturing: true });
  const playlist = await sharedLive(stranger);
  playlist.segments = 4;
  await stranger.goto(`/share#${token}`);
  await expect.poll(() => playedTo(stranger)).toBeCloseTo(14, 0);
  playlist.segments = 10;
  await expect(stranger.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "40", { timeout: 15_000 });
  await stranger.getByRole("button", { name: "Play", exact: true }).click();
  await expect.poll(() => playedTo(stranger)).toBeGreaterThan(36);
});

test("the Share dialog goes with the page it was opened on", async ({ page }) => {
  const id = seedRecording({ title: "Left behind" });
  await page.goto(`/watch?id=${id}`);
  await openShare(page);
  await shareDialog(page).getByRole("link", { name: /Login and access/ }).click();
  await expect(page.getByRole("heading", { name: "Login and access" })).toBeVisible();
  await expect(shareDialog(page)).toHaveCount(0);
  await page.goBack();
  await expect(page.getByRole("heading", { name: "Left behind" })).toBeVisible();
  await expect(shareDialog(page)).toHaveCount(0);
});

test("the Shares page is an admin's, and leads there from the Library on a phone", async ({ page }) => {
  const nav = page.getByRole("navigation", { name: "Main" });
  await page.goto("/");
  await expect(nav.getByRole("link", { name: "Shares" })).toBeVisible();
  await meAs(page, { role: "viewer", protected: true });
  await page.goto("/library");
  await expect(nav.getByText("Logged in as viewer")).toBeVisible();
  await expect(nav.getByRole("link", { name: "Shares" })).toHaveCount(0);
  await page.unroute("**/api/auth/me");
  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload();
  await page.getByRole("main").getByRole("link", { name: "Shares" }).click();
  await expect(page.getByRole("heading", { name: "Shares", level: 1 })).toBeVisible();
});

test("changing a password asks whether the share links go too", async ({ page }) => {
  const id = seedRecording({ title: "Meant to stay" });
  await shareToken(page, id);
  await meAs(page, { protected: true });
  const asked: string[] = [];
  await page.route("**/api/security/passwords*", (route) => (asked.push(new URL(route.request().url()).search), route.fulfill({ status: 204 })));
  await page.goto("/settings?section=access");
  const end = page.getByRole("checkbox", { name: /^End the .*share links? too$/ }).first();
  await expect(end).toBeChecked();
  const change = async () => {
    await page.getByRole("textbox", { name: "New admin password" }).fill("correct horse");
    await page.getByRole("button", { name: "Change", exact: true }).click();
    await expect(page.getByRole("textbox", { name: "New admin password" })).toHaveValue("");
  };
  await change();
  await end.uncheck();
  await change();
  expect(asked).toEqual(["", "?keep_shares=true"]);
});

test("the Share dialog copies without the clipboard API, warns without a password and shows its errors itself", async ({ page }) => {
  const id = seedRecording({ title: "Shared over plain HTTP" });
  // as on an address that is neither HTTPS nor localhost; the copy event tells what the browser took
  await page.addInitScript(() => {
    Object.defineProperty(Navigator.prototype, "clipboard", { get: () => undefined });
    document.addEventListener("copy", () => {
      const area = document.activeElement;
      const taken = area instanceof HTMLTextAreaElement ? area.value.slice(area.selectionStart, area.selectionEnd) : String(getSelection());
      sessionStorage.setItem("copied", taken);
    });
  });
  await page.goto(`/watch?id=${id}`);
  await openShare(page);
  const dialog = shareDialog(page);
  // the test backend has no admin password
  await expect(dialog.getByText(/^Without an admin password, anyone who gets a link can open the rest of Tapedeck too\./)).toBeVisible();

  await createLink(page);
  const [{ id: linkId, token }] = await sharesOf(page, id);
  expect(await page.evaluate(() => sessionStorage.getItem("copied"))).toBe(`${new URL(page.url()).origin}/share#${token}`);

  // revoked elsewhere: Revoke says so in the dialog, and the row goes
  await page.request.delete(`/api/shares/${linkId}`);
  const row = dialog.getByRole("listitem");
  await row.getByRole("button", { name: /^Revoke: / }).click();
  await confirm(row.getByRole("button", { name: /^Confirm\?: / }));
  await expect(dialog.getByRole("alert")).toHaveText("Link not found");
  await expect(row).toHaveCount(0);
});

test("the Share dialog says nothing of a password when one is set", async ({ page }) => {
  const id = seedRecording({ title: "Shared with a login" });
  // nor where a proxy names the user: it has a login in front of everything
  for (const login of [{ protected: true }, { protected: false, name: "alice" }]) {
    await meAs(page, login);
    await page.goto(`/watch?id=${id}`);
    await openShare(page);
    await expect(shareDialog(page).getByRole("button", { name: "Create link" })).toBeVisible();
    await expect(shareDialog(page).getByText(/admin password/)).toHaveCount(0);
    await page.unroute("**/api/auth/me");
  }
});

test("a clip is shared from its row", async ({ page }) => {
  const id = seedRecording({ title: "Clip share source" });
  seedClip(id, { start: 30, end: 45, name: "Worth sharing" });
  await page.goto(`/watch?id=${id}`);
  await page.getByRole("listitem").filter({ hasText: "Worth sharing" }).getByRole("button", { name: "Share" }).click();
  const dialog = shareDialog(page);
  await expect(dialog).toContainText("Worth sharing");
  await createLink(page);
  await expect(dialog.getByRole("listitem")).toContainText("Worth sharing");
});

test("only an admin shares and cuts a recording, and nobody one in the trash", async ({ page }) => {
  const recording = (title: string, trashed: boolean) => {
    const id = seedRecording({ title, trashed });
    seedClip(id, { start: 30, end: 45, name: `Clip of ${title}` });
    return { id, title };
  };
  const saved = recording("Not for viewers", false);
  const offers = async ({ id, title }: typeof saved, entries: number) => {
    await page.goto(`/watch?id=${id}`);
    await expect(page.getByText(`Clip of ${title}`)).toBeVisible();
    await expect(page.getByText(/^(Share…$|Trim start to |Trim end from |Split at )/)).toHaveCount(entries);
    await expect(page.getByRole("button", { name: /^Share: Clip of/ })).toHaveCount(entries ? 1 : 0); // the clip's
  };
  await offers(saved, 4);
  await offers(recording("Trashed for all", true), 0);
  await meAs(page, { role: "viewer" });
  await offers(saved, 0);
});

test("until the server says who is logged in, nothing is offered that only an admin may do", async ({ page }) => {
  seedRecording({ title: "Trashed for whom", trashed: true });
  let answer: "never" | "no" | "nobody" = "never";
  await page.route("**/api/auth/me", (route) => {
    if (answer === "no") return route.fulfill({ status: 502 });
    if (answer === "nobody") return route.fulfill({ json: { role: null, protected: true, viewer_password_set: false, oidc: null, name: null } });
  });
  const empty = page.getByRole("button", { name: "Empty trash" });
  await page.goto("/library?trash=true");
  await expect(page.getByText("Trashed for whom")).toBeVisible();
  await expect(empty).toHaveCount(0);
  answer = "nobody";
  await page.reload();
  await expect(page.getByText("Trashed for whom")).toBeVisible();
  await expect(empty).toHaveCount(0);
  await expect(page.getByText("Logged in as admin")).toHaveCount(0);
  // it can't say: the server decides anyway
  answer = "no";
  await page.reload();
  await expect(empty).toBeVisible();
});

test("viewers get no controls that change anything", async ({ page }) => {
  await meAs(page, { role: "viewer", protected: true });
  await stubChannels(page, schedule("vexa", "Vexa", 1));
  await page.goto("/");
  await expect(page.getByText("Nothing is being recorded")).toBeVisible();
  await expect(page.getByRole("button", { name: "Record a channel" })).toHaveCount(0);
  // the services are the admin's to look after
  await expect(page.getByRole("link", { name: /^Services|need/ })).toHaveCount(0);
  await page.goto("/channels");
  await expect(page.getByText("Vexa", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Import followed channels" })).toHaveCount(0);
  await page.getByRole("button", { name: "Actions for Vexa" }).click();
  await expect(page.getByText("Open channel")).toBeVisible();
  await expect(page.getByText("Remove channel")).toHaveCount(0);
  await expect(page.getByText("Delete schedule")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("checkbox")).toHaveCount(0);
  const jobs = ["failed", "running", "queued"].map((state, i) => job(i + 1, "vod", { state }));
  await page.route("**/api/jobs", (route) => route.fulfill({ json: jobs }));
  await page.goto("/activity");
  await expect(panelOf(page, "Jobs").getByText("Job 3")).toBeVisible();
  await expect(panelOf(page, "Jobs").getByRole("button")).toHaveCount(0);
  seedRecording({ title: "Trashed for a viewer", trashed: true });
  await page.goto("/library?trash=true");
  await expect(page.getByText("Trashed for a viewer")).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toHaveCount(0);
});

test("a new password can be shown before it counts", async ({ page }) => {
  await page.goto("/settings?section=access");
  const password = page.getByRole("textbox", { name: "Admin password" });
  await password.fill("correct horse");
  await expect(password).toHaveAttribute("type", "password");
  await page.getByRole("checkbox", { name: "Show password" }).check();
  await expect(password).toHaveAttribute("type", "text");
  await expect(password).toHaveValue("correct horse");
});
