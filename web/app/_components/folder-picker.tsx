import { type ReactNode, useEffect, useState } from "react";
import { api, type FolderListing } from "../_lib/api";
import { serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { ChevronIcon, FolderIcon } from "./icons";
import { button, field, inset, Skeleton } from "./ui";

// A server folder: typed, or picked with Browse.
export function FolderField({
  label,
  value,
  onChange,
  placeholder,
  required,
  children,
}: {
  label: string;
  value: string;
  onChange: (path: string) => void;
  placeholder?: string;
  required?: boolean;
  children?: ReactNode; // more buttons beside Browse
}) {
  const [browsing, setBrowsing] = useState(false);
  const { t } = useT();
  return (
    <div className="space-y-2">
      {/* on a phone the path takes a row of its own, the buttons the one under it */}
      <div className="flex flex-wrap gap-2 sm:flex-nowrap">
        <input
          // a path is typed exactly; the placeholder says in words what an empty field means
          className={`${field} font-mono placeholder:font-sans max-sm:basis-full`}
          aria-label={label}
          required={required}
          placeholder={placeholder}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <button type="button" className={button.secondary} aria-expanded={browsing} onClick={() => setBrowsing(!browsing)}>
          {t("Browse…")}
        </button>
        {children}
      </div>
      {browsing && (
        <FolderPicker
          start={value || "/"}
          onPick={(path) => {
            onChange(path);
            setBrowsing(false);
          }}
          onClose={() => setBrowsing(false)}
        />
      )}
    </div>
  );
}

// Browses folders on the server (in Docker: inside the container), where recordings are written.
function FolderPicker({
  start,
  onPick,
  onClose,
}: {
  start: string;
  onPick: (path: string) => void;
  onClose: () => void;
}) {
  const [path, setPath] = useState(start);
  const [listing, setListing] = useState<FolderListing | null>(null);
  // the path last answered for: the listing is stale while another one loads
  const [answered, setAnswered] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { t } = useT();
  const stale = answered !== path;

  useEffect(() => {
    // a folder clicked past before its listing came in mustn't put that listing back
    let current = true;
    api<FolderListing>(`/folders?path=${encodeURIComponent(path)}`)
      .then((l) => {
        if (!current) return;
        setListing(l);
        setError(null);
      })
      .catch((e: Error) => current && setError(e.message))
      .finally(() => current && setAnswered(path));
    return () => {
      current = false;
    };
  }, [path]);

  return (
    <div className={`space-y-2 ${inset}`}>
      <div className="flex items-center gap-2">
        <button
          type="button"
          className={button.small}
          disabled={!listing?.parent}
          onClick={() => listing?.parent && setPath(listing.parent)}
        >
          <ChevronIcon className="size-3.5 -rotate-90" />
          {t("Up")}
        </button>
        <code title={listing?.path} className="min-w-0 flex-1 truncate text-xs text-fg-2">
          {listing?.path ?? path}
        </code>
      </div>
      {error && (
        <p role="alert" className="text-xs text-danger">
          {serverText(error, t)}
        </p>
      )}
      {listing ? (
        <ul
          aria-busy={stale}
          className={`max-h-60 animate-fade overflow-y-auto rounded-lg border border-border bg-surface transition-opacity ${stale ? "opacity-50 delay-200" : ""}`}
        >
          {listing.folders.length === 0 && <li className="px-3 py-2 text-xs text-muted">{t("No subfolders")}</li>}
          {listing.folders.map((f) => (
            <li key={f.path}>
              <button
                type="button"
                className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm transition-colors hover:bg-raised"
                onClick={() => setPath(f.path)}
              >
                <FolderIcon className="text-muted" />
                <span className="truncate">{f.name}</span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        !error && (
          // as tall as the list's rows: py-1.5 around a 20 px line
          <div aria-hidden className="animate-wait rounded-lg border border-border bg-surface">
            {["w-32", "w-24", "w-40", "w-28"].map((w) => (
              <div key={w} className="flex items-center gap-2 px-3 py-2">
                <Skeleton className="size-4 rounded" />
                <Skeleton className={`h-4 rounded ${w}`} />
              </div>
            ))}
          </div>
        )
      )}
      <div className="flex gap-2">
        <button type="button" className={button.primary} disabled={!listing} onClick={() => listing && onPick(listing.path)}>
          {t("Use this folder")}
        </button>
        <button type="button" className={button.secondary} onClick={onClose}>
          {t("Cancel")}
        </button>
      </div>
    </div>
  );
}
