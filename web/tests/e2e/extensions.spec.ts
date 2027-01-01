// Settings › Extensions: catalogs, what they have, and what is installed. The first test installs for real, from a
// catalog on this computer.
import type { Page } from "@playwright/test";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { answerWith, confirm, dir, expect, meAs, panelOf, saveRules, schedule, seedRecording, setSetting, stubChannels, test } from "./fixtures";

const DEMO = join(process.cwd(), "..", "docs", "examples", "demo");
const { manifest } = JSON.parse(readFileSync(join(DEMO, "installed.json"), "utf8"));
const program = readFileSync(join(DEMO, "1.0.0", "program"));

type Version = { version: string; changes?: string; manifest: object; files: { any: { url: string; sha256: string } } };

// Someone with a key, who signs versions of the example extension. Of an ML-DSA key, people see the fingerprint.
function author(kind: "ed25519" | "ml-dsa-65") {
  const { publicKey, privateKey } = generateKeyPairSync(kind as "ed25519");
  const { x, pub } = publicKey.export({ format: "jwk" }) as { x?: string; pub: string };
  const key = `${kind}:${x ?? pub}`;
  return {
    key,
    shown: x ? key : `sha256:${createHash("sha256").update(pub, "base64url").digest("base64url")}`,
    signed: (version: Version) => {
      const text = JSON.stringify({ id: "demo", ...version, files: { any: version.files.any.sha256 } });
      return { ...version, signed: text, signature: sign(null, Buffer.from(`tapedeck-extension-v1\n${text}`), privateKey).toString("base64url") };
    },
  };
}

// A web server with a catalog that has the example extension, in the versions `publish` was given, all signed by whom
// `signedBy` was given last.
async function catalog() {
  let versions: Version[] = [];
  let by: ReturnType<typeof author> | null = null;
  const server = createServer((request, response) => {
    if (request.url === "/program") return response.end(program);
    const all = by ? versions.map(by.signed) : versions;
    const extensions = [{ id: "demo", description: { en: "Records a made-up service." }, homepage: "https://demo.example/", versions: all }];
    response.end(JSON.stringify({ name: "Try-outs", key: by?.key, extensions }));
  });
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const file = { url: `${base}/program`, sha256: createHash("sha256").update(program).digest("hex") };
  return {
    address: `${base}/catalog.json`,
    signedBy: (who: typeof by) => (by = who),
    publish: (version: string, changes?: string) => (versions = [...versions, { version, changes, manifest, files: { any: file } }]),
    close: () => server.close(),
  };
}

const offer = (id: string, name: string, more: object = {}) => ({
  id, name, icon: null, description: null, homepage: null, version: "1.0.0", changes: null, refused: null, installed: null, newer: false, ...more,
});
const shelf = (address: string, name: string | null, more: object = {}) => ({
  address, name, error: null, state: "unsigned", key: null, verified: false, remembered: null, extensions: [], ...more,
});

// What the catalogs answer; one that isn't among them keeps everyone waiting.
const answer = (page: Page, ...shelves: { address: string }[]) =>
  page.route("**/api/extensions/available", (route) => {
    const json = shelves.find((s) => s.address === route.request().postDataJSON().address);
    return json && route.fulfill({ json });
  });

// for the worker's other tests, should this one stop halfway
test.afterEach(({ page }) => page.request.delete("/api/extensions/demo"));

