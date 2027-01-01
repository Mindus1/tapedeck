// System tests: the player: its controls, theater mode, casting, recordings that run or change.
import type { Locator, Page } from "@playwright/test";
import {
  answerWith, byteRange, expect, meAs, mediaSrc, openPlayer, panelOf, PIXEL, recordDialog, recordingAs, sample, searchFinds, seedClip, seedRecording, shareToken,
  showTab, test,
} from "./fixtures";

// what the settings menu has for falling asleep, opened
async function sleepTimer(page: Page) {
  const timer = page.getByRole("radiogroup", { name: "Sleep timer" });
  if (!(await timer.isVisible())) await page.locator("[data-player]").getByRole("button", { name: "Settings", exact: true }).click();
  return timer;
}

test("a gap on the seek bar says its kind and whole length, and one filled in leaves the played part in view", async ({ page }) => {
  const id = seedRecording({ title: "Seek gap source" });
  // the first minute of the test video's 150 s was filled in from the VOD; at 2:00 a long cut that wasn't
  const gaps = [
    { from: 0, to: 60, cause: "head", filled: true, at: 0 },
    { from: 1000, to: 6000, cause: "interrupted", filled: false, at: 120 },
  ];
  await recordingAs(page, id, { gaps });
  await openPlayer(page, id);
  const bar = page.getByRole("slider", { name: "Seek" });
  const box = (await bar.boundingBox())!;
  await bar.hover({ position: { x: box.width * 0.8, y: box.height / 2 } });
  const line = page.locator("p", { hasText: "Capture interrupted" });
  await expect(line).toContainText("1h 23m");
  expect(await line.evaluate((p) => p.scrollWidth <= p.clientWidth)).toBe(true);

  await bar.click({ position: { x: box.width / 3, y: box.height / 2 } });
  await expect(bar).not.toHaveAttribute("aria-valuenow", "0");
  await page.mouse.move(0, 0);
  // the filled stretch is a band along the bottom; the played part above it shows its whole height
  const band = (await bar.locator('[data-gap="filled"]').boundingBox())!;
  const played = (await bar.locator("[data-played]").boundingBox())!;
  expect(played.width).toBeGreaterThan(0);
  expect(band.height).toBeLessThan(played.height / 2);
  expect(Math.abs(band.y + band.height - (played.y + played.height))).toBeLessThan(1);
});

test("theater mode shows the video as large as it fits, beside the chat if there is any", async ({ page }) => {
  const withChat = seedRecording({ title: "Theater with chat", chat: [{ at: 0, user: "moss_beard", text: "hi" }] });
  const withoutChat = seedRecording({ title: "Theater without chat" });
  const nav = page.getByRole("navigation", { name: "Main" });
  const video = page.locator("video");
  const chat = panelOf(page, "Chat replay");
  await page.goto(`/watch?id=${withChat}`);
  await page.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(nav).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Theater mode", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(chat).toBeVisible(); // once its chat is known to have messages
  const box = (await video.boundingBox())!;
  expect([box.x, box.y, box.height, box.x + box.width]).toEqual([0, 0, 1080, (await chat.boundingBox())!.x]);
  await page.keyboard.press("Escape");
  await expect(nav).toHaveCount(1);

  await page.goto(`/watch?id=${withoutChat}`);
  await page.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(chat).toBeHidden();
  expect((await video.boundingBox())!.width).toBe(1920);
});

test("the watch page gives the player the width beside the sidebar, as far from it as from the chat", async ({ page }) => {
  const id = seedRecording({ title: "Wide player", chat: [{ at: 0, user: "moss_beard", text: "hi" }] });
  const box = async (selector: string) => (await page.locator(selector).first().boundingBox())!;
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("heading", { name: "Chat replay" })).toBeVisible();
  const [nav, video, aside] = [await box("nav[data-nav]"), await box("video"), await box("main aside")];
  expect([video.x - (nav.x + nav.width), aside.x - (video.x + video.width), aside.width]).toEqual([24, 24, 320]);
  // the controls stay on screen, however wide the window
  await page.setViewportSize({ width: 3440, height: 1080 });
  const wide = await box("video");
  expect(wide.y + wide.height).toBeLessThanOrEqual(1080);
  await page.setViewportSize({ width: 1920, height: 1080 });
  // the other pages keep their column
  await page.goto("/library");
  await expect(page.getByText("Wide player")).toBeVisible();
  expect((await box("main")).width).toBe(1400);
});

test("the player's buttons fit on a phone, the jump buttons making way on a small one", async ({ page }) => {
  const id = seedRecording({ title: "Player on a phone" });
  const button = (name: string) => page.locator("[data-player]").getByRole("button", { name, exact: true });
  for (const [width, jumps] of [[412, true], [375, false]] as const) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto(`/watch?id=${id}`);
    for (const name of ["Back 10 seconds", "Forward 10 seconds"]) await expect(button(name), `${name} at ${width}`).toBeVisible({ visible: jumps });
    for (const name of [...(jumps ? ["Back 10 seconds", "Forward 10 seconds"] : []), "Theater mode", "Fullscreen"]) {
      const box = (await button(name).boundingBox())!;
      expect(box.x + box.width, `${name} at ${width}`).toBeLessThanOrEqual(width);
    }
    // the settings menu leaves the bar it opens from in view
    await button("Settings").click();
    const [gear, menu] = [(await button("Settings").boundingBox())!, (await page.locator(".menu-up:popover-open").boundingBox())!];
    expect(menu.y >= gear.y + gear.height || menu.y + menu.height <= gear.y, `menu at ${width}`).toBe(true);
  }
});

test("the player's time stays clear of its buttons on a phone and a tablet, the cast button, subtitles and the sleep timer included", async ({ page }) => {
  await castDevice(page);
  const id = seedRecording({ title: "Crowded bar" });
  const chapters = [{ start: 0, title: "Just Chatting" }, { start: 3600, title: "Elden Ring" }];
  await recordingAs(page, id, { transcript: true, chapters });
  // as long as a stream
  await page.addInitScript(() => {
    Object.defineProperty(HTMLMediaElement.prototype, "duration", { get: () => 45_296 });
    Object.defineProperty(HTMLMediaElement.prototype, "currentTime", { get: () => 41_430, set: () => {} });
  });
  // beside the sidebar a tablet's player is hardly wider than a phone's; at 928 it is 640 px, from where the time is in the row
  for (const width of [375, 768, 928, 960, 1008, 1040]) {
    await page.setViewportSize({ width, height: 812 });
    await page.goto(`/watch?id=${id}`);
    const controls = page.locator("[data-controls]");
    await expect(controls.getByRole("button", { name: /another device/ })).toBeVisible();
    await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "45296");
    await page.locator("video").dispatchEvent("timeupdate");
    await expect(controls.getByText("11:30:30 / 12:34:56")).toBeVisible();
    await (await sleepTimer(page)).getByRole("radio", { name: "60 min" }).click();
    await page.keyboard.press("Escape");
    // the play button's shape in the middle too, which the time of a long recording comes close to
    const boxes = await page.locator('[data-controls] button:visible, [data-controls] p > span, [data-controls] [title="Sleep timer"], [data-player] > span[aria-hidden]').evaluateAll((all) => all.map((el) => el.getBoundingClientRect().toJSON() as DOMRect).filter((b) => b.width > 0));
    expect(boxes.length).toBeGreaterThan(7); // the jump buttons make way at 375, Theater mode shows
    for (const [i, a] of boxes.entries()) {
      expect(a.right).toBeLessThanOrEqual(width - 16);
      for (const b of boxes.slice(i + 1)) expect(a.right <= b.left + 0.5 || b.right <= a.left + 0.5 || a.bottom <= b.top || b.bottom <= a.top, `at ${width}`).toBe(true);
    }
  }
});

