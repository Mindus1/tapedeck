import { type ReactNode, useCallback, useRef, useState } from "react";
import { api, type ChannelResult, type Policy, type Retention, type Rules, type RulesWithDefaults, type StorageSettings, type Transcoding } from "../_lib/api";
import { serverText } from "../_lib/format";
import { type T, useT } from "../_lib/i18n";
import { useKept, useLive } from "../_lib/use-live";
import { can, type Platform, platformOf, serviceName, twinInput, twinText } from "../_lib/services";
import { useActions } from "./actions";
import { CleanupDialog, type CleanupScope } from "./cleanup-dialog";
import { ChevronIcon, SearchIcon } from "./icons";
import { ChannelOption } from "./record-dialog";
import { useShell } from "./shell";
import { UnsavedNote, useUnsaved } from "./unsaved";
import { CODECS } from "./storage-settings";
import { ActionButton, button, Card, disclosureArrow, field, flash, Label, link, Notice, panel, Select, Skeleton, SubmitButton, summary, useSubmit } from "./ui";

const list = (text: string) =>
  text
    .split(",")
    .map((w) => w.trim())
    .filter(Boolean);

// When an every-stream or planned schedule of the channel may start a recording, and what comes with it.
export function ChannelRules({ login, name }: { login: string; name: string }) {
  const path = `/channels/${encodeURIComponent(login)}/rules`;
  const [loaded, setLoaded] = useKept<[RulesWithDefaults, StorageSettings] | null>(path, null);
  // this server's encoders
  const load = useCallback(
    async () => setLoaded(await Promise.all([api<RulesWithDefaults>(path), api<StorageSettings>("/storage/settings")])),
    [path, setLoaded],
  );
  const error = useLive(load, ["schedules", "settings"]);
  const [open, setOpen] = useState<string[]>([]);
  const { t } = useT();
  if (!loaded) return error ? <Notice text={error} /> : <CardSkeleton rows={5} />;
  const [rules, storage] = loaded;
  return (
    <Card title={t("Rules")}>
      {/* remount when saved values come back, so the form shows them; the open groups stay */}
      <RulesForm
        key={JSON.stringify(rules)}
        platform={platformOf(login)}
        name={name}
        path={path}
        initial={rules}
        defaults={rules.defaults}
        above={rules.transcoding}
        storage={storage}
        open={open}
        onOpen={setOpen}
      />
    </Card>
  );
}

// A service's defaults for what its channels' rules and cleanup rules leave unset.
export function ServiceDefaults({ platform }: { platform: Platform }) {
  const [loaded, setLoaded] = useState<[Rules, Policy & { expired_now: number }, StorageSettings] | null>(null);
  const load = useCallback(
    async () =>
      setLoaded(
        await Promise.all([
          api<Rules>(`/services/${platform}/rules`),
          api<Policy & { expired_now: number }>(`/services/${platform}/retention`),
          api<StorageSettings>("/storage/settings"),
        ]),
      ),
    [platform],
  );
  // history: tonight's count goes by the recordings and their stars
  const error = useLive(load, ["schedules", "settings", "history"]);
  const [open, setOpen] = useState<string[]>([]);
  const { t } = useT();
  // the settings search scrolls to either before they are in
  if (!loaded)
    return error ? (
      <Notice text={error} />
    ) : (
      <>
        <div id="default_rules" className={flash}>
          <CardSkeleton rows={5} />
        </div>
        <div id="default_cleanup" className={flash}>
          <CardSkeleton rows={1} />
        </div>
      </>
    );
  const [rules, policy, storage] = loaded;
  return (
    <>
      <div id="default_rules" className={flash}>
        <Card title={t("Default rules")}>
          <p className="-mt-2 mb-4 text-sm text-muted">{t("For every channel of this service that leaves a rule unset on its page.")}</p>
          <RulesForm
            key={JSON.stringify(rules)}
            platform={platform}
            path={`/services/${platform}/rules`}
            initial={rules}
            above={{
              codec: storage.transcode_codec,
              encoder: storage.transcode_encoder,
              args: storage.transcode_args,
              same: storage.transcode_same,
            }}
            storage={storage}
            open={open}
            onOpen={setOpen}
          />
        </Card>
      </div>
      <div id="default_cleanup" className={flash}>
        <Card title={t("Default cleanup")}>
          {/* as on a channel's page, not remounted for tonight's count */}
          <CleanupForm key={JSON.stringify({ ...policy, expired_now: 0 })} path={`/services/${platform}/retention`} scope={{ service: platform }} initial={policy} />
        </Card>
      </div>
    </>
  );
}

