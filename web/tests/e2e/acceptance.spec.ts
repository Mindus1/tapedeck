// Acceptance tests: what a user sets out to do, start to finish (`pnpm test:e2e --grep @acceptance`).
// They start first (files start in name order), so the first one meets a fresh install.
import { expect, seedRecording, test } from "./fixtures";

test("a new user connects Twitch and gets to recording a first channel @acceptance", async ({ page }) => {
  await page.goto("/");
  const setup = page.locator("section", { has: page.getByRole("heading", { name: "Get started" }) });
  await expect(setup).toBeVisible();
  await setup.getByRole("textbox", { name: "Client ID" }).fill("abcdefghijklmnopqrstuvwxyz0123");
  await setup.getByRole("textbox", { name: "Client Secret" }).fill("test-secret-not-real");
  await setup.getByRole("button", { name: "Connect" }).click();
  await expect(page.getByText("Twitch connected")).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Services connected" })).toBeVisible();
  // step 1 is done: its form goes, step 2 is left
  await expect(setup.getByRole("textbox", { name: "Client ID" })).toBeHidden();
  await setup.getByRole("button", { name: "Record a channel" }).click();
  await expect(page.getByRole("dialog", { name: "Record a channel" })).toBeVisible();
});

test("an admin protects the app with a password @acceptance", async ({ page, visitor }) => {
  await page.goto("/settings?section=access");
  await page.getByRole("textbox", { name: "Admin password" }).fill("correct horse battery");
  await page.getByRole("button", { name: "Set password" }).click();
  await expect(page.getByText("Login turned on")).toBeVisible();

  // another device has to log in
  const other = await visitor.newPage();
  const asked = other.waitForResponse("**/library");
  await other.goto("/library");
  // the server says so, before the browser has any of the app to show
  expect((await asked).status()).toBe(303);
  await expect(other).toHaveURL(/\/login/);
  await other.getByLabel("Password").fill("wrong horse");
  await other.getByRole("button", { name: "Log in" }).click();
  await expect(other.getByText(/wrong/i)).toBeVisible();
  await other.getByLabel("Password").fill("correct horse battery");
  await other.getByRole("button", { name: "Log in" }).click();
  await expect(other).toHaveURL(/\/library/);

  // a link on another site leaves the cookie out, so it leads to the login page, which knows better
  await other.goto("/login?next=%2Fcalendar");
  await expect(other).toHaveURL(/\/calendar$/);
  await expect(other.getByRole("heading", { name: "Calendar", level: 1 })).toBeVisible();
});

test("a viewer replays a simulcast with both chats @acceptance", async ({ page }) => {
  const id = seedRecording({
    login: "yt:UCSJ4gkVC6NrvII8umztf0Ow",
    name: "@LofiGirl",
    title: "Simulcast night",
    chat: [
      { at: 0, user: "moss_beard", text: "hi from twitch" },
      { at: 0, user: "@viewer1", text: "hi from youtube", src: "yt" },
      { at: 0, user: "@patron", text: "keep it up", src: "yt", kind: "superchat", amount: "CA$10.00" },
    ],
  });
  await page.goto(`/watch?id=${id}`);
  const chat = page.locator("section", { has: page.getByRole("heading", { name: "Chat replay" }) });
  await expect(chat.getByText("hi from twitch")).toBeVisible();
  await expect(chat.getByText("hi from youtube")).toBeVisible();
  await chat.getByLabel("Show").selectOption("youtube");
  await expect(chat.getByText("hi from twitch")).toBeHidden();
  await chat.getByLabel("Show").selectOption("paid");
  await expect(chat.getByText("CA$10.00")).toBeVisible();
  await expect(chat.getByText("hi from youtube")).toBeHidden();
});
