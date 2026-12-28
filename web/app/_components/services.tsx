import { useRef, useState } from "react";
import { api, type Extension, type Settings } from "../_lib/api";
import { dateTime } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { textIn } from "../_lib/services";
import { useNow } from "../_lib/use-live";
import { useActions } from "./actions";
import { ServiceDefaults } from "./channel-rules";
import { clearName, settingName, useSettingsDraft } from "./settings-draft";
import { TwitchAccount } from "./twitch-account";
import { badge, Busy, button, Card, ConfirmButton, CopyButton, ExternalLink, field, inset, link, Row, rows, SecretField, useRunning } from "./ui";

const TOKEN_SNIPPET = `document.cookie.split("; ").find(item=>item.startsWith("auth-token="))?.split("=")[1]`;

// YouTube needs no credentials; a member's cookies add members-only streams.
export function YouTubeSection({ settings }: { settings: Settings }) {
  const { t } = useT();
  return (
    <>
      <Card>
        <div className="space-y-3 text-sm text-fg-2">
          <p>
            {t(
              "Nothing to set up. At every check, Tapedeck looks at each YouTube channel's live page, without an account or API key, and records with streamlink, chat included (Super Chats, memberships, custom emoji). Scheduled streams show up under Up next and on the Channels page. Paste a link to one into Record, and Tapedeck records it when it starts.",
            )}
          </p>
          <p className="text-muted">
            {t(
              "Tapedeck saves a stream it noticed late from its start, up to 12 hours back, and fills the gaps when a capture restarts. Once the stream is over, it adds what the chat missed from YouTube's chat replay.",
            )}
          </p>
        </div>
      </Card>
      <Card title={t("Members-only streams")}>
        <div className={rows}>
          <Row
            id="youtube_cookies"
            wide
            group
            label={t("A member's cookies")}
            hint={t(
              "The cookies.txt of youtube.com, exported from a browser signed in to an account with the memberships (e.g. with a “cookies.txt” extension). They are a signed-in session: use a spare account. Stored on the server only, not in backups.",
            )}
          >
            <CookiesField settings={settings} />
          </Row>
        </div>
      </Card>
      <ServiceDefaults platform="youtube" />
    </>
  );
}

// Kick needs no account to record; an account's session token lists the channels it follows. Why its last check
// failed is the section's status.
export function KickSection({ settings }: { settings: Settings }) {
  const { value, patch } = useSettingsDraft();
  const { t } = useT();
  const f = value("settings");
  return (
    <>
      <Card>
        <div className="space-y-3 text-sm text-fg-2">
          <p>
            {t(
              "Nothing to set up. At every check, Tapedeck looks at the channel's page on Kick, without an account, and records the stream with streamlink, chat included.",
            )}
          </p>
          <p className="text-muted">
            {t("If a stream was noticed late or a capture restarted, Tapedeck fills in what's missing from Kick's VOD once the stream is over.")}
          </p>
        </div>
      </Card>
      <Card title={t("Your account (optional)")}>
        <div className={rows}>
          <Row
            id="kick_token"
            wide
            group
            label={t("Session token")}
            hint={t(
              "Only needed to import the channels you follow. Enter the value of the session_token cookie of kick.com from a browser where you are logged in. It lasts until you log out there.",
            )}
          >
            <SecretField
              label={t("Session token")}
              saved={settings.kick_token_set}
              value={f.kick_token}
              onChange={(kick_token) => patch("settings", { kick_token, clear_kick_token: false })}
              removed={f.clear_kick_token}
              onRemove={(clear_kick_token) => patch("settings", { kick_token: "", clear_kick_token })}
            />
          </Row>
        </div>
      </Card>
      <ServiceDefaults platform="kick" />
    </>
  );
}

// Other sites need nothing but streamlink or yt-dlp; their folder template is with the others under Recordings.
export function OtherSitesSection() {
  const { t } = useT();
  return (
    <>
      <Card>
        <div className="space-y-3 text-sm text-fg-2">
          <p>
            {t(
              "Nothing to set up. Paste the address of a page with a live stream into Record and pick Streamlink or yt-dlp to record it with. At every check, Tapedeck asks one of them whether the page is live, at most once a minute.",
            )}
          </p>
          <p className="text-muted">
            {t(
              "Chat isn't saved, and a stream noticed late starts where it was noticed. An address that turns out to be a finished video is saved and then left alone; a short or slow one may be in the recording two or three times. After that, or when a stream is over but its site still shows it, nothing more is recorded until the site goes offline.",
            )}
          </p>
        </div>
      </Card>
      <ServiceDefaults platform="other" />
    </>
  );
}

