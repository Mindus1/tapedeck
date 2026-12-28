import { useRouter } from "next/navigation";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useId, useRef, useState } from "react";
import { rich, useT } from "../_lib/i18n";
import { AlertIcon } from "./icons";
import { button, Dialog, SubmitButton, UnsavedDot, useSubmit } from "./ui";

// A form with a Save button of its own whose edits a page being left would take along. (Settings' draft outlives its page.)
type Form = { what: string; save: () => Promise<boolean> };
type Guard = { hold: (id: string, form: Form) => () => void; leave: (go: () => unknown, draft?: string) => unknown };
const GuardContext = createContext<Guard | null>(null);

// Set once logging out goes ahead: it asked about unsaved edits itself, and the browser would only ask again when it is too
// late to save them.
export const loggingOut = { current: false };

// Asks before a page with unsaved edits is left: by a link anywhere in the app, Back, or `useLeave` for what navigates by
// itself. Closing the tab gets the browser's own question.
export function UnsavedGuard({ children }: { children: ReactNode }) {
  const router = useRouter();
  const forms = useRef(new Map<string, Form>());
  const [holding, setHolding] = useState(false);
  const [asking, setAsking] = useState<{ what: string[]; go: () => void; draft?: string } | null>(null);
  // set while an answered question's way out is taken
  const leaving = useRef(false);

  const hold = useCallback((id: string, form: Form) => {
    forms.current.set(id, form);
    setHolding(true);
    return () => {
      forms.current.delete(id);
      setHolding(forms.current.size > 0);
    };
  }, []);
  const ask = useCallback((go: () => void, draft?: string) => {
    const what = [...forms.current.values()].map((f) => f.what);
    setAsking({ what: draft ? [...what, draft] : what, go, draft });
  }, []);
  const leave = useCallback((go: () => unknown, draft?: string) => (forms.current.size > 0 || draft ? ask(go, draft) : go()), [ask]);

  useEffect(() => {
    if (!holding) return;
    const onUnload = (e: BeforeUnloadEvent) => !loggingOut.current && e.preventDefault();
    // before React's own handlers: nothing of the click happens until the question is answered, then all of it
    const onClick = (e: MouseEvent) => {
      if (leaving.current || e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
      const a = (e.target as Element).closest<HTMLAnchorElement>("a[href]");
      if (!a || a.target || a.hasAttribute("download") || a.origin !== location.origin) return;
      if (a.pathname === location.pathname && a.search === location.search) return;
      e.preventDefault();
      e.stopPropagation();
      ask(() => {
        leaving.current = true;
        // a menu's link may be gone by now
        if (a.isConnected) a.click();
        else router.push(a.pathname + a.search);
        leaving.current = false;
      });
    };
    // Back and forward, where the browser lets a page hold them (Firefox and Safari don't yet)
    const onNavigate = (e: NavigateEvent) => {
      if (e.navigationType !== "traverse" || !e.cancelable) return;
      if (leaving.current) return void (leaving.current = false);
      const { key } = e.destination;
      e.preventDefault();
      ask(() => {
        leaving.current = true;
        window.navigation.traverseTo(key);
      });
    };
    window.addEventListener("beforeunload", onUnload);
    window.addEventListener("click", onClick, true);
    window.navigation?.addEventListener("navigate", onNavigate);
    return () => {
      window.removeEventListener("beforeunload", onUnload);
      window.removeEventListener("click", onClick, true);
      window.navigation?.removeEventListener("navigate", onNavigate);
    };
  }, [holding, ask, router]);

  const answer = (go?: () => void) => {
    setAsking(null);
    go?.();
  };
  return (
    <GuardContext value={{ hold, leave }}>
      {children}
      {asking && (
        <LeaveDialog
          what={asking.what}
          onStay={() => answer()}
          onDiscard={() => answer(asking.go)}
          onSave={
            asking.draft
              ? undefined
              : async () => {
                  // what couldn't be saved says why as a toast in the dialog, which stays
                  for (const form of [...forms.current.values()]) if (!(await form.save())) return;
                  answer(asking.go);
                }
          }
        />
      )}
    </GuardContext>
  );
}

// For navigation that isn't a link: runs `go` at once (and returns what it does), or once the question about unsaved edits
// is answered. `draft` names others that would go too and can't be saved here: Settings' draft, for whoever logs out.
export const useLeave = () => useContext(GuardContext)!.leave;

// Has the app ask before this form's edits are lost, while there are any. `save` tells whether it worked.
export function useUnsaved(what: string, dirty: boolean, save: () => Promise<boolean>) {
  const { hold } = useContext(GuardContext)!;
  const id = useId();
  const latest = useRef(save);
  useEffect(() => void (latest.current = save));
  useEffect(() => (dirty ? hold(id, { what, save: () => latest.current() }) : undefined), [hold, id, what, dirty]);
}

function LeaveDialog({ what, onStay, onDiscard, onSave }: { what: string[]; onStay: () => void; onDiscard: () => void; onSave?: () => Promise<void> }) {
  const { t } = useT();
  const [saving, onSubmit] = useSubmit(() => onSave?.());
  return (
    <Dialog onClose={onStay} aria-label={t("Unsaved changes")} className="m-auto w-[min(28rem,calc(100vw-2rem))] p-5">
      <form onSubmit={onSubmit} className="space-y-5">
        <div className="flex gap-4">
          <span className="flex size-10 shrink-0 items-center justify-center rounded-full bg-warn-soft text-warn">
            <AlertIcon className="size-5" />
          </span>
          <div className="min-w-0 space-y-1">
            <h2 className="text-base font-medium">{t("Unsaved changes")}</h2>
            <p className="text-sm text-muted">
              {rich(t("What you changed in {sections} is lost if you leave now."), {
                sections: <span className="font-medium text-fg">{what.join(", ")}</span>,
              })}
            </p>
          </div>
        </div>
        {/* a phone stacks them, saving on top */}
        <div className="flex flex-col-reverse gap-2 sm:flex-row">
          <button type="button" className={`${button.danger} sm:mr-auto`} disabled={saving} onClick={onDiscard}>
            {t("Discard")}
          </button>
          <button type="button" data-autofocus={onSave ? undefined : true} className={button.secondary} disabled={saving} onClick={onStay}>
            {t("Keep editing")}
          </button>
          {onSave && (
            <SubmitButton data-autofocus className={button.primary} running={saving}>
              {t("Save and leave")}
            </SubmitButton>
          )}
        </div>
      </form>
    </Dialog>
  );
}

// Beside a form's Save button while it has unsaved edits: says so, and takes them back.
export function UnsavedNote({ onDiscard }: { onDiscard: () => void }) {
  const { t } = useT();
  return (
    <span className="flex animate-fade items-center gap-3 text-sm text-fg-2">
      <button type="button" className={button.secondary} onClick={onDiscard}>
        {t("Discard")}
      </button>
      <span className="flex items-center gap-2" role="status">
        <UnsavedDot />
        <span aria-hidden>{t("Unsaved changes")}</span>
      </span>
    </span>
  );
}