// A card of rules while they load: its title, a line, a row per group, the save button.
function CardSkeleton({ rows }: { rows: number }) {
  return (
    <div aria-hidden className={`animate-wait space-y-4 ${panel} p-5`}>
      <div className="py-1.5"><Skeleton className="h-5 w-24 rounded" /></div>
      <Skeleton className="h-3 w-2/3 rounded" />
      <div className="space-y-3">
        {Array.from({ length: rows }, (_, i) => (
          <Skeleton key={i} className="h-11.5 rounded-xl" />
        ))}
      </div>
      <Skeleton className="h-9.5 w-28 rounded-lg" />
    </div>
  );
}

const onOff = (v: boolean | null | undefined) => (v == null ? "default" : v ? "on" : "off");
const fromOnOff = (v: string) => (v === "default" ? null : v === "on");

// An option that is on, off, or what the defaults say (`fallback`, shown in the first entry).
function OnOff({ label, value, fallback, onChange }: { label: string; value: string; fallback: string; onChange: (v: string) => void }) {
  const { t } = useT();
  return (
    <Label text={label}>
      <Select value={value} onChange={(e) => onChange(e.target.value)}>
        <option value="default">{fallback}</option>
        <option value="on">{t("On")}</option>
        <option value="off">{t("Off")}</option>
      </Select>
    </Label>
  );
}

const defaultText = (t: T, value: string | number) => t("Default: {value}", { value });

// Who gets a slot at the recording limit; English source strings, show them with t()
const PRIORITIES: [number, string][] = [
  [1, "High"],
  [0, "Normal"],
  [-1, "Low"],
];
const priorityName = (rank: number | null | undefined) => PRIORITIES.find(([r]) => r === (rank ?? 0))?.[1] ?? "Normal";

// A rule's labelled field, with "Off" beside it where the channel's service sets that rule (`canOff`): off is none
// for this channel, while an empty field takes the service's. Beside the label, not in it, so the field's name stays
// the label's text.
function RuleField({
  label,
  canOff,
  off,
  onOff,
  offTitle,
  children,
}: {
  label: string;
  canOff: boolean;
  off: boolean;
  onOff: (off: boolean) => void;
  offTitle?: string; // what Off means, where it isn't "none"
  children: ReactNode;
}) {
  const { t } = useT();
  const field = <Label text={label}>{children}</Label>;
  if (!canOff) return field;
  return (
    <div className="flex items-end gap-2">
      <div className="min-w-0 flex-1">{field}</div>
      <button
        type="button"
        className={button.secondary}
        aria-pressed={off}
        aria-label={`${label}: ${t("Off")}`}
        title={offTitle ?? t("None for this channel, whatever its service sets")}
        onClick={() => onOff(!off)}
      >
        {t("Off")}
      </button>
    </div>
  );
}

// What a channel is called, to search other platforms for: without a key's prefix or a handle's @, and never a
// YouTube channel id, which is all a YouTube channel without a handle has as its name here.
const searchable = (name: string) => {
  const key = name.includes(":") && platformOf(name) !== "missing";
  const bare = key ? name.slice(name.indexOf(":") + 1) : name.replace(/^@/, "");
  return /^UC[\w-]{22}$/.test(bare) ? "" : bare;
};

