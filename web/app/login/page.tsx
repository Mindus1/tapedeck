"use client";

import { useSearchParams } from "next/navigation";
import { Suspense, useEffect, useState } from "react";
import { LogoMark } from "../_components/icons";
import { button, field, Label, panel, Skeleton, SubmitButton, useTitle } from "../_components/ui";
import { api, type Me } from "../_lib/api";
import { loginTarget, serverText } from "../_lib/format";
import { useT } from "../_lib/i18n";

const SSO_FAILED = "Single sign-on failed. The server's log says why.";

export default function LoginPage() {
  return (
    <Suspense fallback={<LoginSkeleton />}>
      <Login />
    </Suspense>
  );
}

function LoginSkeleton() {
  return (
    <main className="grid min-h-dvh place-items-center px-4">
      <div aria-hidden className={`${panel} animate-wait w-full max-w-sm space-y-5 p-6`}>
        <Skeleton className="h-8 w-32 rounded-lg" />
        <div className="space-y-1.5">
          <Skeleton className="h-3 w-16 rounded" />
          <Skeleton className="h-9.5 rounded-lg" />
        </div>
        <Skeleton className="h-9.5 rounded-lg" />
      </div>
    </main>
  );
}

function Login() {
  const params = useSearchParams();
  const next = params.get("next");
  const [password, setPassword] = useState("");
  const { t } = useT();
  useTitle(t("Log in"));
  // why a single sign-on came back here: only the server's own words (auth.rs SSO_ERRORS), since anyone can send a link
  // with text of their own
  const ssoErrors: Record<string, string> = {
    "Single sign-on is off": t("Single sign-on is off"),
    "The login took too long. Try again.": t("The login took too long. Try again."),
    "This login was started in another browser. Try again.": t("This login was started in another browser. Try again."),
    "The provider refused the login": t("The provider refused the login"),
    "Your account is in neither the admin nor the viewer group": t("Your account is in neither the admin nor the viewer group"),
    "The provider's ID token names no user": t("The provider's ID token names no user"),
    "The provider's user info is for another user": t("The provider's user info is for another user"),
    [SSO_FAILED]: t("Single sign-on failed. The server's log says why."),
  };
  const sent = params.get("error");
  // the server's text, translated as the page shows it
  // own keys only: `in` would also take `constructor` or `__proto__` from the link
  const [error, setError] = useState(sent ? (Object.hasOwn(ssoErrors, sent) ? sent : SSO_FAILED) : "");
  const [sso, setSso] = useState<string | null>(null);
  const [asked, setAsked] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api<Me>("/auth/me").then(
      (me) => {
        // logged in after all: a link on another site leaves the session cookie out, so the server led here (auth.rs `guard_pages`)
        if (me.protected && me.role) return location.replace(loginTarget(next, location.origin));
        setSso(me.oidc);
        setAsked(true);
      },
      () => setAsked(true),
    );
  }, [next]);

  const logIn = async () => {
    setBusy(true);
    setError("");
    try {
      await api("/auth/login", "POST", { password });
      // a full load, so every request carries the new session; only to a page of this app, whatever the link says
      location.href = loginTarget(next, location.origin);
    } catch (e) {
      setError((e as Error).message);
      setBusy(false);
    }
  };

  if (!asked) return <LoginSkeleton />;
  return (
    <main className="grid min-h-dvh place-items-center px-4">
      <form
        className={`${panel} w-full max-w-sm space-y-5 p-6`}
        onSubmit={(e) => {
          e.preventDefault();
          logIn();
        }}
      >
        <h1 className="flex items-center gap-2.5 font-semibold">
          <LogoMark />
          Tapedeck
        </h1>
        <Label text={t("Password")}>
          <input
            className={field}
            type="password"
            autoComplete="current-password"
            autoFocus
            required
            aria-invalid={!!error}
            aria-describedby={error ? "login-error" : undefined}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        </Label>
        {error && (
          <p id="login-error" role="alert" className="text-sm text-danger">
            {Object.hasOwn(ssoErrors, error) ? ssoErrors[error] : serverText(error, t)}
          </p>
        )}
        <SubmitButton className={`${button.primary} w-full`} running={busy}>{t("Log in")}</SubmitButton>
        {sso && (
          <a href={`/api/auth/oidc/start${next ? `?next=${encodeURIComponent(next)}` : ""}`} className={`${button.secondary} w-full`}>
            {t("Log in with {name}", { name: sso })}
          </a>
        )}
      </form>
    </main>
  );
}
