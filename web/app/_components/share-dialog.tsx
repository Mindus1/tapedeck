import Link from "next/link";
import { type ReactNode, useCallback, useEffect, useId, useState } from "react";
import { api, type Clip, type Heatmap, type HistoryDetail, type HistoryEntry, type ShareItem, type ShareLink } from "../_lib/api";
import { clock, dateTime, relativeDate, serverText, watchHref } from "../_lib/format";
import { rich, type T, useT } from "../_lib/i18n";
import { move } from "../_lib/now-layout";
import { reachable } from "../_lib/player";
import { useNow } from "../_lib/use-live";
import { boxesWith, endsAt, itemOf, localInput, sameItem, SHARE_BOXES, type ShareBox, shareUrl, type Span } from "../_lib/shares";
import { shareable, statusNames } from "./entry";
import { ChevronIcon, CloseIcon, DownloadIcon, LockIcon, PlusIcon } from "./icons";
import { useShell } from "./shell";
import {
  badge, button, caption, checkbox, ConfirmButton, CopyButton, Dialog, DialogClose, field, link, menuItem, Row, rows, SearchField, SecretField,
  Select, Skeleton, statusStyle, SubmitButton, Toggle, useSubmit,
} from "./ui";

// What a link's video is called: a clip nobody named goes by its range, as in its row.
const itemName = (i: ShareItem, t: T) =>
  i.clip_id == null ? i.title || t("Untitled stream") : i.clip_name || (i.clip_range ? `${clock(i.clip_range[0])} – ${clock(i.clip_range[1])}` : t("Clip"));
const linkName = (l: Pick<ShareLink, "items">, t: T) =>
  l.items.length === 1 ? itemName(l.items[0], t) : t("{name} and {n} more", { name: itemName(l.items[0], t), n: l.items.length - 1 });

// What a new link is, or one that is changed (`link`), while its form is open.
type Draft = {
  link: ShareLink | null;
  items: ShareItem[];
  note: string;
  span: Span;
  until: string;
  password: string;
  unlocked: boolean; // its password goes when it is saved
  download: boolean;
  boxes: string[];
};
const WEEK = 7 * 86_400;
const draftOf = (link: ShareLink | null, items: ShareItem[]): Draft => ({
  link,
  items,
  note: link?.note ?? "",
  span: !link ? "7" : link.expires_at == null ? "never" : "until",
  until: localInput(link?.expires_at ?? Date.now() / 1000 + WEEK),
  password: "",
  unlocked: false,
  download: link?.download ?? false,
  boxes: link?.boxes ?? [...SHARE_BOXES],
});

