[← README](../README.md)

# Troubleshooting

<details>
<summary><b>Finding out what went wrong</b></summary>

**Settings › Backup and system › Log** shows the server's latest lines as they are written. For a problem you can make happen again, set **Log level** to *Everything, with each command run*, make it happen, then **Download log** and attach the file to an issue. It names your folders and channels; the Twitch token is left out. Set the level back afterwards, the log grows fast at that level. The files are in the config folder under `logs/` (in Docker `/config/logs`).
</details>

<details>
<summary><b>A transcript job failed</b></summary>

The **Activity** page shows the reason. "refused the API key": check the key under Settings. A model that can't return timestamps still works, but then each 10-minute chunk is one line; pick a Whisper model (e.g. `openai/whisper-large-v3` on OpenRouter) for line-by-line timestamps. On this server, the first job downloads the whisper model, so it needs internet access once.
</details>

<details>
<summary><b>"Twitch auth failed" when checking a channel</b></summary>

The Client ID or Secret is wrong. Generate a new secret in the Twitch console and save it again in Settings.
</details>

<details>
<summary><b>Kick: "refused the request (403)" or "didn't answer"</b></summary>

Kick's site turns away some networks and HTTP clients. Tapedeck asks it through `curl`, so `curl` has to be installed (it is in the Docker image; Settings › Overview lists it under the programs). A network that Kick sends a browser check to, often a data-center address, can't check Kick channels; a home connection works. The section's status shows the last check's error until one works.
</details>

<details>
<summary><b>A channel's service isn't installed</b></summary>

The channel belongs to a service that isn't built into Tapedeck, and the extension for it is missing: after an update that no longer has the service, after restoring a backup, or because it was removed. The channel, its recordings and its settings are all still there. Under **Settings › Extensions**, add the catalog that has the extension and install it; the channel is then recorded as before.
</details>

<details>
<summary><b>An extension doesn't work</b></summary>

**Settings › Services › (its name)** shows what it reports, and **Settings › Extensions** why one can't be used at all. The log (Settings › Backup and system) has the rest; its lines begin with the extension's name. Whoever wrote the extension can help further: its **Website** link is beside it in the catalog.
</details>

<details>
<summary><b>A recording shows as <code>failed</code></b></summary>

The card says why in one sentence; open the recording and expand that sentence to see the last lines Streamlink or ffmpeg printed. If joining the parts failed, their folder is still at the listed path: once the reason is gone (the drive is connected again, the disk has room), **Try saving again** in the recording's menu joins them. A recording that was still a single `.ts` file when Tapedeck stopped (only builds from before v0.1.0 wrote those) is no longer finished at startup: let v0.1.9 or earlier finish it before updating.
</details>

<details>
<summary><b>Recordings or downloads of one platform fail since it changed something</b></summary>

A newer Streamlink (live recordings) or yt-dlp (past YouTube streams) often has the fix. In Docker, update the image. Otherwise, click **Check for updates** under Settings › Backup and system, then **Update** beside the tool, or update it the way it was installed if Tapedeck can't.

A failed update shows the last line pip printed. If the tool doesn't start afterwards, run `./install.sh` (Proxmox: `tapedeck update`) again: it installs the versions Tapedeck was tested with. If an update leaves an older version than the one shown as available, the newest one needs a newer Python than the environment has.
</details>

<details>
<summary><b>The recording didn't start right when the stream went live</b></summary>

A channel that is live when you add it starts at once. Otherwise, without instant start, the recorder notices a live stream at the next poll, and the Twitch API itself can lag by a minute or so. Instant start (EventSub) needs the Client Secret and outbound access to `eventsub.wss.twitch.tv`; the log shows `eventsub: connected` once it works. Without it, a shorter poll interval narrows the gap (the minimum is 10 seconds). Either way, the first minutes are filled in from the VOD afterwards when the channel keeps VODs.
</details>

<details>
<summary><b>"Permission denied" after setting <code>PUID</code>/<code>PGID</code></b></summary>

At start, the container hands `/config` and the top of `/recordings` to that user, but not the recordings made before as root. Hand them over once with `sudo chown -R <uid>:<gid> /path/to/recordings`. If the download path in Settings points somewhere else than `/recordings`, that folder needs the same. A GPU for night transcodes (`/dev/dri`) also needs its group in the container: add it with `group_add` in `compose.yaml`.
</details>

<details>
<summary><b>"Tapedeck doesn't answer on this address" (403)</b></summary>

Without an admin password, Tapedeck answers only on IP addresses and local names (`localhost`, `nas.local` …), so a website you visit can't reach it through your browser. Opened under another name, such as a public domain or a tailnet name, it refuses. Set an admin password under **Settings › Login and access** (open Tapedeck by its IP address for that), or name the address in `ALLOWED_HOSTS` (see [Installation](installation.md#backend-environment-variables)). The same holds with `AUTH_PROXY_HEADER` and no `TRUSTED_PROXIES`.
</details>

