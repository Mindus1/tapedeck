"use client";

import { useEffect, useState } from "react";
import { LogoMark } from "../_components/icons";
import { BarePlayer } from "../_components/player";
import { Empty, Skeleton, useTitle } from "../_components/ui";
import { api, ApiError, type ShareInfo } from "../_lib/api";
import { dateTime } from "../_lib/format";
import { useT } from "../_lib/i18n";

// One recording or clip for someone without an account. The token is in the fragment (/share#<token>), which no
// request carries, so it reaches only the three /play/ routes and no server's log of pages.
export default function SharePage() {
  const [shared, setShared] = useState<(ShareInfo & { token: string }) | "dead" | null>(null);

  useEffect(() => {
    let retry: ReturnType<typeof setTimeout> | undefined;
    const open = () => {
      const token = location.hash.slice(1);
      // No fragment and a refused token end the same way: nothing tells whether a link existed. A request that didn't
      // get an answer (offline, the server restarting) proves nothing, so it's asked again.
      ask(token).then(
        (info) => current(token) && setShared({ ...info, token }),
        (e) => {
          if (!current(token)) return;
          if (!token || refused(e)) setShared("dead");
          else retry = setTimeout(open, 5000);
        },
      );
    };
    open();
    // another link pasted into this tab changes only the fragment, which loads no page
    const reopen = () => {
      clearTimeout(retry);
      setShared(null);
      open();
    };
    window.addEventListener("hashchange", reopen);
    return () => {
      clearTimeout(retry);
      window.removeEventListener("hashchange", reopen);
    };
  }, []);

  return (
    // as tall as the window, so the player shrinks to keep its controls in sight (a phone held sideways included);
    // what doesn't fit even then scrolls
    <div className="flex h-dvh flex-col overflow-y-auto">
      <header className="flex shrink-0 items-center gap-2.5 px-4 py-4 font-semibold md:px-6">
        <LogoMark />
        Tapedeck
      </header>
      {/* as wide as the watch page's player beside the sidebar at 1920 px */}
      <main className="mx-auto flex min-h-0 w-full max-w-320 flex-1 flex-col gap-4 px-4 pb-6 md:px-6">
        {shared === "dead" ? (
          <Dead />
        ) : shared ? (
          // a link that ends while it plays only stalls the video: whether it is dead, info tells, unless it can't be asked
          <Shared {...shared} onError={() => ask(shared.token).catch((e) => refused(e) && current(shared.token) && setShared("dead"))} />
        ) : (
          <ShareSkeleton />
        )}
      </main>
    </div>
  );
}

const ask = (token: string) => (token ? api<ShareInfo>(`/play/${encodeURIComponent(token)}/info`) : Promise.reject());
const refused = (e: unknown) => e instanceof ApiError && e.status < 500;
// an answer for a link pasted over since it was asked for: it no longer counts
const current = (token: string) => token === location.hash.slice(1);

function Shared({ token, title, channel, started_at, clip, subtitles, expires_at, onError }: ShareInfo & { token: string; onError: () => void }) {
  const { t, lang } = useT();
  const stream = title || t("Untitled stream");
  const name = clip?.name || stream;
  useTitle(name);
  const play = `/api/play/${encodeURIComponent(token)}`;
  return (
    <>
      <div className="shrink-0 animate-fade space-y-1">
        <h1 className="text-xl font-medium wrap-anywhere">{name}</h1>
        {clip?.name && <p className="text-fg-2">{stream}</p>}
        <p className="text-sm text-muted">
          {channel} · {dateTime(started_at, lang)}
        </p>
      </div>
      <BarePlayer
        // a new player for another link: the old one's state was about the old file
        key={token}
        src={`${play}/media`}
        title={name}
        subtitles={subtitles ? `${play}/subtitles.vtt` : undefined}
        onError={onError}
        className="min-h-40 animate-fade rounded-2xl"
      />
      <p className="shrink-0 animate-fade text-sm text-muted">{t("This link is valid until {date}", { date: dateTime(expires_at, lang) })}</p>
    </>
  );
}

function Dead() {
  const { t } = useT();
  useTitle(t("This link no longer works"));
  // centered in the window, not in the space below the header: the padding lifts it by half its 64 px, about half the
  // header's height
  return (
    <div className="m-auto w-full max-w-md animate-fade pb-16">
      <Empty title={<h1>{t("This link no longer works")}</h1>} text={t("This link has expired or was revoked.")} />
    </div>
  );
}

// the title, the line under it, the player and the date it runs out, as Shared lays them out
function ShareSkeleton() {
  return (
    <>
      <div aria-hidden className="shrink-0 space-y-2">
        <Skeleton className="h-7 w-2/3 rounded-lg" />
        <Skeleton className="h-4 w-64 max-w-2/3 rounded" />
      </div>
      <Skeleton className="aspect-video min-h-40 w-full rounded-2xl" />
      <Skeleton className="h-4 w-56 max-w-2/3 shrink-0 rounded" />
    </>
  );
}