test("an extension is installed from a catalog, updated and removed", async ({ page, errors }) => {
  const shop = await catalog();
  shop.publish("1.0.0");
  await page.goto("/settings?section=extensions");
  await expect(panelOf(page, "Installed").getByText("No extensions installed.")).toBeVisible();

  // looked into first, then added
  const catalogs = panelOf(page, "Catalogs");
  await catalogs.getByRole("textbox", { name: "Address of the catalog" }).fill(shop.address);
  await catalogs.getByRole("button", { name: "Add", exact: true }).click();
  const found = catalogs.getByRole("group", { name: "Try-outs" });
  await expect(found.getByText("1 extension: Demo")).toBeVisible();
  await expect(found.getByText("Only add catalogs you trust.", { exact: false })).toBeVisible();
  await expect(found.getByText("This catalog isn't signed", { exact: false })).toBeVisible();
  await expect(panelOf(page, "Available").getByText("Demo")).toHaveCount(0);
  await found.getByRole("button", { name: "Add catalog" }).click();
  await expect(page.getByText("Try-outs added")).toBeVisible();

  const available = panelOf(page, "Available");
  await expect(available.getByText("Records a made-up service.")).toBeVisible();
  await expect(available.getByRole("link", { name: "Website" })).toHaveAttribute("href", "https://demo.example/");
  await expect(available.locator("svg path").first()).toHaveAttribute("d", manifest.icon.path);
  await available.getByRole("button", { name: "Install" }).click();
  await expect(page.getByText("Demo installed")).toBeVisible();
  await expect(available.getByText("Nothing to install.")).toBeVisible();

  // its service is there at once
  const installed = panelOf(page, "Installed");
  await expect(installed.getByText("from Try-outs")).toBeVisible();
  await installed.getByRole("link", { name: "Demo" }).click();
  await expect(page.getByRole("heading", { name: "Demo", level: 2 })).toBeVisible();
  const nav = page.getByRole("navigation", { name: "Settings" });
  await expect(nav.getByRole("link", { name: "Demo" }).locator("svg path")).toHaveAttribute("d", manifest.icon.path);
  // before the other sites, which stand for what has no service of its own, in the nav as in the sidebar's card
  const order = [/^Twitch/, /^YouTube/, /^Kick/, /^Demo/, /^Other sites/];
  await expect(nav.getByRole("group").getByRole("link")).toHaveText(order);
  await expect(page.locator("[role=tooltip] li")).toHaveText(order);
  await page.getByRole("textbox", { name: "Server" }).fill("http://127.0.0.1:9");

  // the edit that isn't saved yet neither gets in the way of an update nor outlives the extension
  shop.publish("1.1.0", "Asks less often.");
  await page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Extensions" }).click();
  await expect(installed.getByText("New in 1.1.0: Asks less often.")).toBeVisible();
  await installed.getByRole("button", { name: "Update to 1.1.0" }).click();
  await expect(page.getByText("Demo updated to 1.1.0")).toBeVisible();
  await expect(installed.getByText("1.1.0", { exact: true })).toBeVisible();
  await expect(installed.getByRole("button", { name: /^Update/ })).toHaveCount(0);

  await expect(page.getByText("Unsaved changes in Demo")).toBeVisible();
  await installed.getByRole("button", { name: "Remove" }).click();
  await confirm(installed.getByRole("button", { name: "Its settings stay for the next time you install it. Confirm?" }));
  await expect(page.getByText("Demo removed")).toBeVisible();
  await expect(installed.getByText("No extensions installed.")).toBeVisible();
  await expect(page.getByText("Unsaved changes")).toHaveCount(0);
  // nor does the edit come back with the extension
  await available.getByRole("button", { name: "Install" }).click();
  await expect(installed.getByText("from Try-outs")).toBeVisible();
  await expect(page.getByText("Unsaved changes")).toHaveCount(0);
  await installed.getByRole("button", { name: "Remove" }).click();
  await confirm(installed.getByRole("button", { name: /Confirm/ }));
  await expect(installed.getByText("No extensions installed.")).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Demo" })).toHaveCount(0);
  expect(errors).toEqual([]);
  shop.close();
});

