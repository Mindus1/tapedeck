import { type ReactNode, useEffect, useRef, useState } from "react";
import { serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { kept, toggled } from "../_lib/selection";
import { useActions } from "./actions";
import { CheckIcon } from "./icons";
import { Bar, button, checkbox, ConfirmButton, ProgressText, reveal, touch } from "./ui";

// What an item's checkbox needs from the list's selection (`useSelection().box`).
export type Selectable = { checked: boolean; active: boolean; onToggle: (range: boolean) => void };

// Several items of a list picked to act on all of them (admins). Only what the list shows stays picked; Escape lets
// all go, unless it closes a dialog or a menu first.
export function useSelection<K>(shown: readonly K[]) {
  const [picked, setPicked] = useState<ReadonlySet<K>>(new Set());
  const [anchor, setAnchor] = useState<K | null>(null);
  const selected = kept(picked, shown);
  const active = selected.size > 0;
  // all of it hidden (a filter, a reload): it is let go while rendering, so it doesn't come back with the filter
  if (!active && picked.size > 0) setPicked(new Set());
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      // Escape in a text field is the field's (a search box clears itself), in a dialog or menu theirs
      const typing = e.target instanceof HTMLTextAreaElement || (e.target instanceof HTMLInputElement && e.target.type !== "checkbox");
      if (e.key !== "Escape" || typing || document.querySelector("dialog[open], :popover-open")) return;
      setPicked(new Set());
      setAnchor(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active]);
  const toggle = (key: K, range: boolean) => {
    setPicked(toggled(selected, shown, key, anchor, range));
    setAnchor(key);
  };
  return {
    selected,
    active,
    toggle,
    box: (key: K): Selectable => ({ checked: selected.has(key), active, onToggle: (range) => toggle(key, range) }),
    all: () => setPicked(new Set(shown)),
    clear: () => {
      setPicked(new Set());
      setAnchor(null);
    },
  };
}

// An item's checkbox: shown on hover or focus, while something is picked, and always where there is no hover. `onPicture`
// draws it as a chip like the marks beside it there, light or dark with the theme, with a faint check until it is ticked. Its border
// is for a card without a picture, whose ground has the chip's color.
export function SelectBox({
  checked,
  label,
  active,
  onToggle,
  onPicture,
  className = "",
}: Selectable & { label: string; onPicture?: boolean; className?: string }) {
  return (
    // a label, so a tap beside the box (and on a touch screen, around it) still ticks it
    <label className={`flex shrink-0 items-center justify-center transition-opacity ${touch} ${active || checked ? "" : reveal} ${className}`}>
      {/* a checkbox's change comes from its click, which says whether Shift was down; Shift's press would select the
          page's text up to it */}
      <input
        type="checkbox"
        aria-label={label}
        checked={checked}
        onMouseDown={(e) => e.shiftKey && e.preventDefault()}
        onChange={(e) => onToggle((e.nativeEvent as MouseEvent).shiftKey)}
        // high contrast drops the fills that tell ticked from not: there it is the system's own
        className={onPicture ? "peer size-5 appearance-none rounded-md border border-border-strong bg-raised checked:border-accent checked:bg-accent forced-colors:appearance-auto" : checkbox}
      />
      {onPicture && <CheckIcon className="pointer-events-none absolute text-muted peer-hover:text-fg peer-checked:text-white peer-checked:peer-hover:text-white forced-colors:hidden" />}
    </label>
  );
}

// What can be done to each of several items, and whether it fits one: those it doesn't fit are left out.
// One that opens a dialog about all of them (`open`) leaves them picked.
type EachAction<T> = {
  label: string;
  applies: (item: T) => boolean;
  run: (item: T) => Promise<unknown>;
  danger?: boolean | "undoable"; // red; asks once for all of them, unless it can be undone
  warning?: string; // what the asking button says before the second click
  undo?: (item: T) => Promise<unknown>; // one Undo for all it did
};
export type BatchAction<T> = EachAction<T> | { label: string; applies: (item: T) => boolean; open: (items: T[]) => void };

// The bar under a list while items are picked: how many, the actions that fit at least one, and how far one is. An
// action runs the items one after another and says how many it did, left out or couldn't do.
export function SelectionBar<T>({
  items,
  total,
  actions,
  onAll,
  onClear,
  children,
}: {
  items: T[];
  total: number;
  actions: BatchAction<T>[];
  onAll: () => void;
  onClear: () => void;
  children?: ReactNode;
}) {
  const { act, toast } = useActions();
  const { t } = useT();
  const [running, setRunning] = useState<{ label: string; done: number; total: number } | null>(null);
  // a second click before the first one's state shows (a double click) runs nothing
  const busy = useRef(false);
  const run = (a: EachAction<T>) =>
    act(async () => {
      if (busy.current) return;
      busy.current = true;
      const fit = items.filter(a.applies);
      const done: T[] = [];
      let [failed, error] = [0, ""];
      try {
        for (const [i, item] of fit.entries()) {
          setRunning({ label: a.label, done: i, total: fit.length });
          try {
            await a.run(item);
            done.push(item);
          } catch (e) {
            failed += 1;
            error ||= (e as Error).message;
          }
        }
      } finally {
        busy.current = false;
        setRunning(null);
      }
      onClear();
      // what failed says so on its own, and what was done keeps its Undo
      if (failed) toast(false, t("{action}: {n} failed: {error}", { action: a.label, n: failed, error: serverText(error, t) }));
      if (done.length === 0) return;
      const left = items.length - fit.length;
      const text = left
        ? t("{action}: {n} done, {left} left out", { action: a.label, n: done.length, left })
        : t("{action}: {n} done", { action: a.label, n: done.length });
      const undo = a.undo;
      return undo ? { text, undo: () => Promise.all(done.map(undo)) } : text;
    });
  return (
    <Bar label={t("Selection")} text={items.length > 0 || running ? t("{n} selected", { n: items.length }) : null}>
      {running ? (
        <ProgressText role="status" value={running.done / Math.max(1, running.total)}>
          {t("{action}: {done} of {total}", { action: running.label, done: running.done, total: running.total })}
        </ProgressText>
      ) : (
        <>
          {/* on a phone they scroll sideways in one row under the count, or they would cover the list: out to the bar's edges
              (-mx-4), and with room for the taps the buttons take around them (py-2.5) */}
          <div className="max-sm:order-last max-sm:-mx-4 max-sm:-my-2.5 max-sm:flex max-sm:w-[calc(100%+2rem)] max-sm:gap-3 max-sm:scroll-px-4 max-sm:overflow-x-auto max-sm:px-4 max-sm:py-2.5 max-sm:*:max-w-full max-sm:*:shrink-0 sm:contents">
            {items.length < total && (
              <button type="button" className={button.small} onClick={onAll}>
                {t("Select all {n} shown", { n: total })}
              </button>
            )}
            {actions
              .filter((a) => items.some(a.applies))
              .map((a) =>
                "open" in a ? (
                  <button key={a.label} type="button" className={button.small} onClick={() => a.open(items.filter(a.applies))}>
                    {a.label}
                  </button>
                ) : a.danger === true ? (
                  <ConfirmButton key={a.label} label={a.label} confirm={a.warning} onConfirm={() => run(a)} />
                ) : (
                  <button key={a.label} type="button" className={a.danger ? button.smallDanger : button.small} onClick={() => run(a)}>
                    {a.label}
                  </button>
                ),
              )}
            {children}
          </div>
          <button type="button" className={button.small} onClick={onClear}>
            {t("Clear")}
          </button>
        </>
      )}
    </Bar>
  );
}