<details id="going-back-to-an-older-version">
<summary><b>Going back to an older version</b></summary>

Wait until nothing is being recorded, as a recording that goes on across the way back can lose what came in between. Then start the older version: its tag in `image:` in `compose.yaml` and `docker compose up -d`, `./install.sh --version v0.2.0`, or `tapedeck update v0.2.0`. If it runs, that is all.

It doesn't if a newer version has changed the database; its log says so then. Before an update changes the database, Tapedeck copies it to `tapedeck-before-update.db` in the config folder, and the next update that changes it replaces the copy. **What was recorded, set or watched since that copy was made isn't in it**, so look at its date first.

1. Stop Tapedeck, as in the table.
2. Move `tapedeck.db`, and `tapedeck.db-journal` if there is one, from the config folder to another place, and keep them.
3. Rename `tapedeck-before-update.db` to `tapedeck.db`.
4. Start Tapedeck.

| | Stop | Config folder | Start |
|---|---|---|---|
| Docker | `docker compose stop` | `config/` beside `compose.yaml` | `docker compose up -d` |
| `install.sh` | `sudo systemctl stop tapedeck` | `config/` in Tapedeck's folder | `sudo systemctl start tapedeck` |
| Proxmox | `rc-service tapedeck stop` | `/var/lib/tapedeck` | `rc-service tapedeck start` |

Recordings made since stay on the disk without being in the Library, and those that were archived or moved since show as missing.
</details>

<details>
<summary><b>"… where the earlier recordings are missing. Is its drive connected?"</b></summary>

A stream is being recorded into a folder in which none of the earlier recordings is there. Usually its drive isn't mounted, and the folder is only the place where it belongs. New recordings go onto the disk below then: better there than lost, but out of sight once the drive is back.

1. Mount the drive. In a Docker or Proxmox container, Tapedeck sees it only after the container was restarted.
2. What was recorded meanwhile is hidden under the mount point. Once nothing is being recorded, stop Tapedeck, unmount the drive and move those files out of the folder. Mount the drive again, copy them to the same place on it with `rsync -a` or `cp -a` (`mv` doesn't put a folder over one that is there already), and start Tapedeck. They play again.

If you deleted the files yourself, remove those recordings from the Library too.
</details>

<details>
<summary><b>I forgot the admin password</b></summary>

Take it out of the database on the server, while Tapedeck runs. With Docker, in the folder with `compose.yaml`:

```bash
docker compose exec tapedeck python3 -c "import sqlite3; db = sqlite3.connect('/config/tapedeck.db', isolation_level=None); db.execute('DELETE FROM settings WHERE key = ?', ['admin_password'])"
```

Without Docker, run the same `python3 -c …` with the path of `tapedeck.db` in your config folder (`CONFIG_DIR`; after `install.sh` it is `config/` in Tapedeck's folder). The login is off then, so anyone who can reach Tapedeck can change everything: set a new password under **Settings › Login and access** right away. A viewer password and single sign-on stay as they were.
</details>

<details>
<summary><b>Single sign-on sends me back to the login page</b></summary>

The login page says why. "neither the admin nor the viewer group": the provider sent no matching group, so check the group names and that the groups claim (usually `groups`) is in the ID token or the user info. A redirect URI error at the provider: the address Tapedeck sent (shown under Settings → Login and access) must be registered exactly; behind a reverse proxy, pass on `X-Forwarded-Proto` and `X-Forwarded-Host`. "Single sign-on failed" with "The issuer URL must start with https://" in the log: a provider reached over plain `http://` is no longer asked, unless it runs on the same machine (`http://127.0.0.1:…`); give it a certificate and save its `https://` address. You can always log in with the admin password instead. The log (**Settings › Backup and system › Log**) has what went wrong with each failed login, and the client's address.
</details>

<details>
<summary><b>Settings › Notifications has no switch for this device</b></summary>

The **This device** card says why. Browsers allow push notifications only over **HTTPS** (or on `localhost`): put Tapedeck behind a reverse proxy with a certificate and open that address. On an **iPhone or iPad** they work only in the installed app: in Safari, Share › Add to Home Screen, then open Tapedeck from there. If notifications are **blocked** for the site, allow them in the browser's site settings; for the app on an iPhone or iPad, under iOS Settings › Notifications › Tapedeck. **"This browser's push service isn't supported"** means that it isn't Chrome's, Edge's, Firefox's or Safari's: use another browser, or a notification target (ntfy, Discord, Telegram, a webhook). If the switch is there but the test doesn't arrive, check that the server can reach the internet and that the system lets the browser show notifications.
</details>
