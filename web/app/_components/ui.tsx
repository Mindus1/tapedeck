import Link from "next/link";
import { type AriaAttributes, cloneElement, type ComponentProps, type FocusEvent, Fragment, isValidElement, type KeyboardEvent, type ReactNode, type SubmitEvent, useEffect, useEffectEvent, useId, useLayoutEffect, useRef, useState } from "react";
import type { HistoryStatus, Service } from "../_lib/api";
import { channelHref, serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { platformOf, serviceName } from "../_lib/services";
import { ChevronIcon, CloseIcon, ExternalIcon, FilterIcon, MoreIcon, PlatformIcon, SearchIcon, VideoIcon } from "./icons";

// The shared pieces of the design system (docs/design.md): a page uses these instead of writing their classes out.

const control = "rounded-lg border border-border bg-surface outline-none transition-colors focus:border-accent";
export const field = `${control} w-full px-3 py-2 text-sm`;
export const checkbox = "size-4 shrink-0 accent-accent";

// On a touch screen a control smaller than a fingertip takes taps on an unseen 44 px around it (its ::after), so a
// finger doesn't miss it for what is under it. `touch` is a square around its middle, for a control that stands
// alone; `touchTall` only grows up and down, for those that sit side by side. Both make the control `relative`: one
// placed `absolute` gets a wrapper that is, or it falls back into the flow.
const coarse = "relative pointer-coarse:after:absolute";
export const touch = `${coarse} pointer-coarse:after:top-1/2 pointer-coarse:after:left-1/2 pointer-coarse:after:size-11 pointer-coarse:after:-translate-1/2`;
const touchTall = `${coarse} pointer-coarse:after:inset-x-0 pointer-coarse:after:top-1/2 pointer-coarse:after:h-11 pointer-coarse:after:-translate-y-1/2`;

// Buttons, and links that look like them, give a little when pressed. While the action they started runs (aria-busy)
// they stay as they look, with a spinner over the label (see Busy); disabled is half strength.
const buttonBase =
  "inline-flex items-center justify-center gap-2 rounded-lg font-medium transition-[color,background-color,border-color,scale] not-disabled:not-aria-busy:active:scale-96 disabled:cursor-not-allowed disabled:not-aria-busy:opacity-50 aria-busy:cursor-progress";
// A leading icon sits 2 px further out: its glyph is inset in its box, so that side would look wider than the other.
// :first-child skips text, so an icon-only button must not use these (it has its own square ones below).
const lead = "[&>svg:first-child]:-ml-0.5 [&>[data-label]>svg:first-child]:-ml-0.5";
// aria-pressed: a button that toggles a filter or a choice on
const raised =
  "border border-border bg-raised text-fg hover:border-border-strong aria-pressed:border-accent aria-pressed:bg-accent-soft aria-pressed:text-accent-text";
export const button = {
  primary: `${buttonBase} ${lead} border border-transparent bg-accent px-3 py-2 text-sm text-white hover:bg-accent-hover`,
  secondary: `${buttonBase} ${lead} ${raised} px-3 py-2 text-sm`,
  // row actions in the lists
  small: `${buttonBase} ${lead} ${raised} ${touchTall} px-2.5 py-1 text-xs`,
  smallDanger: `${buttonBase} ${lead} ${touchTall} border border-transparent bg-danger-soft px-2.5 py-1 text-xs text-danger hover:border-danger`,
  // a dialog's destructive answer, beside its secondary Cancel
  danger: `${buttonBase} ${lead} border border-transparent bg-danger-soft px-3 py-2 text-sm text-danger hover:border-danger`,
  // icon only: square, as tall as a secondary or small button beside it
  secondaryIcon: `${buttonBase} ${raised} size-9.5`,
  smallIcon: `${buttonBase} ${raised} ${touchTall} size-6.5`,
  // icon only, without a frame (a row's "⋯")
  icon: `${buttonBase} ${touch} size-8 text-muted hover:bg-raised hover:text-fg`,
};

// A card's frame; lists and cards that aren't a Card use it too.
export const panel = "rounded-2xl border border-border bg-surface";
// A box inside a card: a form that opens in place, help, a log.
export const inset = "rounded-lg bg-raised p-3";
// What floats over the page without a backdrop: menus, tooltips. Anchored menus add `menu` (globals.css).
export const floating = "rounded-xl border border-border bg-surface text-fg shadow-pop";
// A <dialog>; each adds its own width, padding and margin. The backdrop sets it apart, so it has no shadow.
// Toasts that come while it is open stand after its last child, which `space-y-*` would then give a margin
const dialog = "rounded-2xl border border-border bg-surface text-fg backdrop:bg-black/60 [&>:has(+#toasts)]:mb-0";
// Among other text (a paragraph's) its color alone wouldn't tell it from the words around it.
export const link = "text-accent-text hover:underline in-[p]:underline";
// A picture's edge, so a dark frame doesn't run into a dark surface: for pictures that stand on their own (a card's
// thumbnail has the card's border).
export const imageEdge = "outline-1 -outline-offset-1 outline-image-edge";
// A control that belongs to one item of a list (inside a `group`): shown on hover or focus, and always where there is
// no hover.
export const reveal = "opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 [@media(hover:none)]:opacity-100";
// the words a search found, in the text it found them in
export const marked = "rounded bg-accent-soft px-0.5 text-accent-text";
// small headings over a group (a dialog's sections, a field's label)
export const caption = "text-xs font-medium text-muted";
// Chips over a picture or the video: dark, whatever is behind them. Each is 20 px tall, like a badge.
export const overlay = "bg-black/75 text-white";
// the hairlines between a list's rows
export const rows = "divide-y divide-border";

export const badge = "inline-flex items-center rounded-md px-2 py-0.5 text-xs font-medium";
export const statusStyle: Record<HistoryStatus, string> = {
  recording: "bg-live text-white",
  processing: "bg-warn-soft text-warn",
  done: "bg-ok-soft text-ok",
  failed: "bg-danger-soft text-danger",
};

export function Card({ title, extra, children }: { title?: string; extra?: ReactNode; children: ReactNode }) {
  return (
    <section className={`@container ${panel} p-5`}>
      {/* Title stays top-left; extras sit on the same row at the right and wrap there if narrow. */}
      {(title || extra) && (
        <div className="mb-4 flex items-start justify-between gap-3 last:mb-0">
          {title && <h2 className="shrink-0 text-base leading-8 font-medium">{title}</h2>}
          {extra && <div className="ml-auto flex min-h-8 flex-wrap items-center justify-end gap-2">{extra}</div>}
        </div>
      )}
      {children}
    </section>
  );
}

// A titled block of a page: heading with an optional count and extras on the right.
export function Section({
  title,
  extra,
  children,
}: {
  title: ReactNode;
  extra?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="space-y-3">
      <div className="flex min-h-8 flex-wrap items-center justify-between gap-3">
        <h2 className="flex items-center gap-2 text-base font-medium">{title}</h2>
        {extra && <div className="flex flex-wrap items-center gap-2">{extra}</div>}
      </div>
      {children}
    </section>
  );
}

// What the browser's tab and its history call the page; its name alone while the page's own isn't known yet.
export function useTitle(title: string | null) {
  useEffect(() => {
    document.title = title ? `${title} · Tapedeck` : "Tapedeck";
  }, [title]);
}

// As tall as a button, so a title lines up across pages whether buttons stand beside it or not. The browser's tab has it too.
export function PageTitle({ children, extra }: { children: string; extra?: ReactNode }) {
  useTitle(children);
  return (
    <header className="flex min-h-9.5 flex-wrap items-center gap-3">
      <h1 className="mr-auto text-2xl font-medium">{children}</h1>
      {extra}
    </header>
  );
}

// A number that sums something up, inside a <dl>: what it is, the number, and a line under it that puts it in
// proportion.
export function Stat({ label, value, title, hint }: { label: string; value: string; title?: string; hint?: string }) {
  return (
    <div>
      <dt className="text-xs text-muted">{label}</dt>
      <dd className="text-lg font-medium" title={title}>
        {value}
      </dd>
      {hint && <dd className="text-xs text-muted">{hint}</dd>}
    </div>
  );
}

export function Label({ text, children }: { text: string; children: ReactNode }) {
  return (
    <label className="block space-y-1.5">
      <span className={`block ${caption}`}>{text}</span>
      {children}
    </label>
  );
}

// What the settings search scrolls to and outlines for a moment (data-flash). The outline is always there, transparent,
// so it fades in and out instead of blinking.
export const flash =
  "scroll-mt-24 rounded-sm outline-2 outline-offset-4 outline-transparent transition-[outline-color] duration-300 data-[flash]:outline-accent";

// One setting: label and hint on the left, the control on the right, stacked where the card is narrow (its width counts, not
// the screen's, so the controls' own widths go by `@xl` too); `wide` puts the control under the label (paths, keys). `group` is for several controls that label themselves.
// The label is the control's name, the hint its description (a group's, the group's): with a hint, a control on its own is
// the row's only child and takes ARIA attributes. `id` lets the settings search scroll to it and outline it for a moment (data-flash).
export function Row({
  id,
  label,
  hint,
  wide,
  group,
  children,
}: {
  id?: string;
  label: string;
  hint?: ReactNode;
  wide?: boolean;
  group?: boolean;
  children: ReactNode;
}) {
  const labelId = useId();
  const hintId = useId();
  const Tag = group ? "div" : "label";
  // the <label> around it all would make the hint a part of the name
  const said = { "aria-labelledby": labelId, "aria-describedby": hint ? hintId : undefined };
  return (
    <Tag
      id={id}
      {...(group && { role: "group", ...said })}
      className={`flex flex-col gap-3 py-4 first:pt-0 last:pb-0 ${flash} ${
        wide ? "" : "@xl:flex-row @xl:items-center @xl:justify-between @xl:gap-8"
      }`}
    >
      <span className="block min-w-0">
        <span id={labelId} className="block text-sm font-medium">
          {label}
        </span>
        {hint && (
          <span id={hintId} className="mt-0.5 block text-xs text-pretty text-muted">
            {hint}
          </span>
        )}
      </span>
      <div className={`empty:hidden ${wide ? "" : "@xl:shrink-0"}`}>
        {!group && hint && isValidElement<AriaAttributes>(children) ? cloneElement(children, said) : children}
      </div>
    </Tag>
  );
}

export function Toggle({ checked, onChange, label, ...aria }: { checked: boolean; onChange: (checked: boolean) => void; label?: string } & AriaAttributes) {
  return (
    <button
      {...aria}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-6 w-10 shrink-0 items-center rounded-full transition-colors ${checked ? "bg-accent" : "bg-control"}`}
    >
      <span className={`size-5 rounded-full bg-white shadow-sm transition-transform ${checked ? "translate-x-4.5" : "translate-x-0.5"}`} />
    </button>
  );
}

// What rises at the foot of a page while something waits on the user (unsaved settings, recordings picked): `text` says what,
// null while nothing does. It is always in the page, so that screen readers hear its text come. `--bar` tells the
// stylesheet how much of the page it covers: the focus stays above it, and so do the toasts.
export function Bar({ text, label, children }: { text: string | null; label?: string; children: ReactNode }) {
  const own = useRef<HTMLDivElement>(null);
  const up = text != null;
  useLayoutEffect(() => {
    if (!up) return;
    const root = document.documentElement;
    const measure = () => root.style.setProperty("--bar", `${own.current!.offsetHeight}px`);
    measure();
    // it may have come up over what is being used
    document.querySelector(":focus-visible")?.scrollIntoView({ block: "nearest" });
    // its text wraps, and an armed button grows
    const resized = new ResizeObserver(measure);
    resized.observe(own.current!);
    return () => {
      resized.disconnect();
      root.style.removeProperty("--bar");
    };
  }, [up]);
  return (
    <div
      ref={own}
      role={up && label ? "region" : undefined}
      aria-label={up ? label : undefined}
      className={
        up
          ? "sticky bottom-20 z-20 mt-6 flex animate-rise flex-wrap items-center gap-3 rounded-xl border border-border-strong bg-surface px-4 py-3 shadow-pop md:bottom-4"
          : "sr-only"
      }
    >
      <p role="status" className="mr-auto text-sm text-fg-2">
        {text}
      </p>
      {up && children}
    </div>
  );
}

// The keys of a group of radio buttons drawn as buttons, as the browser's own have them: the arrows pick the next one, and Tab
// stops at the group once (each gives the picked one tabIndex 0, the others -1).
export function radioKeys(e: KeyboardEvent<HTMLElement>) {
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
  // Alt with an arrow goes back in the browser
  if (!step || e.altKey || e.ctrlKey || e.metaKey) return;
  e.preventDefault();
  const options = [...e.currentTarget.querySelectorAll<HTMLButtonElement>("[role=radio]:enabled")];
  const next = options.at((options.indexOf(e.target as HTMLButtonElement) + step) % options.length);
  next?.focus();
  next?.click();
}

// A row of mutually exclusive options; `unavailable` returns why an option can't be picked right now.
export function Segmented<V extends string>({
  label,
  value,
  options,
  onChange,
  unavailable,
  className = "inline-grid auto-cols-fr grid-flow-col",
}: {
  label: string;
  value: V;
  options: [V, string][];
  onChange: (v: V) => void;
  unavailable?: (v: V) => string | undefined;
  className?: string;
}) {
  // one that isn't among them (a speed set by a key) leaves Tab the first
  const stop = options.some(([v]) => v === value) ? value : options[0][0];
  return (
    <div role="radiogroup" aria-label={label} onKeyDown={radioKeys} className={`gap-1 rounded-xl bg-raised p-1 ${className}`}>
      {options.map(([v, text]) => {
        const why = unavailable?.(v);
        return (
          <button
            key={v}
            type="button"
            role="radio"
            aria-checked={value === v}
            tabIndex={v === stop ? 0 : -1}
            disabled={!!why}
            title={why}
            onClick={() => onChange(v)}
            // disabled: the full text color at half strength, not muted dimmed again
            className={`rounded-lg px-3 py-1.5 text-sm font-medium transition-colors disabled:cursor-not-allowed disabled:text-fg disabled:opacity-50 ${
              value === v ? "bg-surface text-fg shadow-sm ring-1 ring-control" : "text-muted hover:text-fg"
            }`}
          >
            {text}
          </button>
        );
      })}
    </div>
  );
}

// A write-only value: the server only tells whether one is saved. Replace types a new one; Remove (when
// the value may be removed) marks it to be cleared on save, with Undo until then. `readable`: what is typed can be read, as
// it is to be told to someone.
export function SecretField({
  label,
  saved,
  value,
  onChange,
  removed,
  onRemove,
  placeholder,
  readable,
}: {
  label: string;
  saved: boolean;
  value: string;
  onChange: (value: string) => void;
  removed?: boolean;
  onRemove?: (removed: boolean) => void;
  placeholder?: string;
  readable?: boolean;
}) {
  // only while the field is empty: from then on its text keeps it open, until that is saved or dropped
  const [replacing, setReplacing] = useState(false);
  const { t } = useT();
  if (removed)
    return (
      <span className="flex flex-wrap items-center gap-2 text-sm">
        <span className="text-danger">{t("Removed when you save")}</span>
        <button type="button" className={button.small} onClick={() => onRemove?.(false)}>
          {t("Undo")}
        </button>
      </span>
    );
  if (saved && !replacing && value === "")
    return (
      <span className="flex flex-wrap items-center gap-2">
        <span className={`${badge} bg-ok-soft text-ok`}>{t("Saved")}</span>
        <button type="button" className={button.small} aria-label={`${label}: ${t("Replace")}`} onClick={() => setReplacing(true)}>
          {t("Replace")}
        </button>
        {onRemove && (
          <button type="button" className={button.smallDanger} aria-label={`${label}: ${t("Remove")}`} onClick={() => onRemove(true)}>
            {t("Remove")}
          </button>
        )}
      </span>
    );
  return (
    <span className="flex gap-2">
      <input
        className={field}
        type={readable ? "text" : "password"}
        aria-label={label}
        autoComplete={readable ? "off" : "new-password"}
        autoFocus={replacing}
        placeholder={placeholder}
        value={value}
        onChange={(e) => {
          setReplacing(e.target.value === "");
          onChange(e.target.value);
        }}
      />
      {saved && (
        <button
          type="button"
          className={button.secondary}
          onClick={() => {
            onChange("");
            setReplacing(false);
          }}
        >
          {t("Cancel")}
        </button>
      )}
    </span>
  );
}

export type Tone = "ok" | "warn" | "danger" | "off";
const DOT: Record<Tone, string> = { ok: "bg-ok", warn: "bg-warn", danger: "bg-danger", off: "bg-control" };
// `label` where no text beside it says what it is about.
export const StatusDot = ({ tone, label }: { tone: Tone; label?: string }) => (
  <span role={label && "img"} aria-label={label} title={label} aria-hidden={!label} className={`size-2 shrink-0 rounded-full ${DOT[tone]}`} />
);
// A running recording; `pulse` only where it stands for what is being recorded right now.
export const LiveDot = ({ pulse }: { pulse?: boolean }) => (
  <span className={`size-2 shrink-0 rounded-full bg-live ${pulse ? "motion-safe:animate-pulse" : ""}`} aria-hidden />
);
// Settings edits that aren't saved: at a section of the settings and at Settings in the navigation.
export function UnsavedDot() {
  const { t } = useT();
  return <span role="img" aria-label={t("Unsaved changes")} title={t("Unsaved changes")} className="size-2 shrink-0 rounded-full bg-accent" />;
}

// A number with what it counts after it: a word, or a Select of units. All are the same width, so in a settings card their
// fields line up; a card narrower than that (320 px, a page at 400 % zoom) has them all take its own.
export function NumberWithUnit({ unit, "aria-describedby": hint, ...props }: { unit: ReactNode } & Omit<ComponentProps<"input">, "type" | "className">) {
  const id = useId();
  const word = typeof unit === "string";
  return (
    <span className="flex w-70 max-w-full shrink-0 items-center gap-2">
      <input {...props} type="number" aria-describedby={word ? `${id} ${hint ?? ""}` : hint} className={field} />
      <span className="w-36 shrink-0 text-sm @max-3xs:w-28">
        {word ? (
          <span id={id} className="text-muted">
            {unit}
          </span>
        ) : (
          unit
        )}
      </span>
    </span>
  );
}

// The arrows that show something is open, turning as it opens: a dropdown's points down and turns up, a
// disclosure's (in a <details className="group"> with `summary`) points right and turns down.
const turning = "transition-transform ease-out";
const dropdownArrow = `rotate-90 text-control ${turning}`;
export const disclosureArrow = `${turning} group-open:rotate-90`;
export const summary = "flex cursor-pointer list-none items-center [&::-webkit-details-marker]:hidden";

// A native select with the dropdown arrow, up while its list is open (a browser without `select:open` leaves it
// down). Its width goes in `className`; `small` is a list filter's, as tall as the small buttons beside it (26 px).
export function Select({ className = "w-full", small, ...props }: ComponentProps<"select"> & { small?: boolean }) {
  return (
    <span className={`relative inline-flex ${className}`}>
      {/* pr-9 keeps the text clear of the arrow; one too long for the field ends in an ellipsis there */}
      <select {...props} className={`peer ${control} w-full cursor-pointer appearance-none truncate pr-9 pl-3 disabled:cursor-not-allowed disabled:opacity-50 ${small ? "py-1 text-xs" : "py-2 text-sm"}`} />
      <ChevronIcon className={`pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 ${dropdownArrow} peer-open:-rotate-90`} />
    </span>
  );
}

// Dropdown for filtering a list; the first option is "show everything". As wide as a MultiFilter beside it; on a phone
// a little narrower, so two share a row and fill it.
export function Filter<T extends string>({
  label,
  value,
  options,
  onChange,
  small,
}: {
  label: string;
  value: T;
  options: [T, string][];
  onChange: (v: T) => void;
  small?: boolean;
}) {
  return (
    <Select small={small} aria-label={label} className={small ? "w-40" : "w-44 max-sm:w-40 max-sm:grow"} value={value} onChange={(e) => onChange(e.target.value as T)}>
      {options.map(([v, text]) => (
        <option key={v} value={v}>
          {text}
        </option>
      ))}
    </Select>
  );
}

// The services a list shows, as the Library and the channel list pick them: what is off is hidden.
export function ServiceFilter({
  services,
  off,
  onChange,
  small,
}: {
  services: Service[];
  off: string[];
  onChange: (off: string[]) => void;
  small?: boolean;
}) {
  const { t } = useT();
  const shown = services.length - off.length;
  return (
    <MultiFilter
      label={t("Shown services")}
      text={
        shown === services.length
          ? t("All services")
          : shown === 0
            ? t("No services")
            : t("{n} of {total} services", { n: shown, total: services.length })
      }
      options={services.map(({ id }) => [id, serviceName(id, t), <PlatformIcon key={id} platform={id} />])}
      off={off}
      onChange={onChange}
      small={small}
    />
  );
}

// A list's search with more filters than a phone has room for: there they fold behind a button that counts the active
// ones, wider screens show them all. Inside a PageTitle, in a row under the title and the page's other buttons, so none
// of those move as filters come and go.
export function FilterBar({ search, active, children }: { search: ReactNode; active: number; children: ReactNode }) {
  const { t } = useT();
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <div className="order-1 flex w-full flex-wrap items-center gap-2">
      {search}
      <button type="button" aria-expanded={open} aria-controls={id} className={`${button.secondary} sm:hidden`} onClick={() => setOpen(!open)}>
        <FilterIcon />
        {active > 0 ? t("Filters ({n})", { n: active }) : t("Filters")}
      </button>
      <div id={id} className={`flex w-full flex-wrap items-center gap-2 sm:contents ${open ? "animate-fade" : "max-sm:hidden"}`}>
        {children}
      </div>
    </div>
  );
}

// Shown while a list's filters leave something out; it puts them all back.
export function ResetFilters({ active, onReset, small }: { active: boolean; onReset: () => void; small?: boolean }) {
  const { t } = useT();
  if (!active) return null;
  return (
    <button type="button" className={small ? button.small : button.secondary} onClick={onReset}>
      {t("Reset filters")}
    </button>
  );
}

// Filter's sibling for several values at once: a dropdown of checkboxes, each option on or off (`off`: the hidden ones).
export function MultiFilter({
  label,
  text,
  options,
  off,
  onChange,
  small,
}: {
  label: string;
  text: string;
  options: [string, string, ReactNode?][]; // an icon before the name, if any
  off: string[];
  onChange: (off: string[]) => void;
  small?: boolean;
}) {
  const id = useId();
  const { t } = useT();
  const many = options.length > 8;
  return (
    <>
      {/* named by what it filters too, which the text alone doesn't say; its arrow sits where a Select's does */}
      <button
        type="button"
        popoverTarget={id}
        aria-label={`${label}: ${text}`}
        onBlur={closeOnLeave(id)}
        className={`${control} flex items-center justify-between gap-2 px-3 ${small ? "min-w-40 py-1 text-xs" : "min-w-44 py-2 text-sm max-sm:min-w-40 max-sm:grow"}`}
      >
        {text}
        <ChevronIcon className={`${dropdownArrow} [button:has(+:popover-open)>&]:-rotate-90`} />
      </button>
      {/* a handful of options is one short column; many (Activity's kinds) get two */}
      <div id={id} popover="auto" onBlur={closeOnLeave(id)} className={`menu max-h-[calc(100dvh-2rem)] max-w-[calc(100vw-2rem)] overflow-y-auto ${floating} p-3 ${many ? "w-[32rem]" : "w-56"}`}>
        <div className="mb-3 flex gap-2">
          <button type="button" className={button.small} onClick={() => onChange([])}>
            {t("All")}
          </button>
          <button type="button" className={button.small} onClick={() => onChange(options.map(([v]) => v))}>
            {t("None")}
          </button>
        </div>
        <div role="group" aria-label={label} className={`grid gap-x-4 gap-y-2 text-sm ${many ? "sm:grid-cols-2" : ""}`}>
          {options.map(([v, name, icon]) => (
            <label key={v} className="flex items-center gap-2 pointer-coarse:min-h-9">
              <input
                type="checkbox"
                className={checkbox}
                checked={!off.includes(v)}
                onChange={(e) => onChange(e.target.checked ? off.filter((o) => o !== v) : [...off, v])}
              />
              {icon}
              {name}
            </label>
          ))}
        </div>
      </div>
    </>
  );
}

export function Thumbnail({
  src,
  className = "w-32 rounded-md",
  children,
}: {
  src: string | null;
  className?: string;
  children?: ReactNode;
}) {
  // the same element on a new src keeps showing the old picture until the new one is there
  const [failed, setFailed] = useState<string | null>(null);
  return (
    <div className={`relative aspect-video shrink-0 overflow-hidden bg-raised ${className}`}>
      {/* behind the image: shows when there is none or it fails to load */}
      <VideoIcon className="absolute inset-0 m-auto size-6 text-border-strong" />
      {src && src !== failed && (
        <img src={src} alt="" loading="lazy" className="relative size-full object-cover" onError={() => setFailed(src)} />
      )}
      {children}
    </div>
  );
}

// Profile picture; the first letter shows when there is none or it fails to load. `live` adds a red ring; a channel
// that isn't on Twitch (`login`) gets its service's mark in the corner.
export function Avatar({
  src,
  name,
  login,
  live,
  className = "size-7 text-xs",
}: {
  src?: string | null;
  name: string;
  login?: string;
  live?: boolean;
  className?: string;
}) {
  return (
    <span
      className={`relative inline-flex shrink-0 items-center justify-center rounded-full bg-raised font-medium text-muted ${
        live ? "ring-2 ring-live ring-offset-2 ring-offset-surface" : ""
      } ${className}`}
    >
      {name.replace(/^@/, "").charAt(0).toUpperCase()}
      {src && (
        <img
          key={src}
          src={src}
          alt=""
          loading="lazy"
          className={`absolute inset-0 size-full rounded-full object-cover ${imageEdge}`}
          onError={(e) => (e.currentTarget.hidden = true)}
        />
      )}
      {login && platformOf(login) !== "twitch" && (
        // centered on the circle's edge at the bottom right (1 − 1/√2 of the radius in from the box's corner), so on a
        // large avatar too it sits on the picture, not off in the corner
        <span className="absolute top-[85.4%] left-[85.4%] -translate-1/2 rounded-full bg-surface p-px">
          <PlatformIcon platform={platformOf(login)} className="size-3.5" />
        </span>
      )}
    </span>
  );
}

export function LiveBadge() {
  const { t } = useT();
  return <span className={`${badge} bg-live text-white`}>{t("Live")}</span>;
}

export function Empty({ title, text, children }: { title?: ReactNode; text: string; children?: ReactNode }) {
  return (
    <div className="rounded-2xl border border-dashed border-border px-6 py-10 text-center">
      <div role="status">
        {title && <div className="font-medium">{title}</div>}
        <p className="mt-1 text-sm text-muted">{text}</p>
      </div>
      {children && <div className="mt-4 flex justify-center gap-2">{children}</div>}
    </div>
  );
}

// The service a channel is on, then one mark per simulcast twin whose chat is saved with its recordings ("Kick: xqc").
// A YouTube twin's key is a channel id, which names nobody: its mark says the service alone.
export function ServiceIcons({ login, twins = [] }: { login: string; twins?: string[] }) {
  const { t } = useT();
  return (
    <span className="flex shrink-0 items-center gap-1">
      {[login, ...twins].map((key) => {
        const platform = platformOf(key);
        const service = serviceName(platform, t);
        const label = key === login || platform === "youtube" ? service : `${service}: ${key.slice(key.indexOf(":") + 1)}`;
        return (
          <span key={key} role="img" aria-label={label} title={label} className="flex">
            <PlatformIcon platform={platform} className="size-3.5" />
          </span>
        );
      })}
    </span>
  );
}

export function ChannelLink({ login, name }: { login: string; name: string }) {
  return (
    <Link href={channelHref(login)} className="min-w-0 font-medium wrap-anywhere hover:text-accent-text">
      {name}
    </Link>
  );
}

export const WEBSITE = "https://ferrichrome.github.io/tapedeck/";

export function ExternalLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a href={href} target="_blank" rel="noreferrer" className={link}>
      {children}
      {/* inline, so a long link still wraps, but joined to its last word so it never ends up on a line alone; lowered
          so it sits on the text, not above it */}
      <span aria-hidden className="select-none">
        {"⁠"}
      </span>
      <ExternalIcon className="ml-1 inline size-3.5 align-[-0.125em]" />
    </a>
  );
}

// A key to press. `onAccent`: inside a primary button.
export function Kbd({ children, onAccent, className = "" }: { children: ReactNode; onAccent?: boolean; className?: string }) {
  // <kbd> is monospace by default; a key's name is a word, not code
  const look = onAccent ? "bg-black/20" : "border border-border bg-raised text-muted";
  return <kbd className={`rounded px-1.5 font-sans text-xs font-medium ${look} ${className}`}>{children}</kbd>;
}

// What is running and how far it is ("Deleting 12 of 48"), as a line of small text with its bar after it.
export function ProgressText({ value, className = "", children, ...props }: { value: number } & ComponentProps<"span">) {
  return (
    <span {...props} className={`inline-flex items-center gap-2 whitespace-nowrap text-xs text-muted ${className}`}>
      {children}
      <Progress value={value} />
    </span>
  );
}

// How far something is, 0 to 1; it fills by transform, so a change glides instead of jumping.
export function Progress({ value, className = "w-20", ...props }: { value: number; className?: string } & ComponentProps<"span">) {
  return (
    <span {...props} className={`block h-1.5 shrink-0 overflow-hidden rounded-full bg-raised ${className}`}>
      <span className="block h-full origin-left bg-accent transition-transform duration-200" style={{ transform: `scaleX(${value})` }} />
    </span>
  );
}

// A magnitude beside its name and number, 0 to 1: a channel's share of the whole, a category against the largest. In a
// neutral, as the number says it and the accent is for the chart the page is about.
export function Share({ value, className = "w-20" }: { value: number; className?: string }) {
  return (
    <span aria-hidden className={`block h-1.5 shrink-0 overflow-hidden rounded-full bg-raised ${className}`}>
      <span className="block h-full rounded-full bg-control" style={{ width: `${Math.min(1, Math.max(0, value)) * 100}%` }} />
    </span>
  );
}

export function SearchField({
  label,
  className = "w-64",
  ...props
}: { label: string; className?: string } & Omit<ComponentProps<"input">, "className">) {
  return (
    <label className={`${control} flex items-center gap-2 px-3 focus-within:border-accent ${className}`}>
      <SearchIcon className="text-muted" />
      <input aria-label={label} placeholder={label} {...props} className="min-w-0 flex-1 bg-transparent py-2 text-sm outline-none" />
    </label>
  );
}

// Stands in for what is loading, in its shape (the caller gives size and radius); it appears only once the wait is
// noticeable (animate-skeleton), so a quick answer shows nothing in between. No text or role: pages and tests keep
// waiting for the real content.
export const Skeleton = ({ className = "h-4 w-full rounded" }: { className?: string }) => (
  <span aria-hidden className={`block animate-skeleton bg-border ${className}`} />
);

export const Spinner = ({ className = "size-4 border-2" }: { className?: string }) => (
  <span aria-hidden className={`inline-block animate-spin rounded-full border-current/25 border-t-current ${className}`} />
);

// A list's rows while it loads: a picture, a name and a line under it. Its frame waits as long as the blocks
// (animate-wait), so a quick answer shows no empty frame either.
export function RowsSkeleton({ n = 3, className = "", picture = true }: { n?: number; className?: string; picture?: boolean }) {
  return (
    <div aria-hidden className={`animate-wait ${rows} ${panel} ${className}`}>
      {Array.from({ length: n }, (_, i) => (
        <div key={i} className="flex items-center gap-3 px-4 py-3">
          {picture && <Skeleton className="size-8 shrink-0 rounded-full" />}
          <div className="flex-1 space-y-2 py-0.5">
            <Skeleton className="h-3.5 w-40 max-w-1/2 rounded" />
            <Skeleton className="h-3 w-64 max-w-2/3 rounded" />
          </div>
        </div>
      ))}
    </div>
  );
}

// Closes a notice or a toast, in its color.
export function Dismiss({ onClick }: { onClick: () => void }) {
  const { t } = useT();
  return (
    // as tall as the text's first line (the negative margin), so it lines up with it and adds no height
    <button
      type="button"
      aria-label={t("Dismiss")}
      onClick={onClick}
      className={`-my-1.5 -mr-2 inline-flex size-8 shrink-0 items-center justify-center rounded-lg transition-colors hover:bg-current/10 ${touch}`}
    >
      <CloseIcon />
    </button>
  );
}

// An inline message that stays until closed, e.g. a page that failed to load: the server's words in the reader's language.
// A link to what can be done about it (`children`) stands at its end.
export function Notice({ ok, warn, text, onClose, children }: { ok?: boolean; warn?: boolean; text: string; onClose?: () => void; children?: ReactNode }) {
  const { t } = useT();
  const tone = warn ? "bg-warn-soft text-warn" : ok ? "bg-ok-soft text-ok" : "bg-danger-soft text-danger";
  return (
    <div role={ok ? "status" : "alert"} className={`flex items-start gap-3 rounded-lg px-4 py-3 text-sm ${tone}`}>
      <p className="flex-1 whitespace-pre-wrap">{serverText(text, t)}</p>
      {children}
      {onClose && <Dismiss onClick={onClose} />}
    </div>
  );
}

// The dialog open on top of the page: until it closes, everything outside it is inert.
export const topDialog = () => [...document.querySelectorAll("dialog:modal")].at(-1);

// The clipboard API only exists over HTTPS and on localhost, and a Tapedeck in the LAN is often plain HTTP.
export function copyText(text: string): Promise<void> {
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  const back = document.activeElement;
  const area = Object.assign(document.createElement("textarea"), { value: text });
  // outside an open modal everything is inert: the text there can't be focused, and the copy would take whatever else
  // is selected while execCommand still says it worked
  (topDialog() ?? document.body).append(area);
  area.focus({ preventScroll: true });
  area.select();
  const copied = document.activeElement === area && document.execCommand("copy");
  area.remove();
  if (back instanceof HTMLElement) back.focus({ preventScroll: true });
  return copied ? Promise.resolve() : Promise.reject(new Error("This browser didn't let the text be copied"));
}

// Copies `text` and says so on itself for a moment; a browser that refuses says why through `onError`. `of`: what it copies,
// where every row of a list has one.
export function CopyButton({
  text,
  of,
  onError,
  ...props
}: Omit<ComponentProps<"button">, "onClick" | "type" | "onError"> & { text: string; of?: string; onError: (message: string) => void }) {
  const { t } = useT();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  const says = copied ? t("Copied") : t("Copy");
  return (
    <button type="button" aria-label={of && `${says}: ${of}`} {...props} onClick={() => copyText(text).then(() => setCopied(true), (e: Error) => onError(e.message))}>
      {says}
    </button>
  );
}

// Whether the action a control started still runs: the promise its handler returned (`act`'s, say) hasn't settled.
// Each control has its own, so one at work leaves the others on the page as they are.
export function useRunning() {
  const [running, setRunning] = useState(false);
  const run = (result: unknown) => {
    if (!(result instanceof Promise)) return;
    setRunning(true);
    const done = () => setRunning(false);
    result.then(done, done);
  };
  return [running, run] as const;
}

// The end of a list that loads more as it is scrolled to: well before it comes into view, `onMore` asks for the next
// page, and not again until that one is in. A note shows only when that takes a moment, or says why it failed.
export function LoadMore({ onMore }: { onMore: () => Promise<unknown> }) {
  const { t } = useT();
  const end = useRef<HTMLDivElement>(null);
  const [slow, setSlow] = useState(false);
  const [error, setError] = useState("");
  const more = useEffectEvent(onMore);
  useEffect(() => {
    let [busy, gone] = [false, false];
    let timer: ReturnType<typeof setTimeout> | undefined;
    const near = () => (end.current?.getBoundingClientRect().top ?? Infinity) < innerHeight + 1200;
    const next = async () => {
      if (busy || gone || !near()) return;
      clearTimeout(timer);
      busy = true;
      timer = setTimeout(() => setSlow(true), 400);
      const failed = await more().then(() => "", (e: Error) => e.message);
      clearTimeout(timer);
      setSlow(false);
      setError(failed);
      busy = false;
      // still near the end once the page is shown (a short one, or scrolled meanwhile): the next one, which the
      // observer wouldn't ask for, as nothing crossed its edge; a page that couldn't be loaded is asked for again
      timer = setTimeout(next, failed ? 5000 : 100);
    };
    const observer = new IntersectionObserver(next, { rootMargin: "0px 0px 1200px 0px" });
    if (end.current) observer.observe(end.current);
    return () => {
      gone = true;
      observer.disconnect();
      clearTimeout(timer);
    };
  }, []);
  return (
    <div ref={end} role="status" className={`flex min-h-10 items-center justify-center text-sm ${error ? "text-danger" : "text-muted"}`}>
      {error ? serverText(error, t) : slow && t("Loading…")}
    </div>
  );
}

// Whether a list that grows at its end is scrolled to it: what comes next stays in view only then, so scrolling up to
// read isn't undone.
export const atEnd = (list: HTMLElement) => list.scrollHeight - list.scrollTop - list.clientHeight < 24;

// A form's submit handler that runs `action`, and whether it still runs, for the form's submit button.
export function useSubmit(action: () => unknown) {
  const [running, run] = useRunning();
  return [
    running,
    (e: SubmitEvent) => {
      e.preventDefault();
      run(action());
    },
  ] as const;
}

// A control's label while the action it started runs: after a moment (a quick answer doesn't flicker) a spinner takes
// its place. The label stays, hidden, so the control keeps its width and its accessible name. The control is
// `relative` and `aria-busy` while it runs.
export function Busy({ on, children }: { on: boolean; children: ReactNode }) {
  return (
    <>
      {/* an inline-flex box doesn't pass its parent's underline on, so it inherits it (a link-styled button) */}
      <span data-label className={`inline-flex items-center gap-[inherit] [text-decoration:inherit] transition-opacity ${on ? "opacity-0 delay-150" : ""}`}>
        {children}
      </span>
      {on && <Spinner className="absolute inset-0 m-auto size-[1em] border-2 transition-opacity delay-150 starting:opacity-0" />}
    </>
  );
}

// What a control is while the action it started runs: said to be disabled, but not `disabled`, which would take the focus
// from it, so the control itself ignores what comes meanwhile.
const whileRunning = (running: boolean) => ({ "aria-disabled": running || undefined, "aria-busy": running });

// A button for an action: while the one it started runs it does nothing, and after a moment shows a spinner.
export function ActionButton({
  onClick,
  disabled,
  className = "",
  children,
  ...props
}: Omit<ComponentProps<"button">, "onClick" | "type"> & { onClick: () => unknown }) {
  const [running, run] = useRunning();
  return (
    <button type="button" {...props} className={`relative ${className}`} disabled={disabled} {...whileRunning(running)} onClick={() => running || run(onClick())}>
      <Busy on={running}>{children}</Busy>
    </button>
  );
}

// A form's submit button, the same while what `useSubmit` started runs. Enter in one of the form's fields clicks it too, so
// the click it holds back meanwhile is every second submit.
export function SubmitButton({ running, className = "", children, ...props }: { running: boolean } & Omit<ComponentProps<"button">, "onClick">) {
  return (
    <button {...props} type="submit" className={`relative ${className}`} {...whileRunning(running)} onClick={(e) => running && e.preventDefault()}>
      <Busy on={running}>{children}</Busy>
    </button>
  );
}

// A modal <dialog>, open while `open` (default: while it is shown). Escape, a Cancel calling `onClose`, or a click on
// the backdrop close it: a click whose press and release are both outside the dialog's box, so selecting text out of it
// or a click on its padding doesn't. With `dirty` (changed input), that click asks first. Each passes its own width,
// padding and margin in `className`. Opened, it focuses an element inside marked `data-autofocus`, if it has one.
export function Dialog({
  open = true,
  onClose,
  dirty = false,
  className = "",
  children,
  ...rest
}: Omit<ComponentProps<"dialog">, "open" | "onClose" | "ref"> & { open?: boolean; onClose: () => void; dirty?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const pressed = useRef(false);
  // Its close event comes late, even after the next click: a close of its own, Escape's too, says so at once and skips the
  // event, which then only tells of the browser's (a form's method="dialog").
  const closing = useRef(false);
  const [asking, setAsking] = useState(false);
  const { t } = useT();
  const close = () => {
    closing.current = true;
    ref.current?.close();
    onClose();
  };
  useEffect(() => {
    const own = ref.current;
    if (open && !own?.open) {
      own?.showModal();
      // showModal focuses the first control; React's autoFocus reaches only form controls, not a player's box
      own?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    } else if (!open && own?.open) {
      closing.current = true;
      own.close();
    }
  }, [open]);
  // Its parent may drop it without closing it (a Cancel, an action that is done): closed while it is still in the page,
  // the browser gives the focus back to what opened it.
  useLayoutEffect(() => {
    const own = ref.current!;
    // the toasts that came while it was open (ActionsProvider) go back to the page
    const release = () => document.body.append(...own.querySelectorAll("#toasts"));
    own.addEventListener("close", release);
    return () => {
      release();
      own.close();
    };
  }, []);
  // the dialog element itself and outside its box: its backdrop (a click on its padding has it as target too)
  const outside = (e: { target: EventTarget; currentTarget: HTMLDialogElement; clientX: number; clientY: number }) => {
    const box = e.currentTarget.getBoundingClientRect();
    return e.target === e.currentTarget && (e.clientX < box.left || e.clientX > box.right || e.clientY < box.top || e.clientY > box.bottom);
  };
  return (
    <>
      <dialog
        ref={ref}
        {...rest}
        onCancel={(e) => {
          // a file picker's Cancel bubbles up to here
          if (e.target !== e.currentTarget) return;
          e.preventDefault();
          close();
        }}
        onClose={() => {
          if (!closing.current) onClose();
          closing.current = false;
        }}
        onPointerDown={(e) => (pressed.current = outside(e))}
        onClick={(e) => {
          if (!pressed.current || !outside(e)) return;
          pressed.current = false;
          if (dirty) setAsking(true);
          else close();
        }}
        className={`${dialog} ${className}`}
      >
        {children}
      </dialog>
      {dirty && (
        <Dialog
          open={asking}
          aria-label={t("Discard your changes?")}
          onClose={() => setAsking(false)}
          className="m-auto w-[min(24rem,calc(100vw-2rem))] space-y-4 p-5"
        >
          <h2 className="text-base font-medium">{t("Discard your changes?")}</h2>
          <div className="flex justify-end gap-2">
            <button type="button" className={button.secondary} onClick={() => setAsking(false)}>
              {t("Keep editing")}
            </button>
            <button
              type="button"
              className={button.danger}
              onClick={() => {
                setAsking(false);
                close();
              }}
            >
              {t("Discard")}
            </button>
          </div>
        </Dialog>
      )}
    </>
  );
}

// The Close link in the corner of a dialog without a Cancel; it closes it as Escape does.
export function DialogClose() {
  const { t } = useT();
  return (
    <form method="dialog">
      <button className={`text-sm ${link}`}>{t("Close")}</button>
    </form>
  );
}

// Destructive button: the first click arms it ("Confirm?", after the `confirm` note if it has one), the second runs the
// action. Armed it can be larger, so it comes into view where it is in something that scrolls. `of`: what it acts on, where a
// list has one for each row; screen readers get it with the name.
export function ConfirmButton({
  label,
  of,
  onConfirm,
  confirm,
}: {
  label: string;
  of?: string;
  onConfirm: () => unknown;
  confirm?: string;
}) {
  const [armed, setArmed] = useState(false);
  const armedAt = useRef(0);
  const own = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!armed) return;
    own.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
    // leaving it disarms it, however long that takes. Safari doesn't focus a clicked button, so it has nothing to leave:
    // there it disarms itself, later when a note has to be read first.
    if (own.current === document.activeElement) return;
    const timer = setTimeout(() => setArmed(false), confirm ? 8000 : 3000);
    return () => clearTimeout(timer);
  }, [armed, confirm]);
  const [running, run] = useRunning();
  const { t } = useT();
  const says = armed ? (confirm ? `${confirm} ${t("Confirm?")}` : t("Confirm?")) : label;
  return (
    <button
      ref={own}
      type="button"
      aria-label={of && `${says}: ${of}`}
      className={`relative ${button.smallDanger}`}
      {...whileRunning(running)}
      onBlur={() => setArmed(false)}
      onClick={(e) => {
        if (running) return;
        // the second click of a double-click comes this soon after arming; a quick confirm comes later
        if (armed && e.timeStamp - armedAt.current < 300) return;
        armedAt.current = e.timeStamp;
        setArmed(!armed);
        if (armed) run(onConfirm());
      }}
    >
      <Busy on={running}>
        {armed && confirm ? (
          <span className="text-left text-pretty">
            <span className="font-normal">{confirm}</span> {t("Confirm?")}
          </span>
        ) : armed ? (
          t("Confirm?")
        ) : (
          label
        )}
      </Busy>
    </button>
  );
}

// A row that does something when picked: menu items, the settings nav, a dialog's results. Inside a box with 4 px of
// padding (p-1) it sits concentric with the box's rounded-xl corner.
export const menuItem = "flex w-full items-center gap-2 rounded-lg px-3 py-2 text-left text-sm transition-colors hover:bg-raised";

// `href` navigates in the app; `download` is a plain link to a file the browser saves. `danger` items are red and ask
// for a second click, which shows their `confirm` note; "undoable" ones are red too but run on the first, since their
// toast can undo them. `title` says on hover what an item is for; of a `disabled` one it says why not, as a line under it,
// once for neighbors with the same reason. One whose label changes while the menu is open has a `key`, so it stays the same
// button under the pointer.
export type MenuItem = {
  label: string;
  key?: string;
  disabled?: boolean;
  title?: string;
  onClick?: () => unknown;
  href?: string;
  download?: string;
  danger?: boolean | "undoable";
  confirm?: string;
};

// For a popover's own `onBlur` and its button's: it closes once the focus is in neither, or Tab would leave it open over
// what comes next.
export const closeOnLeave = (id: string) => (e: FocusEvent) => {
  const to = e.relatedTarget;
  const popover = document.getElementById(id);
  // no target: the window lost the focus, or a click went beside everything, which closes it anyway
  if (to && popover && !popover.contains(to) && to.getAttribute("popovertarget") !== id) popover.hidePopover();
};

// "⋯" button with a native popover menu.
export function Menu({ label, items }: { label: string; items: MenuItem[] }) {
  const id = useId();
  const { t } = useT();
  const [armed, setArmed] = useState<string | null>(null);
  const [running, run] = useRunning();
  const close = () => {
    setArmed(null);
    document.getElementById(id)?.hidePopover();
  };
  // why an item is disabled, and the first one it holds for, which its line is named after
  const reason = (it?: MenuItem) => (it?.disabled ? it.title : undefined);
  const reasonId = (it: MenuItem) => reason(it) && `${id}-${items.findIndex((other) => reason(other) === reason(it))}`;
  return (
    <>
      <button
        type="button"
        className={`relative ${button.icon}`}
        popoverTarget={id}
        aria-label={label}
        {...whileRunning(running)}
        onClick={(e) => running && e.preventDefault()}
        onBlur={closeOnLeave(id)}
      >
        <Busy on={running}>
          <MoreIcon />
        </Busy>
      </button>
      <div id={id} popover="auto" onToggle={(e) => e.newState === "closed" && setArmed(null)} onBlur={closeOnLeave(id)} className={`menu min-w-44 ${floating} p-1`}>
        {items.map((it, i) =>
          it.download ? (
            <a key={it.label} href={it.download} download className={menuItem} onClick={close}>
              {it.label}
            </a>
          ) : it.href ? (
            <Link key={it.label} href={it.href} className={menuItem} onClick={close}>
              {it.label}
            </Link>
          ) : (
            <Fragment key={it.key ?? it.label}>
              <button
                type="button"
                // not `disabled`: the keyboard has to get here to hear why
                aria-disabled={it.disabled || undefined}
                aria-describedby={reasonId(it)}
                className={`${menuItem} ${it.danger ? "text-danger" : ""} aria-disabled:cursor-not-allowed aria-disabled:opacity-50 aria-disabled:hover:bg-transparent`}
                title={it.disabled ? undefined : it.title}
                onClick={() => {
                  if (it.disabled) return;
                  if (it.danger === true && armed !== it.label) return setArmed(it.label);
                  close();
                  run(it.onClick?.());
                }}
              >
                {armed === it.label ? (
                  <span>
                    {t("{action}: click to confirm", { action: it.label })}
                    {/* as wide as the label above: the note wraps instead of widening the menu */}
                    {it.confirm && <span className="mt-0.5 block w-0 min-w-full text-xs text-muted">{it.confirm}</span>}
                  </span>
                ) : (
                  it.label
                )}
              </button>
              {reason(it) && reason(items[i + 1]) !== reason(it) && (
                // as wide as the items, like the note above
                <p id={reasonId(it)} className="w-0 min-w-full px-3 pb-2 text-xs text-muted">
                  {it.title}
                </p>
              )}
            </Fragment>
          ),
        )}
      </div>
    </>
  );
}