// Links that show recordings and clips to someone without an account. For one recording or clip that has links
// already, it lists them first; else, for several and for a `link` to change, it is the form.
export function ShareDialog({ items, link: changed, onClose }: { items: ShareItem[]; link?: ShareLink; onClose: () => void }) {
  const { t } = useT();
  const only = items.length === 1 && !changed ? items[0] : null;
  const [draft, setDraft] = useState<Draft | null>(() => (only ? null : draftOf(changed ?? null, items)));
  const [opened, setOpened] = useState(() => JSON.stringify(draft));
  const [links, setLinks] = useState<ShareLink[] | null>(null);
  const [error, setError] = useState("");
  // the link just made, whose Copy button takes the focus
  const [fresh, setFresh] = useState<number | null>(null);

  const show = useCallback((next: Draft | null) => {
    setDraft(next);
    setOpened(JSON.stringify(next));
    setError("");
  }, []);
  const [history, clip] = [only?.history_id, only?.clip_id];
  const load = useCallback(async () => {
    const all = await api<ShareLink[]>(`/shares?history=${history}`);
    // a clip's dialog is about the links that open the clip, a recording's about all of its links
    return clip == null ? all : all.filter((l) => l.items.some((i) => i.clip_id === clip));
  }, [history, clip]);
  const reload = () => load().then(setLinks, (e: Error) => setError(e.message));
  useEffect(() => {
    if (history == null) return;
    load().then(
      (own) => {
        setLinks(own);
        if (own.length === 0) show(draftOf(null, items));
      },
      (e: Error) => setError(e.message),
    );
  }, [history, load, items, show]);

  const saved = async (made: ShareLink) => {
    if (changed) return onClose();
    setFresh(made.id);
    show(null);
    if (only) await reload();
    else setLinks([made]);
  };
  const videos = draft?.items ?? items;
  const name = linkName({ items: videos }, t);
  const title = draft?.link ? t("Edit link") : t("Share");

  return (
    <Dialog
      onClose={onClose}
      dirty={draft != null && JSON.stringify(draft) !== opened}
      aria-label={title}
      className="m-auto w-[min(40rem,calc(100vw-2rem))] space-y-5 p-5"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-base font-medium">{title}</h2>
          <p className="truncate text-sm text-muted" title={name}>
            {name}
          </p>
        </div>
        <DialogClose />
      </div>
      {!changed && <ShareWarnings />}
      {videos.some((i) => i.status === "recording") && (
        <p className="text-sm text-pretty text-muted">
          {t("Everyone watching live loads the video from this server, so a slow upload affects all of them.")}
        </p>
      )}
      {error && (
        <p role="alert" className="text-sm text-danger">
          {serverText(error, t)}
        </p>
      )}
      {draft ? (
        <ShareForm
          draft={draft}
          onDraft={setDraft}
          onSaved={saved}
          onCancel={links?.length ? () => show(null) : onClose}
        />
      ) : links == null ? (
        !error && <LinksSkeleton />
      ) : (
        <section className="animate-fade space-y-2">
          <h3 className={caption}>{t("Active links")}</h3>
          {links.length > 0 && (
            <ul className={`max-h-96 overflow-y-auto rounded-xl border border-border ${rows}`}>
              {links.map((l) => (
                <ShareRow
                  key={l.id}
                  link={l}
                  title={l.items.length === 1 && l.items[0].clip_id == null ? t("Whole recording") : linkName(l, t)}
                  fresh={l.id === fresh}
                  onEdit={() => show(draftOf(l, l.items))}
                  onRevoked={() => (only ? reload() : onClose())}
                  onError={setError}
                />
              ))}
            </ul>
          )}
          <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
            <p className="text-xs text-pretty text-muted">{t("Anyone who has a link can watch what it opens until it ends.")}</p>
            {only && (
              <button type="button" className={button.secondary} onClick={() => show(draftOf(null, items))}>
                <PlusIcon />
                {t("New link")}
              </button>
            )}
          </div>
        </section>
      )}
    </Dialog>
  );
}

const LinksSkeleton = () => (
  <div aria-hidden className="animate-wait space-y-2">
    <Skeleton className="h-3.5 w-24 rounded" />
    <div className="flex items-center gap-3 rounded-xl border border-border px-3 py-2.5">
      <div className="flex-1 space-y-2.5">
        <Skeleton className="h-3.5 w-32 rounded" />
        <Skeleton className="h-3 w-56 max-w-full rounded" />
      </div>
      <Skeleton className="h-6.5 w-16 rounded-lg" />
    </div>
  </div>
);

// Why a link made here opens more than it should, or nothing.
export function ShareWarnings() {
  const { me } = useShell();
  const { t } = useT();
  return (
    <>
      {/* without a login the link opens no more than the address already does, but it hands that address out; a name without a
          password is a proxy's, which has a login in front of everything */}
      {me && !me.protected && !me.name && (
        <p className="text-sm text-pretty text-warn">
          {rich(t("Without an admin password, anyone who gets a link can open the rest of Tapedeck too. Set one under {settings}."), {
            settings: (
              <Link href="/settings?section=access" className={link}>
                {t("Settings")} › {t("Login and access")}
              </Link>
            ),
          })}
        </p>
      )}
      {/* the link is made from this page's address */}
      {!reachable(location.hostname) && (
        <p className="text-sm text-pretty text-warn">
          {t("Nobody else can open a link to this computer's own address. Open Tapedeck by its network address to share it.")}
        </p>
      )}
    </>
  );
}

