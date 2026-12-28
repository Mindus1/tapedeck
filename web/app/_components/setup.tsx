import { type ReactNode, useState } from "react";
import { api, type Settings, twitchConnected } from "../_lib/api";
import { useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { FolderField } from "./folder-picker";
import { CheckIcon, PlusIcon } from "./icons";
import { TwitchAppFields } from "./services";
import { button, panel, Row, rows, SubmitButton, useSubmit } from "./ui";

// First run: connect Twitch and pick the folder, then record a first channel. Only Twitch needs step 1.
export function Setup({ settings, onRecord }: { settings: Settings; onRecord: () => void }) {
  const connected = twitchConnected(settings);
  const { t } = useT();
  return (
    <section className={`${panel} p-5`}>
      <h2 className="text-lg font-medium">{t("Get started")}</h2>
      <p className="mt-1 text-sm text-muted">
        {t("After these two steps, recordings start on their own whenever a channel goes live. Only Twitch needs the first one: for any other service, go straight to step 2.")}
      </p>
      <ol className="mt-6 space-y-6">
        <Step n={1} title={t("Connect Twitch and pick a folder")} done={connected} current={!connected}>
          <Connect settings={settings} />
        </Step>
        <Step n={2} title={t("Record your first channel")} done={false} current>
          <button type="button" className={button.primary} onClick={onRecord}>
            <PlusIcon />
            {t("Record a channel")}
          </button>
        </Step>
      </ol>
    </section>
  );
}

function Step({ n, title, done, current, children }: { n: number; title: string; done: boolean; current: boolean; children: ReactNode }) {
  return (
    <li className="flex gap-4">
      <span
        className={`inline-flex size-7 shrink-0 items-center justify-center rounded-full text-sm font-medium ${
          done ? "bg-ok-soft text-ok" : current ? "bg-accent text-white" : "bg-raised text-muted"
        }`}
      >
        {done ? <CheckIcon /> : n}
      </span>
      <div className="min-w-0 flex-1 space-y-3 pt-0.5">
        <h3 className={`font-medium ${current ? "" : "text-muted"}`}>{title}</h3>
        {current && children}
      </div>
    </li>
  );
}

function Connect({ settings }: { settings: Settings }) {
  const { act } = useActions();
  const { t } = useT();
  const [clientId, setClientId] = useState(settings.client_id);
  const [secret, setSecret] = useState("");
  const [path, setPath] = useState(settings.download_path);
  // the folder alone, for whoever records from another service
  const folder = !clientId.trim() && !secret.trim() && path !== settings.download_path;
  const save = () =>
    act(async () => {
      await api("/settings", "PUT", {
        client_id: clientId,
        client_secret: secret,
        oauth_token: "",
        poll_interval_secs: settings.poll_interval_secs,
        download_path: path,
      });
      return folder ? t("Settings saved") : t("Twitch connected");
    });
  const [saving, onSubmit] = useSubmit(() => save());
  return (
    <form className="max-w-2xl" onSubmit={onSubmit}>
      <div className={rows}>
        <TwitchAppFields clientId={clientId} secret={secret} secretSaved={settings.client_secret_set} onClientId={setClientId} onSecret={setSecret} />
        <Row wide group label={t("Save recordings in")}>
          <FolderField label={t("Save recordings in")} required value={path} onChange={setPath} />
        </Row>
      </div>
      <SubmitButton className={`${button.primary} mt-4`} running={saving} disabled={!folder && (!clientId.trim() || (!secret.trim() && !settings.client_secret_set))}>
        {folder ? t("Save") : t("Connect")}
      </SubmitButton>
    </form>
  );
}
