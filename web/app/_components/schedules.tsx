import { type ReactNode, useEffect, useState } from "react";
import { api, type HistoryEntry, type Removing, type Schedule, type ScheduleKind, type Unscheduled } from "../_lib/api";
import { describePlan, size } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { platformOf, serviceOf } from "../_lib/services";
import { useActions } from "./actions";
import { PlanDialog } from "./plan-dialog";
import { MODES } from "./record-dialog";
import { ActionButton, badge, button, Dialog, type MenuItem, Notice, Segmented, Select, Skeleton } from "./ui";

// English source strings; show them with t()
const KIND_LABEL: Record<ScheduleKind, string> = {
  current: "This stream",
  next: "Next stream",
  always: "Every stream",
  planned: "Planned days",
};
// whole phrases as keys, so each reads naturally in German
const RESUME: Record<ScheduleKind, string> = {
  current: "Resume this stream",
  next: "Resume next stream",
  always: "Resume every stream",
  planned: "Resume planned days",
};
const CHANGE: Record<ScheduleKind, string> = {
  current: "Change schedule: this stream…",
  next: "Change schedule: next stream…",
  always: "Change schedule: every stream…",
  planned: "Change schedule: planned days…",
};
const DELETE: Record<ScheduleKind, string> = {
  current: "Delete schedule: this stream",
  next: "Delete schedule: next stream",
  always: "Delete schedule: every stream",
  planned: "Delete schedule: planned days",
};

export type ChannelGroup = {
  login: string;
  display_name: string;
  profile_image_url: string | null;
  recordings: number;
  bytes: number;
  seconds: number;
  video_seconds: number;
  schedules: Schedule[];
  recording: boolean;
  paused: boolean;
  twins: string[];
  // while it is being removed, or after some of its recordings couldn't be moved
  removing: Removing | null;
};

// One entry per channel with all its schedules, in the API's order (by login), then the channels that only have
// recordings. One in both (its schedule came or went between the two answers) counts as scheduled.
export function groupSchedules(list: Schedule[], unscheduled: Unscheduled[] = []): ChannelGroup[] {
  const groups = new Map<string, ChannelGroup>();
  for (const s of list) {
    const g = groups.get(s.login) ?? {
      login: s.login,
      display_name: s.display_name,
      profile_image_url: s.profile_image_url,
      recordings: s.recordings,
      bytes: s.bytes,
      seconds: s.seconds,
      video_seconds: s.video_seconds,
      schedules: [],
      recording: false,
      paused: false,
      twins: s.twins,
      removing: null,
    };
    g.schedules.push(s);
    g.recording ||= s.recording;
    g.paused ||= s.paused;
    groups.set(s.login, g);
  }
  const rest = unscheduled.filter((u) => !groups.has(u.login)).map((u) => ({ ...u, schedules: [], recording: false, paused: false }));
  return [...groups.values(), ...rest];
}

// What a paused schedule waits for; an English source string, shown with t()
export const PAUSED = "Stopped by you. Records again after the channel has been offline for 5 minutes.";

export function ScheduleChip({ s }: { s: Schedule }) {
  const { t, lang } = useT();
  const style = s.recording ? "bg-live text-white" : s.paused ? "bg-warn-soft text-warn" : "bg-raised text-fg-2";
  return (
    <span
      // the plan goes under the rest when the chip runs out of room, not beside it as a column of its own
      className={`${badge} flex-wrap gap-x-1 ${style}`}
      title={s.paused ? t(PAUSED) : undefined}
    >
      {t(KIND_LABEL[s.kind])} · {s.quality}
      {s.paused && ` · ${t("paused")}`}
      {/* quieter than the chip's own text, except on a colored chip, whose color it keeps */}
      {s.plan && <span className={`font-normal ${s.recording || s.paused ? "" : "text-muted"}`}>({describePlan(s.plan, t, lang)})</span>}
    </span>
  );
}

// Re-adding a paused schedule clears its pause; the poller starts recording if the channel is live (and, if planned, on
// a planned day).
export const resumeSchedule = (s: Schedule) => api("/channels", "POST", { channel: s.login, quality: s.quality, mode: s.kind, plan: s.plan });

