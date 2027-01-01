<div align="center">

# Tapedeck

**Record Twitch, YouTube and Kick live streams automatically and watch them in your own library.**

Add a channel, choose a quality, and Tapedeck captures the next stream or every future one.
Recordings are saved as MP4 with chapters and chat, and play right in the browser.

**[Website](https://ferrichrome.github.io/tapedeck/)**

![Rust](https://img.shields.io/badge/backend-Rust%20%2B%20axum-b7410e?logo=rust&logoColor=white)
![Next.js](https://img.shields.io/badge/frontend-Next.js%2016-000000?logo=nextdotjs&logoColor=white)
![SQLite](https://img.shields.io/badge/storage-SQLite-003b57?logo=sqlite&logoColor=white)
![Streamlink](https://img.shields.io/badge/powered%20by-Streamlink-6441a5?logo=twitch&logoColor=white)
![Docker](https://img.shields.io/badge/deploy-Docker-2496ed?logo=docker&logoColor=white)
[![CI](https://img.shields.io/github/actions/workflow/status/ferrichrome/tapedeck/release.yml?branch=main&label=CI)](https://github.com/ferrichrome/tapedeck/actions/workflows/release.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/ferrichrome/tapedeck/badge)](https://scorecard.dev/viewer/?uri=github.com/ferrichrome/tapedeck)
[![Latest release](https://img.shields.io/github/v/release/ferrichrome/tapedeck?label=release)](https://github.com/ferrichrome/tapedeck/releases/latest)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/library-dark.webp">
  <img src="docs/images/library-light.webp" alt="The Library: recordings as cards with their pictures, titles, lengths and sizes, sorted by day">
</picture>

</div>

## Features

**Recording**
- **Twitch, YouTube and Kick.** Type a channel name or paste a link or `@handle` (<kbd>Ctrl</kbd>+<kbd>K</kbd>). YouTube and Kick need no account; a link to a scheduled YouTube stream records it when it starts, and members-only streams work with a member's cookies.
- **Other sites.** Paste the address of any live stream that Streamlink or yt-dlp can record, and pick which of the two records it.
- **More services.** Extensions add others, from catalogs that anyone can publish. [Write your own](docs/extensions.md) in any language.
- **Scheduling.** Record this stream, the next one, every stream, or streams on planned days (calendar picks, weekly or monthly rules, the days a channel announced). Rules per channel: categories, title words, hours, a minimum length, raids, simulcast twins.
- **Limits.** Cap how many streams record at once, with a priority per channel deciding who gets a slot, and how fast VODs download.
- **No lost minutes.** Recording in parts survives crashes and restarts. Gaps and late starts are filled from the Twitch or Kick VOD or YouTube's rewind window, a stream you missed altogether can be downloaded from its VOD, and with a Twitch client secret recording starts within seconds of going live.
- **MP4 with chapters,** named and sorted by your own templates (`Twitch/<channel>/…` and `YouTube/<channel>/…` by default).

**Watching**
- **In the browser,** also while it's still recording: a player of its own with mpv's keys and theater mode, chapters, gaps, chat activity and frame previews in its seek bar, a viewer graph, the chat's highlights and *Continue watching*; or open it in mpv or VLC from the player's menu.
- **Clips, bookmarks and share links:** cut a part out as an MP4 of its own, mark moments with a note, and show a recording or clip to someone without an account.
- **Chat replay** in step with the video, with Twitch, 7TV, BTTV and FFZ emotes and Super Chats; a simulcast replays both chats together.
- **Transcripts and summaries,** locally with whisper.cpp or through any OpenAI-compatible service, and searchable: a search result opens the video at that moment.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/watch-dark.webp">
  <img src="docs/images/watch-light.webp" alt="The player with chat replay, chapters, the chat's highlights and the viewer count">
</picture>

**Library and storage**
- **Library, calendar, statistics and stars,** plus `.nfo` files and posters for Jellyfin, Plex and Kodi.
- **Housekeeping:** a trash with undo, cleanup rules per channel, trimming and splitting saved recordings, an archive folder, night transcodes to AV1 or HEVC, integrity checks, a disk guard, and root folders on several disks, per service or channel. A recording whose original is gone (removed from YouTube, or a Twitch or Kick VOD that ran out) is marked **No longer available online**.

**Running it**
- **One container, one port,** a prebuilt image, `PUID`/`PGID` for NAS systems, or Coolify, Proxmox and bare metal; outside Docker, streamlink and yt-dlp update from Settings.
- **Optional login** with admin and viewer passwords, or single sign-on (OIDC: Authentik, Keycloak, Authelia …), where each person has their own progress and stars.
- **Notifications** (push to your browser or phone, ntfy, Discord, Telegram, webhooks), Prometheus metrics and backups of the settings and channels; German and English, light and dark, and it installs as an app on phones.

**[→ All features in detail](docs/features.md)**

## Quick start

Save this as `compose.yaml` in a folder of its own:

```yaml
services:
  tapedeck:
    image: ghcr.io/ferrichrome/tapedeck:latest
    restart: unless-stopped
    environment:
      TZ: ${TZ:-UTC}
      PUID: ${PUID:-}
      PGID: ${PGID:-}
      UMASK: ${UMASK:-022}
    ports:
      - 8080:8080
    volumes:
      - ./config:/config
      - ${RECORDINGS_PATH:-./recordings}:/recordings
```

Then start it there:

```bash
docker compose up -d
```

Or without a file, in one command:

```bash
docker run -d --name tapedeck --restart unless-stopped -p 8080:8080 -v "$PWD/config:/config" -v "$PWD/recordings:/recordings" ghcr.io/ferrichrome/tapedeck
```

The image `ghcr.io/ferrichrome/tapedeck` is the latest release, for amd64 and arm64. `config` and `recordings` are created in the folder you are in. You can also [build it yourself](docs/installation.md#docker).

Open **http://localhost:8080** (or `http://<server-ip>:8080` from another device) and follow **Get started**: enter your Twitch credentials (see below; YouTube needs none), then record a channel.

| Host path | Container path | Contents |
|---|---|---|
| `./config` | `/config` | SQLite DB: settings, schedules, history, credentials; the chat search index; extensions |
| `./recordings` | `/recordings` | Your recordings |

Set these in a `.env` file next to `compose.yaml` as needed:

| Variable | Default | Purpose |
|---|---|---|
| `RECORDINGS_PATH` | `./recordings` | Host folder for recordings, e.g. `/mnt/nas/streams` |
| `TZ` | `UTC` | Timezone for dates in file names, e.g. `Europe/Berlin` |
| `PUID` / `PGID` | unset (root) | Run as this user and group, e.g. `99`/`100` on Unraid ([details](docs/installation.md#docker)) |
| `UMASK` | `022` | Permissions of new files; `002` keeps them writable for the group |

> [!WARNING]
> Until you set an admin password under **Settings → Login and access**, anyone on your network can open the web UI, see your Twitch credentials and delete recordings. To keep it on this machine only, change the port mapping to `127.0.0.1:8080:8080`.

**Update** with `docker compose pull && docker compose up -d`. A recording that's running during the restart continues afterwards.

**Other ways to run it:** [Coolify](docs/installation.md#coolify), a [Proxmox VE container](docs/installation.md#proxmox-ve) (one command on the host), [without Docker](docs/installation.md#without-docker) on Linux or Windows, or the UI alone on [Vercel](docs/installation.md#vercel-ui-only). [Installation](docs/installation.md) covers every option.

## Getting Twitch API credentials

The recorder uses the Twitch API to detect when channels go live. You need your own app credentials, which are free:

1. Open the [Twitch Developer Console](https://dev.twitch.tv/console/apps) and click **Register Your Application**.
2. Fill in:
   - **Name**: anything unique.
   - **OAuth Redirect URL**: `http://localhost`.
   - **Category**: *Application Integration*.
   - **Client type**: *Confidential*.
3. Open the app and copy the **Client ID**, then click **New Secret** and copy the **Client Secret**.
4. Paste both into **Get started** on the Now page (or **Settings** later).

The secret is write-only: the UI never displays it again after you save it.

Without a secret (a *Public* client), connect your Twitch account under **Settings → Services → Twitch** instead. Recording works the same, but going live is noticed at the next check rather than instantly, since instant start needs the secret.

## Documentation

| | |
|---|---|
| [Features](docs/features.md) | Everything Tapedeck does, in detail |
| [Installation](docs/installation.md) | Docker in depth, Coolify, Proxmox VE, without Docker, Vercel, environment variables |
| [Troubleshooting](docs/troubleshooting.md) | Failed recordings, late starts, login and permission problems |
| [How it works](docs/architecture.md) | The recording pipeline and the project layout |
| [API](docs/api.md) | Every endpoint under `/api` |
| [Write an extension](docs/extensions.md) | Add another service to Tapedeck, in any language: a tutorial and the full reference |
| [Development](docs/development.md) | Running it from source, tests, CI, releases |
| [Design system](docs/design.md) | The UI's tokens, shared pieces and rules |

## Contributing

Found a bug or have an idea? [Open an issue](https://github.com/ferrichrome/tapedeck/issues/new/choose); the forms ask for what's needed to help. Report security problems privately as described in [SECURITY.md](SECURITY.md). To add a service, [write an extension](docs/extensions.md): it needs no change to Tapedeck. To work on Tapedeck itself, start with [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). What Tapedeck is built from and works with has licenses of its own, listed in [THIRD-PARTY.md](THIRD-PARTY.md).

> [!IMPORTANT]
> **AI training notice.** Anthropic is not allowed to train on Tapedeck or on anything else this project publishes: code, documentation, issues, pull requests and comments. The full statement is in [ANTHROPIC-AI-TRAINING-REFUSAL.md](ANTHROPIC-AI-TRAINING-REFUSAL.md).

---

<div align="center">
<sub>Built on <a href="https://streamlink.github.io">Streamlink</a>, <a href="https://github.com/yt-dlp/yt-dlp">yt-dlp</a> and <a href="https://ffmpeg.org">FFmpeg</a>. Not affiliated with Twitch, YouTube or Kick.</sub>
</div>
