import Link from "next/link";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { api, type Extensions, type ServiceIcon, type Shelf } from "../_lib/api";
import { serverText } from "../_lib/format";
import { rich, type T, useT } from "../_lib/i18n";
import { type Platform, textIn } from "../_lib/services";
import { useActions } from "./actions";
import { PlatformIcon } from "./icons";
import { useShell } from "./shell";
import { useSettingsDraft } from "./settings-draft";
import { ActionButton, button, Card, ConfirmButton, ExternalLink, field, inset, link, Notice, Row, rows, Skeleton, SubmitButton, Toggle, useSubmit } from "./ui";

const GUIDE = "https://github.com/Mindus1/tapedeck/blob/main/docs/extensions.md";

// What a catalog has, on the list or not
const look = (address: string) => api<Shelf>("/extensions/available", "POST", { address });

const short = (address: string) => address.replace(/^https?:\/\//, "");

// what a catalog has, as its line in the list and the question before it is added say it
const amount = (n: number, t: T) => (n === 0 ? t("This catalog has no extensions yet.") : n === 1 ? t("1 extension") : t("{n} extensions", { n }));

function removing(n: number, t: T) {
  if (n === 0) return t("Its settings stay for the next time you install it.");
  return n === 1 ? t("1 channel won't be recorded any more. Its recordings and settings stay.") : t("{n} channels won't be recorded any more. Their recordings and settings stay.", { n });
}

// The services that aren't built in: what is installed, what the catalogs have, and the catalogs. The page asks them when
// the section opens and after a change; once a day the server does, for updates.
export function ExtensionsSection({ extensions: { installed, broken, catalogs } }: { extensions: Extensions }) {
  const { channels } = useShell();
  const { act } = useActions();
  const { forget } = useSettingsDraft();
  const { t, lang } = useT();
  // by address, each once it has answered: one that takes long holds up no other
  const [shelves, setShelves] = useState<Record<string, Shelf>>({});
  const state = JSON.stringify([catalogs, installed.map((e) => [e.id, e.version])]);
  useEffect(() => {
    let current = true;
    const [addresses] = JSON.parse(state) as [string[]];
    for (const address of addresses)
      look(address)
        .catch((e: Error): Shelf => ({ address, name: null, error: e.message, extensions: [] }))
        .then((shelf) => current && setShelves((all) => ({ ...all, [address]: shelf })));
    return () => {
      current = false;
    };
  }, [state]);

  // by one that isn't on the list any more, nothing is updated
  const updates = (catalog: string | null) => catalog != null && catalogs.includes(catalog);
  const from = (address: string) => shelves[address]?.name ?? short(address);
  const waiting = catalogs.some((address) => !shelves[address]);
  const offers = catalogs.flatMap((address) => (shelves[address]?.extensions ?? []).map((offer) => ({ ...offer, address })));
  // by what is installed now: the catalogs may not have answered since
  const available = offers.filter((offer) => !installed.some((e) => e.id === offer.id && e.catalog === offer.address));
  const install = (catalog: string, id: Platform, done: string) =>
    act(async () => {
      await api("/extensions", "POST", { catalog, id });
      return done;
    });
  const updateItself = (id: Platform, auto_update: boolean) =>
    act(async () => void (await api("/extensions/settings", "PUT", { [id]: { auto_update } })));
  const reload = () =>
    act(async () => {
      await api("/extensions/reload", "POST");
      return t("Extensions reloaded");
    });
  // changed by hand so that it can't be used, and going on as it was
  const spoiled = (id: Platform) => broken.find((b) => b.id === id)?.why;
  const remove = (id: Platform, name: string) =>
    act(async () => {
      await api(`/extensions/${id}`, "DELETE");
      forget(id);
      return t("{name} removed", { name });
    });

  return (
    <>
      <Card>
        <div className="space-y-3 text-sm text-fg-2">
          <p>{t("Extensions add more services. They come from catalogs, and anyone can publish one.")}</p>
          <p className="text-muted">
            {rich(t("An extension is a program that runs with Tapedeck's rights: it can read the settings, account tokens and recordings. {guide}"), {
              guide: <ExternalLink href={GUIDE}>{t("How to write one")}</ExternalLink>,
            })}
          </p>
        </div>
      </Card>

      <Card
        title={t("Installed")}
        extra={
          <ActionButton className={button.small} title={t("Reads the extensions' folder again, for what you put there or changed by hand")} onClick={reload}>
            {t("Reload")}
          </ActionButton>
        }
      >
        {installed.length + broken.length === 0 && <p className="text-sm text-muted">{t("No extensions installed.")}</p>}
        {installed.some((e) => updates(e.catalog)) && (
          <p id="auto-update-trust" className="mb-4 text-sm text-muted">
            {t("An extension runs with Tapedeck's rights: updating it automatically trusts whoever runs its catalog with every future version, not only the one you looked at. A version with new settings still waits for you.")}
          </p>
        )}
        <ul className={rows}>
          {installed.map(({ id, name, version, catalog, auto_update, problem }) => {
            const offer = offers.find((offer) => offer.address === catalog && offer.id === id);
            const update = offer?.newer && offer.installed === version ? offer : null;
            const why = spoiled(id);
            return (
              <Item
                key={id}
                id={id}
                name={<Link href={`/settings?section=${id}`} className="hover:text-accent-text">{name}</Link>}
                version={version}
                from={
                  catalog == null
                    ? t("put in its folder by hand")
                    : catalogs.includes(catalog)
                      ? t("from {catalog}", { catalog: from(catalog) })
                      : t("from {catalog}, which isn't on the list: no updates", { catalog: short(catalog) })
                }
                text={update?.changes && t("New in {version}: {changes}", { version: update.version!, changes: textIn(update.changes, lang) })}
                trouble={
                  why
                    ? t("What is in its folder now can't be used, so it goes on as it was: {reason}", { reason: serverText(why, t) })
                    : problem
                    ? serverText(textIn(problem, lang), t)
                    : offer?.refused && t("No updates: {reason}", { reason: serverText(offer.refused, t) })
                }
                below={
                  updates(catalog) && (
                    <Row id={autoUpdateRow(id)} label={t("Update automatically")}>
                      <Toggle
                        label={`${t("Update automatically")}: ${name}`}
                        aria-describedby="auto-update-trust"
                        checked={auto_update}
                        onChange={(on) => updateItself(id, on)}
                      />
                    </Row>
                  )
                }
              >
                {update?.version && (
                  <ActionButton className={button.small} aria-label={`${t("Update to {version}", { version: update.version })}: ${name}`} onClick={() => install(update.address, id, t("{name} updated to {version}", { name, version: update.version! }))}>
                    {t("Update to {version}", { version: update.version })}
                  </ActionButton>
                )}
                <ConfirmButton label={t("Remove")} of={name} confirm={removing(channels?.[id] ?? 0, t)} onConfirm={() => remove(id, name)} />
              </Item>
            );
          })}
          {broken.filter((b) => !installed.some((e) => e.id === b.id)).map(({ id, why }) => (
            <Item key={id} id={id} name={id} trouble={t("Can't be used: {reason}", { reason: serverText(why, t) })}>
              <ConfirmButton label={t("Remove")} of={id} onConfirm={() => remove(id, id)} />
            </Item>
          ))}
        </ul>
      </Card>

      <Card title={t("Available")}>
        {!waiting && available.length === 0 && <p className="text-sm text-muted">{t("Nothing to install.")}</p>}
        <ul className={rows}>
          {available.map(({ address, id, name, icon, version, description, homepage, refused }) => (
            <Item
              key={`${address} ${id}`}
              id={id}
              icon={icon}
              name={name}
              version={version}
              from={t("from {catalog}", { catalog: from(address) })}
              text={description && textIn(description, lang)}
              more={homepage && <ExternalLink href={homepage}>{t("Website")}</ExternalLink>}
            >
              {refused ? (
                <p className="text-xs leading-5 text-muted">{serverText(refused, t)}</p>
              ) : (
                <ActionButton className={button.small} aria-label={`${t("Install")}: ${name}`} onClick={() => install(address, id, t("{name} installed", { name }))}>
                  {t("Install")}
                </ActionButton>
              )}
            </Item>
          ))}
          {waiting && <ItemSkeleton />}
        </ul>
      </Card>

      <Card title={t("Catalogs")}>
        <ul className={rows}>
          {catalogs.map((address) => {
            const shelf = shelves[address];
            const used = installed.some((e) => e.catalog === address);
            return (
              <li key={address} className="flex flex-wrap items-center gap-x-4 gap-y-2 py-4 first:pt-0">
                <div className="min-w-0 flex-1 basis-40 space-y-0.5 text-sm">
                  {shelf ? shelf.name && <p className="font-medium wrap-anywhere">{shelf.name}</p> : <Skeleton className="h-5 w-32 rounded" />}
                  <p className="text-xs wrap-anywhere">
                    <ExternalLink href={address}>{short(address)}</ExternalLink>
                  </p>
                  {shelf ? (
                    <p className={`text-xs wrap-anywhere ${shelf.error ? "text-warn" : "text-muted"}`}>
                      {shelf.error ? serverText(shelf.error, t) : amount(shelf.extensions.length, t)}
                    </p>
                  ) : (
                    <Skeleton className="h-4 w-24 rounded" />
                  )}
                </div>
                <ConfirmButton
                  label={t("Remove")}
                  of={from(address)}
                  confirm={used ? t("What was installed from it stays, without updates.") : undefined}
                  onConfirm={() => act(() => api("/extensions/catalogs", "DELETE", { address }).then(() => t("Catalog removed")))}
                />
              </li>
            );
          })}
        </ul>
        <AddCatalog catalogs={catalogs} />
      </Card>
    </>
  );
}

// The row of an extension's switch, for the settings search.
export const autoUpdateRow = (id: Platform) => `auto_update.${id}`;

// An extension: its service's mark, what it is called and where it comes from, and what can be done with it.
function Item({
  id,
  icon,
  name,
  version,
  from,
  text,
  trouble,
  more,
  below,
  children,
}: {
  id: Platform;
  icon?: ServiceIcon | null;
  name: ReactNode;
  version?: string | null;
  from?: string;
  text?: ReactNode;
  trouble?: string | null;
  more?: ReactNode;
  below?: ReactNode;
  children: ReactNode;
}) {
  return (
    <li className="flex flex-wrap items-start gap-x-4 gap-y-3 py-4 first:pt-0 last:pb-0">
      <div className="flex min-w-0 flex-1 basis-40 gap-3 text-sm">
        {/* centered on the name's 20 px line */}
        <PlatformIcon platform={id} icon={icon} className="mt-0.5" />
        <div className="min-w-0 space-y-0.5 wrap-anywhere">
          <p className="font-medium">
            {name} {version && <span className="font-normal text-muted">{version}</span>}
          </p>
          {from && <p className="text-xs text-muted">{from}</p>}
          {trouble && <p className="text-xs text-warn">{trouble}</p>}
          {/* an author can write as much as they like */}
          {text && <p className="mt-1 line-clamp-6 whitespace-pre-line text-fg-2">{text}</p>}
          {more && <p className="pt-1 text-xs">{more}</p>}
        </div>
      </div>
      <div className="ml-auto flex flex-wrap items-center justify-end gap-2">{children}</div>
      {/* lined up with the name, past the mark and its gap */}
      {below && <div className="basis-full pl-7 wrap-anywhere">{below}</div>}
    </li>
  );
}

const ItemSkeleton = () => (
  <li aria-hidden className="flex gap-3 py-4 first:pt-0 last:pb-0">
    <Skeleton className="size-4 shrink-0 rounded" />
    <div className="flex-1 space-y-2">
      <Skeleton className="h-4 w-40 rounded" />
      <Skeleton className="h-3 w-56 max-w-full rounded" />
    </div>
    <Skeleton className="h-6.5 w-16 rounded-lg" />
  </li>
);

// Looks into a catalog first, so that what gets added is known, with what it means to install from it.
function AddCatalog({ catalogs }: { catalogs: string[] }) {
  const { act } = useActions();
  const { t } = useT();
  const [input, setInput] = useState("");
  const [found, setFound] = useState<Shelf | null>(null);
  const [error, setError] = useState<string | null>(null);
  // what the field says by the time the answer comes
  const now = useRef("");
  const edit = (text: string) => {
    now.current = text;
    setInput(text);
    setFound(null);
    setError(null);
  };
  const [looking, onSubmit] = useSubmit(async () => {
    try {
      const shelf = await look(input);
      if (now.current !== input) return;
      if (catalogs.includes(shelf.address)) setError(t("This catalog is on the list already."));
      else if (shelf.error) setError(shelf.error);
      else setFound(shelf);
    } catch (e) {
      if (now.current === input) setError((e as Error).message);
    }
  });
  const add = ({ address, name }: Shelf) =>
    act(async () => {
      await api("/extensions/catalogs", "POST", { address });
      edit("");
      return t("{name} added", { name: name! });
    });
  return (
    <div className="border-t border-border pt-4">
      <Row
        id="catalogs"
        wide
        group
        label={t("Add a catalog")}
        hint={t("The address of a GitHub repository with a catalog, or of the catalog's file.")}
      >
        <div className="space-y-3">
          <form onSubmit={onSubmit} className="flex gap-2">
            <input
              className={`${field} font-mono`}
              aria-label={t("Address of the catalog")}
              placeholder="https://github.com/owner/repository"
              autoCapitalize="none"
              spellCheck={false}
              value={input}
              onChange={(e) => edit(e.target.value)}
            />
            <SubmitButton running={looking} disabled={!input.trim() || !!found} className={button.secondary}>
              {t("Add")}
            </SubmitButton>
          </form>
          {error && <Notice text={error} onClose={() => setError(null)} />}
          {found && (
            <div role="group" aria-label={found.name!} className={`${inset} animate-fade space-y-3 text-sm`}>
              <div>
                <p className="font-medium">{found.name}</p>
                <p className="text-xs wrap-anywhere text-muted">{short(found.address)}</p>
                <p className="text-muted">
                  {amount(found.extensions.length, t)}
                  {found.extensions.length > 0 && `: ${found.extensions.map((offer) => offer.name).join(", ")}`}
                </p>
              </div>
              <p>{t("Extensions run with Tapedeck's rights. They can read its settings, account tokens and recordings. Only add catalogs you trust.")}</p>
              <div className="flex justify-end gap-2">
                <button type="button" className={button.secondary} onClick={() => edit("")}>
                  {t("Cancel")}
                </button>
                <ActionButton className={button.primary} onClick={() => add(found)}>
                  {t("Add catalog")}
                </ActionButton>
              </div>
            </div>
          )}
        </div>
      </Row>
    </div>
  );
}

// "3 channels belong to a service that isn't installed", for the overview and the Channels page
export function missingText(n: number, t: T) {
  return n === 1 ? t("1 channel belongs to a service that isn't installed") : t("{n} channels belong to a service that isn't installed", { n });
}

export const ExtensionsLink = () => {
  const { t } = useT();
  return (
    <Link href="/settings?section=extensions" className={link}>
      {t("Open extensions")}
    </Link>
  );
};