test("the player plays and seeks by mouse and by mpv's keys", async ({ page }) => {
  const id = seedRecording({ title: "Player source" });
  const { video, at } = await openPlayer(page, id);
  const bar = page.getByRole("slider", { name: "Seek" });

  await page.getByRole("button", { name: "Play", exact: true }).click();
  await expect.poll(at).toBeGreaterThan(0.5);
  await page.keyboard.press("k");
  await expect(page.getByRole("button", { name: "Play", exact: true })).toBeVisible();
  await page.keyboard.press("5"); // half way
  await expect.poll(at).toBeCloseTo(75, 0);
  await page.keyboard.press("l");
  await expect.poll(at).toBeCloseTo(85, 0);
  await page.keyboard.press("Shift+ArrowLeft");
  await expect.poll(at).toBeCloseTo(84, 0);
  await page.keyboard.press("Home");
  await expect.poll(at).toBe(0);
  // the buttons beside Play jump as J and L do, and not before the start
  await page.getByRole("button", { name: "Forward 10 seconds" }).click();
  await expect.poll(at).toBeCloseTo(10, 0);
  await page.getByRole("button", { name: "Back 10 seconds" }).click();
  await page.getByRole("button", { name: "Back 10 seconds" }).click();
  await expect.poll(at).toBe(0);
  // a click on the bar seeks there
  const box = (await bar.boundingBox())!;
  await bar.click({ position: { x: box.width * 0.2, y: box.height / 2 } });
  await expect.poll(at).toBeCloseTo(30, -1);
  await expect(bar).toHaveAttribute("aria-valuetext", /^0:\d\d of 2:30$/);

  // muted by its button or M, faster and back to normal by mpv's keys
  await page.getByRole("button", { name: "Mute" }).click();
  await expect(page.getByRole("button", { name: "Mute" })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("m");
  await expect(page.getByRole("button", { name: "Mute" })).toHaveAttribute("aria-pressed", "false");
  await page.keyboard.press("]");
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.playbackRate)).toBe(1.1);
  await page.keyboard.press("Backspace");
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.playbackRate)).toBe(1);

  // theater mode by its key, out with Esc, and the shortcuts listed
  await page.keyboard.press("t");
  await expect(page.getByRole("navigation", { name: "Main" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("navigation", { name: "Main" })).toHaveCount(1);
  await page.keyboard.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toContainText("Back 10 seconds");
});

// `early`: the name it refuses with while the video has no metadata. `picker`: "silent" never answers, "open" refuses
// because one is showing already.
type StubRemote = EventTarget & { state: RemotePlaybackState; prompts: number; cancel: boolean; early: string; picker: "silent" | "open" | null };

// A device to cast to, through the Remote Playback API: always there, and its picker connects unless the test cancels
// it. It refuses while the video has no metadata. The test fires connect and disconnect itself.
async function castDevice(page: Page) {
  await page.addInitScript(() => {
    const remotes = new WeakMap<HTMLMediaElement, StubRemote>();
    Object.defineProperty(HTMLMediaElement.prototype, "remote", {
      get(this: HTMLMediaElement) {
        if (!remotes.has(this)) {
          const remote: StubRemote = Object.assign(new EventTarget(), {
            state: "disconnected" as RemotePlaybackState,
            prompts: 0,
            cancel: false,
            early: "InvalidStateError",
            picker: null,
            watchAvailability: (callback: (available: boolean) => void) => (setTimeout(() => callback(true)), Promise.resolve(1)),
            cancelWatchAvailability: () => Promise.resolve(),
            prompt: () => {
              remote.prompts++;
              if (remote.picker === "silent") return new Promise<void>(() => {});
              if (remote.picker === "open") return Promise.reject(new DOMException("Already showing", "OperationError"));
              if (this.readyState < HTMLMediaElement.HAVE_METADATA) return Promise.reject(new DOMException("No metadata yet", remote.early));
              return remote.cancel ? Promise.reject(new DOMException("Cancelled", "NotAllowedError")) : Promise.resolve();
            },
          });
          remotes.set(this, remote);
        }
        return remotes.get(this);
      },
    });
  });
}

// How often the video's stub was asked, after changing how it answers.
const prompts = (video: Locator, change: Partial<Pick<StubRemote, "cancel" | "early" | "picker">> = {}) =>
  video.evaluate((v: HTMLVideoElement, change) => Object.assign(v.remote as unknown as StubRemote, change).prompts, change);

// The app at a name a TV could reach, which 127.0.0.1 isn't: requests go on to the test backend, the video comes from
// the fixtures, and the event stream, which never ends, is left out.
async function byName(page: Page, baseURL: string) {
  const backend = new URL(baseURL);
  await page.route(
    (url) => url.hostname === "nas",
    async (route) => {
      const url = new URL(route.request().url());
      if (url.pathname.endsWith("/media")) return route.fallback();
      if (url.pathname === "/api/events") return route.fulfill({ status: 204 });
      url.host = backend.host;
      // as the browser says it for the page's own requests, which it hasn't added to them yet here
      const headers = { ...route.request().headers(), "sec-fetch-site": "same-origin" };
      await route.fulfill({ response: await route.fetch({ url: url.href, headers }) });
    },
  );
  return `http://nas:${backend.port}`;
}

// a recording to cast, with a device for it, in the app at that name
async function castPage(page: Page, baseURL: string, title: string) {
  await castDevice(page);
  return { id: seedRecording({ title }), origin: await byName(page, baseURL) };
}

test("casting with a login plays through a play link and comes back", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast with a login");
  await meAs(page, { protected: true });
  const links: string[] = [];
  page.on("request", (r) => r.method() === "POST" && r.url().endsWith("/play-link") && links.push(r.url()));
  const made = page.waitForResponse((r) => r.url().endsWith("/play-link"));
  const { video, at, src, seek } = await openPlayer(page, id, { origin });
  const remote = (change?: { state: RemotePlaybackState; event: string } | { cancel: boolean }) =>
    video.evaluate((v: HTMLVideoElement, change) => {
      const stub = v.remote as unknown as StubRemote;
      if (change && "cancel" in change) stub.cancel = change.cancel;
      else if (change) {
        stub.state = change.state;
        stub.dispatchEvent(new Event(change.event));
      }
      return stub.prompts;
    }, change);

  // the link is there before the click, which has to open the picker itself
  const { token } = await (await made).json();
  await seek(60);
  const cast = page.getByRole("button", { name: "Play on another device" });
  await cast.click();
  await expect.poll(src).toBe(`${origin}/api/play/${token}/media`);
  // refused until the link's metadata was there, then asked again, and the video stays where it was
  await expect.poll(() => remote()).toBe(2);
  await expect.poll(at).toBeCloseTo(60, 0);
  await remote({ state: "connected", event: "connect" });
  await remote({ state: "disconnected", event: "disconnect" });
  await expect.poll(src).toBe(origin + mediaSrc(id));
  await expect.poll(at).toBeCloseTo(60, 0);

  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);

  // a picker closed without a device brings the normal source back too, playing on as it was
  await remote({ cancel: true });
  await video.evaluate((v: HTMLVideoElement) => v.play());
  await cast.click();
  await expect.poll(() => remote()).toBe(4);
  await expect.poll(src).toBe(origin + mediaSrc(id));
  await expect.poll(at).toBeGreaterThan(60);
  expect(await at()).toBeLessThan(75);
  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(false);

  // a second click before a device is connected asks again and leaves the source alone
  await remote({ cancel: false });
  await cast.click();
  await expect.poll(() => remote()).toBe(6);
  await cast.click();
  expect(await remote()).toBe(7);
  expect(await src()).toBe(`${origin}/api/play/${token}/media`);

  // the menu's mpv command uses the link made at first
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("button", { name: "Copy mpv command" })).toBeVisible();
  expect(links).toHaveLength(1);
});

test("casting copes with pickers that refuse, stay silent or are open, and with a link that isn't renewed", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast again");
  await meAs(page, { protected: true });
  await page.clock.install();
  const made = page.waitForResponse((r) => r.url().endsWith("/play-link"));
  const { video, src } = await openPlayer(page, id, { origin });
  const cast = page.getByRole("button", { name: "Play on another device" });
  const linked = `${origin}/api/play/${(await (await made).json()).token}/media`;
  const normal = origin + mediaSrc(id);

  // the link is renewed every hour; when that fails, the old one still casts
  await page.route("**/play-link", (route) => route.abort());
  const failed = page.waitForEvent("requestfailed", (r) => r.url().endsWith("/play-link"));
  await page.clock.fastForward(3600_000);
  await failed;

  // closed before there was metadata: not asked again
  await prompts(video, { early: "NotAllowedError" });
  await cast.click();
  await expect.poll(src).toBe(normal);
  expect(await prompts(video)).toBe(1);

  // refused for anything else: asked again once there is metadata, here by a picker that then closes
  await prompts(video, { early: "NotSupportedError", cancel: true });
  await cast.click();
  await expect.poll(() => prompts(video)).toBe(3);
  await expect.poll(src).toBe(normal);

  // refused because one is open already, before there is metadata: that one's answer counts, so it isn't asked again
  await prompts(video, { early: "OperationError" });
  await cast.click();
  await expect.poll(src).toBe(linked);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.readyState)).toBeGreaterThan(0);
  expect(await prompts(video)).toBe(4);
  expect(await src()).toBe(linked);
  await cast.click();
  expect(await prompts(video)).toBe(5);
  await expect.poll(src).toBe(normal);

  // a picker that never answers doesn't keep the next click from asking
  await prompts(video, { picker: "silent" });
  await cast.click();
  await expect.poll(src).toBe(linked);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.readyState)).toBeGreaterThan(0);
  expect(await prompts(video)).toBe(6);
  // one that is still showing refuses the click, which is no closed picker
  await prompts(video, { picker: "open" });
  await cast.click();
  expect(await prompts(video)).toBe(7);
  expect(await src()).toBe(linked);
  await prompts(video, { picker: null });
  await cast.click();
  expect(await prompts(video)).toBe(8);
  await expect.poll(src).toBe(normal);
});

