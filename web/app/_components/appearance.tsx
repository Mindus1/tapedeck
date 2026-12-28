import { useCallback, useRef, useState, useSyncExternalStore } from "react";
import { ACCENT_VARS, accentVars, parseColor } from "../_lib/accent";
import { api, type NowLayout } from "../_lib/api";
import { setLang, useLangChoice, useT } from "../_lib/i18n";
import { arrange, move, type NowSection } from "../_lib/now-layout";
import { useLive } from "../_lib/use-live";
import { useActions } from "./actions";
import { ChevronIcon } from "./icons";
import { button, Card, field, Notice, Row, rows, Segmented, Skeleton, Toggle } from "./ui";

type Theme = "system" | "light" | "dark";

// Theme and language belong to this browser, the Now page's layout to the viewer; they apply at once.
export function AppearanceSection() {
  const { t } = useT();
  const theme = useSyncExternalStore<Theme>(
    onThemeChange,
    () => (document.documentElement.dataset.theme as Theme | undefined) ?? "system",
    () => "system",
  );
  const lang = useLangChoice() ?? "auto";
  const recorded = useRecordedLength();
  const boost = useBoostAllowed();
  const letters = useLetterKeys();
  return (
    <Card>
      <div className={rows}>
        <Row id="theme" group label={t("Theme")} hint={t("Saved in this browser.")}>
          <Segmented
            label={t("Theme")}
            className="grid w-full auto-cols-fr grid-flow-col @xl:w-88"
            value={theme}
            options={[
              ["system", t("System")],
              ["light", t("Light")],
              ["dark", t("Dark")],
            ]}
            onChange={applyTheme}
          />
        </Row>
        <AccentRow />
        <Row id="language" group label={t("Language")} hint={t("Saved in this browser.")}>
          <Segmented
            label={t("Language")}
            className="grid w-full auto-cols-fr grid-flow-col @xl:w-88"
            value={lang}
            options={[
              ["auto", t("Automatic")],
              ["en", "English"],
              ["de", "Deutsch"],
            ]}
            onChange={(l) => setLang(l === "auto" ? null : l)}
          />
        </Row>
        <Row id="length" group label={t("Length shown")} hint={t("The video leaves out gaps that couldn't be filled. Saved in this browser.")}>
          <Segmented
            label={t("Length shown")}
            className="grid w-full auto-cols-fr grid-flow-col @xl:w-88"
            value={recorded ? "recorded" : "stream"}
            options={[
              ["stream", t("Stream")],
              ["recorded", t("Video")],
            ]}
            onChange={(l) => lengthShown.write(l === "recorded" ? l : "")}
          />
        </Row>
        <Row
          id="volume_boost"
          label={t("Allow volume above 100%")}
          hint={t("Above 100% the sound can fall slightly behind the picture. Saved in this browser.")}
        >
          <Toggle checked={boost} onChange={boostAllowed.set} />
        </Row>
        <Row
          id="player_keys"
          label={t("Letter and number shortcuts in the player")}
          hint={t("Such as Space, F and M, anywhere on its page. Off, the arrow keys and Esc still work. Saved in this browser.")}
        >
          <Toggle checked={letters} onChange={letterKeys.set} />
        </Row>
        <NowLayoutRow />
      </div>
    </Card>
  );
}

