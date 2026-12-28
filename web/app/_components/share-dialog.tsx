import Link from "next/link";
import { useCallback, useEffect, useState } from "react";
import { api, type Clip, type HistoryEntry, type ShareLink } from "../_lib/api";
import { relativeDate, serverText } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { reachable } from "../_lib/player";
import { useShell } from "./shell";
import { clipTitle } from "./watch-panels";
import { ActionButton, button, caption, CopyButton, Dialog, DialogClose, field, link, rows, Segmented, Skeleton } from "./ui";

type Days = "1" | "7" | "30";

// A link that shows one saved recording, or one of its clips, to someone without an account, and the recording's links
// that still work. The server keeps no token, so a new link is shown only until the dialog closes.
export function ShareDialog({ history, clips, clip, onClose }: { history: Pick<HistoryEntry, "id" | "title">; clips: Clip[]; clip?: Clip; onClose: () => void }) {
  const { me } = useShell();
  const { t, lang } = useT();
  const [days, setDays] = useState<Days>("7");
  const [url, setUrl] = useState<string | null>(null);
  const [links, setLinks] = useState<ShareLink[] | null>(null);
  const [error, setError] = useState("");

  // creating and revoking send no event the pages listen to, so the list reloads itself
  const load = useCallback(
    () =>
      api<ShareLink[]>(`/shares?history=${history.id}`).then(
        (l) => {
          setLinks(l);
          setError("");
        },
        (e: Error) => setError(e.message),
      ),
    [history.id],
  );
  useEffect(() => void load(), [load]);

  // errors show in place, where the link would
  const run = (action: () => Promise<unknown>) => {
    setError("");
    return action().catch((e: Error) => setError(e.message));
  };
  const create = () =>
    run(async () => {
      const { token } = await api<{ token: string }>("/shares", "POST", { history: history.id, clip: clip?.id, days: Number(days) });
      setUrl(`${location.origin}/share#${token}`);
      await load();
    });
  // a list from before a revoke elsewhere or a password change offers links that are gone: it reloads either way
  const revoke = (id: number) => run(() => api(`/shares/${id}`, "DELETE").finally(load));
  // a clip nobody named goes by its range, as in its row
  const target = (l: ShareLink) => {
    if (l.clip_id == null) return t("Whole recording");
    const c = clips.find((c) => c.id === l.clip_id);
    return c ? clipTitle(c) : l.clip_name || t("Clip");
  };
  const name = clip ? clipTitle(clip) : history.title || t("Untitled stream");

  return (
    <Dialog onClose={onClose} aria-label={t("Share")} className="m-auto w-[min(32rem,calc(100vw-2rem))] space-y-5 p-5">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-base font-medium">{t("Share")}</h2>
          <p className="truncate text-sm text-muted" title={name}>
            {name}
          </p>
        </div>
        <DialogClose />
      </div>

      {url ? (
        <div className="space-y-2">
          <div className="flex gap-2">
            {/* the focus goes to Copy: a selected field scrolls to its end, which hides that it is a link */}
            <input
              readOnly
              aria-label={t("Link")}
              value={url}
              onFocus={(e) => e.currentTarget.select()}
              className={`${field} min-w-0 font-mono`}
            />
            <CopyButton text={url} autoFocus className={`${button.secondary} shrink-0`} onError={setError} />
          </div>
          <p className="text-xs text-pretty text-muted">
            {t("The link is shown only once. Anyone who has it can watch until it expires.")}{" "}
            {t("Changing a password or single sign-on, or signing out other browsers, ends every link.")}
          </p>
        </div>
      ) : (
        <div className="space-y-3">
          {/* without a login the link opens no more than the address already does, but it hands that address out; a name
              without a password is a proxy's, which has a login in front of everything */}
          {me && !me.protected && !me.name && (
            <p className="text-sm text-pretty text-warn">
              {rich(t("Without an admin password, anyone who gets this link can open the rest of Tapedeck too. Set one under {settings}."), {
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
          <div className="flex flex-wrap items-center gap-3">
            <span className="text-sm text-muted">{t("Valid for")}</span>
            {/* on a phone the choice doesn't fit beside its label: it takes a line of its own */}
            <Segmented
              label={t("Valid for")}
              value={days}
              options={[
                ["1", t("1 day")],
                ["7", t("7 days")],
                ["30", t("30 days")],
              ]}
              onChange={setDays}
              className="inline-grid auto-cols-fr grid-flow-col max-sm:w-full"
            />
            <ActionButton className={`${button.primary} ml-auto`} onClick={create}>
              {t("Create link")}
            </ActionButton>
          </div>
        </div>
      )}

      {error && (
        <p role="alert" className="text-sm text-danger">
          {serverText(error, t)}
        </p>
      )}
      {links == null
        ? !error && (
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
          )
        : links.length > 0 && (
            <section className="animate-fade space-y-2">
              <h3 className={caption}>{t("Active links")}</h3>
              <ul className={`max-h-72 overflow-y-auto rounded-xl border border-border ${rows}`}>
                {links.map((l) => (
                  <li key={l.id} className="flex items-center gap-3 px-3 py-2.5">
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm">{target(l)}</p>
                      {/* a narrow row breaks between the two dates, not inside one */}
                      <p className="text-xs text-muted">
                        <span className="whitespace-nowrap">{t("Created {date}", { date: relativeDate(l.created_at, t, lang, true) })} ·</span>{" "}
                        <span className="whitespace-nowrap">{t("valid until {date}", { date: relativeDate(l.expires_at, t, lang, true) })}</span>
                      </p>
                    </div>
                    <ActionButton className={`${button.smallDanger} shrink-0`} aria-label={`${t("Revoke")}: ${target(l)}`} onClick={() => revoke(l.id)}>
                      {t("Revoke")}
                    </ActionButton>
                  </li>
                ))}
              </ul>
            </section>
          )}
    </Dialog>
  );
}