test("a signed catalog installs nothing once its key has changed, until that is accepted", async ({ page }) => {
  const [anna, bea, carl] = [author("ml-dsa-65"), author("ed25519"), author("ml-dsa-65")];
  const shop = await catalog();
  shop.signedBy(anna);
  shop.publish("1.0.0");
  await page.goto("/settings?section=extensions");
  const catalogs = panelOf(page, "Catalogs");
  const address = catalogs.getByRole("textbox", { name: "Address of the catalog" });
  const add = catalogs.getByRole("button", { name: "Add", exact: true });
  await address.fill(`${shop.address}#key=${bea.shown}`);
  await add.click();
  await expect(catalogs.getByRole("alert").getByText("The catalog doesn't have the key that is named in its address")).toBeVisible();
  await address.fill(`${shop.address}#key=${anna.shown}`);
  await add.click();
  const found = catalogs.getByRole("group", { name: "Try-outs" });
  await expect(found.getByText(`Signed with ${anna.shown}`)).toBeVisible();
  // whoever adds it still has to compare the key
  await expect(found.getByText("Verified")).toHaveCount(0);
  // with another one by the time it is added, it isn't
  shop.signedBy(bea);
  await found.getByRole("button", { name: "Add catalog" }).click();
  await expect(page.getByText("The catalog doesn't have the key that is named in its address")).toBeVisible();
  shop.signedBy(anna);
  await found.getByRole("button", { name: "Add catalog" }).click();
  await expect(page.getByText("Try-outs added")).toBeVisible();
  const row = catalogs.getByRole("listitem").filter({ hasText: shop.address.replace("http://", "") });
  await expect(row.getByText(`Signed with ${anna.shown}`)).toBeVisible();
  await expect(row.getByText("Verified")).toBeVisible();
  await expect(row.getByRole("button", { name: "Copy" })).toHaveAccessibleDescription(`Signed with ${anna.shown}`);
  await panelOf(page, "Available").getByRole("button", { name: "Install" }).click();
  await expect(page.getByText("Demo installed")).toBeVisible();

  // found by the daily look, say: known when the page opens, so it asks the catalog once
  const lookedAt = () => page.request.post("/api/extensions/available", { data: { address: shop.address } });
  shop.publish("1.1.0");
  shop.signedBy(bea);
  await lookedAt();
  await page.reload();
  const installed = panelOf(page, "Installed");
  await expect(row.getByRole("alert")).toContainText("This catalog has another key than before");
  await expect(row.getByText(`Old key ${anna.shown}`)).toBeVisible();
  await expect(row.getByText(`New key ${bea.shown}`)).toBeVisible();
  await expect(row.getByText("Verified")).toHaveCount(0);
  await expect(installed.getByText("No updates: its catalog's key has changed")).toBeVisible();
  await expect(installed.getByRole("button", { name: /^Update to/ })).toHaveCount(0);

  // what is accepted is the key that is shown
  shop.signedBy(carl);
  const accept = async (name: string) => {
    await row.getByRole("button", { name }).click();
    await confirm(row.getByRole("button", { name: /Confirm/ }));
  };
  await accept("Accept the new key: Try-outs");
  await expect(page.getByText("The catalog has another key by now: compare it again")).toBeVisible();
  await expect(row.getByText(`New key ${carl.shown}`)).toBeVisible();
  await accept("Accept the new key: Try-outs");
  await expect(page.getByText("New key accepted")).toBeVisible();
  await expect(row.getByText(`Signed with ${carl.shown}`)).toBeVisible();
  await installed.getByRole("button", { name: "Update to 1.1.0" }).click();
  await expect(page.getByText("Demo updated to 1.1.0")).toBeVisible();

  // or while the page is open, and once more before the first change was accepted
  shop.signedBy(bea);
  await lookedAt();
  await expect(row.getByText(`New key ${bea.shown}`)).toBeVisible();
  shop.signedBy(null);
  await lookedAt();
  await expect(row.getByRole("alert")).toContainText("This catalog was signed and isn't any more");
  await accept("Accept without a key: Try-outs");
  await expect(row.getByText("1 extension · Not signed")).toBeVisible();
  await page.goto("/activity");
  // once for each change
  await expect(page.getByText(`${shop.address} has another key, which isn't signed with the one before`, { exact: false })).toHaveCount(3);
  shop.close();
});

