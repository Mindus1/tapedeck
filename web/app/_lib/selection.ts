// Picking several items of a list (recordings, channels) to act on all of them.

// The items picked after a click on `key`: it is picked or let go; with Shift (`range`), everything from the item
// clicked before (`anchor`) to it is picked, as long as both are shown.
export function toggled<K>(selected: ReadonlySet<K>, shown: readonly K[], key: K, anchor: K | null, range: boolean): Set<K> {
  const next = new Set(selected);
  const [from, to] = [anchor == null ? -1 : shown.indexOf(anchor), shown.indexOf(key)];
  if (range && from >= 0 && to >= 0) {
    for (const k of shown.slice(Math.min(from, to), Math.max(from, to) + 1)) next.add(k);
    return next;
  }
  if (!next.delete(key)) next.add(key);
  return next;
}

// What stays picked of `selected` when the list shows `shown`: a filter or a reload drops what it no longer has.
export const kept = <K>(selected: ReadonlySet<K>, shown: readonly K[]) => new Set(shown.filter((k) => selected.has(k)));
