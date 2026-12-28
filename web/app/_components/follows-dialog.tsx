import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { api } from "../_lib/api";
import { parseTakeout, serverText } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { qualitiesOf } from "../_lib/services";
import { useActions } from "./actions";
import { useShell } from "./shell";
import { ActionButton, button, checkbox, Dialog, ExternalLink, link, ProgressText, rows, SearchField, Segmented, Select, Skeleton } from "./ui";

type Channel = { login: string; name: string };
type Followed = { broadcaster_login: string; broadcaster_name: string };
type Source = "twitch" | "youtube" | "kick";
// Where an account's follows come from; YouTube's are a Takeout file picked here.
const FOLLOWS = { twitch: "/twitch/follows", kick: "/kick/follows" };

// Picks channels the connected Twitch account or the Kick account in Settings follows, or the YouTube
// subscriptions from a Google Takeout export, and records every stream of them.
export function FollowsDialog({ scheduled, onClose }: { scheduled: Set<string>; onClose: () => void }) {
  const { settings } = useShell();
  const { act } = useActions();
  const { t } = useT();
  const [source, setSource] = useState<Source>(settings?.twitch_account ? "twitch" : "youtube");
  const [lists, setLists] = useState<Partial<Record<Source, Channel[]>>>({});
  const [error, setError] = useState("");
  const [picked, setPicked] = useState(new Set<string>());
  const [filter, setFilter] = useState("");
  const [quality, setQuality] = useState("best");
  // how many of those picked were asked for so far, while they are being added
  const [asked, setAsked] = useState<number | null>(null);
  const closed = useRef(false);
  useEffect(() => {
    closed.current = false;
    return () => {
      closed.current = true;
    };
  }, []);
  const account = { twitch: !!settings?.twitch_account, youtube: true, kick: !!settings?.kick_token_set }[source];
  const channels = lists[source];

  useEffect(() => {
    if (source === "youtube" || channels || !account) return;
    let shown = true;
    api<Followed[]>(FOLLOWS[source]).then(
      (f) => setLists((l) => ({ ...l, [source]: f.map((c) => ({ login: c.broadcaster_login, name: c.broadcaster_name })) })),
      (e: Error) => shown && setError(e.message),
    );
    return () => {
      shown = false;
    };
  }, [source, channels, account]);

  const switchTo = (next: Source) => {
    setSource(next);
    setPicked(new Set());
    setFilter("");
    setQuality("best");
    setError("");
  };
  const readTakeout = async (file: File) => {
    const found = parseTakeout(await file.text());
    // without any the button to choose another file stays
    if (found.length) setLists((l) => ({ ...l, youtube: found }));
    setError(found.length ? "" : t("No subscriptions in this file. Pick subscriptions.csv from the Takeout archive."));
  };
  const toggle = (login: string) => {
    const next = new Set(picked);
    if (!next.delete(login)) next.add(login);
    setPicked(next);
  };
  const record = () =>
    act(async () => {
      const left = new Set(picked);
      const errors: string[] = [];
      // One by one: each is looked up like a channel typed into Record. One that can't be added (it is gone, say) stays
      // picked and doesn't keep the ones after it out.
      for (const [i, channel] of [...picked].entries()) {
        // closed meanwhile: that ends it
        if (closed.current) break;
        setAsked(i);
        try {
          await api("/channels", "POST", { channel, quality, mode: "always" });
          left.delete(channel);
        } catch (e) {
          errors.push(serverText((e as Error).message, t));
        }
      }
      setAsked(null);
      setPicked(left);
      if (errors.length === 1) throw new Error(t("1 channel couldn't be added: {error}", { error: errors[0] }));
      if (errors.length > 1) throw new Error(t("{n} channels couldn't be added: {error}", { n: errors.length, error: errors[0] }));
      if (!closed.current) onClose();
      const n = picked.size - left.size;
      return t(n === 1 ? "Recording every stream of {n} channel" : "Recording every stream of {n} channels", { n });
    });

  // until then nothing about them can be changed
  const adding = asked == null ? undefined : t("Adding {done} of {total}", { done: asked, total: picked.size });
  const qualities = qualitiesOf(source);
  const words = filter.trim().toLowerCase();
  // what is picked stays in view, whatever is looked for
  const listed = channels?.filter((c) => c.name.toLowerCase().includes(words) || picked.has(c.login)) ?? [];
  return (
    <Dialog onClose={onClose} dirty={picked.size > 0} aria-label={t("Import followed channels")} className="m-auto w-[min(36rem,calc(100vw-2rem))] p-5">
      <h2 className="mb-4 text-base font-medium">{t("Import followed channels")}</h2>
      <Segmented
        label={t("From")}
        value={source}
        options={[
          ["twitch", "Twitch"],
          ["youtube", "YouTube"],
          ["kick", "Kick"],
        ]}
        unavailable={() => adding}
        onChange={switchTo}
        className="mb-4 grid grid-cols-3"
      />
      {source === "twitch" && !account && (
        <p className="text-sm text-muted">
          {rich(t("Connect your Twitch account in {settings} to list the channels you follow."), {
            settings: (
              <Link href="/settings?section=twitch" className={link}>
                {t("Settings")} › Twitch
              </Link>
            ),
          })}
        </p>
      )}
      {source === "kick" && !account && (
        <p className="text-sm text-muted">
          {rich(t("Set a Kick session token in {settings} to list the channels you follow."), {
            settings: (
              <Link href="/settings?section=kick" className={link}>
                {t("Settings")} › Kick
              </Link>
            ),
          })}
        </p>
      )}
      {source !== "youtube" && account && !channels && !error && (
        // the list's rows while it loads
        <div aria-hidden className={`animate-wait ${rows} rounded-xl border border-border`}>
          {Array.from({ length: 4 }, (_, i) => (
            <div key={i} className="flex items-center gap-3 px-3 py-2.5">
              <Skeleton className="size-4 shrink-0 rounded" />
              <Skeleton className="h-3.5 w-40 rounded" />
            </div>
          ))}
        </div>
      )}
      {source === "youtube" && !channels && (
        <div className="space-y-3 text-sm text-muted">
          <p>
            {rich(t("In {takeout}, export only “YouTube and YouTube Music” › subscriptions, then pick subscriptions.csv from the archive."), {
              takeout: (
                <ExternalLink href="https://takeout.google.com">Google Takeout</ExternalLink>
              ),
            })}
          </p>
          <label className={`${button.secondary} cursor-pointer`}>
            {t("Choose subscriptions.csv")}
            <input type="file" accept=".csv,text/csv" className="sr-only" onChange={(e) => {
                if (e.target.files?.[0]) readTakeout(e.target.files[0]);
                e.target.value = ""; // the same file once more counts too
              }} />
          </label>
        </div>
      )}
      {error && (
        <p role="alert" className="mt-3 text-sm text-danger">
          {serverText(error, t)}
        </p>
      )}
      {channels && channels.length > 10 && (
        <SearchField type="search" label={t("Search channels")} className="mb-3 w-full" value={filter} onChange={(e) => setFilter(e.target.value)} />
      )}
      {channels && channels.length > 0 && listed.length === 0 && <p className="text-sm text-muted">{t("Nothing found")}</p>}
      {listed.length > 0 && (
        <ul className={`max-h-96 ${rows} overflow-y-auto rounded-xl border border-border`}>
          {listed.map((c) => {
            const already = scheduled.has(c.login);
            return (
              <li key={c.login}>
                <label className={`flex items-center gap-3 px-3 py-2 text-sm ${already ? "text-muted" : "cursor-pointer hover:bg-raised"}`}>
                  <input
                    type="checkbox"
                    className={checkbox}
                    disabled={already || asked != null}
                    checked={already || picked.has(c.login)}
                    onChange={() => toggle(c.login)}
                  />
                  <span className="flex-1">{c.name}</span>
                  {already && <span className="text-xs">{t("Already scheduled")}</span>}
                </label>
              </li>
            );
          })}
        </ul>
      )}
      <div className="mt-5 flex flex-wrap items-center gap-3 border-t border-border pt-4">
        {asked == null ? (
          <span className="flex-1 text-sm text-muted">{t("Every stream, at")}</span>
        ) : (
          <ProgressText role="status" className="flex-1" value={asked / picked.size}>
            {adding}
          </ProgressText>
        )}
        <Select className="w-36 shrink-0" aria-label={t("Quality")} disabled={asked != null} value={quality} onChange={(e) => setQuality(e.target.value)}>
          {qualities.map((q) => (
            <option key={q}>{q}</option>
          ))}
        </Select>
        <span className="ml-auto flex gap-3">
          <button type="button" className={button.secondary} onClick={onClose}>
            {t("Cancel")}
          </button>
          <ActionButton className={button.primary} disabled={picked.size === 0} onClick={record}>
            {t("Record")} {picked.size || ""}
          </ActionButton>
        </span>
      </div>
    </Dialog>
  );
}
