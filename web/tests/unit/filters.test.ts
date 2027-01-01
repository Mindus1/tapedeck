// What a page's address says about its search and filters. Run by Node itself: `pnpm test`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { knownIn, LIBRARY_RESET, libraryFilter, libraryFilters, queryWith, STATUSES, statusParam, watchedAs } from "../../app/_lib/filters.ts";

const filter = (query: string) => libraryFilter(new URLSearchParams(query));
const SERVICES = ["twitch", "youtube", "kick", "other"];

test("a library address restores its search and filters", () => {
  assert.deepEqual(filter("q=valheim&status=done&starred=true&gone=true&trash=true&watched=started&category=Elden+Ring"), {
    q: "valheim",
    status: ["done"],
    starred: true,
    gone: true,
    trash: true,
    watched: "started",
    category: "Elden Ring",
  });
  assert.deepEqual(filter(""), { q: "", status: STATUSES, starred: false, gone: false, trash: false, watched: null, category: "" });
  assert.deepEqual(filter("status=failed,recording").status, ["recording", "failed"]);
  assert.deepEqual(filter("status=none").status, []);
  assert.deepEqual(knownIn("kick,twitch", SERVICES), ["twitch", "kick"]);
  assert.deepEqual(knownIn("other,web", SERVICES), ["other"]); // other sites are "other", never their keys' prefix
  assert.deepEqual(knownIn(null, SERVICES), []);
});

test("the Library counts what differs from the plain view, the search and the trash apart", () => {
  const active = (query: string, hidden = 0) => libraryFilters(new URLSearchParams(query), hidden);
  for (const query of ["", "trash=true", "q=x"]) assert.equal(active(query), 0, query);
  for (const query of ["status=done", "starred=true", "gone=true", "watched=no", "category=Chess"]) assert.equal(active(query), 1, query);
  assert.equal(active("", 2), 1);
  assert.equal(active("starred=true&watched=no", 1), 3);
  // resetting leaves the plain address, or the trash it was in
  const all = "q=x&status=done&starred=true&gone=true&watched=yes&category=Chess&hidden=kick";
  assert.equal(queryWith(new URLSearchParams(all), LIBRARY_RESET), "");
  assert.equal(queryWith(new URLSearchParams(`${all}&trash=true`), LIBRARY_RESET), "?trash=true");
});

test("values an address shouldn't have fall back to the default", () => {
  // statuses are the known ones (a list without one shows none), and a switch is on only for exactly `true`
  assert.deepEqual(filter("status=%27%3B+DROP+TABLE+history--&starred=1&gone=TRUE&trash=yes&watched=__proto__"), {
    q: "",
    status: [],
    starred: false,
    gone: false,
    trash: false,
    watched: null,
    category: "",
  });
  assert.equal(filter("watched=yes,no").watched, null);
  assert.deepEqual(filter("status=done%00,failed,__proto__").status, ["failed"]);
  assert.deepEqual(knownIn("kick,../,<script>,\0,youtube,kick,__proto__", SERVICES), ["youtube", "kick"]);
  // a search is only ever text to look for, whatever it holds
  const hostile = `<script>alert(1)</script> ../../etc "x" ' OR 1=1--`;
  assert.equal(filter(`q=${encodeURIComponent(hostile)}`).q, hostile);
});

test("a recording counts as watched, started or not watched as the server says", () => {
  const h = (position: number | null, watched_at: number | null) => ({ position, watched_at });
  assert.equal(watchedAs(h(900, 50), "yes"), true);
  assert.equal(watchedAs(h(300, null), "started"), true);
  assert.equal(watchedAs(h(30, null), "started"), false); // the first minute doesn't count, as in Continue watching
  assert.equal(watchedAs(h(900, 50), "started"), false);
  assert.equal(watchedAs(h(300, null), "no"), true);
  assert.equal(watchedAs(h(null, null), "no"), true);
  assert.equal(watchedAs(h(900, 50), "no"), false);
});

test("only what differs from the default goes into the address", () => {
  const query = (from: string, changes: Record<string, string | null>) => queryWith(new URLSearchParams(from), changes);
  assert.equal(query("", { starred: "true" }), "?starred=true");
  assert.equal(query("starred=true&q=boss", { starred: null }), "?q=boss");
  assert.equal(query("q=boss", { q: "" }), "");
  assert.equal(query("", { q: null }), "");
  // all statuses are the default, and none needs a value of its own
  assert.equal(statusParam(STATUSES), null);
  assert.equal(statusParam(["done", "failed"]), "done,failed");
  assert.equal(statusParam([]), "none");
  // a value can't add a parameter or change the path
  assert.equal(query("", { q: "a&b=c ../?x#y" }), "?q=a%26b%3Dc+..%2F%3Fx%23y");
});
