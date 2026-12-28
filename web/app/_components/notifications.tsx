import { useCallback, useState } from "react";
import { api, endPush, type NotifyTarget, pushState, type Schedule } from "../_lib/api";
import { useT } from "../_lib/i18n";
import { keyBytes, pushBlock, type PushBlock, pushEnv, pushSubscription, pushTurn } from "../_lib/push";
import { serviceName } from "../_lib/services";
import { useLive } from "../_lib/use-live";
import { useActions } from "./actions";
import { CloseIcon, PlusIcon } from "./icons";
import { useSettingsDraft } from "./settings-draft";
import { useShell } from "./shell";
import { ActionButton, badge, button, caption, Card, checkbox, field, flash, Label, Menu, Notice, Row, rows, Select, Skeleton, Spinner, Toggle, useRunning } from "./ui";

// English source strings; show them with t()
const KINDS: [NotifyTarget["kind"], string, string][] = [
  ["ntfy", "ntfy", "Topic URL, e.g. https://ntfy.sh/my-tapedeck"],
  ["discord", "Discord", "Webhook URL from the channel's Integrations settings"],
  ["telegram", "Telegram", "Bot token from @BotFather"],
  ["webhook", "Webhook", "URL that gets a JSON POST (Home Assistant, n8n …)"],
];

// event, checkbox label, short label for the list
const EVENTS: [NotifyTarget["events"][number], string, string][] = [
  ["live", "Recording started", "Started"],
  ["saved", "Recording saved", "Saved"],
  ["problems", "Problems (failed, damaged, disk, locked logins)", "Problems"],
];

const toggle = <V,>(list: V[], value: V, on: boolean) => (on ? [...list, value] : list.filter((x) => x !== value));

// Where a target sends to, short: the URL's host, or the Telegram chat.
function destination(target: NotifyTarget) {
  if (target.kind === "telegram") return target.chat_id && `chat ${target.chat_id}`;
  try {
    return new URL(target.url).host;
  } catch {
    return target.url;
  }
}

const BLOCKED: Record<PushBlock, string> = {
  unsupported: "This browser can't show push notifications.",
  insecure: "Browsers allow push notifications only over HTTPS. Open Tapedeck through an https:// address.",
  install: "On an iPhone or iPad, add Tapedeck to the home screen first, then turn this on in the app.",
  blocked: "Notifications are blocked for this site. Allow them in the browser's site settings.",
};

type Device = { block: PushBlock | null; endpoint: string | null; events: NotifyTarget["events"] };
const OFF = { endpoint: null, events: [] };

// Push notifications to this browser or installed app itself. They apply at once: they belong to this browser, not to
// the server's settings.
export function DeviceCard({ viewer, onState }: { viewer: boolean; onState?: (on: boolean) => void }) {
  const { act, toast } = useActions();
  const { t } = useT();
  const [device, setDevice] = useState<Device | null>(null);
  const [busy, run] = useRunning();
  const load = useCallback(async () => {
    const block = pushBlock(pushEnv());
    const state = block ? null : await pushState();
    setDevice({ block, ...(state ?? OFF) });
    onState?.(state != null);
  }, [onState]);
  const error = useLive(load, ["settings"]);
  const offered = EVENTS.filter(([event]) => !viewer || event !== "problems");

  const save = (subscription: PushSubscription, events: NotifyTarget["events"]) => {
    const { endpoint, keys } = subscription.toJSON();
    return api("/push/subscription", "PUT", { endpoint, keys, events });
  };
  const turnOn = async () => {
    // both at once, as Safari and Firefox only ask right after a click
    const [, permission] = await Promise.all([navigator.serviceWorker.register("/sw.js"), Notification.requestPermission()]);
    // a dismissed prompt changes nothing on the card; a refusal does, as the reload after this says it is blocked
    if (permission === "default") toast(false, t("To turn this on, allow notifications when the browser asks."));
    if (permission !== "granted") return;
    const { key } = await api<{ key: string }>("/push/key");
    const { pushManager } = await navigator.serviceWorker.ready;
    await pushTurn(async () => {
      // one left from before may be for another key, which the browser refuses to replace
      await (await pushManager.getSubscription())?.unsubscribe();
      const subscription = await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(key) });
      await save(subscription, offered.map(([event]) => event));
    });
  };
  const pick = async (events: NotifyTarget["events"]) => {
    setDevice({ ...device!, events });
    await pushTurn(async () => {
      const subscription = await pushSubscription();
      // gone once the permission is: the reload after this says so
      if (subscription) await save(subscription, events);
    });
  };
  // one change at a time; the reload after it, also after a failure, shows what holds
  const change = (work: () => Promise<unknown>) => {
    if (!busy) run(act(async () => void (await work())).then(load));
  };

  return (
    <Card title={t("This device")}>
      {/* around every state, so the settings search always finds it */}
      <div id="this_device" className={flash}>
        {!device ? (
          error ? <Notice text={error} /> : <Skeleton className="h-14 w-full rounded sm:h-6" />
        ) : device.block ? (
          <p className="animate-fade text-sm text-muted">{t(BLOCKED[device.block])}</p>
        ) : (
          <div className={`animate-fade ${rows}`}>
            <Row label={t("Notify on this device")}>
              <span className="flex items-center gap-3">
                {/* after a moment, like a button's */}
                {busy && <Spinner className="size-4 border-2 transition-opacity delay-150 starting:opacity-0" />}
                <Toggle checked={!!device.endpoint} onChange={(on) => change(on ? turnOn : endPush)} />
              </span>
            </Row>
            {device.endpoint && (
              <div className="space-y-4 pt-4 text-sm">
                <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
                  {offered.map(([event, label]) => (
                    <label key={event} className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        className={checkbox}
                        disabled={busy}
                        checked={device.events.includes(event)}
                        onChange={(e) => change(() => pick(toggle(device.events, event, e.target.checked)))}
                      />
                      {t(label)}
                    </label>
                  ))}
                </div>
                <ActionButton
                  className={button.small}
                  onClick={() => act(() => api("/push/test", "POST", { endpoint: device.endpoint }).then(() => t("Test sent")))}
                >
                  {t("Send test")}
                </ActionButton>
              </div>
            )}
          </div>
        )}
      </div>
    </Card>
  );
}

