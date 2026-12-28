// What takes the focus and Tab reaches; whether it can right now (shown, not behind a dialog) shows when it is tried.
const STOPS = ":is(a[href], button, input, select, textarea, summary, [tabindex]):not([tabindex='-1'], :disabled)";

function take(el: HTMLElement) {
  el.focus();
  return document.activeElement === el;
}

// Focuses the page's content itself, for the skip link and what has nothing better to go to. It takes the focus only for
// that: a <main tabindex> would take it with every click beside a control, and Tab would start from its top.
export function focusMain() {
  const main = document.querySelector("main");
  if (!main) return;
  main.tabIndex = -1;
  main.focus();
  main.addEventListener("blur", () => main.removeAttribute("tabindex"), { once: true });
}

const nameOf = (el: Element) => el.getAttribute("aria-label") ?? el.textContent;

// The first (or from the end the last) stop in or after `node` among its siblings that takes the focus.
function takeFrom(node: Node | null, side: "nextSibling" | "previousSibling") {
  for (let n = node; n; n = n[side]) {
    if (!(n instanceof HTMLElement)) continue;
    const stops = [...n.querySelectorAll<HTMLElement>(STOPS)];
    if (n.matches(STOPS)) stops.unshift(n);
    if ((side === "nextSibling" ? stops : stops.reverse()).some(take)) return true;
  }
  return false;
}

// Deleting a row, closing a form or saving one that is built anew takes the focused control out of the page, and the
// focus falls to the page's top: the keyboard starts over and a screen reader says nothing. What is nearest takes it
// instead: what came in its place (the same button there, if it has one), the next thing in its list, the one before, or
// else what had the focus last. Only for the keyboard's focus, which shows: after a tap nobody looks for it, and a field
// that took it would open a phone's keyboard.
export function keepFocus() {
  let last: HTMLElement | null = null;
  let page = "";
  // what had it before, a few stops back: a bar or a toast goes with all of its buttons
  let trail: HTMLElement[] = [];
  const onFocus = (e: FocusEvent) => {
    const target = e.target as HTMLElement;
    last = target.matches(":focus-visible") ? target : null;
    page = location.pathname;
    trail = [target, ...trail.slice(0, 9)];
  };
  const onPointer = () => (last = null);
  // a key shows the focus where a click or a script had put it, which no event tells
  const onKey = () => {
    const focused = document.activeElement;
    if (last || !(focused instanceof HTMLElement) || focused === document.body) return;
    last = focused;
    page = location.pathname;
  };

  const observer = new MutationObserver((records) => {
    // nearly every change of the page ends here
    if (!last || (last.isConnected && !last.matches(":disabled"))) return;
    const lost = last;
    last = null;
    // a dialog that goes gives the focus back to what opened it; opened by a link, to nothing
    if (lost.closest("dialog")?.isConnected === false) return;
    // something took it on purpose
    if (document.activeElement !== document.body && document.activeElement !== lost) return;
    if (page !== location.pathname) return focusMain();

    // where it was: its place among what is around the outermost of what went with it
    let parent: Element | null = lost.parentElement;
    let before: Node | null = lost.previousSibling;
    if (!lost.isConnected) {
      let gone: Node = lost;
      for (const r of records) {
        if (![...r.removedNodes].some((n) => n.contains(gone))) continue;
        [parent, before, gone] = [r.target as Element, r.previousSibling, r.target];
      }
    }
    if (before?.parentNode !== parent) before = null;
    let after: Node | null = before ? before.nextSibling : (parent?.firstChild ?? null);

    const came = records.flatMap((r) => [...r.addedNodes]);
    if (after instanceof HTMLElement && came.includes(after)) {
      const same = [...after.querySelectorAll<HTMLElement>(lost.tagName)].find((el) => nameOf(el) && nameOf(el) === nameOf(lost));
      if (same && take(same)) return;
    }
    // beside what hangs on the page itself (the toasts, a dialog) nothing is near
    const near = () => parent !== document.body && (takeFrom(after, "nextSibling") || takeFrom(before, "previousSibling"));
    if (near() || trail.some((el) => el.isConnected && !el.matches(":disabled") && take(el))) return;
    // not out of a dialog or a menu, nor from the content into the navigation
    while (parent && !parent.matches("body, main, dialog, [popover], #toasts")) {
      [before, after, parent] = [parent.previousSibling, parent.nextSibling, parent.parentElement];
      if (near()) return;
    }
    if (parent?.matches("main, #toasts")) focusMain();
  });

  document.addEventListener("focusin", onFocus);
  document.addEventListener("pointerdown", onPointer, true);
  document.addEventListener("keydown", onKey, true);
  observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["disabled"] });
  return () => {
    document.removeEventListener("focusin", onFocus);
    document.removeEventListener("pointerdown", onPointer, true);
    document.removeEventListener("keydown", onKey, true);
    observer.disconnect();
  };
}