test("the extensions' folder is read again without a restart", async ({ page, errors }) => {
  const folder = join(dir, "config", "extensions", "demo");
  await page.goto("/settings?section=extensions");
  const installed = panelOf(page, "Installed");
  await expect(installed.getByText("No extensions installed.")).toBeVisible();
  cpSync(DEMO, folder, { recursive: true });
  const reload = installed.getByRole("button", { name: "Reload" });
  await reload.click();
  await expect(page.getByText("Extensions reloaded")).toBeVisible();
  await expect(installed.getByText("put in its folder by hand")).toBeVisible();
  // its service is there at once, in a folded part of the menu
  await expect(page.getByRole("navigation", { name: "Settings" }).locator('a[href$="section=demo"]')).toHaveCount(1);

  writeFileSync(join(folder, "installed.json"), JSON.stringify({ version: "1.0.0", manifest: { ...manifest, qualities: [] } }));
  await reload.click();
  await expect(installed.getByText('so it goes on as it was: qualities has to begin with "best"', { exact: false })).toBeVisible();
  await expect(installed.getByRole("listitem")).toHaveCount(1);
  rmSync(folder, { recursive: true });
  await reload.click();
  await expect(installed.getByText("No extensions installed.")).toBeVisible();
  expect(errors).toEqual([]);
});

test("an extension's chat is replayed and its channels can be simulcast twins, which outlasts its removal", async ({ page }) => {
  const shop = await catalog();
  shop.publish("1.0.0");
  await page.request.post("/api/extensions/catalogs", { data: { address: shop.address } });
  await page.request.post("/api/extensions", { data: { catalog: shop.address, id: "demo" } });
  const id = seedRecording({
    login: "demo:anna",
    name: "Anna",
    title: "Chatted elsewhere",
    chat: [
      { at: 0, user: "mia", text: "good morning", src: "demo", badges: "moderator" },
      { at: 0.1, user: "bo", text: "", src: "demo", kind: "gift", amount: "5 €" },
    ],
  });
  await page.goto(`/watch?id=${id}&t=2`);
  const chat = panelOf(page, "Chat replay");
  await expect(chat.getByRole("listitem")).toHaveText([/Moderatormia: good morning$/, /bo5 €$/]);
  await chat.getByLabel("Show").selectOption({ label: "Paid messages" });
  await expect(chat.getByRole("listitem")).toHaveText([/bo5 €$/]);
  await chat.getByLabel("Show").selectOption({ label: "Chat only" });
  await expect(chat.getByRole("listitem")).toHaveText([/mia: good morning$/]);

  // a twin by its name, which the extension reads
  await stubChannels(page);
  await page.goto("/channel?name=twinned");
  await page.getByText("Chat", { exact: true }).click();
  const twin = page.getByLabel("Same streams on Demo (simulcast)");
  await twin.fill("Anna");
  await saveRules(page);
  await page.reload();
  await expect(twin).toHaveValue("demo:anna");
  // each is linked to its own page, also where the extension names one
  const user = { display_name: "Anna", profile_image_url: "", url: "https://demo.example/user/anna" };
  await page.route("**/api/live?*", (route) => route.fulfill({ json: { login: "demo:anna", live: false, stream: null, user } }));
  await page.goto("/channel?name=demo:anna");
  const header = page.locator("section").first();
  await expect(header.getByRole("link", { name: "demo.example/user/anna" })).toHaveAttribute("href", user.url);
  await expect(header.getByRole("link", { name: "twitch.tv/twinned" })).toHaveAttribute("href", "https://www.twitch.tv/twinned");
  await page.goto("/channel?name=twinned");

  await page.request.delete("/api/extensions/demo");
  await page.reload();
  await page.getByText("Chat", { exact: true }).click();
  await expect(twin).toHaveCount(0);
  await page.getByLabel("Same streams on Kick (simulcast)").fill("twinned");
  await saveRules(page);
  const rules = await (await page.request.get("/api/channels/twinned/rules")).json();
  expect(rules.twins.toSorted()).toEqual(["demo:anna", "kick:twinned"]);
  await page.goto(`/watch?id=${id}&t=2`);
  await expect(chat.getByRole("listitem")).toHaveCount(2);
  shop.close();
});

