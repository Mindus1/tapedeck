import Link from "next/link";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import { api, type Device, type Me, type Oidc, type ShareLink, type System } from "../_lib/api";
import { relativeDate } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { useLive } from "../_lib/use-live";
import { useActions } from "./actions";
import { CardSkeleton } from "./settings";
import { button, Card, checkbox, ConfirmButton, field, link, Notice, Row, rows, SecretField, SubmitButton, useSubmit } from "./ui";
import { UnsavedNote, useUnsaved } from "./unsaved";

// Optional passwords: an admin password turns the login on; a viewer password lets others watch without changing anything.
// Passwords apply at once instead of going through the save bar: changing one ends other sessions.
export function AccessSection({ me, system }: { me: Me; system: System | null }) {
  const { act } = useActions();
  const { t } = useT();
  const [admin, setAdmin] = useState("");
  const [viewer, setViewer] = useState("");
  const [shares, setShares] = useState(0);
  const loadShares = useCallback(async () => setShares((await api<ShareLink[]>("/shares")).length), []);
  useLive(loadShares, ["history"], 60_000, true);
  const [keepShares, setKeepShares] = useState(false);
  // what ends the logins asks about the share links: some may be meant to stay
  const query = keepShares ? "?keep_shares=true" : "";
  const endShares = shares > 0 && (
    <label className="flex items-center gap-2 text-sm">
      <input type="checkbox" className={checkbox} checked={!keepShares} onChange={(e) => setKeepShares(!e.target.checked)} />
      {shares === 1 ? t("End the share link too") : t("End the {n} share links too", { n: shares })}
    </label>
  );
  const save = (body: { admin?: string; viewer?: string }, done: string) =>
    act(async () => {
      await api(`/security/passwords${query}`, "PUT", body);
      await loadShares();
      if (body.admin != null) setAdmin("");
      if (body.viewer != null) setViewer("");
      return done;
    });
  const others = Math.max(0, (system?.sessions ?? 1) - 1);

  return (
    <>
      <Card title={t("Login")}>
        <p className={`-mt-2 mb-4 text-sm ${me.protected ? "text-muted" : "text-warn"}`}>
          {me.protected
            ? t("A password is needed to open this app. Changing one ends all links for players, and the notifications on every device, this one too.")
            : t("Anyone who can reach this app can change everything and delete recordings. Set an admin password to require a login.")}
        </p>
        <div className={rows}>
          <Row id="admin_password" group label={me.protected ? t("New admin password") : t("Admin password")}>
            <PasswordField
              label={me.protected ? t("New admin password") : t("Admin password")}
              value={admin}
              onChange={setAdmin}
              action={me.protected ? t("Change") : t("Set password")}
              onSave={() => save({ admin }, me.protected ? t("Admin password changed") : t("Login turned on"))}
            />
          </Row>
          {me.protected && (
            <Row
              id="viewer_password"
              group
              label={me.viewer_password_set ? t("New viewer password") : t("Viewer password")}
              hint={t("Optional: lets others watch without changing anything.")}
            >
              <PasswordField
                label={me.viewer_password_set ? t("New viewer password") : t("Viewer password")}
                value={viewer}
                onChange={setViewer}
                action={me.viewer_password_set ? t("Change") : t("Set password")}
                onSave={() => save({ viewer }, t("Viewer password saved"))}
              />
            </Row>
          )}
          {endShares && <div className="py-4">{endShares}</div>}
          {me.protected && (
            <div className="flex flex-wrap gap-2 pt-4">
              {me.viewer_password_set && (
                <ConfirmButton label={t("Remove viewer password")} onConfirm={() => save({ viewer: "" }, t("Viewer password removed"))} />
              )}
              <ConfirmButton
                label={t("Turn off login")}
                confirm={t("Removes both passwords, so anyone who can reach the app can use it again.")}
                onConfirm={() => save({ admin: "" }, t("Login turned off"))}
              />
            </div>
          )}
        </div>
        {system?.proxy_header && (
          <p className="mt-4 text-xs text-muted">
            {rich(t("Your reverse proxy logs people in as admin with the {header} header (AUTH_PROXY_HEADER)."), {
              header: <code className="text-fg">{system.proxy_header}</code>,
            })}{" "}
            {system.trusted_proxies.length > 0 ? (
              rich(t("It counts only from {proxies} (TRUSTED_PROXIES)."), {
                proxies: <code className="text-fg">{system.trusted_proxies.join(", ")}</code>,
              })
            ) : (
              <span className="text-warn">{t("It counts from every address: set TRUSTED_PROXIES to your proxy's.")}</span>
            )}
          </p>
        )}
      </Card>
      {me.protected && <SingleSignOn query={query} endShares={endShares} />}
      {me.protected && (
        <Card title={t("Signed-in browsers")}>
          <div className={rows}>
            <Row
              id="sessions"
              group
              label={
                others === 0
                  ? t("No other browser is signed in")
                  : others === 1
                    ? t("1 other browser is signed in")
                    : t("{n} other browsers are signed in", { n: others })
              }
              hint={others > 0 && t("For example after logging in on a borrowed device. Signing them out also signs out linked devices and ends all links for players, and the notifications on every device, this one too.")}
            >
              {others > 0 && (
                <div className="flex flex-wrap items-center gap-3">
                  {endShares}
                  <ConfirmButton
                    label={t("Sign out other browsers")}
                    onConfirm={() => act(() => api(`/security/sessions${query}`, "DELETE").then(loadShares).then(() => t("Other browsers signed out")))}
                  />
                </div>
              )}
            </Row>
          </div>
        </Card>
      )}
      {me.protected && <Devices />}
    </>
  );
}

