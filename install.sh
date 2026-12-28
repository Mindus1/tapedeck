#!/bin/sh
# Installs or updates Tapedeck as a systemd service that runs as the current user.
# Run it from the cloned repository; run it again to update. See --help for options.
set -eu
# sh reads a script while running it, and git pull may replace this file: the braces make sh
# parse all of it first. Changes to this script take effect from the next run.
{
usage() {
  cat <<'EOF'
Usage: ./install.sh [options]

Installs Tapedeck as a systemd service that runs as the current user,
or updates an existing install. Run it from the cloned repository.
On the first install it asks for the port and the recordings folder.

Options:
  --bind ADDR             listen address (default 0.0.0.0:8080)
  --recordings DIR        folder for recordings (default: recordings/ in the repository)
  --client-id ID          Twitch client ID
  --client-secret SECRET  Twitch client secret
  --oauth-token TOKEN     Twitch OAuth token, needed for 1440p
  --poll-interval SECS    seconds between live checks, 10 to 86400 (default 60)
  --version VERSION       a release (v1.2.3), or main, the development version,
                          which later updates then follow (default: the latest release).
                          An older version doesn't open a newer one's database
  -y, --yes               ask nothing, take the defaults
  -h, --help              show this help

Options work on install and update; left out, the current value stays.
Once Tapedeck has a password, only --bind can be changed here: the others
are saved through its API, so set them under Settings in the web UI.
Each one can also be set as an environment variable (BIND, RECORDINGS_DIR,
TWITCH_CLIENT_ID, TWITCH_CLIENT_SECRET, TWITCH_OAUTH_TOKEN, POLL_INTERVAL),
which keeps secrets out of the shell history.
Without a terminal, sudo must not ask for a password.

Example:
  ./install.sh --bind 127.0.0.1:8080 --recordings /srv/recordings \
    --client-id abc123 --client-secret "$SECRET" --poll-interval 30
EOF
}

BIND=${BIND:-} RECORDINGS_DIR=${RECORDINGS_DIR:-} POLL_INTERVAL=${POLL_INTERVAL:-}
TWITCH_CLIENT_ID=${TWITCH_CLIENT_ID:-} TWITCH_CLIENT_SECRET=${TWITCH_CLIENT_SECRET:-}
TWITCH_OAUTH_TOKEN=${TWITCH_OAUTH_TOKEN:-}
yes='' to=''
while [ $# -gt 0 ]; do
  case $1 in
    -h | --help) usage; exit ;;
    -y | --yes) yes=1; shift; continue ;;
    --bind) BIND=${2?"$1 needs a value"} ;;
    --recordings) RECORDINGS_DIR=${2?"$1 needs a value"} ;;
    --client-id) TWITCH_CLIENT_ID=${2?"$1 needs a value"} ;;
    --client-secret) TWITCH_CLIENT_SECRET=${2?"$1 needs a value"} ;;
    --oauth-token) TWITCH_OAUTH_TOKEN=${2?"$1 needs a value"} ;;
    --poll-interval) POLL_INTERVAL=${2?"$1 needs a value"} ;;
    --version) to=${2?"$1 needs a value"} ;;
    *) echo "unknown option: $1 (see --help)" >&2; exit 1 ;;
  esac
  shift 2
done
case $POLL_INTERVAL in
  '') ;;
  *[!0-9]* | ??????*) false ;;
  *) [ "$POLL_INTERVAL" -ge 10 ] && [ "$POLL_INTERVAL" -le 86400 ] ;;
esac || { echo "--poll-interval takes whole seconds, 10 to 86400" >&2; exit 1; }

cd "$(dirname "$0")"
dir=$(pwd)
service=tapedeck
unit=/etc/systemd/system/$service.service
log=$(mktemp)
trap 'rm -f "$log"' EXIT
. ./scripts/ui.sh
. ./scripts/version.sh
. ./scripts/whisper.sh
ensure_gum "$HOME/.local/bin"

if [ -f "$unit" ]; then mode=Updating; else mode=Installing; fi
header Tapedeck "$mode on $(hostname)"