test("an update that waits is marked until it is installed, and can be left to Tapedeck", async ({ page, errors }) => {
  const shop = await catalog();
  shop.publish("1.0.0");
  await page.request.post("/api/extensions/catalogs", { data: { address: shop.address } });
  await page.request.post("/api/extensions", { data: { catalog: shop.address, id: "demo" } });
  shop.publish("1.1.0");
  // what the daily look notes
  setSetting("extension_found_demo", "1.1.0");
  const main = page.getByRole("navigation", { name: "Main" });
  const mark = main.getByRole("link", { name: "Settings" }).getByRole("img", { name: "Extension update available" });
  await page.goto("/");
  await expect(mark).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(mark).toBeVisible();
  await main.getByRole("link", { name: "Settings" }).click();
  const section = page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: /^Extensions/ });
  await expect(section).toContainText("Update available: Demo 1.1.0");
  await section.click();

  const own = panelOf(page, "Installed").getByRole("switch", { name: "Update automatically: Demo" });
  await expect(own).not.toBeChecked();
  await expect(own).toHaveAccessibleDescription(/trusts whoever runs its catalog with every future version/);
  await own.click();
  await expect(own).toBeChecked();
  await page.reload();
  await expect(own).toBeChecked();

  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect(section).toContainText("Update available: Demo 1.1.0");
  await panelOf(page, "Installed").getByRole("button", { name: "Update to 1.1.0" }).click();
  await expect(page.getByText("Demo updated to 1.1.0")).toBeVisible();
  await expect(mark).toHaveCount(0);
  await expect(section).not.toContainText("Update available");
  await expect(own).toBeChecked();
  await own.click();
  await expect(own).not.toBeChecked();

  // a viewer couldn't do anything about one
  setSetting("extension_found_demo", "1.2.0");
  await page.goto("/");
  await expect(mark).toBeVisible();
  // not the menu of a recording called "Recorded …"
  const record = page.getByRole("button", { name: /^Record\b/ });
  await expect(record.first()).toBeVisible();
  await meAs(page, { role: "viewer" });
  await page.reload();
  await expect(main.getByRole("link", { name: "Settings" })).toBeVisible();
  await expect(record).toHaveCount(0);
  await expect(mark).toHaveCount(0);
  expect(errors).toEqual([]);
  shop.close();
});

test("what updating automatically means is said once, for all extensions", async ({ page }) => {
  const [listed, gone] = ["https://github.com/anna/extensions", "https://github.com/bea/extensions"];
  const own = (id: string, name: string, catalog: string) => ({ id, name, version: "1.0.0", catalog, auto_update: false, problem: null, settings: [] });
  const installed = [own("one", "One", listed), own("two", "Two", listed), own("three", "Three", gone)];
  await answerWith(page, "**/api/extensions", { catalogs: [listed], installed });
  await answer(page, shelf(listed, "Anna's"));
  await page.goto("/settings?section=extensions");
  const panel = panelOf(page, "Installed");
  await expect(panel.getByText("trusts whoever runs its catalog", { exact: false })).toHaveCount(1);
  await expect(panel.getByRole("switch")).toHaveCount(2);
  for (const name of ["One", "Two"])
    await expect(panel.getByRole("switch", { name: `Update automatically: ${name}` })).toHaveAccessibleDescription(/trusts whoever runs its catalog/);
});