// One link in a list: what it opens, whom it is for, until when, and what can be done with it.
export function ShareRow({
  link: l,
  title,
  fresh,
  onEdit,
  onRevoked,
  onError,
}: {
  link: ShareLink;
  title: ReactNode;
  fresh?: boolean;
  onEdit: () => void;
  onRevoked: () => unknown;
  onError: (message: string) => void;
}) {
  const { t, lang } = useT();
  // the buttons are named with their link: every row has the same ones
  const of = [linkName(l, t), l.note].filter(Boolean).join(", ");
  const date = (at: number) => <span title={dateTime(at, lang)}>{relativeDate(at, t, lang, true)}</span>;
  const facts = [
    rich(t("Created {date}"), { date: date(l.created_at) }),
    l.expires_at == null ? t("without an end") : rich(t("valid until {date}"), { date: date(l.expires_at) }),
    l.opened_at == null
      ? t("not opened yet")
      : rich(l.opens === 1 ? t("opened once, {date}") : t("opened {n} times, last {date}", { n: l.opens }), { date: date(l.opened_at) }),
  ];
  return (
    <li className="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3">
      <div className="min-w-0 grow basis-64 space-y-1">
        <div className="text-sm wrap-anywhere">{title}</div>
        {l.note && <p className="text-sm text-fg-2 wrap-anywhere">{l.note}</p>}
        {/* a narrow row breaks between the facts, not inside one */}
        <p className="text-xs text-muted">
          {facts.map((fact, i) => (
            <span key={i}>
              {i > 0 && " "}
              <span className="whitespace-nowrap">
                {fact}
                {i < facts.length - 1 && " ·"}
              </span>
            </span>
          ))}
        </p>
        {(l.password || l.download) && (
          <p className="flex flex-wrap gap-1 pt-0.5">
            {l.password && (
              <span className={`${badge} gap-1 bg-raised text-muted`}>
                <LockIcon className="size-3.5" />
                {t("Password")}
              </span>
            )}
            {l.download && (
              <span className={`${badge} gap-1 bg-raised text-muted`}>
                <DownloadIcon className="size-3.5" />
                {t("Download allowed")}
              </span>
            )}
          </p>
        )}
      </div>
      <span className="ml-auto flex gap-2">
        {l.token && <CopyButton text={shareUrl(location.origin, l.token)} of={of} autoFocus={fresh} className={button.small} onError={onError} />}
        <button type="button" className={button.small} aria-label={`${t("Edit")}: ${of}`} onClick={onEdit}>
          {t("Edit")}
        </button>
        <ConfirmButton
          label={t("Revoke")}
          of={of}
          onConfirm={() =>
            // one from before it was revoked elsewhere is gone: the list reloads either way
            api(`/shares/${l.id}`, "DELETE").catch((e: Error) => onError(e.message)).then(onRevoked)
          }
        />
      </span>
    </li>
  );
}

// The boxes to choose from: those the one saved recording has something for or its `link` shows. Several offer all, as does one
// that isn't saved yet, which may get anything. null until that is known.
function useOffered(items: ShareItem[], link: ShareLink | null): readonly ShareBox[] | null {
  const [found, setFound] = useState<{ of: string; boxes: readonly ShareBox[] } | null>(null);
  const id = items.length === 1 && items[0].status === "done" ? items[0].history_id : null;
  const ofClip = items.length === 1 && items[0].clip_id != null;
  const of = `${id}-${ofClip}`;
  useEffect(() => {
    if (id == null) return;
    let current = true;
    Promise.all([api<HistoryDetail>(`/history/${id}`), api<Heatmap>(`/history/${id}/heatmap`), api<Clip[]>(`/history/${id}/clips`)]).then(
      ([h, heat, clips]) => current && setFound({ of, boxes: boxesWith(h, heat, clips.length, ofClip, link?.boxes) }),
      // one that turns out to be empty is better than one that can't be turned off
      () => current && setFound({ of, boxes: SHARE_BOXES }),
    );
    return () => {
      current = false;
    };
  }, [id, ofClip, of, link]);
  return id == null ? SHARE_BOXES : found?.of === of ? found.boxes : null;
}