// A simulcast twin's field, with a search on its platform for what's typed, or for this channel's name.
function TwinField({
  platform,
  service,
  name,
  value,
  onChange,
}: {
  platform: Platform;
  service: string;
  name: string;
  value: string;
  onChange: (text: string) => void;
}) {
  const { t } = useT();
  const [found, setFound] = useState<{ list: ChannelResult[]; error?: string } | null>(null);
  // the latest search, so an answer to an earlier one (or to text typed over) is dropped
  const latest = useRef(0);
  const term = value.trim() || searchable(name);
  const search = async () => {
    const mine = ++latest.current;
    // without a search by name, a name is looked up as the channel's: on YouTube as a handle
    const q = can(platform, "search") ? term : twinInput(platform, term);
    const answer = await api<ChannelResult[]>(`/search/channels?q=${encodeURIComponent(q)}&platform=${platform}`).then(
      // a pasted link can point at another platform's channel
      (list) => ({ list: list.filter((c) => platformOf(c.broadcaster_login) === platform) }),
      (e: Error) => ({ list: [], error: e.message }),
    );
    if (mine === latest.current) setFound(answer);
  };
  return (
    <>
      {/* the button beside the label, not in it, so the field's name stays the label's text */}
      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <Label text={t("Same streams on {service} (simulcast)", { service })}>
            <input
              className={field}
              placeholder={platform === "youtube" ? t("@handle or link, for its chat") : t("Channel name or link, for its chat")}
              value={value}
              onChange={(e) => {
                latest.current++;
                setFound(null);
                onChange(e.target.value);
              }}
            />
          </Label>
        </div>
        <ActionButton
          className={button.secondaryIcon}
          aria-label={t("Search {service}", { service })}
          title={t("Search {service}", { service })}
          disabled={!term}
          onClick={search}
        >
          <SearchIcon />
        </ActionButton>
      </div>
      {/* a cell of its own: the group's grid lines its fields up at the bottom */}
      {found && (
        <div className="animate-fade rounded-xl border border-border p-1 @xl:col-span-2">
          {found.error ? (
            <p role="alert" className="px-2 py-1.5 text-xs text-danger">{t("Search failed: {error}", { error: serverText(found.error, t) })}</p>
          ) : found.list.length === 0 ? (
            <p role="status" className="px-2 py-1.5 text-sm text-muted">{t("Nothing found")}</p>
          ) : (
            <ul aria-label={t("Channels")} className="space-y-0.5">
              {found.list.map((c) => (
                <li key={c.broadcaster_login}>
                  <ChannelOption
                    c={c}
                    onClick={() => {
                      // as a saved twin shows, and the server reads it back without a lookup
                      onChange(twinText(c.broadcaster_login));
                      setFound(null);
                    }}
                  />
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </>
  );
}

// A folding group of rules; closed, it still says how many of them are set.
function Group({
  title,
  set,
  open,
  onOpen,
  children,
}: {
  title: string;
  set: string[];
  open: string[];
  onOpen: (open: string[]) => void;
  children: ReactNode;
}) {
  const { t } = useT();
  const count = set.filter((v) => v !== "" && v !== "default").length;
  return (
    <details
      open={open.includes(title)}
      onToggle={(e) => e.currentTarget.open !== open.includes(title) && onOpen(e.currentTarget.open ? [...open, title] : open.filter((g) => g !== title))}
      className="group overflow-hidden rounded-xl border border-border"
    >
      <summary className={`${summary} gap-2 px-4 py-3 text-sm font-medium hover:bg-raised focus-visible:-outline-offset-2`}>
        <ChevronIcon className={`text-muted ${disclosureArrow}`} />
        {t(title)}
        {count > 0 && <span className="ml-auto text-xs font-normal text-muted">{t("{n} set", { n: count })}</span>}
      </summary>
      {/* fields of a row line up whatever their labels' length: the space goes above a short one */}
      <div className="grid items-end gap-4 px-4 pt-1 pb-4 @xl:grid-cols-2">{children}</div>
    </details>
  );
}

// A channel's rules (`defaults`: its service's, for what it leaves unset), or a service's defaults.
function RulesForm({
  platform,
  name = "",
  path,
  initial,
  defaults,
  above,
  storage,
  open,
  onOpen,
}: {
  platform: Platform;
  name?: string; // a channel's, to search its twins by
  path: string;
  initial: Rules;
  defaults?: Rules;
  above: Transcoding; // how the level above transcodes: the service's defaults with Settings, or Settings
  storage: StorageSettings; // this server's encoders
  open: string[];
  onOpen: (open: string[]) => void;
}) {
  const { act } = useActions();
  const { t } = useT();
  const { settings, services } = useShell();
  // a channel can have a simulcast twin on each of them
  const chats = services.filter((s) => s.chat).map((s) => s.id);
  // where recordings can go: the download path, then the root folders added to it
  const roots = settings ? [settings.download_path, ...settings.root_folders.map((r) => r.path)] : [];
  // as last saved, to tell what isn't
  const [saved, setSaved] = useState({
    root: initial.root ?? "",
    games: initial.games.join(", "),
    exclude: initial.exclude.join(", "),
    noExclude: initial.no_exclude,
    pause: onOff(initial.pause),
    pauseMinutes: initial.pause_minutes?.toString() ?? "",
    from: initial.hours?.[0]?.toString() ?? "",
    to: initial.hours?.[1]?.toString() ?? "",
    min: initial.min_minutes?.toString() ?? "",
    resume: initial.resume_minutes?.toString() ?? "",
    chat: onOff(initial.chat),
    transcribe: onOff(initial.transcribe),
    transcode: onOff(initial.transcode),
    // "default": unset; an encoder's "" is Automatic, and arguments' "" (off) the encoder's own
    codec: initial.transcode_codec ?? "default",
    // with a codec of its own, an unset encoder is Automatic
    encoder: initial.transcode_encoder ?? (initial.transcode_codec ? "" : "default"),
    args: initial.transcode_args ?? "",
    argsOff: initial.transcode_args === "",
    same: onOff(initial.transcode_same),
    raids: onOff(initial.raids),
    fromStart: onOff(initial.from_start),
    titles: onOff(initial.track_titles),
    // "": unset. A service's Normal is unset; a channel's is 0, which overrides a service's High or Low.
    priority: initial.priority == null || (!defaults && initial.priority === 0) ? "" : String(initial.priority),
    // by platform, as typed; "": none. One whose service isn't installed has no field, and stays under its key
    twins: Object.fromEntries([
      ...chats.map((p) => [p, ""]),
      ...initial.twins.map((key) => [platformOf(key) === "missing" ? key : platformOf(key), twinText(key)]),
    ]) as Record<Platform, string>,
  });
  const [form, setForm] = useState(saved);
  const dirty = JSON.stringify(form) !== JSON.stringify(saved);
  const update = (patch: Partial<typeof form>) => setForm({ ...form, ...patch });
  const channel = defaults != null;
  const twitch = platform === "twitch";
  const categories = can(platform, "categories");
  // it records the video alone: no chat, no simulcast twins
  const chat = can(platform, "chat");
  const number = (text: string) => (text.trim() === "" ? null : Number(text));
  // what the window's fields stand for while they are empty, and one of them beside a filled one
  const [fromHour, toHour] = defaults?.hours ?? [0, 24];
  // a channel's minimum of 0 is "off": none, whatever its service sets
  const minOff = channel && form.min === "0";
  // what "default" means for an option: the service's default, else the built-in one
  const fallback = (v: boolean | null | undefined, builtIn: boolean) => t((v ?? builtIn) ? "Default (on)" : "Default (off)");
  const own = {
    transcode_codec: form.codec === "default" ? null : (form.codec as Rules["transcode_codec"]),
    transcode_encoder: form.encoder === "default" ? null : form.encoder,
    transcode_args: form.argsOff ? "" : form.args.trim() || null,
    transcode_same: fromOnOff(form.same),
  };
  // a codec or encoder of its own decides the encoder, and the arguments above are for another one (as on the server)
  const ownEncoder = own.transcode_codec != null || own.transcode_encoder != null;
  const codec = own.transcode_codec ?? above.codec;
  const encoders = codec ? storage.encoders[codec as "av1" | "hevc"] : [];
  const encoder = ownEncoder ? (own.transcode_encoder ?? "") : above.encoder;
  // arguments go with a picked encoder only, as in Settings
  const picked = encoders.includes(encoder) ? encoder : "";
  // what an empty arguments field means: the level above's, where they go with this encoder, else the encoder's own
  const inherited = ownEncoder ? "" : above.args;
  // a picked encoder keeps the codec it is for, whatever the levels above change to; the arguments are for the one
  // picked, so they go with Automatic or the default
  const pickEncoder = (value: string) =>
    update(
      value === "" || value === "default"
        ? { encoder: value, args: "", argsOff: false }
        : { encoder: value, codec: form.codec === "default" ? codec : form.codec },
    );
  const codecName = (c: string) => t(CODECS.find(([v]) => v === c)?.[1] ?? "Off");

  const save = () =>
    act(async () => {
      const rules: Rules = {
        games: list(form.games),
        exclude: list(form.exclude),
        no_exclude: form.noExclude,
        pause: fromOnOff(form.pause),
        pause_minutes: number(form.pauseMinutes),
        hours: form.from !== "" || form.to !== "" ? [number(form.from) ?? fromHour, number(form.to) ?? toHour] : null,
        min_minutes: number(form.min),
        resume_minutes: number(form.resume),
        chat: fromOnOff(form.chat),
        transcribe: fromOnOff(form.transcribe),
        transcode: fromOnOff(form.transcode),
        ...own,
        raids: fromOnOff(form.raids),
        from_start: fromOnOff(form.fromStart),
        twins: Object.entries(form.twins).map(([p, input]) => twinInput(p, input)),
        track_titles: fromOnOff(form.titles),
        root: form.root || null,
        priority: number(form.priority),
      };
      await api(path, "PUT", rules);
      setSaved(form);
      return t("Rules saved");
    });
  const [saving, onSubmit] = useSubmit(() => save());
  useUnsaved(channel ? t("Rules") : t("Default rules"), dirty, save);

  return (
    <form
      className="space-y-4"
      onSubmit={onSubmit}
      // the browser can't point at a field in a folded group, and the button would seem to do nothing
      onInvalidCapture={(e) => {
        const group = (e.target as Element).closest("details");
        if (group) group.open = true;
      }}
    >
      <p className="text-xs text-muted">
        {t("These apply to “Every stream” and “Planned days”. “This stream” and “Next stream” always record.")}
      </p>
      <div className="space-y-3">
        <Group
          title="What to record"
          set={[
            channel && categories ? form.games : "",
            form.noExclude ? "off" : form.exclude,
            form.pause,
            form.pauseMinutes,
            form.from || form.to,
            twitch ? form.raids : "",
            form.priority,
          ]}
          open={open}
          onOpen={onOpen}
        >
          {channel && categories && (
            <Label text={t("Only these categories (comma-separated)")}>
              {/* above the input: the group's grid lines its fields up at the bottom */}
              <span className="block text-xs text-muted">{t("Whole names, or * for any text, e.g. NieR*")}</span>
              <input
                className={field}
                placeholder={twitch ? t("Any category") : t("Any category, e.g. Gaming, Music")}
                value={form.games}
                onChange={(e) => update({ games: e.target.value })}
              />
            </Label>
          )}
          <RuleField
            label={t("Skip titles containing (comma-separated)")}
            canOff={!!defaults?.exclude.length || form.noExclude}
            off={form.noExclude}
            onOff={(noExclude) => update({ noExclude, exclude: "" })}
          >
            <input
              className={field}
              placeholder={form.noExclude ? t("No words") : defaults?.exclude.length ? defaultText(t, defaults.exclude.join(", ")) : t("e.g. rerun, VOD")}
              value={form.exclude}
              onChange={(e) => update({ exclude: e.target.value, noExclude: false })}
            />
          </RuleField>
          <OnOff
            label={t("Pause while the title has one of these words")}
            value={form.pause}
            fallback={fallback(defaults?.pause, false)}
            onChange={(pause) => update({ pause })}
          />
          <Label text={t("Pause after")}>
            <div className="flex items-center gap-2">
              <input
                className={field}
                type="number"
                min={0}
                placeholder={defaultText(t, defaults?.pause_minutes ?? 5)}
                title={t("What is said after the title changes is still recorded.")}
                value={form.pauseMinutes}
                onChange={(e) => update({ pauseMinutes: e.target.value })}
              />
              <span className="w-20 shrink-0 text-sm text-muted">{t("minutes")}</span>
            </div>
          </Label>
          <Label text={t("Only streams starting between")}>
            <div className="flex items-center gap-2">
              <input
                className={field}
                type="number"
                min={0}
                max={23}
                placeholder={`${fromHour}`}
                value={form.from}
                onChange={(e) => update({ from: e.target.value })}
              />
              <span className="text-sm text-muted">{t("and")}</span>
              <input
                className={field}
                type="number"
                min={1}
                max={24}
                aria-label={t("Only streams starting before")}
                placeholder={`${toHour}`}
                value={form.to}
                onChange={(e) => update({ to: e.target.value })}
              />
              <span className="w-20 shrink-0 text-sm text-muted">{t("o'clock")}</span>
            </div>
          </Label>
          {twitch && (
            <OnOff
              label={t("When it raids a channel, record that stream too")}
              value={form.raids}
              fallback={fallback(defaults?.raids, false)}
              onChange={(raids) => update({ raids })}
            />
          )}
          <Label text={t("Priority")}>
            <Select value={form.priority} onChange={(e) => update({ priority: e.target.value })}>
              {channel && <option value="">{defaultText(t, t(priorityName(defaults.priority)))}</option>}
              {PRIORITIES.map(([rank, label]) => (
                <option key={rank} value={!channel && rank === 0 ? "" : rank}>
                  {t(label)}
                </option>
              ))}
            </Select>
          </Label>
        </Group>
        <Group
          title="While recording"
          set={[form.resume, can(platform, "vods") ? form.fromStart : "", form.titles, roots.includes(form.root) ? form.root : ""]}
          open={open}
          onOpen={onOpen}
        >
          <Label text={t("Wait for the stream to come back")}>
            <div className="flex items-center gap-2">
              <input
                className={field}
                type="number"
                min={0}
                placeholder={defaultText(t, defaults?.resume_minutes ?? 5)}
                title={t("A stream that comes back within this time goes on in the same recording. 0 saves it right away.")}
                value={form.resume}
                onChange={(e) => update({ resume: e.target.value })}
              />
              <span className="w-20 shrink-0 text-sm text-muted">{t("minutes")}</span>
            </div>
          </Label>
          {can(platform, "vods") && (
            <OnOff
              label={t("Record from the start when a stream is noticed late")}
              value={form.fromStart}
              fallback={fallback(defaults?.from_start, can(platform, "from_start"))}
              onChange={(fromStart) => update({ fromStart })}
            />
          )}
          <OnOff
            label={t("List title changes on the recording's page")}
            value={form.titles}
            fallback={fallback(defaults?.track_titles, false)}
            onChange={(titles) => update({ titles })}
          />
          {/* nothing to choose with the download path alone */}
          {roots.length > 1 && (
            <Label text={t("Root folder")}>
              {/* one that is no root any more shows as unset, as it is for the recorder; it stays until another is picked */}
              <Select value={roots.includes(form.root) ? form.root : ""} onChange={(e) => update({ root: e.target.value })}>
                <option value="">{defaultText(t, defaults?.root && roots.includes(defaults.root) ? defaults.root : roots[0])}</option>
                {roots.map((root) => (
                  <option key={root}>{root}</option>
                ))}
              </Select>
            </Label>
          )}
        </Group>
        {chat && (
          <Group title="Chat" set={[form.chat, ...(channel ? chats.map((p) => form.twins[p] ?? "") : [])]} open={open} onOpen={onOpen}>
            <OnOff label={t("Save the chat")} value={form.chat} fallback={fallback(defaults?.chat, true)} onChange={(chat) => update({ chat })} />
            {channel &&
              chats.filter((p) => p !== platform).map((p) => (
                <TwinField
                  key={p}
                  platform={p}
                  service={serviceName(p, t)}
                  name={name}
                  value={form.twins[p] ?? ""}
                  onChange={(text) => update({ twins: { ...form.twins, [p]: text } })}
                />
              ))}
          </Group>
        )}
        <Group title="After recording" set={[form.min, form.transcribe]} open={open} onOpen={onOpen}>
          <RuleField
            label={t("Throw away recordings shorter than")}
            canOff={defaults?.min_minutes != null || minOff}
            off={minOff}
            onOff={(off) => update({ min: off ? "0" : "" })}
          >
            <div className="flex items-center gap-2">
              {/* off shows as the field's placeholder, like an unset one */}
              <input
                className={field}
                type="number"
                min={channel ? 0 : 1}
                placeholder={defaults?.min_minutes != null && !minOff ? defaultText(t, defaults.min_minutes) : t("Keep all")}
                value={minOff ? "" : form.min}
                onChange={(e) => update({ min: e.target.value })}
              />
              <span className="w-20 shrink-0 text-sm text-muted">{t("minutes")}</span>
            </div>
          </RuleField>
          <OnOff
            label={t("Transcribe recordings")}
            value={form.transcribe}
            fallback={defaults?.transcribe != null ? fallback(defaults.transcribe, false) : t("As set in Settings")}
            onChange={(transcribe) => update({ transcribe })}
          />
        </Group>
        <Group
          title="Transcoding"
          set={[form.transcode, form.codec, form.encoder === "default" ? "" : "set", form.argsOff ? "off" : form.args, form.same]}
          open={open}
          onOpen={onOpen}
        >
          <OnOff
            label={t("Transcode recordings")}
            value={form.transcode}
            fallback={defaults?.transcode != null ? fallback(defaults.transcode, true) : t("As set in Settings")}
            onChange={(transcode) => update({ transcode })}
          />
          <Label text={t("Codec")}>
            {/* another codec starts with its first encoder that works, as in Settings */}
            <Select
              value={form.codec}
              onChange={(e) => update({ codec: e.target.value, encoder: e.target.value === "default" ? "default" : "", args: "", argsOff: false })}
            >
              <option value="default">{defaultText(t, codecName(above.codec))}</option>
              {CODECS.filter(([c]) => c).map(([c, label]) => (
                <option key={c} value={c}>
                  {t(label)}
                </option>
              ))}
            </Select>
          </Label>
          {codec && encoders.length === 0 && <p className="text-sm text-muted @xl:col-span-2">{t("This server's ffmpeg has no encoder for it.")}</p>}
          {encoders.length > 0 && (
            <>
              <Label text={t("Encoder")}>
                <Select value={form.encoder} onChange={(e) => pickEncoder(e.target.value)}>
                  {/* a codec of its own decides the encoder here too, as the server does */}
                  {form.codec === "default" && <option value="default">{defaultText(t, above.encoder || t("Automatic"))}</option>}
                  <option value="">{t("Automatic")}</option>
                  {encoders.map((e) => (
                    <option key={e}>{e}</option>
                  ))}
                </Select>
              </Label>
              <OnOff
                label={t("Also re-encode videos already in this codec")}
                value={form.same}
                fallback={fallback(above.same, false)}
                onChange={(same) => update({ same })}
              />
            </>
          )}
          {picked && (
            <div className="@xl:col-span-2">
              <RuleField
                label={t("Quality arguments for ffmpeg")}
                canOff={!!inherited || form.argsOff}
                off={form.argsOff}
                onOff={(argsOff) => update({ argsOff, args: "" })}
                offTitle={t("The encoder's own arguments instead of the default ones")}
              >
                {/* "Default: …" in the UI font, like the other fields' defaults; the encoder's own arguments in mono */}
                <input
                  className={`${field} font-mono ${inherited && !form.argsOff ? "placeholder:font-sans" : ""}`}
                  placeholder={inherited && !form.argsOff ? defaultText(t, inherited) : storage.encoder_args[picked]}
                  value={form.args}
                  onChange={(e) => update({ args: e.target.value, argsOff: false })}
                />
              </RuleField>
            </div>
          )}
        </Group>
      </div>
      <div className="flex flex-wrap items-center gap-3">
        <SubmitButton className={button.primary} running={saving}>{t("Save rules")}</SubmitButton>
        {dirty && !saving && <UnsavedNote onDiscard={() => setForm(saved)} />}
      </div>
    </form>
  );
}

// English source strings; show them with t()
const LIMITS: [keyof Policy, string, string][] = [
  ["keep_days", "Delete recordings older than", "days"],
  ["keep_last", "Keep only the newest", "recordings"],
  ["max_gb", "Keep at most", "GB"],
  ["watched_days", "Delete watched ones after", "days"],
];

// Cleanup rules of a channel (`initial` carries its service's defaults then) or a service's defaults: each
// night, recordings they let go move to the trash. Starred ones are always kept, shared ones while their link works.
export function CleanupForm({ path, scope, initial }: { path: string; scope: CleanupScope; initial: (Policy & { expired_now: number }) | Retention }) {
  const { act } = useActions();
  const { t } = useT();
  const [saved, setSaved] = useState(() => Object.fromEntries(LIMITS.map(([key]) => [key, initial[key]?.toString() ?? ""])));
  const [form, setForm] = useState(saved);
  const dirty = JSON.stringify(form) !== JSON.stringify(saved);
  const defaults = "defaults" in initial ? initial.defaults : null;
  // a channel's limit of 0 is "off": none, whatever its service sets
  const isOff = (key: keyof Policy) => defaults != null && form[key] === "0";
  const expired = initial.expired_now;
  // null until the list was opened; from then on its button stays, as the focus comes back to it
  const [showing, setShowing] = useState<boolean | null>(null);
  const save = () =>
    act(async () => {
      const policy = Object.fromEntries(LIMITS.map(([key]) => [key, form[key].trim() === "" ? null : Number(form[key])]));
      const { expired_now: tonight } = await api<{ expired_now: number }>(path, "PUT", policy);
      setSaved(form);
      if (!tonight) return t("Cleanup rules saved");
      return tonight === 1 ? t("Saved. Tonight 1 recording moves to the trash.") : t("Saved. Tonight {n} recordings move to the trash.", { n: tonight });
    });
  const [saving, onSubmit] = useSubmit(() => save());
  useUnsaved(defaults ? t("Cleanup") : t("Default cleanup"), dirty, save);
  return (
    <>
      <form
        className="space-y-4"
        onSubmit={onSubmit}
      >
        {/* wide enough for a field with its unit and Off beside it */}
        <div className="grid items-end gap-4 [grid-template-columns:repeat(auto-fill,minmax(min(100%,18rem),1fr))]">
          {LIMITS.map(([key, label, unit]) => (
            <RuleField
              key={key}
              label={t(label)}
              canOff={defaults?.[key] != null || isOff(key)}
              off={isOff(key)}
              onOff={(off) => setForm({ ...form, [key]: off ? "0" : "" })}
            >
              <div className="flex items-center gap-2">
                {/* off shows as the field's placeholder, like an unset one */}
                <input
                  className={field}
                  type="number"
                  min={defaults ? 0 : key === "max_gb" ? 0.1 : 1}
                  step={key === "max_gb" ? 0.1 : 1}
                  placeholder={defaults?.[key] != null && !isOff(key) ? defaultText(t, defaults[key]) : t("No limit")}
                  value={isOff(key) ? "" : form[key]}
                  onChange={(e) => setForm({ ...form, [key]: e.target.value })}
                />
                <span className="w-20 shrink-0 text-sm text-muted">{t(unit)}</span>
              </div>
            </RuleField>
          ))}
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <SubmitButton className={button.primary} running={saving}>{t("Save cleanup rules")}</SubmitButton>
          {dirty && !saving && <UnsavedNote onDiscard={() => setForm(saved)} />}
          <p className="text-xs text-muted">
            {t("Tapedeck checks these rules each night and moves what they let go to the trash for 7 days. Starred recordings are always kept, and shared ones while their link works. Only an admin's watching counts as watched.")}
            {(expired > 0 || showing != null) && (
              <>
                {" "}
                <button type="button" aria-haspopup="dialog" className={link} onClick={() => setShowing(true)}>
                  {expired === 1 ? t("Tonight: 1 recording.") : t("Tonight: {n} recordings.", { n: expired })}
                </button>
              </>
            )}
          </p>
        </div>
      </form>
      {showing && <CleanupDialog {...scope} onClose={() => setShowing(false)} />}
    </>
  );
}