// Removing channels: what goes to the trash with them first, then their schedules, rules and picture at once and their
// recordings into the trash on the server, where the Channels page shows how far it is.
export function RemoveChannelDialog({
  channels,
  onClose,
  onRemoved,
}: {
  channels: { login: string; name: string }[];
  onClose: () => void;
  onRemoved?: () => void;
}) {
  const { act } = useActions();
  const { t, lang } = useT();
  const logins = channels.map((c) => c.login).join();
  const [recordings, setRecordings] = useState<HistoryEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    const asked = logins.split(",").map((login) => api<HistoryEntry[]>(`/history?login=${encodeURIComponent(login)}`));
    Promise.all(asked).then(
      (lists) => gone || setRecordings(lists.flat()),
      (e: Error) => gone || setError(e.message),
    );
    return () => {
      gone = true;
    };
  }, [logins]);
  const one = channels.length === 1;
  const n = recordings?.length ?? 0;
  const bytes = size(recordings?.reduce((sum, h) => sum + (h.bytes ?? 0), 0) ?? 0, lang);
  // what goes to the trash: anyone's star counts, not only the asking admin's
  const starred = recordings?.filter((h) => h.starred_by_anyone).length ?? 0;
  const archived = recordings?.filter((h) => h.archived).length ?? 0;
  const heading = one ? t("Remove {name}?", { name: channels[0].name }) : t("Remove {n} channels?", { n: channels.length });
  const remove = () =>
    act(async () => {
      for (const c of channels) await api(`/channels/${encodeURIComponent(c.login)}`, "DELETE");
      onClose();
      onRemoved?.();
      return one
        ? t("{name} removed. Its recordings go to the trash.", { name: channels[0].name })
        : t("{n} channels removed. Their recordings go to the trash.", { n: channels.length });
    });
  return (
    <Dialog onClose={onClose} aria-label={heading} className="m-auto w-[min(32rem,calc(100vw-2rem))] space-y-4 p-5">
      <h2 className="text-base font-medium">{heading}</h2>
      {error ? (
        // what would go isn't known, so nothing can be removed
        <Notice text={error} />
      ) : recordings == null ? (
        <div aria-hidden className="space-y-2">
          <Skeleton className="h-3.5 w-full rounded" />
          <Skeleton className="h-3.5 w-2/3 rounded" />
        </div>
      ) : (
        <div className="space-y-1 text-sm text-fg-2">
          <p>
            {one
              ? n === 0
                ? t("Its schedules and settings go; it has no recordings.")
                : n === 1
                  ? t("Its recording ({size}) moves to the trash, where it is deleted for good after 7 days.", { size: bytes })
                  : t("Its {n} recordings ({size}) move to the trash, where they are deleted for good after 7 days.", { n, size: bytes })
              : n === 0
                ? t("Their schedules and settings go; they have no recordings.")
                : t("Their {n} recordings ({size}) move to the trash, where they are deleted for good after 7 days.", { n, size: bytes })}
          </p>
          {starred > 0 && <p>{starred === 1 ? t("1 of them is starred.") : t("{n} of them are starred.", { n: starred })}</p>}
          {archived > 0 && (
            <p>{archived === 1 ? t("1 of them is in the archive folder.") : t("{n} of them are in the archive folder.", { n: archived })}</p>
          )}
        </div>
      )}
      <div className="flex justify-end gap-2">
        <button type="button" className={button.secondary} onClick={onClose}>
          {t("Cancel")}
        </button>
        <ActionButton className={button.danger} disabled={recordings == null} onClick={remove}>
          {one ? t("Remove channel") : t("Remove {n} channels", { n: channels.length })}
        </ActionButton>
      </div>
    </Dialog>
  );
}

// What the schedule dialog starts from: a schedule to change, or (without `kind`) a channel that has none.
type Target = Pick<Schedule, "login" | "display_name" | "quality" | "plan"> & { kind?: ScheduleKind };

