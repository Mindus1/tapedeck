// Shows the server's push messages (backend/src/push.rs) and opens the app when one is clicked, nothing else: without a
// fetch handler and a cache, every page still comes from the server.

// by the activity's kind, for each kind `group` in backend/src/notify.rs knows (tests/unit/sw.test.ts checks)
const TITLES = {
  recording_started: { en: "Recording started", de: "Aufnahme gestartet" },
  raid: { en: "Recording a raid", de: "Raid wird aufgenommen" },
  recording_saved: { en: "Recording saved", de: "Aufnahme gespeichert" },
  recording_failed: { en: "Recording failed", de: "Aufnahme fehlgeschlagen" },
  damaged: { en: "Recording is damaged", de: "Aufnahme ist beschädigt" },
  disk: { en: "Problem with a disk", de: "Problem mit einem Laufwerk" },
  source_gone: { en: "No longer available online", de: "Nicht mehr online verfügbar" },
  login_locked: { en: "Login locked", de: "Anmeldung gesperrt" },
  limit: { en: "Recording limit reached", de: "Aufnahmelimit erreicht" },
  finished_video: { en: "Not a live stream", de: "Kein Livestream" },
  service_missing: { en: "Service not installed", de: "Dienst nicht installiert" },
  extension_update: { en: "Extension update available", de: "Update für eine Erweiterung" },
  extension_failed: { en: "Extension update failed", de: "Update einer Erweiterung fehlgeschlagen" },
  catalog_changed: { en: "Catalog's key changed", de: "Schlüssel eines Katalogs geändert" },
  // Settings' Send test
  test: { en: "Notifications work on this device", de: "Benachrichtigungen funktionieren auf diesem Gerät" },
};

// a new version knows kinds the old one doesn't; without this it would wait until every tab is closed
addEventListener("install", (event) => event.waitUntil(skipWaiting()));

addEventListener("push", (event) => {
  const { kind, name, title, history_id: id } = event.data.json();
  const lang = navigator.language.startsWith("de") ? "de" : "en";
  event.waitUntil(
    registration.showNotification(TITLES[kind]?.[lang] ?? "Tapedeck", {
      body: [name, title].filter(Boolean).join(" · "),
      icon: "/icon-192.png",
      // what is about no recording (a raid) replaces only what is about the same channel
      tag: `${kind}-${id ?? name}`,
      // the one that replaces another is news too: without this it would come in silently
      renotify: true,
      // from the id alone: nothing a stream's title says may lead anywhere
      data: Number.isInteger(id) ? `/watch?id=${id}` : "/activity",
    }),
  );
});

addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(open(event.notification.data));
});

async function open(path) {
  // any other window keeps what it shows, which may be a playing video or settings not saved yet
  const windows = await clients.matchAll({ type: "window", includeUncontrolled: true });
  const there = windows.find((w) => w.url === new URL(path, location.origin).href);
  return there ? there.focus() : clients.openWindow(path);
}