// A service that was added: what its extension says about it, and the settings it asks for. Why its last check failed is the
// section's status.
export function ExtensionSection({ extension: { id, about, settings } }: { extension: Extension }) {
  const { value, patch } = useSettingsDraft();
  const { t, lang } = useT();
  const f = value("extensions");
  return (
    <>
      {about && (
        <Card>
          <p className="text-sm whitespace-pre-line text-fg-2">{textIn(about, lang)}</p>
        </Card>
      )}
      {settings.length > 0 && (
        <Card title={t("Settings")}>
          <div className={rows}>
            {settings.map(({ key, type, label: named, hint, set }) => {
              const [name, label] = [settingName(id, key), textIn(named, lang)];
              const input = (text: string) => patch("extensions", { [name]: text, [clearName(name)]: false });
              return (
                <Row key={key} id={name} wide group label={label} hint={hint && textIn(hint, lang)}>
                  {type === "secret" ? (
                    <SecretField
                      label={label}
                      saved={set}
                      value={String(f[name])}
                      onChange={input}
                      removed={!!f[clearName(name)]}
                      onRemove={(removed) => patch("extensions", { [name]: "", [clearName(name)]: removed })}
                    />
                  ) : (
                    <input
                      className={`${field} font-mono`}
                      aria-label={label}
                      placeholder={type === "proxy" ? "socks5://user:password@host:1080" : undefined}
                      value={String(f[name])}
                      onChange={(e) => input(e.target.value)}
                    />
                  )}
                </Row>
              );
            })}
          </div>
        </Card>
      )}
      <ServiceDefaults platform={id} />
    </>
  );
}

// Uploading and removing act at once: the file is a credential, never part of the settings draft.
function CookiesField({ settings }: { settings: Settings }) {
  const { act } = useActions();
  const [uploading, run] = useRunning();
  const { t, lang } = useT();
  const file = useRef<HTMLInputElement>(null);
  const cookies = settings.youtube_cookies;
  const now = useNow(60_000);
  const upload = (f: File) =>
    act(async () => {
      await api("/youtube/cookies", "PUT", await f.text());
      return t("Cookies saved");
    });
  const expired = cookies?.expires != null && cookies.expires < now;
  return (
    <span className="flex flex-wrap items-center gap-2">
      {cookies && (
        <span className={`${badge} ${expired ? "bg-danger-soft text-danger" : "bg-ok-soft text-ok"}`}>
          {cookies.expires == null
            ? t("Saved")
            : t(expired ? "Expired {date}" : "Saved · valid until {date}", { date: dateTime(cookies.expires, lang) })}
        </span>
      )}
      <button
        type="button"
        className={`relative ${cookies ? button.small : button.secondary}`}
        disabled={uploading}
        aria-busy={uploading}
        onClick={() => file.current?.click()}
      >
        <Busy on={uploading}>{cookies ? t("Replace") : t("Upload cookies.txt")}</Busy>
      </button>
      <input
        ref={file}
        type="file"
        accept=".txt,text/plain"
        hidden
        onChange={(e) => {
          if (e.target.files?.[0]) run(upload(e.target.files[0]));
          e.target.value = "";
        }}
      />
      {cookies && (
        <ConfirmButton
          label={t("Remove")}
          onConfirm={() =>
            act(async () => {
              await api("/youtube/cookies", "DELETE");
              return t("Cookies removed");
            })
          }
        />
      )}
    </span>
  );
}