// A channel's schedule actions (resume, change, planned days, delete; schedule it, if it has none) and its removal for
// its "⋯" menu, and the dialogs they open; admins only. `onRemoved`: where to go once it is removed.
export function useScheduleMenu(login: string, name: string, schedules: Schedule[], onRemoved?: () => void): [MenuItem[], ReactNode] {
  const { act } = useActions();
  const { t } = useT();
  const [planning, setPlanning] = useState<Schedule | null>(null);
  const [changing, setChanging] = useState<Target | null>(null);
  const [removing, setRemoving] = useState(false);
  const remove = (s: Schedule) => act(() => api(`/channels/${s.login}/${s.kind}`, "DELETE"));
  const resume = (s: Schedule) =>
    act(async () => {
      await resumeSchedule(s);
      return `${s.display_name}: ${t("resumed, recording starts if the channel is live")}`;
    });
  const several = schedules.length > 1;
  // the dialogs save one that isn't offered as best, so where nobody knows what there is a schedule's own is offered
  const service = serviceOf(platformOf(login));
  const qualitiesFor = (s: Target) => (service && service.id !== "missing" ? service.qualities : [s.quality]);
  const fresh: Target = { login, display_name: name, quality: "best", plan: null };
  const items = [
    ...(schedules.length ? [] : [{ label: t("Schedule channel…"), onClick: () => setChanging(fresh) }]),
    ...schedules.filter((s) => s.paused).map((s) => ({ label: t(RESUME[s.kind]), onClick: () => resume(s) })),
    ...schedules.map((s) => ({
      label: several ? t(CHANGE[s.kind]) : t("Change schedule…"),
      onClick: () => setChanging(s),
    })),
    ...schedules.filter((s) => s.plan).map((s) => ({ label: t("Edit planned days"), onClick: () => setPlanning(s) })),
    ...schedules.map((s) => ({
      label: several ? t(DELETE[s.kind]) : t("Delete schedule"),
      danger: true,
      confirm: s.recording && !schedules.some((other) => other !== s && other.recording) ? t("Its running recording stops and is saved.") : undefined,
      onClick: () => remove(s),
    })),
    // the dialog asks: "undoable" runs at the first click, in red
    { label: t("Remove channel…"), danger: "undoable" as const, onClick: () => setRemoving(true) },
  ];
  const dialogs = (
    <>
      {removing && <RemoveChannelDialog channels={[{ login, name }]} onClose={() => setRemoving(false)} onRemoved={onRemoved} />}
      {changing && <ChangeDialog s={changing} qualities={qualitiesFor(changing)} onClose={() => setChanging(null)} />}
      {planning && (
        <PlanDialog
          target={{ channel: planning.login, name: planning.display_name, quality: planning.quality, plan: planning.plan }}
          qualities={qualitiesFor(planning)}
          onClose={() => setPlanning(null)}
          onSaved={(text) => {
            setPlanning(null);
            act(async () => text);
          }}
        />
      )}
    </>
  );
  return [items, dialogs];
}

// Changes a schedule to another kind (or quality) with the modes of the Record dialog, or gives a channel without
// one its first. The new one is added before the old one goes, so a running recording that the new one wants goes on.
function ChangeDialog({ s, qualities, onClose }: { s: Target; qualities: string[]; onClose: () => void }) {
  const { act } = useActions();
  const { t } = useT();
  const opened = !s.kind || s.kind === "current" ? "always" : s.kind;
  const [mode, setMode] = useState<ScheduleKind>(opened);
  const [quality, setQuality] = useState(s.quality);
  const wanted = qualities.includes(quality) ? quality : "best"; // as in PlanDialog
  const [planning, setPlanning] = useState(false);
  const info = MODES.find((m) => m.kind === mode)!;
  const heading = s.kind ? t("Change schedule") : t("Schedule channel");
  const replace = async () => {
    if (s.kind && mode !== s.kind) await api(`/channels/${s.login}/${s.kind}`, "DELETE");
  };
  // closes once all of it is saved: what failed can be tried again, or the old schedule would stay beside the new one
  const save = async () => {
    if (mode === "planned") return setPlanning(true);
    const saved = await act(async () => {
      await api("/channels", "POST", { channel: s.login, quality: wanted, mode });
      await replace();
      return `${s.display_name}: ${t(info.done)}`;
    });
    if (saved) onClose();
  };
  if (planning)
    return (
      <PlanDialog
        target={{ channel: s.login, name: s.display_name, quality: wanted, plan: s.plan }}
        qualities={qualities}
        onClose={onClose}
        onSaved={async (text) => {
          await replace();
          onClose();
          act(async () => text);
        }}
      />
    );
  return (
    <Dialog
      onClose={onClose}
      dirty={mode !== opened || quality !== s.quality}
      aria-label={heading}
      className="m-auto w-[min(36rem,calc(100vw-2rem))] space-y-4 p-5"
    >
      <h2 className="text-base font-medium">
        {heading} <span className="font-normal text-muted">· {s.display_name}</span>
      </h2>
      <Segmented
        label={t("What to record")}
        className="grid grid-cols-3"
        value={mode}
        options={MODES.filter((m) => m.kind !== "current").map((m) => [m.kind, t(m.label)])}
        onChange={setMode}
      />
      <p className="text-sm text-fg-2">{t(info.text)}</p>
      <label className="flex items-center gap-3 text-sm text-muted">
        {t("Quality")}
        <Select className="w-full max-w-40" value={wanted} onChange={(e) => setQuality(e.target.value)}>
          {qualities.map((q) => (
            <option key={q}>{q}</option>
          ))}
        </Select>
      </label>
      <div className="flex justify-end gap-2">
        <button type="button" className={button.secondary} onClick={onClose}>
          {t("Cancel")}
        </button>
        <ActionButton className={button.primary} onClick={save}>
          {mode === "planned" ? t("Pick days…") : t("Save")}
        </ActionButton>
      </div>
    </Dialog>
  );
}