test("casting doesn't ask again once a device is connecting or the page is left", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast and leave");
  await meAs(page, { protected: true });
  // the link's video comes when the test lets it
  let release: (() => void) | null = null;
  await page.route("**/api/play/*/media", async (route) => {
    await new Promise<void>((resolve) => (release = resolve));
    return route.fallback();
  });
  const made = page.waitForResponse((r) => r.url().endsWith("/play-link"));
  await openPlayer(page, id, { origin });
  await made;
  const video = (await page.locator("video").elementHandle())!;
  const asked = () => video.evaluate((v: HTMLVideoElement) => (v.remote as unknown as StubRemote).prompts);
  const cast = page.getByRole("button", { name: "Play on another device" });
  await cast.click();
  await expect.poll(() => release).not.toBeNull();
  await video.evaluate((v: HTMLVideoElement) => Object.assign(v.remote, { state: "connecting" }));
  release!();
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.readyState)).toBeGreaterThan(0);
  expect(await asked()).toBe(1);
  await video.evaluate((v: HTMLVideoElement) => {
    Object.assign(v.remote, { state: "disconnected" });
    v.remote.dispatchEvent(new Event("disconnect"));
  });
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.src)).toBe(origin + mediaSrc(id));
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.readyState)).toBeGreaterThan(0);

  // the click and the way out of the page in one go: the metadata comes after it
  await video.evaluate((v: HTMLVideoElement) => {
    document.querySelector<HTMLElement>('button[aria-label="Play on another device"]')!.click();
    v.remove();
  });
  expect(await asked()).toBe(2);
  await video.evaluate((v: HTMLVideoElement) => void v.dispatchEvent(new Event("loadedmetadata")));
  expect(await asked()).toBe(2);
});

test("casting keeps the normal source without a login, and behind one when no play link can be made", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast without a link");
  await page.route("**/play-link", (route) => route.abort());
  const links: string[] = [];
  page.on("requestfailed", (r) => r.url().endsWith("/play-link") && links.push(r.url()));
  for (const login of [false, true]) {
    if (login) await meAs(page, { protected: true });
    const { video, src } = await openPlayer(page, id, { origin });
    await expect.poll(() => links.length > 0).toBe(login);
    await page.getByRole("button", { name: "Play on another device" }).click();
    expect(await prompts(video)).toBe(1);
    expect(await src()).toBe(origin + mediaSrc(id));
    expect(links.length > 0).toBe(login);
  }
});

test("a running recording isn't cast before hls.js plays it", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast too early");
  await stillRunning(page, id);
  // the playlist never comes, and hls.js only when the test lets it
  await page.route("**/live.m3u8*", () => {});
  const { promise: released, resolve: release } = Promise.withResolvers<void>();
  let held = false;
  await page.route("**/_next/static/chunks/*.js", async (route) => {
    const url = new URL(route.request().url());
    const response = await route.fetch({ url: `${baseURL}${url.pathname}` });
    if ((await response.text()).includes("hlsManifestParsed")) {
      held = true;
      await released;
    }
    await route.fulfill({ response });
  });
  await page.goto(`${origin}/watch?id=${id}`);
  const video = page.locator("video");
  const cast = page.getByRole("button", { name: "Play on another device" });
  await expect.poll(() => held).toBe(true);
  await cast.click();
  expect(await prompts(video)).toBe(0);
  expect(await video.evaluate((v: HTMLVideoElement) => v.src)).toBe("");
  release();
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.src)).toMatch(/^blob:/);
  await cast.click();
  expect(await prompts(video)).toBe(0);
  expect(await video.evaluate((v: HTMLVideoElement) => v.src)).toMatch(/^blob:/);
});

// a seeded recording as one that still runs
const stillRunning = (page: Page, id: number) => recordingAs(page, id, { status: "recording", ended_at: null });

test("a running recording plays on after the server was away", async ({ page }) => {
  test.slow();
  const id = seedRecording({ title: "Plays on" });
  await stillRunning(page, id);
  let away = false;
  const asked = { away: 0, back: 0 };
  // without its end the playlist is asked for again and again, as a running one is
  const playlist = sample("live.m3u8").toString().replace("#EXT-X-ENDLIST", "");
  await page.route("**/live.m3u8*", (route) => {
    asked[away ? "away" : "back"]++;
    return away ? route.abort() : route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: playlist });
  });
  await page.route("**/live.mp4", (route) => (away ? route.abort() : route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4"))));
  await page.goto(`/watch?id=${id}&t=8`);
  const video = page.locator("video");
  const at = () => video.evaluate((v: HTMLVideoElement) => (v.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA ? v.currentTime : -1));
  await expect.poll(at).toBeCloseTo(8, 0);

  away = true;
  // past hls.js's own retries, which last three seconds
  await expect.poll(() => asked.away, { timeout: 20_000 }).toBeGreaterThan(4);
  await expect(page.getByRole("slider", { name: "Seek" })).toBeVisible();
  expect(await at()).toBeCloseTo(8, 0);
  asked.back = 0;
  away = false;
  await expect.poll(() => asked.back, { timeout: 10_000 }).toBeGreaterThan(0);
  await video.evaluate((v: HTMLVideoElement) => (v.currentTime = 30));
  await expect.poll(at).toBeCloseTo(30, 0);
});

