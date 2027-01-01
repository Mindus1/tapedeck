// Checks the website without a browser: every text has its German, every file it asks for is there,
// and its docker run command is the one in the README and the installation guide.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { runInNewContext } from "node:vm";

const root = new URL("public/", import.meta.url);
const read = (name) => readFileSync(new URL(name, root), "utf8");
const page = read("index.html");
const german = runInNewContext(`(${read("language.js").match(/const DE = (\{[\s\S]*?\n {2}\});/)[1]})`);
const wrong = [];

const used = new Set([...page.matchAll(/data-ta?="([^"]+)"/g)].map((m) => m[1]));
for (const key of used) if (!german[key]) wrong.push(`No German for "${key}"`);
for (const key of Object.keys(german)) if (!used.has(key)) wrong.push(`German for "${key}", which isn't on the page`);

const all = ["index.html", ...readdirSync(root).filter((name) => /\.(js|css)$/.test(name))].map(read).join("\n");
const files = [...all.matchAll(/(?<![\w/])(assets\/[\w-]+\.\w+)/g), ...page.matchAll(/(?:src|href)="([\w-]+\.(?:js|css))"/g)].map(
  (m) => m[1],
);
for (const file of new Set(files)) if (!existsSync(new URL(file, root))) wrong.push(`${file} is missing`);
for (const [, id] of page.matchAll(/href="#([\w-]+)"/g)) if (!page.includes(`id="${id}"`)) wrong.push(`Nothing has the id "${id}"`);

// Docker before 23 takes no relative folder after -v.
const command = page.match(/id="cmd">([^<]+)</)[1];
if (/ -v "?\./.test(command)) wrong.push("The docker run command has a relative folder");
for (const name of ["README.md", "docs/installation.md"])
  if (!readFileSync(new URL(`../${name}`, import.meta.url), "utf8").split(/\r?\n/).includes(command)) wrong.push(`${name} has another docker run command`);

for (const text of wrong) console.error(text);
if (wrong.length) process.exit(1);
console.log(`${used.size} texts in two languages, ${new Set(files).size} files, all there`);