// The Now page's sections, each moved up or down and shown or hidden: buttons rather than dragging, which a keyboard
// and a touch screen do badly. Saved on the server, for the viewer, with each change.
function NowLayoutRow() {
  const { t } = useT();
  const { act } = useActions();
  const [layout, setLayout] = useState<NowLayout | null>(null);
  // the last change sent, and how many aren't through yet
  const sent = useRef<Promise<unknown>>(Promise.resolve());
  const open = useRef(0);
  const load = useCallback(async () => {
    const saved = await api<NowLayout>("/now/layout");
    // a change on its way is newer
    if (open.current === 0) setLayout(saved);
  }, []);
  const error = useLive(load, ["layout"]);
  const { order, hidden } = arrange(layout);
  const names: Record<NowSection, string> = {
    recording: t("Recording now"),
    next: t("Up next and activity"),
    continue: t("Continue watching"),
    recent: t("Recently recorded"),
  };
  const save = (next: { order: NowSection[]; hidden: NowSection[] }) => {
    setLayout(next);
    open.current++;
    // one after the other: of two at once, the older could get there last and stay
    const saving = sent.current.then(() => api("/now/layout", "PUT", next)).finally(() => open.current--);
    sent.current = saving.catch(() => {});
    // a layout the server didn't take goes back to the one it has
    act(() =>
      saving.catch(async (e) => {
        await load();
        throw e;
      }),
    );
  };
  return (
    <Row id="now_layout" wide group label={t("Now page")} hint={t("The order of its sections and which ones show. Saved on the server: the same in every browser.")}>
      {layout ? (
        <ol className={`${rows} rounded-xl border border-border @xl:w-120`}>
          {order.map((section, i) => (
            <li key={section} className="flex items-center gap-2 px-3 py-2">
              <span className={`mr-auto text-sm ${hidden.includes(section) ? "text-muted" : ""}`}>{names[section]}</span>
              <button
                type="button"
                className={button.smallIcon}
                disabled={i === 0}
                aria-label={t("Move {name} up", { name: names[section] })}
                onClick={() => save({ order: move(order, section, -1), hidden })}
              >
                <ChevronIcon className="size-3.5 -rotate-90" />
              </button>
              <button
                type="button"
                className={button.smallIcon}
                disabled={i === order.length - 1}
                aria-label={t("Move {name} down", { name: names[section] })}
                onClick={() => save({ order: move(order, section, 1), hidden })}
              >
                <ChevronIcon className="size-3.5 rotate-90" />
              </button>
              <span className="ml-2 flex">
                <Toggle
                  checked={!hidden.includes(section)}
                  label={t("Show {name}", { name: names[section] })}
                  onChange={(shown) => save({ order, hidden: shown ? hidden.filter((h) => h !== section) : [...hidden, section] })}
                />
              </span>
            </li>
          ))}
        </ol>
      ) : error ? (
        <Notice text={error} />
      ) : (
        <Skeleton className="h-43 w-full rounded-xl @xl:w-120" />
      )}
    </Row>
  );
}

const VIOLET = "#7c3aed";

// The accent: a swatch for the browser's picker and a field for a hex or RGB value, which applies once it reads as one.
function AccentRow() {
  const { t } = useT();
  const stored = useSyncExternalStore(accentStore.subscribe, accentStore.read, () => "");
  const pick = storedPick(stored);
  // the field while it is typed in, before it reads as a color
  const [typed, setTyped] = useState<string | null>(null);
  return (
    <Row
      id="accent"
      group
      label={t("Accent color")}
      hint={
        <>
          {t("Saved in this browser.")} {pick && accentVars(pick).adjusted && t("Adjusted so text on it stays readable.")}{" "}
          {t("Red and green also mark errors and success.")}
        </>
      }
    >
      <div className="flex w-full items-center gap-2 @xl:w-88">
        <input
          type="color"
          aria-label={t("Pick a color")}
          value={pick ?? VIOLET}
          onChange={(e) => {
            setTyped(null);
            applyAccent(e.target.value);
          }}
          className="h-9.5 w-12 shrink-0 cursor-pointer rounded-lg border border-border bg-surface p-1"
        />
        <input
          aria-label={t("Hex or RGB value")}
          spellCheck={false}
          value={typed ?? pick ?? VIOLET}
          onChange={(e) => {
            setTyped(e.target.value);
            const color = parseColor(e.target.value);
            if (color) applyAccent(color);
          }}
          onBlur={() => setTyped(null)}
          className={`${field} min-w-0 font-mono`}
        />
        {pick && (
          <button
            type="button"
            className={button.secondary}
            onClick={() => {
              setTyped(null);
              applyAccent(null);
            }}
          >
            {t("Reset")}
          </button>
        )}
      </div>
    </Row>
  );
}

