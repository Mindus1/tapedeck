import { useEffect, useState } from "react";
import { api, type Settings } from "../_lib/api";
import { rich, useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { ActionButton, button, ConfirmButton, ExternalLink } from "./ui";

type Device = { user_code: string; verification_uri: string; device_code: string; interval: number; expires_in: number };

// Logging in with a Twitch account (the device-code flow: approve a code on twitch.tv). It lets Tapedeck
// import the channels you follow, and stands in for the client secret if the app has none.
export function TwitchAccount({ settings }: { settings: Settings }) {
  const { act, toast } = useActions();
  const { t } = useT();
  const [device, setDevice] = useState<Device | null>(null);

  useEffect(() => {
    if (!device) return;
    const until = Date.now() + device.expires_in * 1000;
    const timer = setInterval(async () => {
      if (Date.now() > until) {
        setDevice(null);
        return toast(false, t("The code expired. Start again."));
      }
      try {
        const { login } = await api<{ login: string | null }>("/twitch/device/poll", "POST", { device_code: device.device_code });
        if (login) {
          setDevice(null);
          toast(true, t("Connected as {name}", { name: login }));
        }
      } catch (e) {
        setDevice(null);
        toast(false, (e as Error).message);
      }
    }, Math.max(device.interval, 5) * 1000);
    return () => clearInterval(timer);
  }, [device, toast, t]);

  if (!settings.client_id) return <p className="text-sm text-muted">{t("Save a Client ID first")}</p>;
  if (settings.twitch_account)
    return (
      <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
        <p>
          {rich(t("Connected as {name}. You can import the channels you follow under Channels."), {
            name: <span className="font-medium">{settings.twitch_account}</span>,
          })}
        </p>
        <ConfirmButton label={t("Disconnect")} onConfirm={() => act(() => api("/twitch/account", "DELETE").then(() => t("Disconnected")))} />
      </div>
    );
  if (device)
    return (
      <div className="space-y-3 text-sm">
        <p>
          {rich(t("Open {link} and enter this code:"), {
            link: <ExternalLink href={device.verification_uri}>twitch.tv/activate</ExternalLink>,
          })}
        </p>
        <p className="font-mono text-2xl font-medium tracking-widest">{device.user_code}</p>
        <p className="text-xs text-muted">{t("Waiting for you to approve it on Twitch…")}</p>
      </div>
    );
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
      <p className="max-w-xl text-muted">
        {t(
          "Connect your Twitch account to import the channels you follow. It also lets an app without a client secret work, though Tapedeck then only notices a stream start at the next check.",
        )}
      </p>
      <ActionButton className={button.secondary} onClick={() => act(async () => void setDevice(await api<Device>("/twitch/device", "POST")))}>
        {t("Connect Twitch account")}
      </ActionButton>
    </div>
  );
}
