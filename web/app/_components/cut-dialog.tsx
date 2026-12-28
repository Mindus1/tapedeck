import { api, type CutKind } from "../_lib/api";
import { clock, duration } from "../_lib/format";
import { type T, useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { KIND } from "./jobs";
import { ActionButton, button, Dialog, type MenuItem } from "./ui";

// a trim or split asked for, at the player's position when it was
export type Cut = { kind: CutKind; at: number };

export const CUTS: CutKind[] = ["trim_start", "trim_end", "split"];

const cutLabel = ({ kind, at }: Cut, t: T) => {
  const time = clock(at);
  if (kind === "trim_start") return t("Trim start to {time}…", { time });
  if (kind === "trim_end") return t("Trim end from {time}…", { time });
  return t("Split at {time}…", { time });
};

// The entries of the watch page's menu that cut a saved video `length` seconds long where the player is. The server
// refuses a side under 10 s and a recording that has other jobs.
export function cutItems(at: number, length: number, busy: boolean, t: T, open: (cut: Cut) => void): MenuItem[] {
  const short = at < 10 || length - at < 10;
  const title = busy
    ? t("This recording is busy: wait for its other jobs to finish")
    : short
      ? t("Both sides of a cut must be at least 10 seconds long")
      : undefined;
  return CUTS.map((kind) => ({ key: kind, label: cutLabel({ kind, at }, t), title, disabled: busy || short, onClick: () => open({ kind, at }) }));
}

export function CutDialog({ id, cut, length, onClose }: { id: number; cut: Cut; length: number; onClose: () => void }) {
  const { act } = useActions();
  const { t } = useT();
  const { kind, at } = cut;
  // the menu's words without the "…" that announced this dialog
  const title = cutLabel(cut, t).slice(0, -1);
  const confirm = async () => {
    const queued = await act(() =>
      kind === "split" ? api(`/history/${id}/split`, "POST", { at }) : api(`/history/${id}/trim`, "POST", { side: kind === "trim_start" ? "start" : "end", at }),
    );
    if (queued) onClose();
  };
  return (
    <Dialog onClose={onClose} aria-label={title} className="m-auto w-[min(26rem,calc(100vw-2rem))] space-y-4 p-5">
      <h2 className="text-base font-medium">{title}</h2>
      <div className="space-y-2 text-sm">
        {kind === "split" ? (
          <p>
            {t("Makes two recordings: {first} and {second}.", { first: duration(at), second: duration(length - at) })}{" "}
            {t("The second part becomes a recording of its own in the Library.")}
          </p>
        ) : (
          <p>
            {kind === "trim_start"
              ? t("Removes the first {duration} for good.", { duration: duration(at) })
              : t("Removes the last {duration} for good.", { duration: duration(length - at) })}{" "}
            {t("This can't be undone.")}
          </p>
        )}
        {kind !== "trim_end" && <p className="text-muted">{t("The cut falls on the keyframe before this moment, a few seconds earlier at most.")}</p>}
      </div>
      <div className="flex justify-end gap-2">
        <button type="button" className={button.secondary} onClick={onClose}>
          {t("Cancel")}
        </button>
        <ActionButton className={kind === "split" ? button.primary : button.danger} onClick={confirm}>
          {t(KIND[kind])}
        </ActionButton>
      </div>
    </Dialog>
  );
}