// Silence as a WAV: far more than a browser loads ahead, so a seek asks the server.
function silence(secs: number) {
  const [rate, frame] = [48_000, 4];
  const wav = Buffer.alloc(44 + secs * rate * frame);
  wav.write("RIFF", 0);
  wav.writeUInt32LE(wav.length - 8, 4);
  wav.write("WAVEfmt ", 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(2, 22);
  wav.writeUInt32LE(rate, 24);
  wav.writeUInt32LE(rate * frame, 28);
  wav.writeUInt16LE(frame, 32);
  wav.writeUInt16LE(16, 34);
  wav.write("data", 36);
  wav.writeUInt32LE(wav.length - 44, 40);
  return wav;
}

test("a saved recording plays on once its file was replaced or the server is back", async ({ page }) => {
  test.slow();
  const id = seedRecording({ title: "Replaced while watched" });
  const token = await shareToken(page, id);
  // no picture, so its quality has to say that there is none
  await recordingAs(page, id, { quality: "audio_only" });
  await answerWith(page, "**/api/play/*/info", { quality: "audio_only" });
  let [file, away, asked] = [silence(200), true, 0];
  await page.route("**/media*", (route) => {
    if (route.request().method() === "HEAD") {
      asked++;
      return away ? route.abort() : route.fulfill();
    }
    // a few MB at once, as a connection that is read from slowly
    const [, from] = /bytes=(\d+)/.exec(route.request().headers().range ?? "bytes=0-")!;
    const answer = byteRange(`bytes=${from}-${Number(from) + 3_000_000}`, file, "audio/wav");
    return route.fulfill({ ...answer, headers: { ...answer.headers, "last-modified": new Date(file.length).toUTCString() } });
  });
  const video = page.locator("video");
  const state = () => video.evaluate((v: HTMLVideoElement) => ({ error: v.error?.code ?? null, at: Math.round(v.currentTime), paused: v.paused, length: v.duration }));
  // what a transcode leaves in the file's place, with the server gone just then
  const replace = async (secs: number, seekTo: number) => {
    [file, away] = [silence(secs), true];
    await video.evaluate((v: HTMLVideoElement, to) => (v.currentTime = to), seekTo);
    await expect.poll(async () => (await state()).error).toBe(2);
    asked = 0;
    await expect.poll(() => asked).toBeGreaterThan(0);
  };
  for (const address of [`/share#${token}`, `/watch?id=${id}`]) {
    file = silence(200);
    await page.goto(address);
    await page.getByRole("button", { name: "Play", exact: true }).click();
    await expect.poll(async () => (await state()).at).toBeGreaterThan(0);
    await replace(201, 100);
    away = false;
    await expect.poll(state).toMatchObject({ error: null, paused: false, length: 201 });
    const { at } = await state();
    expect(at).toBeGreaterThanOrEqual(100);
    expect(at).toBeLessThan(110);
  }

  // left alone while a device plays it, and once the page is left
  await replace(202, 20);
  const device = (state: string) => video.evaluate((v: HTMLVideoElement, state) => void Object.defineProperty(v, "remote", { value: { state }, configurable: true }), state);
  const quiet = async () => {
    await page.waitForTimeout(100);
    asked = 0;
    await page.waitForTimeout(2200);
    expect(asked).toBe(0);
  };
  await device("connected");
  await quiet();
  await device("disconnected");
  await expect.poll(() => asked).toBeGreaterThan(0);
  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Library" }).click();
  await expect(video).toHaveCount(0);
  await quiet();
});

test("a recording whose file isn't there says so, and offers nothing that needs it", async ({ page }) => {
  const id = seedRecording({ title: "On an unplugged drive" });
  await page.route(`**/api/history/${id}/media*`, (route) => route.fulfill({ status: 404 }));
  await page.goto(`/watch?id=${id}`);
  const player = page.locator("[data-player]");
  await expect(player.getByText("The video file isn't there. The drive it's on may not be connected.")).toBeVisible();
  await expect(player.getByRole("link", { name: "Download" })).toHaveCount(0);
});

test("the sleep timer pauses after its minutes, also in the player that takes over, and keeps the exact position", async ({ page }) => {
  const id = seedRecording({ title: "Fallen asleep to" });
  const kept: number[] = [];
  await page.route(`**/api/history/${id}/progress`, (route) => (kept.push(route.request().postDataJSON().position), route.fulfill({ status: 204 })));
  let moved = {};
  await recordingAs(page, id, () => moved);
  await page.clock.install();
  const { video, at, seek } = await openPlayer(page, id);
  const paused = () => video.evaluate((v: HTMLVideoElement) => v.paused);
  const left = page.locator("[data-controls]").getByTitle("Sleep timer");
  await page.getByRole("button", { name: "Play", exact: true }).click();
  const timer = await sleepTimer(page);
  await expect(timer.getByRole("radio", { name: "Off" })).toBeChecked();
  // without chapters there is none to stop after
  await expect(timer.getByRole("radio")).toHaveText(["Off", "15 min", "30 min", "60 min"]);
  await expect(left).toBeHidden();
  await timer.getByRole("radio", { name: "15 min" }).click();
  await expect(left).toHaveText(/1[45]:\d\d$/);

  await video.evaluate((v) => (v.dataset.old = "1"));
  moved = { file: "/archive/asleep.mp4" };
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(page.locator("video[data-old]")).toHaveCount(0);
  await expect.poll(paused).toBe(false);
  await page.clock.fastForward("14:00");
  await expect(left).toHaveText(/\D0:\d\d$/);
  expect(await paused()).toBe(false);

  // between two of the positions kept every 10 s
  await seek(52);
  await expect.poll(at).toBeGreaterThan(52.5);
  await page.clock.fastForward("01:00");
  await expect.poll(paused).toBe(true);
  await expect(page.locator("[data-player]").getByText("Paused by the sleep timer")).toBeVisible();
  await expect(left).toBeHidden();
  const stopped = await at();
  await expect.poll(() => kept.at(-1)).toBeCloseTo(stopped, 1);
  // once: played again, it goes on
  await expect((await sleepTimer(page)).getByRole("radio", { name: "Off" })).toBeChecked();
  await page.keyboard.press("Escape");
  await page.keyboard.press("k");
  await page.clock.fastForward("16:00");
  await expect.poll(at).toBeGreaterThan(stopped + 0.5);
  expect(await paused()).toBe(false);
});

test("the sleep timer pauses at the end of the chapter that is playing then, not on a jump into another one", async ({ page }) => {
  const id = seedRecording({ title: "Asleep by chapter" });
  const chapters = [{ start: 0, end: 60, title: "Just Chatting" }, { start: 60, end: 120, title: "Elden Ring" }, { start: 120, end: 150, title: "Outro" }];
  await recordingAs(page, id, { chapters });
  const { video, at, seek } = await openPlayer(page, id);
  const paused = () => video.evaluate((v: HTMLVideoElement) => v.paused);
  await page.getByRole("button", { name: "Play", exact: true }).click();
  await (await sleepTimer(page)).getByRole("radio", { name: "End of chapter" }).click();
  await expect(page.locator("[data-controls]").getByTitle("Sleep timer")).toHaveText(/(1:00|0:5\d)$/);
  await page.keyboard.press("Escape");
  await seek(100);
  await expect.poll(at).toBeGreaterThan(100.5);
  expect(await paused()).toBe(false);
  await seek(119);
  await expect.poll(paused).toBe(true);
  expect(await at()).toBeGreaterThanOrEqual(120);
  expect(await at()).toBeLessThan(121);
  await expect(page.locator("[data-controls]").getByTitle("Sleep timer")).toBeHidden();
});

test("the sleep timer waits for a player that is still loading, and pauses it once it plays", async ({ page }) => {
  const id = seedRecording({ title: "Asleep while loading" });
  let moved = {};
  await recordingAs(page, id, () => moved);
  await page.clock.install();
  const { video, at, seek } = await openPlayer(page, id);
  await seek(50);
  await page.getByRole("button", { name: "Play", exact: true }).click();
  await (await sleepTimer(page)).getByRole("radio", { name: "15 min" }).click();
  await page.keyboard.press("Escape");
  await expect.poll(at).toBeGreaterThan(50.5);
  const held = Promise.withResolvers<void>();
  await page.route(`**/api/history/${id}/media*`, async (route) => {
    await held.promise;
    await route.fallback();
  });
  await video.evaluate((v) => (v.dataset.old = "1"));
  moved = { file: "/archive/loading.mp4" };
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(page.locator("video[data-old]")).toHaveCount(0);
  await page.clock.fastForward("15:00");
  held.resolve();
  await expect(page.locator("[data-player]").getByText("Paused by the sleep timer")).toBeVisible();
  expect(await video.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
});

// chapters with these titles and starts, up to the test video's end
const chaptersAt = (...starts: [number, string][]) => ({
  chapters: starts.map(([start, title], i) => ({ start, end: starts[i + 1]?.[0] ?? 150, title })),
});

test("chapters that move while a recording plays don't count as the sleep timer's end of chapter", async ({ page }) => {
  const id = seedRecording({ title: "Asleep while chapters move" });
  let now = chaptersAt([0, "Just Chatting"], [60, "Elden Ring"]);
  await recordingAs(page, id, () => now);
  const { video, at, seek } = await openPlayer(page, id);
  await seek(70);
  await page.getByRole("button", { name: "Play", exact: true }).click();
  await (await sleepTimer(page)).getByRole("radio", { name: "End of chapter" }).click();
  await page.keyboard.press("Escape");
  await expect.poll(at).toBeGreaterThan(70.5);
  for (const [title, moved] of [
    ["a gap before it is filled in", chaptersAt([0, "Just Chatting"], [100, "Elden Ring"])],
    ["a start that was missed, with a chapter of its own", chaptersAt([0, "Chess"], [50, "Just Chatting"], [110, "Elden Ring"])],
    ["a chapter more before the one playing", chaptersAt([0, "Chess"], [20, "Valheim"], [50, "Just Chatting"], [110, "Elden Ring"])],
  ] as const) {
    now = moved;
    await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
    await expect(panelOf(page, "Chapters").getByText(moved.chapters.at(-1)!.title), title).toBeVisible();
    await expect(panelOf(page, "Chapters").getByRole("button"), title).toHaveCount(moved.chapters.length);
    const since = await at();
    await expect.poll(at).toBeGreaterThan(since + 1);
    expect(await video.evaluate((v: HTMLVideoElement) => v.paused), title).toBe(false);
  }
});

test("the sleep timer ends a chapter by the running recording's own times while that is being saved", async ({ page }) => {
  const id = seedRecording({ title: "Asleep while it is saved" });
  let now: object = { status: "recording", ended_at: null, ...chaptersAt([0, "Just Chatting"], [30, "Elden Ring"]) };
  await recordingAs(page, id, () => now);
  await page.route("**/live.m3u8*", (route) => route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: sample("live.m3u8") }));
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  await page.goto(`/watch?id=${id}&t=10`);
  const video = page.locator("video");
  const at = () => shownAt(page);
  await expect.poll(at).toBeCloseTo(10, 0);
  await (await sleepTimer(page)).getByRole("radio", { name: "End of chapter" }).click();
  await page.keyboard.press("Escape");
  // its start comes from the VOD, 100 s with a chapter of their own; the playlist keeps its times until the file is there
  now = { status: "processing", ...chaptersAt([0, "Chess"], [100, "Just Chatting"], [130, "Elden Ring"]) };
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(page.getByText("Processing")).toBeVisible();
  await video.evaluate((v: HTMLVideoElement) => { v.currentTime = 28; v.play().catch(() => {}); });
  await expect(page.locator("[data-player]").getByText("Paused by the sleep timer")).toBeVisible();
  expect(await at()).toBeCloseTo(30, 0);
});

