// The color a name has in the chat, in each theme. A color the platform sent (Twitch, Kick) is kept as far as it stays
// readable; a name without one (YouTube, a Twitch user who never picked one) gets one of PALETTE by the number the server
// gives its author (`slot`: in the order people first wrote), so the first people of a recording all differ.
import { fromLch, readable } from "./accent.ts";

// what a name is drawn on: the chat panel, a found message under the pointer, and the rows of Super Chats, memberships
// and gifts (the tokens surface, raised, ok-soft, warn-soft and accent-soft of globals.css; a unit test keeps them the same)
export const CHAT_BACKGROUNDS = {
  light: ["#ffffff", "#f4f4f5", "#d1fae5", "#fef3c7", "#ede9fe"],
  dark: ["#111113", "#1c1c20", "#0c2a22", "#2a2009", "#221b33"],
};

// 24 hues at even steps around OKLCH's circle, neighbors in two lightnesses. Lightness and chroma are set per theme so
// that each keeps 4.5:1 on the chat's backgrounds as it is: moved afterwards, neighbors would run together (a unit test
// checks both).
const HUES = 24;
const TONES = { light: { l: [0.5, 0.44], c: 0.15 }, dark: { l: [0.8, 0.7], c: 0.14 } };
const tones = ({ l, c }: { l: number[]; c: number }) =>
  Array.from({ length: HUES }, (_, i) => fromLch({ l: l[i % 2], c, h: (i * 2 * Math.PI) / HUES }));
export const PALETTE = { light: tones(TONES.light), dark: tones(TONES.dark) };

// one person to the next 7 hues (105°) on, 7 and 24 sharing no factor: the first few are far apart, and all 24 come
// before one repeats
export const paletteIndex = (slot: number) => (slot * 7) % HUES;

type NameColor = { light: string; dark: string };

// FNV-1a: where the server gave no number, the same name in the same recording still lands on the same color
function hash(text: string) {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193);
  return h >>> 0;
}

// a chat has few colors and many lines: each sent one is worked out once
const sent = new Map<string, NameColor>();

// a color from outside (#rrggbb) as it can be seen in each theme; an extension's mark has its color through here, too
export function inBothThemes(color: string): NameColor {
  const hex = color.toLowerCase();
  let both = sent.get(hex);
  if (!both) {
    both = { light: readable(hex, CHAT_BACKGROUNDS.light, 4.5), dark: readable(hex, CHAT_BACKGROUNDS.dark, 4.5) };
    sent.set(hex, both);
  }
  return both;
}

export function nameColor(color: string, user: string, recording: number, slot?: number): NameColor {
  if (/^#[0-9a-f]{6}$/i.test(color)) return inBothThemes(color);
  const i = paletteIndex(slot ?? hash(`${recording}:${user.toLowerCase()}`));
  return { light: PALETTE.light[i], dark: PALETTE.dark[i] };
}