// TVs and media player apps signed in with a code on /link, each signed out on its own.
function Devices() {
  const { act } = useActions();
  const { t, lang } = useT();
  const [devices, setDevices] = useState<Device[] | null>(null);
  const load = useCallback(async () => setDevices(await api<Device[]>("/security/devices")), []);
  const error = useLive(load, ["settings"]);
  const signOut = (d: Device) =>
    act(async () => {
      await api(`/security/devices/${d.id}`, "DELETE");
      return t("{name} signed out", { name: d.name });
    });
  const about = (d: Device) =>
    [
      d.role === "admin" ? t("Can change everything") : t("Watches"),
      d.user && t("linked by {name}", { name: d.user }),
      d.last_used != null && t("last used {when}", { when: relativeDate(d.last_used, t, lang, true) }),
    ]
      .filter(Boolean)
      .join(" · ");
  return (
    <Card title={t("Linked devices")}>
      <p className="-mt-2 mb-4 text-sm text-muted">
        {rich(t("A TV or media player app shows a code. Enter it on {page} to sign the device in."), {
          page: (
            <Link href="/link" className={link}>
              {t("Link a device")}
            </Link>
          ),
        })}
      </p>
      {error && <Notice text={error} />}
      {devices !== null && devices.length === 0 && <p className="text-sm text-muted">{t("No device is linked.")}</p>}
      {devices !== null && devices.length > 0 && (
        <div className={rows}>
          {devices.map((d) => (
            <Row key={d.id} group label={d.name} hint={about(d)}>
              <ConfirmButton label={t("Sign out")} of={d.name} onConfirm={() => signOut(d)} />
            </Row>
          ))}
        </div>
      )}
    </Card>
  );
}