test("a recording whose file moves plays on where it was, in fullscreen too", async ({ page }) => {
  const id = seedRecording({ title: "Moved while watched" });
  let moved = {};
  await recordingAs(page, id, () => moved);
  const { video, at } = await openPlayer(page, id);
  await page.getByRole("button", { name: "Play", exact: true }).click();
  await page.keyboard.press("5");
  await page.keyboard.press("f");
  await expect.poll(() => page.evaluate(() => !!document.fullscreenElement)).toBe(true);
  await expect.poll(at).toBeGreaterThan(75.5);
  await video.evaluate((v) => (v.dataset.old = "1"));
  moved = { file: "/archive/moved.mp4" };
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(page.locator("video[data-old]")).toHaveCount(0);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => [v.paused, v.currentTime > 75, v.currentTime < 90])).toEqual([false, true, true]);
  expect(await page.evaluate(() => !!document.fullscreenElement)).toBe(true);
  expect(await page.locator("[data-player]").boundingBox()).toEqual({ x: 0, y: 0, width: 1920, height: 1080 });
  await page.keyboard.press("f");
  await expect.poll(() => page.evaluate(() => !!document.fullscreenElement)).toBe(false);
});

// each of the sample's segments as a file of its own, as the server lists them
const sampleLines = () => sample("live.m3u8").toString().replace("#EXT-X-ENDLIST", "").trimEnd().split(/\r?\n/);
const segments = (part: string, count: number) =>
  Array.from({ length: count }, (_, n) => sampleLines().slice(6 + n * 3, 9 + n * 3).join("\n").replace("live.mp4", `${part}/${n}/live.mp4`));

// A running recording's playlist of ten segments of four seconds, and `missed` more before them once `filled`. With `delta`
// a player that has it can ask for the end alone, as the server lets it (capture::live_playlist).
async function growingPlaylist(page: Page, { missed = 2, delta = false } = {}) {
  const head = [...sampleLines().slice(0, 6), ...(delta ? ["#EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=24"] : [])];
  const state = { filled: false, skipped: 0 };
  await page.route("**/live.m3u8*", (route) => {
    const [first, ...rest] = segments("p1", 10);
    const all = state.filled ? [...segments("v2", missed), `#EXT-X-DISCONTINUITY\n${first}`, ...rest] : [first, ...rest];
    const skip = delta && route.request().url().includes("_HLS_skip=YES") ? all.length - 6 : 0;
    if (skip) state.skipped++;
    const body = [...head, ...(skip ? [`#EXT-X-SKIP:SKIPPED-SEGMENTS=${skip}`] : []), ...all.slice(skip), ""].join("\n");
    return route.fulfill({ contentType: "application/vnd.apple.mpegurl", body });
  });
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  return state;
}
const shownAt = (page: Page) =>
  page.locator("video").evaluate((v: HTMLVideoElement) => (v.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA ? v.currentTime : -1));

// filled in with less than a delta update repeats, and with more
for (const missed of [2, 8])
  test(`a player that is sent only what is new notices ${missed} segments filled in before it`, async ({ page }) => {
    test.slow();
    const id = seedRecording({ title: `Only what is new ${missed}` });
    await stillRunning(page, id);
    const playlist = await growingPlaylist(page, { missed, delta: true });
    await page.goto(`/watch?id=${id}&t=21`);
    await expect.poll(() => shownAt(page)).toBeCloseTo(21, 0);
    // what was left out is still there to seek to
    await expect.poll(() => playlist.skipped, { timeout: 15_000 }).toBeGreaterThan(0);
    await page.locator("video").evaluate((v: HTMLVideoElement) => (v.currentTime = 2));
    await expect.poll(() => shownAt(page)).toBeCloseTo(2, 0);
    playlist.filled = true;
    await expect.poll(() => shownAt(page), { timeout: 15_000 }).toBeCloseTo(2 + missed * 4, 0);
  });

test("a running recording plays on at the same moment once a missed part before it is filled in", async ({ page }) => {
  test.slow();
  const id = seedRecording({ title: "Filled in while running" });
  await stillRunning(page, id);
  const playlist = await growingPlaylist(page);
  await page.goto(`/watch?id=${id}&t=21`);
  const at = () => shownAt(page);
  await expect.poll(at).toBeCloseTo(21, 0);
  // two segments of four seconds that were missing before the first one
  playlist.filled = true;
  await expect.poll(at, { timeout: 15_000 }).toBeCloseTo(29, 0);

  // one that wasn't started yet starts with what was filled in, and nothing is kept for it
  let kept = 0;
  await page.route(`**/api/history/${id}/progress`, (route) => (kept++, route.fulfill({ status: 204 })));
  playlist.filled = false;
  await page.goto(`/watch?id=${id}`);
  const seek = page.getByRole("slider", { name: "Seek" });
  await expect(seek).toHaveAttribute("aria-valuemax", "40");
  await expect.poll(at).toBe(0);
  playlist.filled = true;
  await expect(seek).toHaveAttribute("aria-valuemax", "48", { timeout: 15_000 });
  await expect.poll(at).toBe(0);
  expect(kept).toBe(0);
});

test("a running recording plays on in the same player when its next part begins", async ({ page }) => {
  const id = seedRecording({ title: "Next part begins" });
  await stillRunning(page, id);
  // its newest video listed in parts too, as the server does: each here a whole segment
  const inParts = (segment: string) => {
    const [, range, file] = segment.split("\n");
    return `#EXT-X-PART:DURATION=4.000,URI="${file}",BYTERANGE="${range.split(":")[1]}",INDEPENDENT=YES`;
  };
  const first = segments("p1", 8);
  let next = false;
  await page.route("**/live.m3u8*", (route) => {
    const begun = next ? ["#EXT-X-DISCONTINUITY", inParts(segments("p2", 1)[0])] : [];
    const list = [...sampleLines().slice(0, 6), "#EXT-X-PART-INF:PART-TARGET=4", ...first.slice(0, 7), inParts(first[7]), first[7], ...begun];
    // how capture::live_playlist ends one
    return route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: [...list, "# more to come", ""].join("\n") });
  });
  // the newest segment is still on its way when the part begins
  await page.route("**/live.mp4", (route) => {
    if (route.request().url().includes("/p1/7/")) return;
    return route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4"));
  });
  await page.goto(`/watch?id=${id}&t=2`);
  await expect.poll(() => shownAt(page)).toBeCloseTo(2, 0);
  const seek = page.getByRole("slider", { name: "Seek" });
  await expect(seek).toHaveAttribute("aria-valuemax", "32");
  const source = () => page.locator("video").evaluate((v: HTMLVideoElement) => v.src);
  const before = await source();
  next = true;
  await expect(seek).toHaveAttribute("aria-valuemax", "36", { timeout: 15_000 });
  expect(await source()).toBe(before);
});

test("a running recording that plays in a hidden tab goes on in the saved file", async ({ page }) => {
  const id = seedRecording({ title: "Heard from another tab" });
  let now: object = { status: "recording", ended_at: null };
  await recordingAs(page, id, () => now);
  await growingPlaylist(page);
  await page.goto(`/watch?id=${id}&t=8`);
  await expect.poll(() => shownAt(page)).toBeCloseTo(8, 0);
  const video = page.locator("video");
  await video.evaluate((v: HTMLVideoElement) => v.play());
  await showTab(page, false);
  now = {};
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => v.src), { timeout: 10_000 }).toContain(`/api/history/${id}/media`);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => !v.paused && v.currentTime > 8)).toBe(true);
});

