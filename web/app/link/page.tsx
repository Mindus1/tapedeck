"use client";

import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { Suspense, useCallback, useEffect, useState } from "react";
import { useShell } from "../_components/shell";
import { ActionButton, button, caption, field, Label, link, Notice, PageTitle, panel, Segmented, Skeleton, SubmitButton, useSubmit } from "../_components/ui";
import { api, ApiError } from "../_lib/api";
import { rich, useT } from "../_lib/i18n";

export default function LinkPage() {
  return (
    <Suspense fallback={null}>
      <LinkDevice />
    </Suspense>
  );
}

// A TV or media player app signs in with the code it shows: whoever is logged in here confirms it, and the device then
// watches with their account (a viewer's, unless an admin gives it theirs).
function LinkDevice() {
  const params = useSearchParams();
  const { me } = useShell();
  const { t } = useT();
  const [code, setCode] = useState(params.get("code") ?? "");
  const [device, setDevice] = useState<string | null>(null);
  const [role, setRole] = useState<"viewer" | "admin">("viewer");
  const [done, setDone] = useState<"linked" | "denied" | null>(null);
  const [error, setError] = useState("");

  const check = useCallback(
    (typed: string) =>
      api<{ name: string }>("/auth/device/check", "POST", { code: typed }).then(
        (d) => setDevice(d.name),
        (e: Error) => setError(e.message),
      ),
    [],
  );
  // each wrong code counts toward the lockout, so one runs at a time
  const [checking, onSubmit] = useSubmit(() => {
    setError("");
    return check(code);
  });
  const decide = async (allow: boolean) => {
    setError("");
    try {
      await api(`/auth/device/${allow ? "approve" : "deny"}`, "POST", { code, role });
      setDone(allow ? "linked" : "denied");
    } catch (e) {
      setError((e as Error).message);
      // the code ran out meanwhile: the device shows a new one
      if (e instanceof ApiError && e.status === 404) setDevice(null);
    }
  };
  // a link from the device's QR code has the code in it already
  const sent = params.get("code");
  useEffect(() => {
    if (sent) check(sent);
  }, [sent, check]);
  // what to show is known once the account is, and the code from the address has its answer
  const waiting = me == null || (!!sent && device == null && !error);

  return (
    <div className="mx-auto max-w-md space-y-6">
      <PageTitle>{t("Link a device")}</PageTitle>
      <div className={`${panel} space-y-5 p-6`}>
        {waiting ? (
          <LinkSkeleton />
        ) : !me.protected ? (
          // without a login there is no account to link a device to (the server says so too)
          <p className="text-sm text-muted">
            {rich(t("Devices can be linked once an admin password is set under {settings}."), {
              settings: (
                <Link href="/settings?section=access" className={link}>
                  {t("Settings")} › {t("Login and access")}
                </Link>
              ),
            })}
          </p>
        ) : done === "linked" ? (
          <Notice ok text={t("{name} is signed in. You can close this page.", { name: device ?? "" })} />
        ) : done === "denied" ? (
          <Notice warn text={t("{name} was turned away.", { name: device ?? "" })} />
        ) : device ? (
          <>
            <p className="text-sm">{t("{name} wants to watch with your account.", { name: device })}</p>
            {/* the name is the device's own word: the code is what ties this page to the device in front of you */}
            <p className={caption}>{t("Its code is {code}. Allow it only if the device shows the same one.", { code: code.trim().toUpperCase() })}</p>
            {me?.role === "admin" && (
              <div className="space-y-1.5">
                <span className={`block ${caption}`}>{t("It may")}</span>
                <Segmented
                  label={t("It may")}
                  value={role}
                  options={[
                    ["viewer", t("Watch")],
                    ["admin", t("Watch and change everything")],
                  ]}
                  onChange={setRole}
                />
              </div>
            )}
            <div className="flex justify-end gap-2">
              <ActionButton className={button.secondary} onClick={() => decide(false)}>
                {t("Deny")}
              </ActionButton>
              <ActionButton className={button.primary} onClick={() => decide(true)}>
                {t("Allow")}
              </ActionButton>
            </div>
          </>
        ) : (
          <form className="space-y-5" onSubmit={onSubmit}>
            <Label text={t("Code shown on the device")}>
              <input
                className={`${field} font-mono tracking-widest uppercase`}
                autoComplete="off"
                autoCapitalize="characters"
                spellCheck={false}
                placeholder="KQ7F-M2XD"
                value={code}
                onChange={(e) => setCode(e.target.value)}
              />
            </Label>
            <div className="flex justify-end">
              <SubmitButton className={button.primary} running={checking} disabled={!code.trim()}>{t("Continue")}</SubmitButton>
            </div>
          </form>
        )}
        {error && <Notice text={error} />}
      </div>
    </div>
  );
}

// the code's field and Continue, as the form lays them out
function LinkSkeleton() {
  return (
    <div aria-hidden className="space-y-5">
      <div className="space-y-1.5">
        <Skeleton className="h-4 w-40 rounded" />
        <Skeleton className="h-9.5 w-full rounded-lg" />
      </div>
      <Skeleton className="ml-auto h-9.5 w-24 rounded-lg" />
    </div>
  );
}