// Any OpenID Connect provider; its groups decide who is admin and who only watches. Only next to the admin
// password, which stays the way in when the provider is down. Applies at once, like the passwords.
function SingleSignOn({ query, endShares }: { query: string; endShares: ReactNode }) {
  const { act } = useActions();
  const { t } = useT();
  const [saved, setSaved] = useState<Oidc | null>(null);
  const [form, setForm] = useState<Oidc | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api<Oidc>("/security/oidc").then(
      (o) => {
        setSaved(o);
        setForm({ ...o, client_secret: "" });
      },
      (e: Error) => setError(e.message),
    );
  }, []);
  const save = (body: Oidc | null, done: string) =>
    act(async () => {
      const o = await api<Oidc>(`/security/oidc${query}`, "PUT", body);
      setSaved(o);
      setForm({ ...o, client_secret: "" });
      return done;
    });
  const saveForm = () => save(form, t("Single sign-on saved"));
  const [saving, onSubmit] = useSubmit(saveForm);
  const dirty = form != null && JSON.stringify(form) !== JSON.stringify({ ...saved, client_secret: "" });
  useUnsaved(t("Single sign-on (OIDC)"), dirty, saveForm);
  if (error)
    return (
      <Card title={t("Single sign-on (OIDC)")}>
        <Notice text={error} />
      </Card>
    );
  if (!saved || !form) return <CardSkeleton n={4} />;
  const on = saved.issuer !== "";
  const set = (key: keyof Oidc) => (value: string) => setForm({ ...form, [key]: value });
  const input = (key: "issuer" | "client_id" | "name" | "groups_claim" | "admin_group" | "viewer_group", placeholder?: string) => (
    <input
      className={key === "issuer" ? field : `${field} @xl:w-72`}
      autoComplete="off"
      placeholder={placeholder}
      value={form[key]}
      onChange={(e) => set(key)(e.target.value)}
    />
  );

  return (
    // fades in where its skeleton was
    <div className="animate-fade">
      <Card title={t("Single sign-on (OIDC)")}>
        <p className="-mt-2 mb-4 text-sm text-muted">
          {t("Log in through Authentik, Keycloak, Authelia or another OpenID Connect provider. Its groups decide who is admin and who can only watch. The admin password keeps working.")}
        </p>
        <form onSubmit={onSubmit}>
          <div className={rows}>
            <Row id="oidc_redirect" wide group label={t("Redirect URI")} hint={t("Register this address with the provider.")}>
              <code className="text-sm break-all select-all">{`${location.origin}/api/auth/oidc/callback`}</code>
            </Row>
            <Row id="oidc_issuer" wide label={t("Issuer URL")} hint={t("Its /.well-known/openid-configuration must be reachable from this server.")}>
              {input("issuer", "https://auth.example.com/application/o/tapedeck/")}
            </Row>
            <Row id="oidc_client_id" label={t("Client ID")}>{input("client_id")}</Row>
            <Row id="oidc_client_secret" group label={t("Client secret")} hint={t("Leave empty for a public client.")}>
              <div className="@xl:w-72">
                <SecretField label={t("Client secret")} saved={!!saved.client_secret_set} value={form.client_secret ?? ""} onChange={set("client_secret")} />
              </div>
            </Row>
            <Row id="oidc_admin_group" label={t("Admin group")}>{input("admin_group", "tapedeck-admins")}</Row>
            <Row id="oidc_viewer_group" label={t("Viewer group")} hint={t("Optional: members can watch without changing anything.")}>
              {input("viewer_group", "tapedeck-viewers")}
            </Row>
            <Row id="oidc_groups_claim" label={t("Groups claim")} hint={t("Where the provider lists a user's groups.")}>
              {input("groups_claim")}
            </Row>
            <Row id="oidc_name" label={t("Button name")} hint={t("Shown on the login page as “Log in with …”.")}>
              {input("name")}
            </Row>
          </div>
          {on && (
            <p className="pt-4 text-xs text-muted">
              {t("Turning it off, or changing its provider or groups, signs out everyone it let in and ends all links for players.")}
            </p>
          )}
          {/* also turned on again: whom it lets in changes then, too */}
          {endShares && <div className="pt-4">{endShares}</div>}
          <div className="flex flex-wrap items-center gap-2 pt-4">
            <SubmitButton className={button.primary} running={saving}>{on ? t("Save") : t("Turn on single sign-on")}</SubmitButton>
            {on && (
              <ConfirmButton
                label={t("Turn off single sign-on")}
                onConfirm={() => save({ ...saved, client_secret: "", issuer: "" }, t("Single sign-on turned off"))}
              />
            )}
            {dirty && !saving && <UnsavedNote onDiscard={() => setForm({ ...saved, client_secret: "" })} />}
          </div>
        </form>
      </Card>
    </div>
  );
}

function PasswordField({
  label,
  value,
  onChange,
  action,
  onSave,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  action: string;
  onSave: () => unknown;
}) {
  const { t } = useT();
  const [saving, onSubmit] = useSubmit(onSave);
  // typed once and in force at once, so a slip would lock its owner out
  const [shown, setShown] = useState(false);
  return (
    <form className="space-y-2" onSubmit={onSubmit}>
      {/* a phone has no room for the hint beside the button: the field takes a row of its own */}
      <div className="flex flex-wrap gap-2">
        <input
          className={`${field} min-w-56 flex-1`}
          type={shown ? "text" : "password"}
          aria-label={label}
          autoComplete="new-password"
          minLength={8}
          required
          placeholder={t("At least 8 characters")}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <SubmitButton className={`${button.secondary} w-36 shrink-0 whitespace-nowrap`} running={saving}>{action}</SubmitButton>
      </div>
      <label className="flex items-center gap-2 text-xs text-muted">
        <input type="checkbox" className={checkbox} checked={shown} onChange={(e) => setShown(e.target.checked)} />
        {t("Show password")}
      </label>
    </form>
  );
}
