// The services come from the server: one that is added, or whose channels are left without it, needs no change to a page.
import { answerWith, expect, forgetChannel, menuOf, recordingAs, saveSettings, schedule, seedRecording, stubChannels, test } from "./fixtures";
import type { Page } from "@playwright/test";

// The server's own services and one more, an extension that records and nothing else; `others`: the same again under these names.
async function withDemo(page: Page, more: object = {}, others: string[] = []) {
  await page.route("**/api/services", async (route) => {
    const response = await route.fetch();
    const demo = {
      id: "demo", name: "Demo", prefix: "dm:", hosts: ["demo.example"], channel_url: "https://demo.example/{channel}/", qualities: ["best", "720p"],
      built_in: false, chat: false, vods: false, search: false, announced: false, from_start: false, categories: false,
      held: { break: { en: "On a break", de: "In der Pause" } }, problem: null, update: null, ...more,
    };
    const again = others.map((name) => ({ ...demo, id: name.toLowerCase(), name, prefix: `${name.toLowerCase()}:` }));
    await route.fulfill({ response, json: [...(await response.json()), demo, ...again] });
  });
  const setting = (key: string, type: string, label: string, value: string | null, set: boolean) => ({ key, type, label: { en: label }, hint: null, value, set });
  const extension = {
    id: "demo", name: "Demo", version: "1.0.0", catalog: null, about: { en: "Records a made-up service.", de: "Nimmt einen erfundenen Dienst auf." },
    settings: [setting("server", "text", "Server", "http://nas:9000", true), setting("token", "secret", "Access token", null, true)],
  };
  const saved: object[] = [];
  const installed = [extension, ...others.map((name) => ({ ...extension, id: name.toLowerCase(), name }))];
  await page.route("**/api/extensions", (route) => route.fulfill({ json: { installed, broken: [], catalogs: [] } }));
  await page.route("**/api/extensions/settings", (route) => {
    saved.push(route.request().postDataJSON());
    return route.fulfill({ json: { installed, broken: [], catalogs: [] } });
  });
  await answerWith(page, "**/api/settings", { folder_templates: { demo: "{service}/{channel}" } });
  await page.route("**/api/services/demo/*", (route) => route.fulfill({ json: { games: [], exclude: [], twins: [] } }));
  return saved;
}

test("a service the server adds shows up wherever services are listed", async ({ page, errors }) => {
  await withDemo(page);
  await page.goto("/library");
  await page.getByRole("button", { name: "All services" }).click();
  await expect(page.getByRole("checkbox", { name: "Demo" })).toBeChecked();
  await expect(page.locator("label", { hasText: "Demo" }).locator("svg")).toHaveCount(1);

  await page.goto("/settings?section=demo");
  const nav = page.getByRole("navigation", { name: "Settings" });
  await expect(nav.getByRole("link", { name: "Demo" })).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("heading", { name: "Demo", level: 2 })).toBeVisible();
  await expect(page.getByText("Records a made-up service.")).toBeVisible();

  await page.goto("/settings?section=notifications");
  await page.getByRole("button", { name: "Add a notification" }).click();
  await expect(page.getByRole("checkbox", { name: "All Demo channels" })).toBeVisible();
  expect(errors).toEqual([]);
});

test("a channel offers only what its service can do", async ({ page }) => {
  await withDemo(page);
  const id = seedRecording({ login: "dm:anna", name: "anna", title: "A demo stream" });
  await stubChannels(page, schedule("dm:anna", "anna", 1), schedule("vexa", "Vexa", 0));
  await page.goto("/channel?name=dm:anna");
  await expect(page.getByRole("link", { name: "demo.example/anna" })).toHaveAttribute("href", "https://demo.example/anna/");
  await expect(page.getByRole("heading", { name: "Rules" })).toBeVisible();
  await expect(page.locator("summary").filter({ hasText: "What to record" })).toHaveCount(1);
  await expect(page.locator("summary").filter({ hasText: "Chat" })).toHaveCount(0);
  await expect(page.getByLabel("Only these categories")).toHaveCount(0);
  const menu = await menuOf(page, "Actions for anna");
  await expect(menu.getByText("Change picture…")).toBeVisible();
  await expect(menu.getByText("Download past streams…")).toHaveCount(0);

  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("heading", { name: "A demo stream" })).toBeVisible();
  await expect(page.getByText("Chat replay")).toHaveCount(0);
  forgetChannel("dm:anna");
});