// The Twitch app, the optional account login and the personal token.
export function TwitchSection({ settings }: { settings: Settings }) {
  const { value, patch } = useSettingsDraft();
  const { t } = useT();
  const [tokenHelp, setTokenHelp] = useState(false);
  const f = value("settings");
  return (
    <>
      <Card title={t("App credentials")}>
        <div className={rows}>
          <TwitchAppFields
          clientId={f.client_id}
          secret={f.client_secret}
          secretSaved={settings.client_secret_set}
          onClientId={(client_id) => patch("settings", { client_id })}
            onSecret={(client_secret) => patch("settings", { client_secret })}
          />
        </div>
      </Card>
      <Card title={t("Account")}>
        <div className={rows}>
          <div className="pb-4">
            <TwitchAccount settings={settings} />
          </div>
          <Row
            id="oauth_token"
            wide
            group
            label={t("Personal OAuth token")}
            hint={
              <>
                {t("Optional. Lets streamlink watch as you, which unlocks 1440p. Treat it like a password.")}{" "}
                <button type="button" aria-expanded={tokenHelp} onClick={() => setTokenHelp(!tokenHelp)} className={`${link} underline`}>
                  {t("How do I get it?")}
                </button>
              </>
            }
          >
            <div className="space-y-2">
              <SecretField
                label={t("Personal OAuth token")}
                saved={settings.oauth_token_set}
                value={f.oauth_token}
                onChange={(oauth_token) => patch("settings", { oauth_token, clear_oauth_token: false })}
                removed={f.clear_oauth_token}
                onRemove={(clear_oauth_token) => patch("settings", { oauth_token: "", clear_oauth_token })}
                placeholder={t("About 30 letters and digits")}
              />
              {tokenHelp && <TokenHelp />}
            </div>
          </Row>
        </div>
      </Card>
      <ServiceDefaults platform="twitch" />
    </>
  );
}

// Client ID and secret of the Twitch app, with how to register one (open until an ID is entered); rows for a `rows` list.
export function TwitchAppFields({
  clientId,
  secret,
  secretSaved,
  onClientId,
  onSecret,
}: {
  clientId: string;
  secret: string;
  secretSaved: boolean;
  onClientId: (v: string) => void;
  onSecret: (v: string) => void;
}) {
  const { t } = useT();
  const [help, setHelp] = useState(!clientId);
  return (
    <>
      <div className="space-y-2 pb-4">
        <button type="button" aria-expanded={help} onClick={() => setHelp(!help)} className={`text-xs ${link}`}>
          {t("How do I get these?")}
        </button>
        {help && (
          <ol className={`${inset} list-decimal space-y-1 pl-8 text-sm text-fg-2`}>
            <li>
              <p>
                {rich(t("Open the {console} and click {register}."), {
                  console: <ExternalLink href="https://dev.twitch.tv/console/apps">Twitch Developer Console</ExternalLink>,
                  register: <b className="font-medium">Register Your Application</b>,
                })}
              </p>
            </li>
            <li>{t("Any name; OAuth Redirect URL http://localhost; category Application Integration; client type Confidential.")}</li>
            <li>{t("Open the app, copy its Client ID, click New Secret and copy the secret.")}</li>
          </ol>
        )}
      </div>
      <Row id="client_id" wide label={t("Client ID")}>
        <input className={field} autoComplete="off" value={clientId} onChange={(e) => onClientId(e.target.value)} />
      </Row>
      <Row id="client_secret" wide group label={t("Client Secret")}>
        <SecretField label={t("Client Secret")} saved={secretSaved} value={secret} onChange={onSecret} />
      </Row>
    </>
  );
}

function TokenHelp() {
  const { toast } = useActions();
  const { t } = useT();
  return (
    <div className={`space-y-2 ${inset} text-xs text-muted`}>
      <ol className="list-decimal space-y-1 pl-4">
        <li>{rich(t("Open {site} in your browser and log in."), { site: <span className="text-fg">twitch.tv</span> })}</li>
        <li>
          {rich(t("Open the developer console: {keys}. If Chrome blocks pasting, type {command} first."), {
            keys: (
              <>
                <span className="text-fg">F12</span> › <span className="text-fg">Console</span>
              </>
            ),
            command: <code className="text-fg">allow pasting</code>,
          })}
        </li>
        <li>{t("Paste this and press Enter:")}</li>
      </ol>
      <div className="flex items-start gap-2">
        <code className="min-w-0 flex-1 rounded-lg bg-surface p-2 break-all text-fg">{TOKEN_SNIPPET}</code>
        <CopyButton text={TOKEN_SNIPPET} className={button.small} onError={(message) => toast(false, message)} />
      </div>
      <p>{t("Paste the printed value (about 30 letters and digits, without quotes) above and save.")}</p>
    </div>
  );
}
