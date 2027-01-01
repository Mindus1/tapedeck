// The page is written in English in index.html. This is the German text for every data-t (content) and data-ta (aria-label).
// The language: ?lang=, then what the visitor picked, then their system's first language that the page has, then English.
{
  const DE = {
    skip: "Intro überspringen",
    library: "Deine Mediathek",
    "library.p":
      "Hier landet jede Aufnahme, nach Tagen sortiert. Es sind normale MP4-Dateien in normalen Ordnern, du kannst sie also auch mit mpv, Jellyfin oder Plex öffnen.",
    window: "Die Mediathek von Tapedeck mit der Aufnahme von letzter Nacht ganz vorne",
    "side.now": "Jetzt",
    "side.lib": "Mediathek",
    "side.cal": "Kalender",
    "side.chan": "Kanäle",
    disk: "Speicher",
    free: "1,7 TB frei",
    today: "Heute",
    yesterday: "Gestern",
    features: "Funktionen",
    docs: "Doku",
    h1: "Nimmt Livestreams auf deinem Server auf",
    "h1.p": "Twitch, YouTube, Kick und viele andere Seiten. Mit Chat, Kapiteln und einem Player im Browser.",
    get: "Installieren",
    source: "Code auf GitHub",
    watch: "Video und Chat laufen zusammen",
    "watch.p":
      "Neben dem Video läuft der Chat mit, samt den Emotes von Twitch, 7TV, BTTV und FFZ. An den lila Balken siehst du, wann im Chat viel los war. Das hier ist eine Demo, drück auf Play.",
    big: "Demo abspielen",
    seek: "In der Demo-Aufnahme spulen",
    speed: "Demo, 120-fach",
    "chat.a": "Chat-Wiedergabe",
    chat: "Chat-Wiedergabe",
    "clips.p": "Setz Anfang und Ende und speichere das Stück als eigene MP4. Es wird nichts neu kodiert.",
    share: "Links zum Teilen",
    "share.p": "Schick eine Aufnahme an jemanden ohne Konto. Du kannst ein Passwort setzen oder den Link ablaufen lassen.",
    search: "Such nach dem, was gesagt wurde",
    "search.p":
      "Chat, Titel, Clips, Lesezeichen und Transkripte. Die Transkripte kann Whisper auf deinem Server schreiben. Klick auf einen Treffer, und das Video springt an die Stelle.",
    q: "Demo-Aufnahme durchsuchen",
    kbd: "Strg K",
    try: "Oder <button>delfin</button><button>leuchtturm</button><button>sonnenaufgang</button><button>wind</button>",
    crash: "Abstürze und Neustarts",
    "crash.p":
      "Tapedeck nimmt in kleinen Segmenten auf. Fällt der Server aus, geht dieselbe Aufnahme danach weiter. Das fehlende Stück kommt nach dem Stream aus dem VOD, falls der Kanal welche speichert. Bei YouTube spult Tapedeck dafür zurück.",
    film: "Zehn Bilder eines Streams von 3:00 bis 7:21 Uhr. Zwei davon haben gefehlt und kommen aus dem VOD.",
    "crash.b": "Server abstürzen lassen",
    plan: "Such dir die Streams aus",
    "plan.p":
      "Nur diesen Stream, alle oder nur bestimmte Tage. Du kannst auch nach Kategorie, Titel und Uhrzeit filtern und einstellen, wie lange Aufnahmen aufgehoben werden.",
    which: "harborlight aufnehmen",
    "which.this": "Diesen Stream",
    "which.next": "Nächsten Stream",
    "which.every": "Jeden Stream",
    "which.planned": "Geplante Tage",
    days: "Geplante Wochentage",
    month: "Januar",
    th1: "Dienst",
    th2: "Was du brauchst",
    th3: "Wenn die Aufnahme zu spät beginnt",
    tw1: "Kostenlose API-Schlüssel oder die Anmeldung mit deinem Konto",
    tw2: "Der Anfang kommt aus dem VOD",
    none: "Nichts",
    yt2: "Geht bis zu 12 Stunden zurück",
    other: "Andere Seiten",
    o1: "Einen Link, den Streamlink oder yt-dlp öffnen kann",
    o2: "Nimmt ab diesem Moment auf",
    ext: 'Weitere Dienste kannst du mit <a href="https://github.com/ferrichrome/tapedeck/blob/main/docs/extensions.md">Erweiterungen</a> ergänzen.',
    phone: "Ein Handy mit zwei Mitteilungen von Tapedeck: harborlight ist live, und die Aufnahme ist gespeichert",
    date: "Mittwoch, 13. Januar",
    n1: "<strong>Gespeichert</strong>Nachts über die Bucht, 4 Std. 21 Min., 6,6 GB",
    "n1.t": "jetzt",
    n2: "<strong>harborlight ist live</strong>Aufnahme läuft in 1080p60",
    host: "Läuft bei dir zu Hause",
    "host.p": "Ein Container, ein Port. Das Backend ist in Rust geschrieben und nutzt SQLite. Eine Tapedeck-Cloud gibt es nicht.",
    d1: "Plattformen",
    "d1.p": "Docker (amd64, arm64), Proxmox, Coolify oder direkt auf Linux und Windows",
    d2: "Speicher",
    "d2.p": "Mehrere Festplatten, Aufräumregeln, nachts Umwandeln in AV1 oder HEVC",
    d3: "Rechte",
    "d3.p": "<code>PUID</code>, <code>PGID</code> und <code>UMASK</code> für dein NAS",
    d4: "Anmeldung",
    "d4.p": "Passwörter für Admins und Zuschauer oder OIDC mit Authentik, Keycloak oder Authelia",
    d5: "Mitteilungen",
    "d5.p": "Push, ntfy, Discord, Telegram, Webhooks",
    d6: "Überwachung",
    "d6.p": "Metriken für Prometheus",
    install: "Installieren",
    copy: "Kopieren",
    "install.p":
      "Öffne <code>http://localhost:8080</code> und füge einen Kanal hinzu. Für Twitch brauchst du eine kostenlose Client-ID, die Einrichtung zeigt dir, wo du sie bekommst. Wenn noch andere in deinem Netzwerk sind, setz zuerst ein Passwort.",
    ways: "Andere Wege zur Installation",
    release: "Neueste Version",
    foot: 'MIT-Lizenz. Baut auf <a href="https://streamlink.github.io">Streamlink</a>, <a href="https://github.com/yt-dlp/yt-dlp">yt-dlp</a> und <a href="https://ffmpeg.org">FFmpeg</a> auf. Tapedeck gehört nicht zu Twitch, YouTube oder Kick. Die Kanäle und Chatnachrichten auf dieser Seite sind erfunden.',
    bar: "Kapitel dieser Seite",
    chap: "Kapitel",
    next: "Nächstes Kapitel",
  };
  const HAS = ["en", "de"],
    root = document.documentElement;
  const saved = () => {
    try {
      return localStorage.getItem("language");
    } catch {
      return null;
    }
  };
  const wanted = [new URLSearchParams(location.search).get("lang"), saved(), ...(navigator.languages ?? [navigator.language])];
  const EN = {},
    then = [];
  window.Language = {
    now: wanted.map((l) => l?.slice(0, 2).toLowerCase()).find((l) => HAS.includes(l)) ?? "en",
    pick: (en, de) => (Language.now === "de" ? de : en),
    // Runs now and after every change.
    on(act) {
      then.push(act);
      act();
    },
    apply() {
      const text = (k) => Language.pick(EN[k], DE[k]);
      for (const e of document.querySelectorAll("[data-t]")) {
        EN[e.dataset.t] ??= e.innerHTML;
        if (e.innerHTML !== text(e.dataset.t)) e.innerHTML = text(e.dataset.t);
      }
      for (const e of document.querySelectorAll("[data-ta]")) {
        EN[e.dataset.ta] ??= e.getAttribute("aria-label");
        e.setAttribute("aria-label", text(e.dataset.ta));
      }
      for (const b of document.querySelectorAll(".lang")) {
        b.textContent = Language.pick("Deutsch", "English");
        b.lang = Language.pick("de", "en");
      }
      root.lang = Language.now;
      root.classList.remove("wait");
    },
    set(to) {
      Language.now = to;
      try {
        localStorage.setItem("language", to);
      } catch {}
      Language.apply();
      then.forEach((act) => act());
    },
  };
  root.lang = Language.now;
  if (Language.now !== "en") root.classList.add("wait"); // no flash of English
}