test("recordings whose service isn't installed stay in the Library, under a name of their own", async ({ page, errors }) => {
  const id = seedRecording({ login: "zx:anna", name: "anna", title: "From a service that is gone" });
  // a filter kept from when more services were installed hides nothing it doesn't name
  await page.goto("/library?hidden=kick,gone,nothing");
  await expect(page.getByText("From a service that is gone")).toBeVisible();
  await page.getByRole("button", { name: /services$/ }).click();
  await page.getByRole("checkbox", { name: "Not installed" }).uncheck();
  await expect(page.getByText("From a service that is gone")).toBeHidden();

  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("heading", { name: "From a service that is gone" })).toBeVisible();
  await page.goto("/channel?name=zx:anna");
  await expect(page.getByText("From a service that is gone")).toBeVisible();
  await expect(page.getByText("This service isn't installed", { exact: false })).toBeVisible();
  await stubChannels(page, schedule("zx:anna", "anna", 1));
  await page.goto("/channels");
  await expect(page.getByText("Its service isn't installed")).toBeVisible();
  expect(errors).toEqual([]);
  forgetChannel("zx:anna");
});

test("until the services are known a page keeps its skeleton, and what needs them isn't shown without them", async ({ page }) => {
  await stubChannels(page, schedule("vexa", "Vexa", 1, ["kick:vexa"]));
  await page.request.put("/api/channels/vexa/rules", { data: { twins: ["kick:vexa"] } });
  let answer: "never" | "no" | "yes" = "never";
  await page.route("**/api/services", (route) => (answer === "yes" ? route.continue() : answer === "no" ? route.abort() : undefined));
  await page.goto("/channel?name=vexa");
  await expect(page.locator("main [aria-hidden]").first()).toBeVisible();

  // the rules hold a channel's twins by their services: built without the list, they would be saved without the twins
  answer = "no";
  await page.reload();
  await expect(page.locator("main").getByText("Can't reach the server. Try again in a moment.").first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Save rules" })).toHaveCount(0);
  await expect(page.getByText("isn't installed")).toHaveCount(0);

  answer = "yes";
  await page.reload();
  await page.locator("summary").filter({ hasText: "Chat" }).click();
  await expect(page.getByLabel("Same streams on Kick (simulcast)")).toHaveValue("kick.com/vexa");
});

test("an extension's settings are edited and saved like Tapedeck's own", async ({ page }) => {
  const saved = await withDemo(page, { problem: "The extension's program stopped: exit code 1" });
  await page.goto("/settings");
  await page.getByRole("searchbox", { name: "Search settings" }).fill("access tok");
  await page.getByRole("button", { name: /Access token/ }).click();
  await expect(page).toHaveURL(/section=demo/);
  await expect(page.getByText("The extension's program stopped: exit code 1").filter({ visible: true }).first()).toBeVisible();

  await page.getByRole("textbox", { name: "Server" }).fill("http://nas:9001");
  await page.getByRole("button", { name: "Access token: Remove" }).click();
  await expect(page.getByText("Unsaved changes in Demo")).toBeVisible();
  await saveSettings(page);
  expect(saved).toEqual([{ demo: { values: { server: "http://nas:9001", token: "" }, clear: ["token"] } }]);

  // its folders are with the other services'
  await page.goto("/settings?section=recording");
  await expect(page.getByRole("textbox", { name: "Demo folders" })).toHaveValue("{service}/{channel}");
});

test("an extension's section never shows another one's rules, also when its own can't be read", async ({ page }) => {
  await withDemo(page, {}, ["Second"]);
  await page.route("**/api/services/demo/retention", (route) => route.fulfill({ json: { days: null, max_gb: 5, watched_days: null } }));
  await page.route("**/api/services/second/*", (route) => route.fulfill({ status: 500, body: "database is locked" }));
  await page.goto("/settings?section=demo");
  await expect(page.getByRole("spinbutton").and(page.locator('[value="5"]'))).toBeVisible();
  await page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Second" }).click();
  await expect(page.getByRole("heading", { name: "Second", level: 2 })).toBeVisible();
  await expect(page.getByText("database is locked")).toBeVisible();
  await expect(page.getByRole("button", { name: "Save cleanup rules" })).toHaveCount(0);
});

test("a stream that is on but can't be recorded is called what its service calls it", async ({ page }) => {
  await withDemo(page);
  const id = seedRecording({ login: "dm:bea", name: "bea", title: "With a break" });
  const gap = { from: 60, to: 120, cause: "held", held: "break", filled: false, at: 60 };
  await recordingAs(page, id, { gaps: [gap] });
  await page.goto(`/watch?id=${id}`);
  await expect(page.getByRole("listitem").filter({ hasText: "On a break" })).toBeVisible();
  forgetChannel("dm:bea");
});
