export type PushBlock = "unsupported" | "insecure" | "install" | "blocked";
type Env = {
  serviceWorker: boolean;
  pushManager: boolean;
  secure: boolean;
  ios: boolean;
  standalone: boolean;
  permission: "default" | "granted" | "denied";
};

// Why this browser can't get push notifications, the first thing to fix first.
export function pushBlock({ serviceWorker, pushManager, secure, ios, standalone, permission }: Env): PushBlock | null {
  // a tab there has no PushManager, so this comes before what is missing
  if (ios && !standalone) return "install";
  if (!serviceWorker || !pushManager) return "unsupported";
  if (!secure) return "insecure";
  return permission === "denied" ? "blocked" : null;
}

export function pushEnv(): Env {
  const secure = window.isSecureContext;
  return {
    // over plain http a browser hides both, whether it has them or not: the address is what to fix then
    serviceWorker: !secure || "serviceWorker" in navigator,
    pushManager: !secure || "PushManager" in window,
    secure,
    // an iPad says it is a Mac, but no Mac has a touch screen
    ios: /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1),
    standalone: matchMedia("(display-mode: standalone)").matches,
    permission: "Notification" in window ? Notification.permission : "default",
  };
}

// The server's public key as the browser's applicationServerKey.
export const keyBytes = (base64url: string) =>
  Uint8Array.from(atob(base64url.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));

// What this browser is subscribed with, whatever the server knows of it.
export const pushSubscription = async () =>
  (await (await navigator.serviceWorker?.getRegistration())?.pushManager?.getSubscription()) ?? null;

// One at a time in all of this browser's tabs: a check between subscribing and telling the server would take the new
// subscription for one the server forgot. A tab whose request hangs holds up the others for 5 s at most: they fail then
// rather than run beside it. A browser without locks (plain http, old ones) runs it as it is.
export async function pushTurn<V>(work: () => Promise<V>): Promise<V> {
  if (!navigator.locks) return work();
  try {
    return await navigator.locks.request("push", { signal: AbortSignal.timeout(5000) }, work);
  } catch (e) {
    if ((e as Error).name === "TimeoutError") throw new Error("Another tab is still busy with this device's notifications");
    throw e;
  }
}
