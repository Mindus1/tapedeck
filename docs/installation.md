[← README](../README.md)

# Installation

| Option | Good for | Effort |
|---|---|---|
| 🐳 **[Docker](#docker)** (recommended) | Any server, NAS or desktop | One command |
| ☁️ **[Coolify](#coolify)** | Self-hosted PaaS with HTTPS and domains | A few clicks |
| 🟧 **[Proxmox VE](#proxmox-ve)** | An LXC container on a Proxmox host | One command |
| 🖥️ **[Without Docker](#without-docker)** | Bare metal Linux (systemd), Windows | One script on Linux; build it yourself on Windows |
| ▲ **[Vercel](#vercel-ui-only)** | Hosting only the UI on Vercel | Backend still needs a server |

Docker is recommended. The image includes the exact Streamlink, yt-dlp and ffmpeg versions the app is tested with, and it runs the UI and backend as one process.

## Docker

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

Or without a file, in one command. Options go into it as `-e TZ=Europe/Berlin`, and another folder for recordings in place of `$PWD/recordings`. In the Windows Command Prompt, write `%cd%` instead of `$PWD`:

```bash
docker run -d --name tapedeck --restart unless-stopped -p 8080:8080 -v "$PWD/config:/config" -v "$PWD/recordings:/recordings" ghcr.io/ferrichrome/tapedeck
```

The image `ghcr.io/ferrichrome/tapedeck` is the latest release, for amd64 and arm64. `config` and `recordings` are created in the folder you are in.

**Build it yourself:** only this needs the whole repository. It's the way on an x86 CPU without AVX2 (from before about 2013) if you want local transcripts, since the prebuilt whisper.cpp needs it.

```bash
git clone https://github.com/ferrichrome/tapedeck.git
cd tapedeck
docker compose up -d --build
```

Open **http://localhost:8080** (or `http://<server-ip>:8080` from another device) and follow **Get started**: enter your Twitch credentials, then record a channel.

| Host path | Container path | Contents |
|---|---|---|
| `./config` | `/config` | SQLite DB: settings, schedules, history, credentials; the chat search index; installed extensions, which are programs, so it can't be mounted with `noexec` if you use any |
| `./recordings` | `/recordings` | Your recordings |

> [!TIP]
> To store recordings somewhere else, set `RECORDINGS_PATH` in a `.env` file next to `compose.yaml` (for example `RECORDINGS_PATH=/mnt/nas/twitch`). The **Download path** setting in the UI is a path *inside* the container (`/recordings` by default); **Browse…** next to it shows the folders the container can see.
>
> To keep each service on storage of its own, mount more volumes (for example `/mnt/disk1/twitch:/recordings-twitch`) and add them under **Settings › Recordings › More root folders**. A service's default rules or a channel's rules then pick the root folder to record into; everything else goes to the download path. Each root folder has its own trash, and the disk guard checks the disk the recording is written to. Keep the download path itself on a mounted folder too: one that is only the parent of other mounts lives in the container, and the sidebar then shows that disk.

Optional environment variables for `docker compose`:

| Variable | Default | Purpose |
|---|---|---|
| `TZ` | `UTC` | Timezone used in recording filenames, e.g. `Europe/Berlin` |
| `RECORDINGS_PATH` | `./recordings` | Host folder for recordings, e.g. `E:/Temp` or `/mnt/nas/twitch` |
| `PUID` / `PGID` | unset (root) | Run as this user and group, so files belong to you, e.g. `99`/`100` on Unraid or your `id -u`/`id -g`. One set without the other stands for both. Unset, Tapedeck runs as root, so anything that makes it write a file writes it as root; Settings warns about it |
| `UMASK` | `022` | Permissions of new files; `002` keeps them writable for the group |

> **Previews elsewhere:** thumbnails and the timeline's preview sheets go next to each recording unless **Previews folder** (Settings › Library and storage) names another folder inside the container. Pick one below `/config` (e.g. `/config/previews`), or mount another volume for it, owned by `PUID:PGID` when those are set. **Large previews** there makes both sharper for a TV, for about three times the space (measured: 2.1 instead of 0.7 MB of sheets per hour of video).

**User and group (Unraid, Synology, TrueNAS):** the image runs [s6-overlay](https://github.com/just-containers/s6-overlay). With `PUID` and `PGID` set, Tapedeck runs as that user and group, and at start `/config` and the top of `/recordings` are handed to them. A read-only `/recordings` with writable folders mounted below it (`/recordings/Twitch` …) keeps its owner. Other root folders aren't touched at start: give them to that user yourself (`chown 99:100 /mnt/disk1/twitch`, your IDs), or adding one in Settings is refused because it can't be written to. Recordings made earlier as root stay root's: hand them over once with `sudo chown -R 99:100 /path/to/recordings` (your IDs), or the trash, cleanup and archive can't move them. For night transcodes on a GPU (`/dev/dri`), also give the container that device's group with `group_add`.

The compose file publishes port **8080** on all network interfaces. To use another host port, change the left side of `8080:8080` in `compose.yaml`.

> [!WARNING]
> Until you set an admin password under **Settings → Login and access**, anyone on your network can open the web UI, see your Twitch credentials and delete recordings. To keep it on this machine only, change the mapping to `127.0.0.1:8080:8080`. To expose it safely, put it behind a reverse proxy that handles authentication.

**Other tags:** each release since 0.6.0 also has its version (`0.6.0`, `0.6`), and `edge` is the development version, rebuilt with every change. Put one in `image:` in `compose.yaml` to stay on it. An older version doesn't open a database that a newer one has changed, so keep a copy of `config/` before you try `edge`: [how to go back](troubleshooting.md#going-back-to-an-older-version).

Run `docker compose pull && docker compose up -d` to update (or `git pull && docker compose up -d --build` when you build it yourself). If you started it with `docker run`, run `docker pull ghcr.io/ferrichrome/tapedeck` and `docker rm -f tapedeck`, then the same command again, in the same folder. A recording that is running during the restart continues when the container comes back up, and the restart gap is filled in from the VOD once the stream is over (if the channel keeps VODs).

### The old image address

Tapedeck's image was at `ghcr.io/mindus1/tapedeck` until January 2027. That address no longer works: `docker compose pull` fails there with "denied". A Tapedeck from there goes on running, but gets no updates any more. To change it:

1. In `compose.yaml`, or wherever you entered the image, replace `ghcr.io/mindus1/tapedeck` with `ghcr.io/ferrichrome/tapedeck`. Keep what follows it, such as `:latest`; the versions there begin with 0.6.0.
2. Run `docker compose pull && docker compose up -d` in the same folder.

Settings and recordings stay as they are. Should the old address ever answer again, don't use it: what is there then isn't from Tapedeck.

Coolify builds from the repository: enter `https://github.com/ferrichrome/tapedeck` as its source. `install.sh` and the Proxmox container take over the new address with their next update.

## Coolify

Coolify builds the same `Dockerfile`:

1. **+ New → Application**, then pick your Git source (public repository or GitHub app) and this repository. The branch `main` is the development version; name a release tag (`v0.2.0`) as the branch to stay on a release.
2. **Build Pack:** `Dockerfile`. The base directory is `/` and the Dockerfile is at the repo root.
3. **Ports Exposes:** `8080`.
4. **Persistent Storage:** add two volumes, keeping config and recordings separate:
   - Destination `/config`, for the database and credentials.
   - Destination `/recordings`, for the video files. Use a host path such as `/mnt/storage/twitch` if the files should go to a specific disk.
5. **Environment Variables:** `ALLOWED_HOSTS=<your domain>` while no admin password is set, since Tapedeck otherwise answers only on IP addresses and local names; optionally `TZ=Europe/Berlin`, and `PUID`/`PGID` to run as a user other than root (see [Docker Compose](#docker)).
6. **Domains:** set a domain for HTTPS through Coolify's proxy, or leave it empty to keep the app off the internet.
7. **Deploy**.

> [!CAUTION]
> Anyone who knows the domain gets full control, including your Twitch credentials and the ability to delete recordings. Protect it with a basic-auth middleware through Coolify's *Custom Labels* (Traefik), or don't assign a public domain and reach it over a VPN such as Tailscale or WireGuard.

## Proxmox VE

`proxmox/create-lxc.sh` creates an unprivileged Alpine container and builds the app in it. A menu shows every setting with its default, so usually you only press **Create**:

- container ID (the next free one), hostname, bridge
- IPv4: DHCP, or an address with prefix and a gateway (the host's on that bridge)
- disk storage and size (8 GB), CPU cores (2), memory (2048 MB)
- **recordings**: on the container's disk, a folder on the host (bind mount, e.g. `/tank/recordings`), or a new volume (`local-lvm:500`), mounted at `/recordings`
- **GPU for transcodes**: passes `/dev/dri/renderD128` through when the host has one (Proxmox VE 8.1 or newer)
- timezone (the host's), template storage, and the repository, for a fork

A progress bar follows the setup, then the installer runs in the terminal. In the Proxmox host's shell, as root:

```bash
wget https://raw.githubusercontent.com/ferrichrome/tapedeck/main/proxmox/create-lxc.sh
bash create-lxc.sh
```

Run it again later and it offers to update a Tapedeck container it made, or to open its menu, besides creating another one.

The container clones the repository into `/opt/tapedeck`, builds the latest release and runs it as the OpenRC service `tapedeck`. Open **http://\<container-ip\>:8080** afterwards. The database is in `/var/lib/tapedeck` and recordings go to `/recordings`. The listen address and both folders are set in `/etc/conf.d/tapedeck`, and the log is `/var/log/tapedeck.log`, rotated at 5 MB.

The container's console in the Proxmox web UI opens logged in as root. Anyone allowed to open that console gets a root shell in the container.

**The `tapedeck` command** in the container opens a menu: status, recordings (pick one to stop it, stop converting it, skip what it missed, transcode it or move it to the trash), update, logs, restart, settings (port and timezone), back up the database (a consistent copy to `/root`, made while it runs) and uninstall. For scripts, `tapedeck status|update|logs|restart|settings|backup|uninstall` runs one of them (without a terminal, `restart` needs `--yes` while something is recorded, and `uninstall` always, which then keeps the database) and `tapedeck list|stop|delete|skip-fetch|stop-converting|transcode` the recording commands (`tapedeck --help`); from the host, `pct exec <id> -- tapedeck update`.

Environment variables replace the defaults: `CTID`, `CT_HOSTNAME`, `BRIDGE`, `IP`, `GATEWAY`, `STORAGE`, `DISK`, `CORES`, `MEMORY`, `RECORDINGS`, `GPU`, `TIMEZONE`, `TEMPLATE_STORAGE` and `REPO`, e.g. `STORAGE=local-zfs bash create-lxc.sh`. With `--yes` it creates the container from them without asking.

**Update:** `tapedeck update` fetches the latest release, updates Rust to the latest stable release with rustup, rebuilds while the old version keeps running, and restarts the service. If the build fails, the old version stays installed; run it again once the cause is fixed. `tapedeck update main` switches to the development version, which later updates then follow until `tapedeck update <version>` (`v0.2.0`) switches to a release. An older version doesn't open a database that a newer one has changed, so make a backup in the menu before you try main: [how to go back](troubleshooting.md#going-back-to-an-older-version). There, **Update** offers the latest releases and main. `install-alpine.sh` also works on its own on any Alpine machine, run as root from a clone.

**Update only Streamlink or yt-dlp:** Settings › Backup and system › **Check for updates**, then **Update** beside the tool. It runs pip in `/opt/tapedeck/venv`, without a restart; a running recording may start a new part. Updating Tapedeck sets both back to the versions it was tested with.

## Without Docker

**Linux (systemd):** needs git, Rust 1.89+ installed with [rustup](https://rustup.rs) (distribution packages are usually too old), Node.js with pnpm 10 or newer, Python 3.11 or newer with `venv` (`python3-venv` on Debian/Ubuntu), ffmpeg, curl and sudo. `install.sh` installs Streamlink and yt-dlp into `venv/` itself, in the versions the Docker image has.

```bash
git clone https://github.com/ferrichrome/tapedeck.git ~/tapedeck
cd ~/tapedeck
./install.sh
```

Run the script as the user the recorder should run as, not as root; it asks for sudo only to install and restart the service. On the first install it asks for the port and the recordings folder, then builds the latest release's UI and backend and creates the systemd service `tapedeck`, which starts on boot. Open **http://localhost:8080** afterwards. The database goes to `config/` inside the clone. On a terminal it shows its progress with [gum](https://github.com/charmbracelet/gum), which it downloads to `~/.local/bin` (a pinned release, checked against its SHA-256) unless gum is installed already; without a terminal, it prints plain lines.

Options set the listen address, the recordings folder and the Twitch settings, so the whole setup can run without the UI or a prompt (`./install.sh --help` lists them all; `--yes` takes the defaults for anything not given). Once Tapedeck has a password, only `--bind` can still be changed this way; the rest is under Settings in the UI:

```bash
./install.sh --bind 127.0.0.1:8080 --recordings /srv/recordings \
  --client-id <id> --client-secret <secret> --poll-interval 30
```

They work on updates too, and settings you leave out keep their current value. Every option can also be passed as an environment variable (`BIND`, `RECORDINGS_DIR`, `TWITCH_CLIENT_ID`, `TWITCH_CLIENT_SECRET`, `TWITCH_OAUTH_TOKEN`, `POLL_INTERVAL`), which keeps secrets out of the shell history. When it runs without a terminal, for example from provisioning tools, sudo must not ask for a password.

Other changes go into `/etc/systemd/system/tapedeck.service`; apply them with `sudo systemctl daemon-reload && sudo systemctl restart tapedeck`. Logs: `journalctl -u tapedeck`.

> [!WARNING]
> By default the service listens on all network interfaces, like the Docker setup, and until you set an admin password anyone who can reach it can use it. Use `--bind 127.0.0.1:8080` to keep it on this machine.

**Update:** run `./install.sh` again. It fetches the latest release (`--version` names another one, or `main`, the development version, which later updates then follow), rebuilds while the old version keeps running, and then restarts the service; apart from `--bind`, it leaves your edits to the service file alone. If the build fails, the old version stays installed; run it again once the cause is fixed. As with Docker, a recording that is running during the restart continues afterwards, and the gap is filled from the VOD where possible.

**Update only Streamlink or yt-dlp:** Settings › Backup and system › **Check for updates**, then **Update** beside the tool. It runs pip in the clone's `venv/`, without a restart; a running recording may start a new part. Running `./install.sh` again sets both back to the versions Tapedeck was tested with.

<details>
<summary><b>Windows</b></summary>

Install Rust 1.89+ with [rustup](https://rustup.rs) (`winget install Rustlang.Rustup`), Node.js with pnpm 10 or newer, Streamlink with the [Windows installer](https://streamlink.github.io/install.html#windows), yt-dlp for past YouTube streams and other sites (`winget install yt-dlp`) and ffmpeg (for example `winget install ffmpeg`). Then build and run from PowerShell:

```powershell
git clone https://github.com/ferrichrome/tapedeck.git C:\tapedeck
cd C:\tapedeck; git checkout v0.2.0   # the latest release, see the releases page
cd web; pnpm install; pnpm build
cd ..\backend; cargo build --release

$env:WEB_DIR = "C:\tapedeck\web\out"
$env:CONFIG_DIR = "C:\tapedeck\config"
$env:RECORDINGS_DIR = "D:\Recordings"
C:\tapedeck\backend\target\release\tapedeck.exe
```

To update, run `git fetch --tags` and `git checkout <version>`, rebuild both parts, and restart it. **Check for updates** under Settings › Backup and system says when Streamlink or yt-dlp have a newer version; update them the way you installed them (`winget upgrade yt-dlp`, Streamlink's installer).
</details>

## Vercel (UI only)

Vercel can host the **web UI**, but not the backend. Recording needs long-running `streamlink`/`ffmpeg` processes, a SQLite file and disk space for videos, and serverless functions have none of that. So the backend still runs on your own server (Docker, Coolify or bare metal), and the Vercel deployment forwards `/api` requests to it.

```mermaid
flowchart LR
    B[Browser] --> V[Vercel: Next.js UI] -- /api proxy --> S[Your server: Rust backend + streamlink]
```

1. Deploy the backend using one of the options above. It must be reachable from the internet over HTTPS, for example `https://recorder-api.example.com`.
2. On Vercel, click **Add New → Project** and import this repository.
3. Set **Root Directory** to `web`. The framework (Next.js) and pnpm are detected automatically.
4. Add the environment variable `API_URL=https://recorder-api.example.com`.
5. **Deploy**. If you change `API_URL` later, redeploy, because it is applied at build time.

The pages Vercel serves carry the backend's security headers except its content security policy, which only the UI the backend serves itself has.

> [!CAUTION]
> For this to work, the backend has to be public. Set an admin password first (**Settings → Login and access**), or anyone who finds its URL can control it, and Vercel's Deployment Protection only covers the Vercel URL, not your backend. The backend also serves the same UI itself, so Vercel only adds hosting and a different URL. Use this setup only if you know why you need it; otherwise use Docker.

## Backend environment variables

For every way of running it; Docker and the installers set the first four.

| Variable | Default | Purpose |
|---|---|---|
| `BIND` | `127.0.0.1:8080` | Listen address |
| `CONFIG_DIR` | `.` | Directory for `tapedeck.db` and the log (`logs/`) |
| `RECORDINGS_DIR` | `recordings` | Initial download path; the UI setting overrides it after first start |
| `WEB_DIR` | `../web/out` | Static UI files to serve |
| `AUTH_PROXY_HEADER` | *(unset)* | A header set by a reverse proxy that handles login (e.g. `Remote-User`); a request carrying it counts as admin, as the user it names (a blank header, one sent twice, or one that isn't UTF-8, has control characters or is longer than 200 characters names nobody). Each name keeps its own watch progress and stars only once an admin password is set; without one, everyone is the admin and shares the admin's. Name the proxy in `TRUSTED_PROXIES`, so the header counts only from it; without that, only set it when the app can't be reached except through that proxy, and put the name it's reached under into `ALLOWED_HOSTS`. Let `/api/play/` through without the proxy's login, so the player's "Open in mpv" works: those links carry their own token. For share links, let `/share` and its scripts under `/_next/` through as well. Changing a password or **Sign out other browsers** ends all links for players, and the share links unless you keep them. |
| `ALLOWED_HOSTS` | *(unset)* | Comma-separated host names the API answers on without an admin password, or with `AUTH_PROXY_HEADER` and no `TRUSTED_PROXIES` (e.g. `tapedeck.example.com, nas.tail1234.ts.net`). IP addresses, names without a dot (`tower`, `localhost`) and local names (`.local`, `.lan`, `.home`, `.home.arpa`, `.internal`, `.localhost`, `.fritz.box`) always work, so another website can't point a name of its own at Tapedeck and use it. With an admin password and no proxy header, every address works. |
| `TRUSTED_PROXIES` | *(unset)* | Comma-separated addresses or ranges of your reverse proxies (e.g. `172.18.0.2, 10.0.0.5`). Name the proxy itself, not Docker's whole network: some connections reach a published port from the network's gateway (`172.18.0.1`), such as those from the host and over IPv6, and whoever is behind them would count as the proxy and be let in as an admin. If the proxy's address changes, give it a fixed one (`ipv4_address`), or don't publish Tapedeck's port. `AUTH_PROXY_HEADER` then counts only on connections from them, failed logins are counted by the client in their `X-Forwarded-For` instead of by the proxy, and what comes through them needs no `ALLOWED_HOSTS`. Unset, the header counts from every address, and the log warns about it. |