// Where to send notifications about recordings, each with its own events and a test button.
export function NotificationsSection() {
  const { value, patch } = useSettingsDraft();
  const { act } = useActions();
  const { t } = useT();
  const { targets } = value("notify");
  const services = useShell().services.filter((s) => s.id !== "missing").map((s) => s.id);
  // one a target names stays in view while it isn't installed: the target is still only about it, and it can be taken out
  const listed = (target: NotifyTarget) => [...services, ...target.services.filter((id) => !services.includes(id))];
  const [editing, setEditing] = useState<number | null>(null);
  // the channel to add to the target being edited: picking alone adds none, as the arrow keys go through them all
  const [picked, setPicked] = useState("");
  const [channels, setChannels] = useState<Schedule[]>([]);
  // a channel has a schedule per kind; one entry each
  const load = useCallback(async () => setChannels([...new Map((await api<Schedule[]>("/channels")).map((c) => [c.login, c])).values()]), []);
  useLive(load, ["schedules"]);
  const name = (login: string) => channels.find((c) => c.login === login)?.display_name ?? login;
  const scope = (target: NotifyTarget) =>
    [...listed(target).filter((id) => target.services.includes(id)).map((id) => serviceName(id, t)), ...target.channels.map(name)].join(", ");
  const kindOf = (target: NotifyTarget) => t(KINDS.find(([k]) => k === target.kind)![1]);
  const called = (target: NotifyTarget) => `${kindOf(target)} ${destination(target) || t("Not set")}`;
  const set = (next: NotifyTarget[]) => patch("notify", { targets: next });
  const change = (i: number, p: Partial<NotifyTarget>) => set(targets.map((target, j) => (j === i ? { ...target, ...p } : target)));
  const add = () => {
    set([...targets, { kind: "ntfy", url: "", chat_id: "", events: ["live", "problems"], services: [], channels: [] }]);
    setEditing(targets.length);
  };
  const remove = (i: number) => {
    set(targets.filter((_, j) => j !== i));
    // the targets are told apart by their place: the one being edited moves up when one above it goes
    setEditing((open) => (open === null || open < i ? open : open === i ? null : open - 1));
  };
  const test = (target: NotifyTarget) => act(() => api("/notify/test", "POST", target).then(() => t("Test sent")));

  return (
    <Card title={t("Messengers and webhooks")}>
      {targets.length === 0 && <p className="text-sm text-muted">{t("No notifications yet. Add ntfy, Discord, Telegram or a webhook.")}</p>}
      <ul id="notify_targets" className={`${rows} ${flash}`}>
        {targets.map((target, i) =>
          editing === i ? (
            <li key={i} className="py-4 first:pt-0 last:pb-0">
              <fieldset className="space-y-3 rounded-xl border border-border p-4">
                <div className="grid gap-3 sm:grid-cols-[10rem_1fr]">
                  <Label text={t("Service")}>
                    <Select value={target.kind} onChange={(e) => change(i, { kind: e.target.value as NotifyTarget["kind"] })}>
                      {KINDS.map(([kind, label]) => (
                        <option key={kind} value={kind}>
                          {t(label)}
                        </option>
                      ))}
                    </Select>
                  </Label>
                  <Label text={t(KINDS.find(([k]) => k === target.kind)![2])}>
                    <input className={`${field} font-mono`} value={target.url} onChange={(e) => change(i, { url: e.target.value })} autoComplete="off" />
                  </Label>
                </div>
                {target.kind === "telegram" && (
                  <Label text={t("Chat ID (message the bot, then see api.telegram.org/bot<token>/getUpdates)")}>
                    <input className={`${field} font-mono sm:w-64`} value={target.chat_id} onChange={(e) => change(i, { chat_id: e.target.value })} />
                  </Label>
                )}
                <div className="space-y-2 text-sm">
                  <p className={caption}>{t("Only for (nothing picked: all channels)")}</p>
                  <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
                    {listed(target).map((service) => (
                      <label key={service} className="flex items-center gap-2">
                        <input
                          type="checkbox"
                          className={checkbox}
                          checked={target.services.includes(service)}
                          onChange={(e) => change(i, { services: toggle(target.services, service, e.target.checked) })}
                        />
                        {service === "other" ? t("All other sites") : t("All {service} channels", { service: serviceName(service, t) })}
                      </label>
                    ))}
                    {target.channels.map((login) => (
                      <span key={login} className={`${badge} gap-1.5 bg-raised text-fg-2`}>
                        {name(login)}
                        <button
                          type="button"
                          className="text-muted transition-colors hover:text-fg"
                          aria-label={t("Remove {name}", { name: name(login) })}
                          onClick={() => change(i, { channels: toggle(target.channels, login, false) })}
                        >
                          <CloseIcon className="size-3.5" />
                        </button>
                      </span>
                    ))}
                    <span className="flex flex-wrap items-center gap-2">
                      <Select className="w-52" value={picked} aria-label={t("Channel")} onChange={(e) => setPicked(e.target.value)}>
                        <option value="">{t("Pick a channel")}</option>
                        {channels
                          .filter((c) => !target.channels.includes(c.login))
                          .map((c) => (
                            <option key={c.login} value={c.login}>
                              {c.display_name}
                            </option>
                          ))}
                      </Select>
                      <button
                        type="button"
                        className={button.secondary}
                        disabled={!picked}
                        onClick={() => {
                          change(i, { channels: toggle(target.channels, picked, true) });
                          setPicked("");
                        }}
                      >
                        {t("Add")}
                      </button>
                    </span>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-sm">
                  {EVENTS.map(([event, label]) => (
                    <label key={event} className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        className={checkbox}
                        checked={target.events.includes(event)}
                        onChange={(e) => change(i, { events: toggle(target.events, event, e.target.checked) })}
                      />
                      {t(label)}
                    </label>
                  ))}
                  <span className="ml-auto flex gap-2">
                    <ActionButton className={button.small} disabled={!target.url.trim()} onClick={() => test(target)}>
                      {t("Send test")}
                    </ActionButton>
                    <button
                      type="button"
                      className={button.small}
                      onClick={() => {
                        setEditing(null);
                        setPicked("");
                      }}
                    >
                      {t("Done")}
                    </button>
                  </span>
                </div>
              </fieldset>
            </li>
          ) : (
            <li key={i} className="flex flex-wrap items-center gap-x-3 gap-y-2 py-3 first:pt-0 last:pb-0">
              <span className="w-20 text-sm font-medium">{kindOf(target)}</span>
              <span className="min-w-0 flex-1 truncate font-mono text-sm text-fg-2">{destination(target) || t("Not set")}</span>
              <span className="flex flex-wrap gap-1">
                {EVENTS.filter(([event]) => target.events.includes(event)).map(([event, , short]) => (
                  <span key={event} className={`${badge} bg-raised text-muted`}>
                    {t(short)}
                  </span>
                ))}
                {scope(target) && (
                  <span className={`${badge} max-w-56 bg-accent-soft text-accent-text`} title={scope(target)}>
                    <span className="truncate">{t("Only {list}", { list: scope(target) })}</span>
                  </span>
                )}
              </span>
              <ActionButton className={button.small} disabled={!target.url.trim()} aria-label={`${t("Send test")}: ${called(target)}`} onClick={() => test(target)}>
                {t("Send test")}
              </ActionButton>
              <Menu
                label={t("Actions for {name}", { name: called(target) })}
                items={[
                  { label: t("Edit"), onClick: () => setEditing(i) },
                  { label: t("Remove"), danger: true, onClick: () => remove(i) },
                ]}
              />
            </li>
          ),
        )}
      </ul>
      <button type="button" className={`${button.secondary} mt-4`} onClick={add}>
        <PlusIcon />
        {t("Add a notification")}
      </button>
    </Card>
  );
}
