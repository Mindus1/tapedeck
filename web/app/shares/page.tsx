"use client";

import { useCallback, useState } from "react";
import { ShareRow, ShareTitle, ShareWarnings } from "../_components/share-dialog";
import { useShell } from "../_components/shell";
import { Empty, Notice, PageTitle, panel, rows, RowsSkeleton } from "../_components/ui";
import { api, type ShareLink } from "../_lib/api";
import { useT } from "../_lib/i18n";
import { useKept, useLive } from "../_lib/use-live";

// Every share link that still works, for admins: whom it was made for, how it is used, and what can be done about it.
export default function SharesPage() {
  const [links, setLinks] = useKept<ShareLink[] | null>("shares", null);
  const { share } = useShell();
  const { t } = useT();
  const load = useCallback(async () => setLinks(await api<ShareLink[]>("/shares")), [setLinks]);
  // a link that was made, changed or revoked changes the lists of recordings too, which say so
  const failed = useLive(load, ["history"]);
  const [error, setError] = useState("");
  return (
    <>
      <PageTitle>{t("Shares")}</PageTitle>
      {(failed || error) && <Notice text={failed ?? error} onClose={failed ? undefined : () => setError("")} />}
      {links == null ? (
        !failed && <RowsSkeleton picture={false} />
      ) : links.length === 0 ? (
        <Empty
          title={t("Nothing is shared")}
          text={t("Share… in the menu of a recording makes a link that shows it to someone without an account. The links you made are listed here.")}
        />
      ) : (
        <div className="animate-fade space-y-4">
          <ShareWarnings />
          <ul className={`${panel} ${rows}`}>
            {links.map((l) => (
              <ShareRow key={l.id} link={l} title={<ShareTitle items={l.items} />} onEdit={() => share?.(l.items, l)} onRevoked={load} onError={setError} />
            ))}
          </ul>
        </div>
      )}
    </>
  );
}
