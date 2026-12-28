// How a viewer arranged the Now page (GET /now/layout): its sections in order and the hidden ones. The server keeps
// what it was sent; this puts it in order against the sections there are now.
import type { NowLayout } from "./api";

export const NOW_SECTIONS = ["recording", "next", "continue", "recent"] as const;
export type NowSection = (typeof NOW_SECTIONS)[number];

const known = (name: string): name is NowSection => (NOW_SECTIONS as readonly string[]).includes(name);

// a name another version left is dropped, a section the viewer hasn't placed yet goes last
export function arrange(layout: NowLayout | null): { order: NowSection[]; hidden: NowSection[] } {
  const order = [...new Set(layout?.order.filter(known))];
  return {
    order: [...order, ...NOW_SECTIONS.filter((s) => !order.includes(s))],
    hidden: NOW_SECTIONS.filter((s) => layout?.hidden.includes(s)),
  };
}

// the order with `section` one place up (-1) or down (1); at either end it stays
export function move(order: NowSection[], section: NowSection, by: -1 | 1): NowSection[] {
  const from = order.indexOf(section);
  const to = from + by;
  if (to < 0 || to >= order.length) return order;
  const moved = [...order];
  [moved[from], moved[to]] = [moved[to], moved[from]];
  return moved;
}