function ShareForm({
  draft: d,
  onDraft,
  onSaved,
  onCancel,
}: {
  draft: Draft;
  onDraft: (draft: Draft) => void;
  onSaved: (link: ShareLink) => unknown;
  onCancel: () => void;
}) {
  const { t } = useT();
  const [error, setError] = useState("");
  const offered = useOffered(d.items, d.link);
  const now = useNow(60_000);
  const set = (change: Partial<Draft>) => onDraft({ ...d, ...change });
  const save = async () => {
    setError("");
    // a date nobody touched is the one it had, to the second
    const kept = d.link?.expires_at != null && d.span === "until" && d.until === localInput(d.link.expires_at);
    const body = {
      items: d.items.map((i) => ({ history: i.history_id, clip: i.clip_id })),
      expires_at: kept ? d.link?.expires_at : endsAt(d.span, d.until, Date.now() / 1000),
      note: d.note,
      password: d.unlocked ? "" : d.password || undefined,
      download: d.download,
      // what wasn't there to choose isn't shared once the recording gets it
      boxes: d.boxes.filter((box) => offered?.some((o) => o === box)),
    };
    try {
      await onSaved(await api<ShareLink>(d.link ? `/shares/${d.link.id}` : "/shares", d.link ? "PUT" : "POST", body));
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const [saving, onSubmit] = useSubmit(save);
  const names: Record<ShareBox, string> = {
    chat: t("Chat replay"),
    highlights: t("Highlights"),
    chapters: t("Chapters and titles"),
    viewers: t("Viewers"),
    gaps: t("Gaps"),
    transcript: t("Transcript"),
    subtitles: t("Subtitles"),
    summary: t("Summary"),
    clips: t("Clips"),
  };
  return (
    <form className="animate-fade space-y-5" onSubmit={onSubmit}>
      {(d.link || d.items.length > 1) && <Videos items={d.items} onItems={(items) => set({ items })} />}
      <div className={`@container ${rows}`}>
        <Row
          label={t("Valid for")}
          group
          hint={d.span === "never" && t("Cleanup keeps what the link opens until you revoke it. It takes up space until then.")}
        >
          <div className="flex flex-wrap gap-2 @xl:justify-end">
            <Select className="w-44" aria-label={t("Valid for")} value={d.span} onChange={(e) => set({ span: e.target.value as Span })}>
              <option value="1">{t("1 day")}</option>
              <option value="7">{t("7 days")}</option>
              <option value="30">{t("30 days")}</option>
              <option value="until">{t("Until a date")}</option>
              <option value="never">{t("Without an end")}</option>
            </Select>
            {d.span === "until" && (
              <input
                type="datetime-local"
                className={`${field} w-auto!`}
                aria-label={t("Valid until")}
                required
                min={localInput(now)}
                value={d.until}
                onChange={(e) => set({ until: e.target.value })}
              />
            )}
          </div>
        </Row>
        <Row label={t("Password")} group hint={t("Optional. Until it is entered, the page doesn't even say what the link opens.")}>
          <div className="@xl:w-56">
            <SecretField
              label={t("Password")}
              readable
              saved={d.link?.password ?? false}
              value={d.password}
              onChange={(password) => set({ password })}
              removed={d.unlocked}
              onRemove={(unlocked) => set({ unlocked, password: "" })}
            />
          </div>
        </Row>
        <Row label={t("Internal note")} hint={t("Only admins see it, for example whom the link is for.")}>
          <input className={`${field} @xl:w-56`} maxLength={200} value={d.note} onChange={(e) => set({ note: e.target.value })} />
        </Row>
        <Row label={t("Allow download")} hint={t("Adds a download button. Turned off, it is no copy protection: whoever can watch a video can also save it with some know-how.")}>
          <Toggle checked={d.download} onChange={(download) => set({ download })} />
        </Row>
        {(offered == null || offered.length > 0) && (
          <Row wide group label={t("Shown beside the video")}>
            {offered == null ? (
              <div aria-hidden className="grid animate-wait grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3">
                {["w-24", "w-20", "w-28"].map((w) => (
                  <Skeleton key={w} className={`h-4 rounded ${w}`} />
                ))}
              </div>
            ) : (
              <div className="grid grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3">
                {offered.map((box) => (
                  <label key={box} className="flex items-center gap-2 text-sm">
                    <input
                      type="checkbox"
                      className={checkbox}
                      checked={d.boxes.includes(box)}
                      onChange={(e) => set({ boxes: e.target.checked ? [...d.boxes, box] : d.boxes.filter((b) => b !== box) })}
                    />
                    {names[box]}
                  </label>
                ))}
              </div>
            )}
          </Row>
        )}
      </div>
      {error && (
        <p role="alert" className="text-sm text-danger">
          {serverText(error, t)}
        </p>
      )}
      <div className="flex justify-end gap-2">
        <button type="button" className={button.secondary} onClick={onCancel}>
          {t("Cancel")}
        </button>
        <SubmitButton className={button.primary} running={saving} disabled={offered == null}>
          {d.link ? t("Save") : t("Create link")}
        </SubmitButton>
      </div>
    </form>
  );
}

// The videos of a link in the order it shows them, and a search to add more.
function Videos({ items, onItems }: { items: ShareItem[]; onItems: (items: ShareItem[]) => void }) {
  const { t, lang } = useT();
  const id = useId();
  const [term, setTerm] = useState("");
  const [found, setFound] = useState<{ term: string; items: ShareItem[]; error?: string } | null>(null);
  const searched = term.trim();
  useEffect(() => {
    if (!searched) return;
    let current = true;
    const timer = setTimeout(
      () =>
        api<HistoryEntry[]>(`/history?${new URLSearchParams({ q: searched, status: "recording,processing,done", limit: "20" })}`).then(
          (list) => current && setFound({ term: searched, items: list.filter(shareable).map(itemOf) }),
          (e: Error) => current && setFound({ term: searched, items: [], error: e.message }),
        ),
      250,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [searched]);
  const more = searched ? found?.items.filter((i) => !items.some((own) => sameItem(own, i))).slice(0, 5) : undefined;
  const about = (i: ShareItem) => `${i.display_name} · ${relativeDate(i.started_at, t, lang)}`;
  return (
    <section aria-labelledby={id} className="space-y-2">
      <h3 id={id} className={caption}>
        {t("Videos")}
      </h3>
      <ol className={`max-h-60 overflow-y-auto rounded-xl border border-border ${rows}`}>
        {items.map((item, i) => {
          const name = itemName(item, t);
          return (
            <li key={`${item.history_id}-${item.clip_id}`} className="flex items-center gap-2 px-3 py-2">
              <span className="min-w-0 flex-1">
                <span className="block truncate text-sm" title={name}>
                  {name}
                </span>
                <span className="block truncate text-xs text-muted">{item.trashed ? t("In the trash: left out until it is restored") : about(item)}</span>
              </span>
              <StateChip item={item} />
              <button type="button" className={button.smallIcon} disabled={i === 0} aria-label={t("Move {name} up", { name })} onClick={() => onItems(move(items, item, -1))}>
                <ChevronIcon className="size-3.5 -rotate-90" />
              </button>
              <button
                type="button"
                className={button.smallIcon}
                disabled={i === items.length - 1}
                aria-label={t("Move {name} down", { name })}
                onClick={() => onItems(move(items, item, 1))}
              >
                <ChevronIcon className="size-3.5 rotate-90" />
              </button>
              {/* a link needs one: revoking is what ends it */}
              <button
                type="button"
                className={button.smallIcon}
                disabled={items.length === 1}
                aria-label={`${t("Remove")}: ${name}`}
                onClick={() => onItems(items.filter((other) => other !== item))}
              >
                <CloseIcon className="size-3.5" />
              </button>
            </li>
          );
        })}
      </ol>
      <SearchField label={t("Add a recording")} placeholder={t("Add a recording: search titles and channels")} className="w-full" value={term} onChange={(e) => setTerm(e.target.value)} />
      {searched && found && (
        <div role="status" className={`transition-opacity ${found.term === searched ? "" : "opacity-50 delay-200"}`}>
          {found.error || more?.length === 0 ? (
            <p className={`text-xs ${found.error ? "text-danger" : "text-muted"}`}>{found.error ? serverText(found.error, t) : t("No recordings match.")}</p>
          ) : (
            <ul className="rounded-xl border border-border p-1">
              {more?.map((item) => (
                <li key={item.history_id}>
                  <button type="button" className={menuItem} aria-label={`${t("Add")}: ${itemName(item, t)}`} onClick={() => onItems([...items, item])}>
                    <PlusIcon className="text-muted" />
                    <span className="min-w-0 flex-1 truncate">{itemName(item, t)}</span>
                    <span className="max-w-1/2 shrink-0 truncate text-xs text-muted">{about(item)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  );
}

// That a link's recording is still running or being saved, or couldn't be.
function StateChip({ item: { status } }: { item: ShareItem }) {
  const { t } = useT();
  return status !== "done" && <span className={`${badge} shrink-0 ${statusStyle[status]}`}>{statusNames(t)[status]}</span>;
}

// The videos of a link by name, each leading to its page.
export function ShareTitle({ items }: { items: ShareItem[] }) {
  const { t } = useT();
  const shown = items.length > 4 ? items.slice(0, 3) : items;
  return (
    <ul className="space-y-0.5">
      {shown.map((i) => (
        <li key={`${i.history_id}-${i.clip_id}`}>
          <Link href={`${watchHref(i.history_id)}${i.clip_id == null ? "" : `&clip=${i.clip_id}`}`} className="font-medium hover:text-accent-text">
            {itemName(i, t)}
          </Link>
          <span className="text-muted">
            {" · "}
            {i.clip_id == null ? i.display_name : t("Clip from {title}", { title: i.title || t("Untitled stream") })}
            {i.trashed && ` · ${t("in the trash")}`}
          </span>{" "}
          <StateChip item={i} />
        </li>
      ))}
      {items.length > shown.length && <li className="text-muted">{t("and {n} more", { n: items.length - shown.length })}</li>}
    </ul>
  );
}