# The first install asks what the options didn't say; updates keep what is set.
if [ ! -f "$unit" ]; then
  if [ -z "$BIND" ]; then
    BIND=0.0.0.0:$(ask "Port of the web UI" 8080)
  fi
  [ -n "$RECORDINGS_DIR" ] || RECORDINGS_DIR=$(ask "Folder for recordings" "$dir/recordings")
fi
case $BIND in
  '') ;;
  *:*) is_port "${BIND##*:}" ;;
  *) false ;;
esac || fail "$BIND is not an address with a port, such as 0.0.0.0:8080"
# the service runs in /, so a relative path would end up there
case $RECORDINGS_DIR in /* | "") ;; *) RECORDINGS_DIR=$dir/$RECORDINGS_DIR ;; esac
settings=$TWITCH_CLIENT_ID$TWITCH_CLIENT_SECRET$TWITCH_OAUTH_TOKEN$POLL_INTERVAL$RECORDINGS_DIR

missing=''
# rustup's bin directory is only on PATH after a new login
# shellcheck disable=SC1091
[ ! -f "$HOME/.cargo/env" ] || . "$HOME/.cargo/env"
if ! command -v rustc >/dev/null || ! command -v cargo >/dev/null; then
  printf '  %s✗ Rust not found, install it with rustup: https://rustup.rs%s\n' "$red" "$reset"
  missing="$missing rust"
fi
for cmd in git pnpm python3 ffmpeg curl sudo systemctl; do
  command -v "$cmd" >/dev/null || { printf '  %s✗ %s not found%s\n' "$red" "$cmd" "$reset"; missing="$missing $cmd"; }
done
# from 10 on, pnpm gets the version web/package.json names by itself
if command -v pnpm >/dev/null && pnpm=$(pnpm --version) && [ "${pnpm%%.*}" -lt 10 ]; then
  printf '  %s✗ pnpm %s is older than 10, update it: npm install --global pnpm%s\n' "$red" "$pnpm" "$reset"
  missing="$missing pnpm"
fi
if command -v python3 >/dev/null && ! python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))'; then
  printf '  %s✗ %s is older than 3.11, which yt-dlp needs%s\n' "$red" "$(python3 --version)" "$reset"
  missing="$missing python3.11"
fi
[ -z "$missing" ] || fail "install first:$missing"
ok "git, pnpm, Python, ffmpeg, curl and systemd"

switch_version "$mode" "$to"

# after the switch: a new version may need a newer Rust
need=$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' backend/Cargo.toml)
rust=$(rustc --version | cut -d' ' -f2)
[ "$(echo "$rust" | cut -d. -f2)" -ge "${need#1.}" ] || fail "Rust $rust is older than $need, update it with rustup: rustup update"
ok "Rust $rust"

# an environment whose creation was interrupted, or whose Python is gone since, has no working pip
venv/bin/pip --version >/dev/null 2>&1 || run "Creating a Python environment" python3 -m venv --clear venv
# the versions the Docker image is tested with
run "Installing Streamlink and yt-dlp" venv/bin/pip install --require-hashes -r docker/requirements.txt
ok "$(venv/bin/streamlink --version), yt-dlp $(venv/bin/yt-dlp --version)"

# only for transcripts on this server, so it doesn't stop the install
if command -v cmake >/dev/null && command -v c++ >/dev/null; then
  build_whisper
else
  note "Transcripts on this server need cmake and a C++ compiler (cmake g++); install them and run ./install.sh again."
fi
# A build that fails leaves the installed version as it was: the library is nearly all of the backend, the web UI
# replaces web/out once it is built, and only then is the server linked.
[ -x backend/target/release/$service ] || note "The first build of the backend takes a few minutes."
run "Building the backend" sh -c 'cd backend && cargo build --release --lib'
run "Building the web UI" sh -c 'cd web && pnpm install --frozen-lockfile && pnpm build'
run "Linking the server" sh -c 'cd backend && cargo build --release'
ok "backend and web UI"

# Written only on install, so later edits to the unit survive updates.
if [ ! -f "$unit" ]; then
  sudo tee "$unit" >/dev/null <<EOF
[Unit]
Description=Tapedeck
After=network-online.target
Wants=network-online.target

[Service]
User=$(id -un)
ExecStart="$dir/backend/target/release/$service"
Environment="BIND=${BIND:-0.0.0.0:8080}"
Environment="WEB_DIR=$dir/web/out"
Environment="CONFIG_DIR=$dir/config"
Environment="RECORDINGS_DIR=${RECORDINGS_DIR:-$dir/recordings}"
Environment="PATH=$dir/venv/bin:$PATH"
Restart=on-failure

[Install]
WantedBy=multi-user.target
EOF
  sudo systemctl daemon-reload
  sudo systemctl enable --quiet $service
  ok "created $unit"
elif [ -n "$BIND" ]; then
  sudo sed -i "s|^Environment=\"BIND=.*|Environment=\"BIND=$BIND\"|" "$unit"
  sudo systemctl daemon-reload
  ok "listen address set to $BIND"
fi
run "Starting Tapedeck" sudo systemctl restart $service
# a bad BIND or a crash on startup only shows after a moment
sleep 2
sudo systemctl is-active --quiet $service || {
  sudo journalctl -u $service -n 15 --no-pager >&2 || true
  fail "$service did not start, see: journalctl -u $service"
}

bind=$(sed -n 's/^Environment="BIND=\(.*\)"$/\1/p' "$unit")
port=${bind##*:}
case ${bind%:*} in
  0.0.0.0 | "[::]" | "")
    api="http://localhost:$port"
    lan=$(hostname -I 2>/dev/null | cut -d' ' -f1)
    url="http://${lan:-localhost}:$port" ;;
  *) api="http://$bind" url=$api ;;
esac

if [ -n "$settings" ]; then
  if [ -n "$RECORDINGS_DIR" ]; then
    mkdir -p "$RECORDINGS_DIR" 2>/dev/null || sudo install -d -o "$(id -un)" "$RECORDINGS_DIR"
  fi
  export TWITCH_CLIENT_ID TWITCH_CLIENT_SECRET TWITCH_OAUTH_TOKEN POLL_INTERVAL RECORDINGS_DIR
  # The API takes all settings at once and validates them, so the unset ones are filled from
  # the current values. Secrets go through the environment, not the command line.
  msg=$(python3 - "$api/api/settings" 2>&1 <<'EOF'
import json, os, sys, urllib.error, urllib.request

url, env = sys.argv[1], os.environ


def ask(request):
    try:
        return urllib.request.urlopen(request)
    except urllib.error.HTTPError as err:
        if err.code == 401:
            # the installer has no login; with a password set, these are changed where one is
            sys.exit("Tapedeck has a password. Change these under Settings in the web UI")
        sys.exit(err.read().decode())
    except urllib.error.URLError as err:
        sys.exit(f"Tapedeck does not answer: {err.reason}")


current = json.load(ask(url))
body = {
    "client_id": env["TWITCH_CLIENT_ID"] or current["client_id"],
    "client_secret": env["TWITCH_CLIENT_SECRET"],  # empty keeps the stored one
    "oauth_token": env["TWITCH_OAUTH_TOKEN"],  # same
    "poll_interval_secs": int(env["POLL_INTERVAL"] or current["poll_interval_secs"]),
    "download_path": env["RECORDINGS_DIR"] or current["download_path"],
}
ask(urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"}, method="PUT"))
EOF
  ) || fail "settings not saved: $msg"
  [ -z "$TWITCH_CLIENT_ID" ] || ok "Twitch client ID"
  [ -z "$TWITCH_CLIENT_SECRET" ] || ok "Twitch client secret"
  [ -z "$TWITCH_OAUTH_TOKEN" ] || ok "Twitch OAuth token"
  [ -z "$POLL_INTERVAL" ] || ok "poll interval ${POLL_INTERVAL}s"
  [ -z "$RECORDINGS_DIR" ] || ok "recordings in $RECORDINGS_DIR"
fi

if fancy; then
  gum style --border rounded --border-foreground 2 --padding "0 2" --margin "1 0" \
    "$(gum style --bold --foreground 2 '✓ Tapedeck is running')" "" \
    "Open     $url" "Logs     journalctl -u $service -f" "Update   ./install.sh"
else
  printf '\n%s✓ Tapedeck is running%s\n' "$green" "$reset"
  printf '  %-8s %s\n' Open "$url" Logs "journalctl -u $service -f" Update "./install.sh"
fi
exit
}
