"use client";

import { createContext, type ReactNode, useCallback, useContext, useEffect, useLayoutEffect, useState } from "react";
import { createPortal } from "react-dom";
import type { Act, Message } from "../_lib/api";
import { serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { refreshAll } from "../_lib/use-live";
import { CheckIcon } from "./icons";
import { Dismiss, link, topDialog } from "./ui";

type Toast = { id: number; ok: boolean; text: string; undo?: () => Promise<unknown> };
type Actions = { act: Act; toast: (ok: boolean, message: Message) => void };

const ActionsContext = createContext<Actions | null>(null);

// `act` runs a user action: its message or error as a toast, then every page reloads. The control that started it
// shows that it is working by itself (`useRunning`).
export const useActions = () => useContext(ActionsContext)!;

export function ActionsProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const dismiss = useCallback((id: number) => setToasts((ts) => ts.filter((t) => t.id !== id)), []);
  const toast = useCallback(
    (ok: boolean, message: Message) =>
      setToasts((ts) => [...ts, { id: Date.now() + Math.random(), ok, ...(typeof message === "string" ? { text: message } : message) }]),
    [],
  );

  // The toasts' box stands in the page before the first one comes, so that screen readers hear them come. With a dialog open
  // everything outside it is out of reach, so one that comes then goes into it; Dialog puts the box back as it closes.
  const [box] = useState(() =>
    typeof document === "undefined"
      ? null
      : Object.assign(document.createElement("div"), {
          id: "toasts",
          ariaLive: "polite",
          className: "fixed right-4 bottom-20 z-50 flex w-[min(24rem,calc(100vw-2rem))] flex-col gap-2 md:bottom-4",
        }),
  );
  const newest = toasts.at(-1)?.id;
  useLayoutEffect(() => {
    const host = topDialog() ?? document.body;
    if (box && box.parentElement !== host) host.append(box);
  }, [box, newest]);

  const act: Act = async (fn) => {
    try {
      const message = await fn();
      if (message) toast(true, message);
      refreshAll();
    } catch (e) {
      toast(false, (e as Error).message);
    }
  };

  return (
    <ActionsContext value={{ act, toast }}>
      {children}
      {box &&
        createPortal(
          toasts.map((t) => <ToastView key={t.id} toast={t} onClose={dismiss} onUndo={(undo) => act(async () => void (await undo()))} />),
          box,
        )}
    </ActionsContext>
  );
}

function ToastView({ toast, onClose, onUndo }: { toast: Toast; onClose: (id: number) => void; onUndo: (undo: () => Promise<unknown>) => void }) {
  const { t } = useT();
  // errors stay until closed, success messages only need a glance (a bit longer when they can be undone)
  useEffect(() => {
    if (!toast.ok) return;
    const timer = setTimeout(() => onClose(toast.id), toast.undo ? 10000 : 5000);
    return () => clearTimeout(timer);
  }, [toast, onClose]);
  return (
    <div
      // the box tells of the others
      role={toast.ok ? undefined : "alert"}
      className={`flex animate-rise items-start gap-3 rounded-xl border px-4 py-3 text-sm shadow-pop ${
        toast.ok ? "border-border bg-surface text-fg" : "border-danger/40 bg-danger-soft text-danger"
      }`}
    >
      {/* the 16 px icon centered on the 20 px first line */}
      {toast.ok && <CheckIcon className="mt-0.5 text-ok" />}
      <p className="flex-1 whitespace-pre-wrap">{serverText(toast.text, t)}</p>
      {toast.undo && (
        <button
          type="button"
          className={`font-medium ${link}`}
          onClick={() => {
            onUndo(toast.undo!);
            onClose(toast.id);
          }}
        >
          {t("Undo")}
        </button>
      )}
      <Dismiss onClick={() => onClose(toast.id)} />
    </div>
  );
}