test("a recording whose start is filled in as it is saved plays on at the same moment", async ({ page }) => {
  const id = seedRecording({ title: "Start filled in" });
  const started = 1_790_000_000;
  const gap = { from: -100, to: 0, cause: "head", held: null, filled: false, at: 0 };
  let now: object = { status: "recording", ended_at: null, gaps: [gap] };
  await recordingAs(page, id, () => now);
  const kept: number[] = [];
  await page.route(`**/api/history/${id}/progress`, (route) => (kept.push(route.request().postDataJSON().position), route.fulfill({ status: 204 })));
  await page.route("**/live.m3u8*", (route) => route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: sample("live.m3u8") }));
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  await page.goto(`/watch?id=${id}&t=8`);
  const at = () => page.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime);
  await expect.poll(at).toBeCloseTo(8, 0);
  await expect.poll(() => kept.at(-1)).toBeCloseTo(8, 0);
  const refresh = () => page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  // filled in once the stream is over: the server moves what was kept, and the playlist has its old times
  now = { status: "processing", started_at: started - 100, gaps: [{ ...gap, from: 0, to: 100, filled: true }] };
  await refresh();
  await expect(page.getByText("Processing")).toBeVisible();
  await page.locator("video").evaluate((v: HTMLVideoElement) => (v.currentTime = 20));
  await expect.poll(() => kept.at(-1)).toBeCloseTo(120, 0);
  // so is a bookmark
  const made = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith("/bookmarks"));
  await page.keyboard.press("b");
  await page.keyboard.press("Enter");
  expect((await made).postDataJSON().at).toBeCloseTo(120, 0);
  now = { started_at: started - 100, gaps: [{ ...gap, from: 0, to: 100, filled: true }] };
  // the highlights and the chat are read again: the gap moved them too
  const read = [/\/heatmap$/, /\/chat\?from=120&/].map((url) => page.waitForRequest(url, { timeout: 5000 }));
  await refresh();
  await expect(page.locator("video")).toHaveAttribute("src", /media/);
  await expect.poll(at).toBeCloseTo(120, 0);
  await Promise.all(read);

  // one that wasn't started yet starts with what was filled in, and nothing is kept for it
  const saved = now;
  now = { status: "recording", ended_at: null, gaps: [gap] };
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "40");
  kept.length = 0;
  now = saved;
  await refresh();
  await expect(page.locator("video")).toHaveAttribute("src", /media/);
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "150");
  expect(await at()).toBe(0);
  expect(kept).toEqual([]);
});

test("a recording downloaded again plays on at the same moment once that filled its gaps in", async ({ page }) => {
  const id = seedRecording({ title: "Downloaded again" });
  const gap = { from: 50, to: 90, cause: "interrupted", held: null, filled: false, at: 50 };
  let gaps = [gap];
  await recordingAs(page, id, () => ({ gaps }));
  const kept: number[] = [];
  await page.route(`**/api/history/${id}/progress`, (route) => (kept.push(route.request().postDataJSON().position), route.fulfill({ status: 204 })));
  await page.goto(`/watch?id=${id}&t=80`);
  const video = page.locator("video");
  const state = () => video.evaluate((v: HTMLVideoElement) => [v.paused, Math.floor(v.currentTime / 10) * 10]);
  await expect.poll(state).toEqual([true, 80]);
  await page.getByRole("button", { name: "Start here" }).click();
  await expect(page.getByText("1:20 – …")).toBeVisible();
  await page.keyboard.press("k");
  await expect.poll(state).toEqual([false, 80]);
  await video.evaluate((v) => (v.dataset.old = "1"));
  gaps = [{ ...gap, filled: true }];
  const read = page.waitForRequest(/\/heatmap$/, { timeout: 5000 });
  await page.request.put(`/api/history/${id}/star`, { data: { starred: true } });
  await expect(page.locator("video[data-old]")).toHaveCount(0);
  await expect.poll(state).toEqual([false, 120]);
  await expect.poll(() => kept.at(-1)).toBeGreaterThanOrEqual(120);
  // the marked clip and the highlights moved along
  await expect(page.getByText("2:00 – …")).toBeVisible();
  await read;
});

test("a recording's highlights stay where its video has them while its gaps are filled in and it is saved", async ({ page }) => {
  const id = seedRecording({ title: "Highlights while saved" });
  // has the server tell the page that the recording changed
  let starred = false;
  const changed = () => page.request.put(`/api/history/${id}/star`, { data: { starred: (starred = !starred) } });
  const gap = { from: -100, to: 0, cause: "head", held: null, filled: false, at: 0 };
  let now: object = { status: "recording", ended_at: null, gaps: [gap] };
  let burst = 20;
  await recordingAs(page, id, () => now);
  await page.route(`**/api/history/${id}/heatmap`, (route) =>
    route.fulfill({ json: { bucket: 30, counts: [1, 9], paid: [], highlights: [{ at: burst, from: burst + 5, to: burst + 10, strength: 4 }] } }),
  );
  await page.route("**/live.m3u8*", (route) => route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: sample("live.m3u8") }));
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("slider", { name: "Seek" })).toHaveAttribute("aria-valuemax", "40");
  now = { status: "processing", gaps: [gap] };
  // told again if the page wasn't listening yet
  await expect(async () => {
    await changed();
    await expect(page.getByText("Processing")).toBeVisible({ timeout: 2000 });
  }).toPass();
  now = { status: "processing", started_at: 1_790_000_000 - 100, gaps: [{ ...gap, from: 0, to: 100, filled: true }] };
  burst = 120;
  // the first answer may still be the one before; the page has the new one by the time it asks again
  for (let i = 0; i < 3; i++) await Promise.all([page.waitForResponse(`**/api/history/${id}`), changed()]);
  await page.keyboard.press("h");
  await expect.poll(() => page.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime)).toBeCloseTo(20, 0);
});

test("a running recording whose player can't be loaded says so", async ({ page }) => {
  const id = seedRecording({ title: "No player" });
  await stillRunning(page, id);
  // hls.js's file, as after an update of the server: the page that asks for it is from before
  await page.route("**/_next/static/chunks/*.js", async (route) => {
    const response = await route.fetch();
    return (await response.text()).includes("hlsManifestParsed") ? route.abort() : route.fulfill({ response });
  });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByText("This recording can't be played here right now. Reload the page to try again.")).toBeVisible();
});

// Needs a Chromium that plays this HLS sample itself: a Playwright update could break it.
test("a viewer casts a running recording natively, and hls.js comes back", async ({ page, baseURL }) => {
  const { id, origin } = await castPage(page, baseURL!, "Cast while running");
  await meAs(page, { role: "viewer", protected: true });
  await stillRunning(page, id);
  // 40 s of VP9 in HLS, which this Chromium plays itself and hls.js does too
  await page.route("**/live.m3u8*", (route) => route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: sample("live.m3u8") }));
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  const made = page.waitForResponse((r) => r.url().endsWith("/play-link"));
  await page.goto(`${origin}/watch?id=${id}`);
  const video = page.locator("video");
  const src = () => video.evaluate((v: HTMLVideoElement) => v.src);
  const at = () => video.evaluate((v: HTMLVideoElement) => (v.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA ? v.currentTime : -1));
  // hls.js's stream is the browser's own
  await expect.poll(src).toMatch(/^blob:/);
  const { token } = await (await made).json();
  await expect.poll(at).toBe(0);
  await video.evaluate((v: HTMLVideoElement) => (v.currentTime = 20));
  await expect.poll(at).toBeCloseTo(20, 0);

  await page.getByRole("button", { name: "Play on another device" }).click();
  await expect.poll(src).toBe(`${origin}/api/play/${token}/live.m3u8`);
  await expect.poll(() => video.evaluate((v: HTMLVideoElement) => (v.remote as unknown as StubRemote).prompts)).toBe(2);
  await expect.poll(at).toBeCloseTo(20, 0);
  await video.evaluate((v: HTMLVideoElement) => void v.remote.dispatchEvent(new Event("disconnect")));
  await expect.poll(src).toMatch(/^blob:/);
  await expect.poll(at).toBeCloseTo(20, 0);
});

