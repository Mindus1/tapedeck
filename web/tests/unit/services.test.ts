import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";
import {
  can,
  channelUrl,
  channelUrlText,
  chatPlatform,
  heldText,
  isSiteAddress,
  platformOf,
  qualitiesOf,
  serviceName,
  setServices,
  textIn,
  twinInput,
  twinText,
} from "../../app/_lib/services.ts";
import { BUILT_IN, DEMO } from "./service-list.ts";

beforeEach(() => setServices(BUILT_IN));

test("only another site's address is one to ask the recording tools about", () => {
  // the same table as the server's `sites::platform_of`: what the dialog asks about, the server doesn't refuse
  const hosts = new URL("../../../backend/tests/fixtures/sites/hosts.json", import.meta.url);
  for (const [address, platform] of JSON.parse(readFileSync(hosts, "utf8")) as [string, string | null][])
    assert.equal(isSiteAddress(address), platform === null, address);
  for (const text of ["example.tv/news", "vexaplays", "https://", ""]) assert.ok(!isSiteAddress(text), text);
});

test("tells the services apart and links their channels", () => {
  assert.deepEqual([platformOf("vexaplays"), platformOf("yt:UCSJ4gkVC6NrvII8umztf0Ow")], ["twitch", "youtube"]);
  assert.deepEqual([channelUrl("vexaplays"), channelUrlText("vexaplays", "VexaPlays")], ["https://www.twitch.tv/vexaplays", "twitch.tv/vexaplays"]);
  assert.equal(channelUrl("yt:UCSJ4gkVC6NrvII8umztf0Ow"), "https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow");
  assert.equal(channelUrlText("yt:UCSJ4gkVC6NrvII8umztf0Ow", "@LofiGirl"), "youtube.com/@LofiGirl");
  assert.equal(channelUrlText("yt:UCSJ4gkVC6NrvII8umztf0Ow", ""), "youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow");
  assert.deepEqual([platformOf("kick:xqc"), channelUrl("kick:xqc"), channelUrlText("kick:xqc", "xQc")], ["kick", "https://kick.com/xqc", "kick.com/xqc"]);
  assert.deepEqual([undefined, "yt", "kick", "dm"].map(chatPlatform), ["twitch", "youtube", "kick", "missing"]); // a chat line's source
  // another site links to the address the server keeps for it, and nowhere without one
  const address = "https://example.tv/news?ch=2";
  assert.deepEqual([platformOf("web:example.tv-news"), channelUrl("web:example.tv-news", address)], ["other", address]);
  assert.equal(channelUrlText("web:example.tv-news", "Example News", address), "example.tv/news?ch=2");
  assert.equal(channelUrlText("web:example.tv-news", "Example News", "https://www.example.tv/news/"), "www.example.tv/news/"); // as it was added
  assert.deepEqual([channelUrl("web:example.tv-news"), channelUrl("web:example.tv-news", null)], [null, null]);
});

test("a service that is added is known by its keys and addresses, one that isn't installed by neither", () => {
  assert.deepEqual([platformOf("dm:a"), channelUrl("dm:a"), channelUrlText("dm:a", "A")], ["missing", null, ""]);
  assert.ok(isSiteAddress("https://www.demo.example/a"));
  assert.deepEqual([can("missing", "chat"), can("missing", "vods"), can("missing", "categories"), qualitiesOf("missing")], [false, false, true, ["best"]]);

  setServices([...BUILT_IN, DEMO]);
  assert.equal(chatPlatform("dm"), "demo");
  assert.deepEqual([platformOf("dm:a"), channelUrl("dm:a"), channelUrlText("dm:a", "A")], ["demo", "https://demo.example/a/", "demo.example/a"]);
  // the page the extension names for a channel comes before the manifest's pattern, which it may leave out
  const page = "https://www.demo.example/user/a/";
  assert.deepEqual([channelUrl("dm:a", page), channelUrlText("dm:a", "A", page)], [page, "demo.example/user/a"]);
  assert.ok(!isSiteAddress("https://www.demo.example/a") && isSiteAddress("https://notdemo.example/a"));
  assert.deepEqual([can("demo", "chat"), can("demo", "categories"), qualitiesOf("demo")], [false, false, ["best", "720p", "worst"]]);
  setServices([...BUILT_IN, { ...DEMO, channel_url: null }]);
  assert.deepEqual([channelUrl("dm:a"), channelUrl("dm:a", page)], [null, page]);
});

test("reads a simulcast twin's field as a channel on that platform, and shows a saved one so that it's read back", () => {
  setServices([...BUILT_IN, DEMO]);
  assert.deepEqual(
    [twinInput("kick", " xqc "), twinInput("youtube", "LofiGirl"), twinInput("twitch", "vexa"), twinInput("kick", "kick.com/xqc"), twinInput("demo", "Anna")],
    ["kick:xqc", "@LofiGirl", "vexa", "kick.com/xqc", "dm:Anna"],
  );
  assert.deepEqual(["vexa", "kick:xqc", "dm:anna"].map(twinText), ["twitch.tv/vexa", "kick.com/xqc", "dm:anna"]);
  // its service was removed: it stays as it is
  setServices(BUILT_IN);
  assert.equal(twinInput("dm:anna", twinText("dm:anna")), "dm:anna");
});

test("names services in the reader's language where the name isn't a brand", () => {
  setServices([...BUILT_IN, DEMO]);
  const t = (text: string) => `[${text}]`;
  assert.deepEqual(["twitch", "demo", "other", "missing"].map((id) => serviceName(id, t)), ["Twitch", "Demo", "[Other sites]", "[Not installed]"]);
});

test("shows an extension's texts in the reader's language, else in English", () => {
  const both = { en: "On a break", de: "In der Pause" };
  assert.deepEqual([textIn(both, "de"), textIn(both, "en-GB"), textIn("Pause", "en-GB")], ["In der Pause", "On a break", "Pause"]);
  assert.deepEqual([textIn({ en: "Break" }, "de"), textIn({ fr: "Pause" }, "de"), textIn({}, "de")], ["Break", "Pause", ""]);
  setServices([...BUILT_IN, { ...DEMO, held: { break: both } }]);
  assert.equal(heldText("break", "dm:a", "de"), "In der Pause");
  assert.deepEqual([heldText("lunch", "dm:a", "de"), heldText("break", "vexa", "de")], [undefined, undefined]);
});