function storedPick(stored: string) {
  try {
    return parseColor(JSON.parse(stored).pick ?? "");
  } catch {
    return null;
  }
}

function applyAccent(pick: string | null) {
  const style = document.documentElement.style;
  for (const name of ACCENT_VARS) style.removeProperty(name);
  if (!pick || pick === VIOLET) return accentStore.write("");
  const { vars } = accentVars(pick);
  for (const [name, value] of Object.entries(vars)) style.setProperty(name, value);
  accentStore.write(JSON.stringify({ pick, vars }));
}

// The theme lives on <html data-theme> and in this browser's storage; layout.tsx applies it before the first paint.
function applyTheme(t: Theme) {
  try {
    if (t === "system") localStorage.removeItem("theme");
    else localStorage.setItem("theme", t);
  } catch {} // storage blocked: the pick lasts for this page only
  if (t === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = t;
  document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')!.content = t === "system" ? "light dark" : t;
  window.dispatchEvent(new Event("themechange"));
}

// What useSyncExternalStore subscribes with: the window event this file sends when a pick changes.
export const listen = (event: string) => (onChange: () => void) => {
  window.addEventListener(event, onChange);
  return () => window.removeEventListener(event, onChange);
};

// A text in this browser's storage, for useSyncExternalStore; with storage blocked it lasts for this page.
export function storedText(key: string, event: string) {
  let copy: string | null = null;
  const read = () => {
    if (copy == null) {
      try {
        copy = localStorage.getItem(key) ?? "";
      } catch {
        copy = "";
      }
    }
    return copy;
  };
  const write = (text: string) => {
    copy = text;
    try {
      if (text) localStorage.setItem(key, text);
      else localStorage.removeItem(key);
    } catch {}
    window.dispatchEvent(new Event(event));
  };
  return { read, write, subscribe: listen(event) };
}
// The services the Library has switched off, which its statistics follow: stored as what is hidden, so a service added
// later starts shown.
export const libraryHidden = storedText("library_hidden", "libraryfilter");
const onThemeChange = listen("themechange");
const lengthShown = storedText("length", "lengthchange");
// {"pick": "#rrggbb", "vars": {…}} as applyAccent stores it; layout.tsx sets the vars before the first paint
const accentStore = storedText("accent", "accentchange");

// Whether lengths leave out what the video misses, in this browser's storage like the theme.
export const useRecordedLength = () => useSyncExternalStore(lengthShown.subscribe, lengthShown.read, () => "") === "recorded";

// A switch in this browser's storage, on unless turned off. A player open in another tab hears of a change through the
// storage event.
function storedSwitch(key: string) {
  const event = `${key}change`;
  const subscribe = (onChange: () => void) => {
    const here = listen(event)(onChange);
    const elsewhere = listen("storage")(onChange);
    return () => {
      here();
      elsewhere();
    };
  };
  const read = () => {
    try {
      return localStorage.getItem(key) !== "off";
    } catch {
      return true;
    }
  };
  const set = (on: boolean) => {
    try {
      if (on) localStorage.removeItem(key);
      else localStorage.setItem(key, "off");
    } catch {} // storage blocked: the switch stays on
    window.dispatchEvent(new Event(event));
  };
  return { subscribe, read, set };
}

// Whether the player may go above 100%.
const boostAllowed = storedSwitch("volume_boost");
export const useBoostAllowed = () => useSyncExternalStore(boostAllowed.subscribe, boostAllowed.read, () => true);

// Whether the player's shortcuts take keys that also type something. Speech input types into the page, and a key is
// easily hit by accident, so WCAG 2.1.4 wants a way to turn those off; the others stay, as they are how a keyboard seeks.
const letterKeys = storedSwitch("player_keys");
export const useLetterKeys = () => useSyncExternalStore(letterKeys.subscribe, letterKeys.read, () => true);
