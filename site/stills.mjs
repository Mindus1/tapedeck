// Makes the pictures in public/assets from the scene in public/scene.js: `node site/stills.mjs`, or only some of them by
// name, as in `node site/stills.mjs night strip`. Needs the packages and the browser of web/ (`pnpm install`, and
// `pnpm exec playwright install --only-shell chromium`).
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const { chromium } = createRequire(new URL("../web/package.json", import.meta.url))("@playwright/test");
const site = new URL("public/", import.meta.url);
const browser = await chromium.launch({ args: ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"] });
const page = await browser.newPage();
const font = readFileSync(new URL("assets/geist.woff2", site)).toString("base64");
await page.setContent(`<style>@font-face{font-family:Geist;src:url(data:font/woff2;base64,${font});font-weight:100 900}</style>`);
await page.evaluate(() => document.fonts.load("600 20px Geist"));
await page.addScriptTag({ path: new URL("scene.js", site).pathname });

const stills = await page.evaluate((only) => {
  // the other recordings in the library: colors in the order of Bay.names, then what differs from the bay at night
  const look = (colors, rest) => ({
    ...Object.fromEntries(colors.split(" ").map((c, i) => [Bay.names[i], Bay.rgb(c)])),
    moony: 0,
    lamp: 0,
    aurora: 0,
    boat: [0, 0, 0],
    ...rest,
  });
  const LOOKS = {
    boss: look("#0c0b2c #4a2f83 #c77ab8 #1a1240 #1d1142 #ff9ac0 #d48ad0", {
      sun: [-0.15, 0.62],
      sunny: 0.55,
      starry: 0.7,
      cloudy: 0.5,
      water: 0,
      seed: 7,
    }),
    fishing: look("#1c5a63 #7fae95 #f3e3a5 #1f4a48 #173a33 #ffe9a0 #f4f0cf", {
      sun: [0.25, 0.66],
      sunny: 0.9,
      starry: 0,
      cloudy: 0.8,
      boat: [-0.3, 0.25, 0.14],
      water: 1,
      seed: 13,
    }),
    stage: look("#3a0f2b #b4432f #ffb44d #3b1424 #34101f #ffc35a #ffb070", {
      sun: [0.1, 0.6],
      sunny: 1,
      starry: 0,
      cloudy: 0.45,
      water: 0,
      seed: 21,
    }),
    rainy: look("#1b2431 #47566a #a59a98 #18222e #16202b #d8c0a0 #8d98a8", {
      sun: [0.3, 0.55],
      sunny: 0.25,
      starry: 0,
      cloudy: 1,
      lamp: 1,
      water: 1,
      seed: 5,
    }),
    radio: look("#123a5c #4f9fb5 #d9efe0 #1b5066 #123448 #fff0c0 #eaf7ef", {
      sun: [-0.3, 0.7],
      sunny: 0.8,
      starry: 0,
      cloudy: 0.9,
      water: 0,
      seed: 33,
    }),
  };
  const canvas = (width, height) => Object.assign(document.createElement("canvas"), { width, height });
  // drawn at twice the size, then made smaller, for smooth edges
  const shot = (w, h, t, look = null, pan = 0, lift = 0) => {
    const big = canvas(w * 2, h * 2),
      small = canvas(w, h),
      bay = new Bay(big, { keep: true }),
      to = small.getContext("2d");
    if (look?.word) bay.write("Tapedeck", (s) => `600 ${s}px Geist`);
    Object.assign(bay, { t, look, pan, lift }).draw(t * 50);
    to.imageSmoothingQuality = "high";
    to.drawImage(big, 0, 0, w, h);
    bay.gl.getExtension("WEBGL_lose_context").loseContext();
    return small;
  };
  const sheet = (w, h, across, count, draw) => {
    const all = canvas(w * across, h * Math.ceil(count / across)),
      to = all.getContext("2d");
    for (let i = 0; i < count; i++) to.drawImage(draw((i + 0.5) / count), w * (i % across), h * Math.floor(i / across));
    return all;
  };
  const STILLS = {
    "night.webp": () => shot(1600, 900, 0, { word: [0, 0.475, 1.46, 1] }),
    "night-tall.webp": () => shot(390, 844, 0, { word: [0.36, 0.755, 0.43, 1], moon: [0.37, 0.925], boat: [0.34, 0.215, 0.155] }, 0.36),
    "morning.webp": () => shot(1600, 900, 1),
    "share.jpg": () => shot(1200, 630, 0, { word: [0, 0.475, 1.5, 1] }),
    "phone.webp": () => shot(390, 844, 0.62, null, 0.04),
    "frames.webp": () => sheet(320, 180, 6, 24, (t) => shot(320, 180, t)),
    "strip.webp": () => sheet(380, 420, 10, 10, (t) => shot(380, 420, t, null, 0.34 - 0.47 * t)),
    "rec-bay.webp": () => shot(640, 360, 1),
    ...Object.fromEntries(Object.entries(LOOKS).map(([name, look]) => [`rec-${name}.webp`, () => shot(640, 360, 0.5, look)])),
  };
  return Object.entries(STILLS)
    .filter(([name]) => !only.length || only.includes(name.split(".")[0]))
    .map(([name, make]) => [name, make().toDataURL(name.endsWith("jpg") ? "image/jpeg" : "image/webp", 0.82)]);
}, process.argv.slice(2));
await browser.close();
for (const [name, url] of stills) {
  const bytes = Buffer.from(url.split(",")[1], "base64");
  writeFileSync(new URL(`assets/${name}`, site), bytes);
  console.log(name, bytes.length);
}