test("the button says why it can't cast from localhost", async ({ page }) => {
  const id = seedRecording({ title: "Cast from here" });
  await castDevice(page);
  await page.goto(`/watch?id=${id}`);
  const cast = page.getByRole("button", { name: "Open Tapedeck by its network address to play on another device" });
  await expect(cast).toBeDisabled();
  await expect(cast).toHaveAttribute("title", "Open Tapedeck by its network address to play on another device");
  // a title needs a mouse: from the keyboard, as on a touch screen, pressing it shows the reason and does nothing else
  await cast.press("Enter");
  await expect(page.locator("[data-player]").getByText("Open Tapedeck by its network address to play on another device")).toBeVisible();
  expect(await prompts(page.locator("video"))).toBe(0);
});

test("a moment picked while watching a running recording live plays from there", async ({ page }) => {
  const id = seedRecording({ title: "Watched live" });
  await page.request.post(`/api/history/${id}/bookmarks`, { data: { at: 12, note: "Earlier today" } });
  await stillRunning(page, id);
  await page.route("**/live.m3u8*", (route) =>
    route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: sample("live.m3u8").toString().replace("#EXT-X-ENDLIST", "") }),
  );
  await page.route("**/live.mp4", (route) => route.fulfill(byteRange(route.request().headers().range, sample("live.mp4"), "video/mp4")));
  await searchFinds(page);
  await page.goto(`/watch?id=${id}&live=1`);
  const state = () => page.locator("video").evaluate((v: HTMLVideoElement) => [v.paused, Math.floor(v.currentTime / 10)]);
  await expect.poll(async () => (await state())[1]).toBeGreaterThan(1);
  const dialog = await recordDialog(page, "earlier today");
  await dialog.getByRole("link", { name: /Earlier today/ }).click();
  await expect.poll(state).toEqual([false, 1]);
});

test("a running recording the browser's own player can't play says so", async ({ page }) => {
  const id = seedRecording({ title: "Not for this browser" });
  await stillRunning(page, id);
  // as on an iPhone without Media Source Extensions, where hls.js doesn't run
  await page.addInitScript(() => ["MediaSource", "ManagedMediaSource", "WebKitMediaSource"].forEach((name) => Reflect.deleteProperty(window, name)));
  let away = true;
  await page.route("**/live.m3u8*", (route) => (away ? route.abort() : route.fulfill({ contentType: "application/vnd.apple.mpegurl", body: "#EXTM3U" })));
  const asked = page.waitForRequest((r) => r.url().includes("/live.m3u8") && r.method() === "HEAD");
  await page.goto(`/watch?id=${id}`);
  // a server that is away for a moment is waited for
  await asked;
  const unplayable = page.getByText("This browser can't play this video's format.", { exact: false });
  await expect(unplayable).toHaveCount(0);
  away = false;
  await expect(unplayable).toBeVisible({ timeout: 15_000 });
});

test("leaving theater mode takes its step out of the history, also after a jump within the recording", async ({ page }) => {
  const id = seedRecording({ title: "Theater jump" });
  await page.request.post(`/api/history/${id}/bookmarks`, { data: { at: 42, note: "Hidden cellar" } });
  await searchFinds(page);
  await page.goto("/");
  await (await recordDialog(page, "hidden cellar")).getByRole("link", { name: /Hidden cellar/ }).click();
  const theater = page.locator("[data-theater]");
  await page.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(theater).toHaveCount(1);
  await (await recordDialog(page, "hidden cellar")).getByRole("link", { name: /Hidden cellar/ }).click();
  await expect(page).toHaveURL(`/watch?id=${id}`);
  await page.locator("[data-player]").focus();
  await page.keyboard.press("t");
  await expect(theater).toHaveCount(0);
  await page.goBack();
  await expect(page.getByRole("heading", { name: "Now", exact: true })).toBeVisible();
});

test("leaving theater mode stays on the recording opened from it", async ({ page }) => {
  const first = seedRecording({ title: "Theater first" });
  const second = seedRecording({ title: "Theater second" });
  await page.request.post(`/api/history/${second}/bookmarks`, { data: { at: 42, note: "Hidden gallery" } });
  await searchFinds(page);
  await page.goto(`/watch?id=${first}`);
  await page.getByRole("button", { name: "Theater mode", exact: true }).click();
  const dialog = await recordDialog(page, "gallery");
  await dialog.getByRole("link", { name: /Hidden gallery/ }).click();
  await expect(page).toHaveURL(new RegExp(`id=${second}`));
  await expect(page.locator("video")).toHaveAttribute("src", new RegExp(`/history/${second}/`));
  const theater = page.locator("[data-theater]");
  await expect(theater).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(theater).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Theater second" })).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`id=${second}`));
});

test("theater mode on a phone: the video above the chat, and going back or the chat's button leaves it", async ({ page }) => {
  const id = seedRecording({ title: "Theater on a phone", chat: [{ at: 0, user: "moss_beard", text: "hi" }] });
  const theater = page.locator("[data-theater]");
  const player = page.locator("[data-player]");
  // by its place: on a short screen held sideways it has no heading
  const chat = page.locator("aside section").first();
  await page.setViewportSize({ width: 412, height: 915 });
  await page.goto(`/watch?id=${id}`);
  await player.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(chat).toBeVisible();
  const video = (await player.boundingBox())!;
  expect([video.y, video.width, Math.round(video.height)]).toEqual([0, 412, 232]); // 16:9 of the width
  expect((await chat.boundingBox())!.y).toBeCloseTo(video.height, 0);

  // without reloading the page
  await page.evaluate(() => ((window as unknown as { kept: boolean }).kept = true));
  await page.goBack();
  await expect(theater).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { kept?: boolean }).kept)).toBe(true);
  await expect(page).toHaveURL(new RegExp(`/watch\\?id=${id}$`));

  await player.focus();
  await page.keyboard.press("t");
  await chat.getByRole("button", { name: "Leave theater mode" }).click();
  await expect(theater).toHaveCount(0);

  // turned sideways: beside the chat, as tall as the screen
  await page.setViewportSize({ width: 915, height: 412 });
  await page.getByRole("button", { name: "Theater mode", exact: true }).click();
  await expect(chat).toBeVisible();
  const wide = (await player.boundingBox())!;
  expect([wide.y, wide.height]).toEqual([0, 412]);
  expect(wide.x + wide.width).toBeCloseTo((await chat.boundingBox())!.x, 0);

  // also sideways where a larger font size leaves the screen short of md: the chat beside, at most a third of the
  // width, and on a screen this short without its header
  await page.setViewportSize({ width: 700, height: 380 });
  const side = (await chat.boundingBox())!;
  expect([Math.round(side.x), side.y, Math.round(side.width), side.height]).toEqual([469, 0, 231, 380]);
  await expect(page.getByRole("heading", { name: "Chat replay" })).toBeHidden();
  await expect(chat.getByText("hi")).toBeVisible();
});

test.describe("on a touch screen", () => {
  test.use({ hasTouch: true, viewport: { width: 412, height: 915 } });

  test("theater mode tapped open is fullscreen with the chat, and leaving it leaves both", async ({ page }) => {
    const id = seedRecording({ title: "Tapped theater", chat: [{ at: 0, user: "moss_beard", text: "hi" }] });
    await page.goto(`/watch?id=${id}`);
    const fullscreen = () => page.evaluate(() => document.fullscreenElement?.hasAttribute("data-theater") ?? null);
    await page.locator("[data-player]").getByRole("button", { name: "Theater mode", exact: true }).tap();
    await expect.poll(fullscreen).toBe(true);
    await page.getByRole("button", { name: "Leave theater mode" }).tap();
    await expect(page.locator("[data-theater]")).toHaveCount(0);
    await expect.poll(fullscreen).toBeNull();
  });

  test("a tap on the play button in the middle plays the video; a tap beside it shows the controls", async ({ page }) => {
    const id = seedRecording({ title: "Tap to play" });
    await page.goto(`/watch?id=${id}`);
    const player = page.locator("[data-player]");
    const box = (await player.boundingBox())!;
    const paused = () => page.evaluate(() => document.querySelector("video")!.paused);
    // beside the play button: the controls, still paused
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 5);
    expect(await paused()).toBe(true);
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await expect.poll(paused).toBe(false);
  });
});

