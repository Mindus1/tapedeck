// The German dictionary against the sources, read as text: every t("…") has its German, every German entry is used.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { serverText } from "../../app/_lib/format.ts";

const app = new URL("../../app/", import.meta.url);
// a checkout on Windows has \r\n
const read = (path: string) => readFileSync(new URL(path, app), "utf8").replaceAll("\r\n", "\n");
const sources = readdirSync(app, { recursive: true, encoding: "utf8" })
  .map((path) => path.replaceAll("\\", "/"))
  .filter((path) => /\.tsx?$/.test(path) && path !== "_lib/i18n.ts")
  .map(read);

// Comments are matched too, so that quotes inside them don't start a string.
const TOKEN = /\/\/[^\n]*|\/\*[\s\S]*?\*\/|"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`/g;
const unquote = (literal: string): string =>
  JSON.parse(`"${literal.slice(1, -1).replace(/\\(['`])/g, "$1").replace(/(?<!\\)"/g, '\\"').replace(/\n/g, "\\n")}"`);

// String literals with whether they are the first argument of t(); a template with ${…} isn't literal text, but its
// placeholders hold code.
function literals(source: string): { text: string; translated: boolean }[] {
  return [...source.matchAll(TOKEN)]
    .filter(([token]) => !token.startsWith("/"))
    .flatMap(({ 0: token, index }) =>
      token.startsWith("`") && token.includes("${")
        ? literals(token.slice(1, -1))
        : [{ text: unquote(token), translated: /\bt\(\s*$/.test(source.slice(Math.max(0, index - 40), index)) }],
    );
}

const i18n = read("_lib/i18n.ts");
const dictionary = i18n.slice(i18n.indexOf("const de"), i18n.lastIndexOf("};"));
const de = [...dictionary.matchAll(/^\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[A-Za-z_$][\w$]*)\s*:/gm)].map(([, key]) =>
  /^["']/.test(key) ? unquote(key) : key,
);
const found = sources.flatMap(literals);

test("every t() text has a German translation", () => {
  const keys = new Set(de);
  assert.deepEqual([...new Set(found.filter((l) => l.translated && !keys.has(l.text)).map((l) => l.text))], []);
});

test("every German translation is used", () => {
  const used = new Set(found.map((l) => l.text));
  assert.deepEqual(de.filter((key) => !used.has(key)), []);
});

const format = read("_lib/format.ts");
const start = format.indexOf("const SERVER_TEXTS = [");
const serverTexts = literals(format.slice(start, format.indexOf("];", start))).map((l) => l.text);

test("every server text shown translated has a German translation", () => {
  const keys = new Set(de);
  assert.deepEqual(serverTexts.filter((text) => !keys.has(text)), []);
});

test("a server text is taken for itself, not for a wider one before it", () => {
  const taken = (text: string) => serverText(text.replace(/\{(\w+)\}/g, "some $1"), (template) => template);
  assert.deepEqual(serverTexts.filter((text) => taken(text) !== text), []);
});
