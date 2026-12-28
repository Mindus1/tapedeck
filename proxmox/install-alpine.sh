#!/bin/sh
# Installs or updates Tapedeck on Alpine Linux as an OpenRC service, with the `tapedeck` admin
# command. Run it as root from the cloned repository; run it again, or `tapedeck update`, to update.
# It takes the latest release; `install-alpine.sh <version>` another one (v1.2.3), or main, the development version.
set -eu
# sh reads a script while running it, and git pull may replace this file: the braces make sh
# parse all of it first.
{
# pct exec clears the environment: PATH=/bin:/usr/bin:/sbin:/usr/sbin misses npm's global
# /usr/local/bin, and rustup needs HOME to find ~/.cargo.
export HOME="${HOME:-/root}"
export PATH="$HOME/.cargo/bin":/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
cd "$(dirname "$0")/.."
dir=$(pwd)
service=tapedeck
log=$(mktemp)
trap 'rm -f "$log"' EXIT
. ./scripts/ui.sh
. ./scripts/version.sh
. ./scripts/whisper.sh
ensure_gum /usr/local/bin

if [ -f /etc/init.d/$service ]; then mode=Updating; else mode=Installing; fi
header Tapedeck "$mode on $(hostname)"

packages="git build-base cmake rustup nodejs npm python3 ffmpeg curl tzdata sqlite logrotate"
# VAAPI drivers for night transcodes on a GPU the host passed through, and Intel's Quick Sync runtime
if [ -e /dev/dri/renderD128 ]; then
  packages="$packages mesa-va-gallium"
  [ "$(uname -m)" != x86_64 ] || packages="$packages intel-media-driver onevpl-intel-gpu"
fi
# apk add resolves against today's index but leaves installed packages as they are: once Alpine
# splits a package (python3-ndbm out of python3), the new part clashes with the old whole.
run "Upgrading Alpine packages" apk upgrade --no-cache
# shellcheck disable=SC2086 # one word per package
run "Installing packages" apk add --no-cache $packages
[ -x "$HOME/.cargo/bin/rustup" ] || run "Installing Rust" rustup-init -y --no-modify-path --profile minimal --default-toolchain stable
run "Updating Rust" rustup update stable
ok "Rust $(rustc --version | cut -d' ' -f2), Node.js $(node --version | cut -c2-)"

switch_version "$mode" "${1:-}"

# an environment whose creation was interrupted, or whose Python is gone since, has no working pip
venv/bin/pip --version >/dev/null 2>&1 || run "Creating a Python environment" python3 -m venv --clear venv
# the versions the Docker image is tested with
run "Installing Streamlink and yt-dlp" venv/bin/pip install --require-hashes -r docker/requirements.txt
ok "$(venv/bin/streamlink --version), yt-dlp $(venv/bin/yt-dlp --version)"

pnpm=$(sed -n 's/.*"packageManager": "pnpm@\([^"+]*\).*/\1/p' web/package.json)
run "Installing pnpm $pnpm" npm install --global "pnpm@$pnpm"
build_whisper
# A build that fails leaves the installed version as it was: the library is nearly all of the backend, the web UI
# replaces web/out once it is built, and only then is the server linked.
[ -x backend/target/release/$service ] || note "The first build of the backend takes a few minutes."
run "Building the backend" sh -c 'cd backend && cargo build --release --lib'
run "Building the web UI" sh -c 'cd web && pnpm install --frozen-lockfile && pnpm build'
run "Linking the server" sh -c 'cd backend && cargo build --release'
ok "backend and web UI"

# Written only on install, so edits to it (or through `tapedeck` → Settings) survive updates.
[ -f /etc/conf.d/$service ] || cat >/etc/conf.d/$service <<EOF
# Apply changes with: rc-service $service restart
export BIND=0.0.0.0:8080
export CONFIG_DIR=/var/lib/$service
export RECORDINGS_DIR=/recordings
EOF
cat >/etc/init.d/$service <<EOF
#!/sbin/openrc-run
description="Tapedeck"
supervisor=supervise-daemon
command="$dir/backend/target/release/$service"
output_log=/var/log/$service.log
error_log=/var/log/$service.log
export WEB_DIR="$dir/web/out"
export PATH="$dir/venv/bin:\$PATH"

depend() {
  need net
}
EOF
chmod +x /etc/init.d/$service
rc-update add $service default >/dev/null
# The console output `tapedeck logs` follows (the app rotates its own log in CONFIG_DIR/logs).
# copytruncate, since supervise-daemon keeps the file open; crond runs logrotate daily.
cat >/etc/logrotate.d/$service <<EOF
/var/log/$service.log {
  size 5M
  rotate 2
  compress
  copytruncate
  missingok
  notifempty
}
EOF
rc-update add crond default >/dev/null
rc-service crond start >/dev/null 2>&1
# /usr/bin, not /usr/local/bin, so pct exec finds it too
ln -sf "$dir/proxmox/tapedeck" /usr/bin/tapedeck
# waits until the server answers; an update doesn't ask about running recordings, which go on afterwards
yes=1 tapedeck restart

bind=$(sed -n 's/^export BIND=//p' /etc/conf.d/$service)
case ${bind%:*} in
  0.0.0.0 | "[::]" | "") host=$(ip -4 -o addr show scope global | awk '{ sub("/.*", "", $4); print $4; exit }') ;;
  *) host=${bind%:*} ;;
esac
url="http://${host:-localhost}:${bind##*:}"
if fancy; then
  gum style --border rounded --border-foreground 2 --padding "0 2" --margin "1 0" \
    "$(gum style --bold --foreground 2 '✓ Tapedeck is running')" "" "Open   $url" "Menu   tapedeck"
else
  printf '\n%s✓ Tapedeck is running%s\n  Open   %s\n  Menu   tapedeck\n' "$green" "$reset" "$url"
fi
exit
}