test("the mouse wheel over the video sets the volume once it has played, the bar's other controls keep their wheel", async ({ page }) => {
  const id = seedRecording({ title: "Wheel source" });
  // short enough that the page has something to scroll
  await page.setViewportSize({ width: 1920, height: 700 });
  await page.goto(`/watch?id=${id}`);
  const volume = page.getByRole("slider", { name: "Volume" });
  await expect(volume).toHaveValue("100");
  const player = (await page.locator("[data-player]").boundingBox())!;
  // not played yet, so nothing to hear: the wheel scrolls the page, except over the volume control
  await page.mouse.move(player.x + player.width / 2, player.y + player.height / 3);
  await page.mouse.wheel(0, 100);
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBeGreaterThan(0);
  await expect(volume).toHaveValue("100");
  await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
  await page.getByRole("button", { name: "Mute" }).hover();
  await page.mouse.wheel(0, -100);
  await expect(volume).toHaveValue("105");
  // once played, also while paused again
  await page.getByRole("button", { name: "Play" }).click();
  await page.getByRole("button", { name: "Pause" }).click();
  await page.mouse.move(player.x + player.width / 2, player.y + player.height / 3);
  await page.mouse.wheel(0, 100);
  await page.mouse.wheel(0, 100);
  await expect(volume).toHaveValue("95");
  await expect(page.getByText("95%", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Settings" }).hover();
  await page.mouse.wheel(0, -100);
  // Ctrl and the wheel zoom the page, as everywhere
  await page.mouse.move(player.x + player.width / 2, player.y + player.height / 3);
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -100);
  await page.keyboard.up("Control");
  await expect(volume).toHaveValue("95");
});

test("with volume above 100% turned off under Appearance the player stops at 100%, also one open in another tab", async ({ page }) => {
  const id = seedRecording({ title: "Boost source" });
  await page.goto(`/watch?id=${id}`);
  const volume = page.getByRole("slider", { name: "Volume" });
  await page.getByRole("button", { name: "Play" }).click();
  await page.getByRole("button", { name: "Pause" }).click();
  for (let i = 0; i < 6; i++) await page.keyboard.press("0");
  await expect(volume).toHaveValue("130");
  const label = page.locator("[data-volume]").getByText("130%", { exact: true });
  await expect(label).toBeVisible();

  const settings = await page.context().newPage();
  await settings.goto("/settings?section=appearance");
  const boost = settings.getByRole("switch", { name: /Allow volume above 100%/ });
  await expect(boost).toHaveAttribute("aria-checked", "true");
  await boost.click();
  await expect(boost).toHaveAttribute("aria-checked", "false");
  await settings.close();

  // the sound went through Web Audio: back at 100% at once, and it takes a reload to leave that way
  await expect(page.getByText("The volume is back at 100%. Reload the page to play the sound without the extra delay.")).toBeVisible();
  await expect(volume).toHaveValue("100");
  await expect(volume).toHaveAttribute("max", "100");
  await expect(label).toHaveCount(0);
  // the 130% kept from before plays as 100%, and keys go no higher
  await page.reload();
  await expect(volume).toHaveValue("100");
  await page.keyboard.press("0");
  await expect(volume).toHaveValue("100");
  await page.keyboard.press("9");
  await expect(volume).toHaveValue("95");
  await page.keyboard.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" }).getByText("Louder", { exact: true })).toBeVisible();
});

test("the keys reach the player from the moment it shows", async ({ page }) => {
  const id = seedRecording({ title: "Keys at once" });
  // pressed in the page itself, before the browser draws the player: a key from here would come too late to tell
  await page.addInitScript(() => {
    new MutationObserver((_, observer) => {
      if (!document.querySelector("[data-player]")) return;
      observer.disconnect();
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "m", bubbles: true, cancelable: true }));
    }).observe(document, { subtree: true, childList: true });
  });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("button", { name: "Mute" })).toHaveAttribute("aria-pressed", "true");
});

test("with letter shortcuts turned off under Appearance only the keys that type nothing reach the player", async ({ page }) => {
  const id = seedRecording({ title: "Letters source" });
  await page.goto(`/watch?id=${id}`);
  const muted = () => page.locator("video").evaluate((v: HTMLVideoElement) => v.muted);
  const at = () => page.locator("video").evaluate((v: HTMLVideoElement) => v.currentTime);
  await expect(page.getByRole("button", { name: "Play" })).toBeVisible();
  await page.keyboard.press("m");
  await expect.poll(muted).toBe(true);

  // turned off in another tab, found by the settings' search
  const settings = await page.context().newPage();
  await settings.goto("/settings");
  await settings.getByRole("searchbox", { name: "Search settings" }).fill("shortcuts");
  await settings.keyboard.press("Enter");
  await settings.getByRole("switch", { name: /Letter and number shortcuts/ }).click();
  await settings.close();

  await page.keyboard.press("m");
  await page.keyboard.press("?");
  await page.keyboard.press("ArrowRight");
  await expect.poll(at).toBeGreaterThan(4);
  expect(await muted()).toBe(true);
  // the help lists what is left, and where the rest was turned off
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help).toBeHidden();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
  await expect(help.getByText("Forward 5 seconds")).toBeVisible();
  await expect(help.getByText("Play or pause")).toHaveCount(0);
  await help.getByRole("link", { name: "Appearance" }).click();
  await expect(page.getByRole("switch", { name: /Letter and number shortcuts/ })).toHaveAttribute("aria-checked", "false");
});

test("the player loads all preview sheets once the video can play, nearest first", async ({ page }) => {
  const id = seedRecording({ login: "mossbeard", name: "MossBeard", title: "Preloaded previews", previews: 3 });
  const sheets: string[] = [];
  await page.route("**/api/history/*/previews/*", (route) => {
    const url = new URL(route.request().url());
    sheets.push(`${url.pathname.split("/").at(-1)}?${url.searchParams.has("v")}`);
    return route.fulfill({ contentType: "image/png", body: Buffer.from(PIXEL, "base64") });
  });
  await page.goto(`/watch?id=${id}`);
  // one after another from where it starts (the beginning), each address carrying the sheets' version
  await expect.poll(() => sheets).toEqual(["1?true", "2?true", "3?true"]);
});

test("a phone's lock screen and a headset know what plays and control it, a clip in its dialog too", async ({ page }) => {
  // what the page hands the browser for them, which no test can press itself
  await page.addInitScript(() => {
    const handlers: Record<string, MediaSessionActionHandler | null> = {};
    navigator.mediaSession.setActionHandler = (action, handler) => void (handlers[action] = handler);
    Object.assign(window, { press: (action: MediaSessionAction, more: object) => handlers[action]?.({ action, ...more }) });
  });
  const press = (action: string, more = {}) =>
    page.evaluate(([name, details]) => (window as unknown as { press: (...pressed: unknown[]) => void }).press(name, details), [action, more] as const);
  const told = () =>
    page.evaluate(() => {
      const { title, artist, artwork } = navigator.mediaSession.metadata ?? {};
      return { title, artist, picture: artwork?.[0] && new URL(artwork[0].src).pathname };
    });
  const id = seedRecording({ title: "Heard with the screen off" });
  seedClip(id, { start: 30, end: 45, name: "Heard apart" });
  const { video, at } = await openPlayer(page, id);
  const paused = () => video.evaluate((v: HTMLVideoElement) => v.paused);
  expect(await told()).toEqual({});

  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  const recording = { title: "Heard with the screen off", artist: "VexaPlays", picture: `/api/history/${id}/thumbnail` };
  await expect.poll(told).toEqual(recording);
  await press("pause");
  await expect.poll(paused).toBe(true);
  await press("seekto", { seekTime: 60 });
  await expect.poll(at).toBe(60);
  await press("seekforward");
  await expect.poll(at).toBe(70);
  // as far as the device says its button goes
  await press("seekbackward", { seekOffset: 15 });
  await expect.poll(at).toBe(55);

  const clip = page.getByRole("dialog", { name: "Heard apart" });
  await page.getByRole("listitem").filter({ hasText: "Heard apart" }).getByRole("button").first().click();
  await expect.poll(told).toEqual({ title: "Heard apart", artist: "", picture: undefined });
  await press("pause");
  await expect.poll(() => clip.locator("video").evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
  await page.keyboard.press("Escape");
  await expect.poll(told).toEqual({});
  await press("play");
  expect(await paused()).toBe(true);
  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  await expect.poll(told).toEqual(recording);
});

test("the player plays where the browser has no lock screen controls to offer", async ({ page, errors }) => {
  // as in Android's WebView, which apps show links in
  await page.addInitScript(() => {
    Reflect.deleteProperty(Navigator.prototype, "mediaSession");
    Reflect.deleteProperty(window, "MediaMetadata");
  });
  const { at } = await openPlayer(page, seedRecording({ title: "Opened inside an app" }));
  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  await expect.poll(at).toBeGreaterThan(0);
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Library" }).click();
  await expect(page.getByText("Opened inside an app")).toBeVisible();
  expect(errors).toEqual([]);
});