test("a catalog that can't be read says why, and the others still work", async ({ page }) => {
  const [good, bad, empty] = ["https://github.com/anna/extensions", "https://github.com/bea/extensions", "https://cat.example/catalog.json"];
  await answerWith(page, "**/api/extensions", { catalogs: ["https://slow.example/catalog.json", good, bad, empty] });
  await answer(
    page,
    shelf(good, "Anna's", { extensions: [offer("one", "One"), offer("two", "Two", { version: null, refused: "Not available for this system" })] }),
    shelf(bad, null, { error: "The server answered 404 Not Found" }),
    shelf(empty, "Empty one"),
  );
  await page.goto("/settings?section=extensions");
  const available = panelOf(page, "Available");
  await expect(available.getByRole("listitem").filter({ hasText: "One" }).getByRole("button", { name: "Install" })).toBeVisible();
  const two = available.getByRole("listitem").filter({ hasText: "Two" });
  await expect(two.getByText("Not available for this system")).toBeVisible();
  await expect(two.getByRole("button")).toHaveCount(0);

  const row = (address: string) => panelOf(page, "Catalogs").getByRole("listitem").filter({ hasText: address.replace("https://", "") });
  await expect(row(good).getByText("2 extensions · Not signed")).toBeVisible();
  await expect(row(bad).getByText("The server answered 404 Not Found")).toBeVisible();
  await expect(row(empty).getByText("This catalog has no extensions yet.")).toBeVisible();
});

test("an address that is no catalog isn't added", async ({ page }) => {
  await page.goto("/settings?section=extensions");
  const catalogs = panelOf(page, "Catalogs");
  const address = catalogs.getByRole("textbox", { name: "Address of the catalog" });
  for (const [text, why] of [
    ["ftp://cat.example/catalog.json", "Enter the address of a GitHub repository"],
    ["http://127.0.0.1:9/catalog.json", "Can't load it"],
    ["https://github.com/ferrichrome/tapedeck-extensions/", "This catalog is on the list already."],
    // where it was before it moved
    ["https://github.com/Mindus1/tapedeck-extensions/", "This catalog is on the list already."],
  ]) {
    await address.fill(text);
    await catalogs.getByRole("button", { name: "Add", exact: true }).click();
    await expect(catalogs.getByRole("alert").getByText(why, { exact: false })).toBeVisible();
    await expect(catalogs.getByRole("button", { name: "Add catalog" })).toHaveCount(0);
  }
  await expect(catalogs.getByRole("listitem")).toHaveCount(1);
});

test("what is added is what the field says, whenever the catalog answers", async ({ page }) => {
  let answerNow = () => {};
  await page.route("**/api/extensions/available", async (route) => {
    const { address } = route.request().postDataJSON();
    if (address.endsWith("/slow")) await new Promise<void>((done) => (answerNow = done));
    await route.fulfill({ json: shelf(address, address.endsWith("/slow") ? "The slow one" : "The other one") });
  });
  await page.goto("/settings?section=extensions");
  const catalogs = panelOf(page, "Catalogs");
  const address = catalogs.getByRole("textbox", { name: "Address of the catalog" });
  const add = catalogs.getByRole("button", { name: "Add", exact: true });
  await address.fill("https://github.com/anna/slow");
  await add.click();
  await address.fill("https://github.com/bea/other");
  answerNow();
  await add.click();
  const found = catalogs.getByRole("group", { name: "The other one" });
  await expect(found.getByText("github.com/bea/other")).toBeVisible();
  await expect(page.getByText("The slow one")).toHaveCount(0);
});

test("channels without their service lead to the extensions", async ({ page }) => {
  await stubChannels(page, schedule("zx:anna", "anna", 0), schedule("zx:bea", "bea", 0), schedule("vexa", "Vexa", 0));
  const text = "2 channels belong to a service that isn't installed";
  await page.goto("/channels");
  await expect(page.getByRole("alert").getByText(text)).toBeVisible();
  await page.getByRole("link", { name: "Open extensions" }).click();
  await expect(page.getByRole("heading", { name: "Extensions", level: 2 })).toBeVisible();
  // the section's own state, and the overview's
  await expect(page.locator("header").getByText(text)).toBeVisible();
  await page.goto("/settings");
  await expect(page.getByRole("list").getByRole("link", { name: text, description: text })).toHaveAttribute("href", /section=extensions$/);
  await page.goto("/channel?name=zx:anna");
  await expect(page.getByRole("link", { name: "Open extensions" })).toBeVisible();
});
