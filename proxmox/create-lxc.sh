#!/usr/bin/env bash
# Creates an Alpine LXC container on a Proxmox VE host and installs Tapedeck in it; run again, it
# also updates or manages the Tapedeck containers it made. Run it as root on the host.
#
# A menu shows every setting with its default. Environment variables replace the defaults: CTID,
# CT_HOSTNAME, BRIDGE, IP (dhcp or an address with prefix), GATEWAY, STORAGE, DISK, CORES, MEMORY,
# RECORDINGS (a host folder, or storage:GB for a new volume), GPU (yes/no), TIMEZONE (host or a zone),
# TEMPLATE_STORAGE and REPO (a fork's https:// address). With --yes it creates the container from them
# without asking.
set -euo pipefail

yes=
case ${1:-} in
  -y | --yes) yes=1 ;;
  -h | --help) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit ;;
  "") ;;
  *) echo "unknown option: $1 (see --help)" >&2; exit 1 ;;
esac

command -v pct >/dev/null || { echo "Run this on a Proxmox VE host." >&2; exit 1; }

ui() { whiptail --backtitle "Tapedeck · Proxmox VE" "$@" 3>&1 1>&2 2>&3; }

# Containers made by this script carry the tag "tapedeck".
mapfile -t ours < <(pct list | awk 'NR > 1 { print $1 }' | while read -r id; do
  pct config "$id" | grep -q '^tags:.*\btapedeck\b' && printf '%s\n%s\n' "$id" "$(pct config "$id" | sed -n 's/^hostname: //p') ($(pct status "$id" | cut -d' ' -f2))"
done)

if [ -z "$yes" ] && ((${#ours[@]})); then
  items=()
  for ((i = 0; i < ${#ours[@]}; i += 2)); do
    items+=("update ${ours[i]}" "Update ${ours[i + 1]}" "menu ${ours[i]}" "Open the Tapedeck menu in ${ours[i + 1]}")
  done
  choice=$(ui --title "Tapedeck" --menu "This host already has Tapedeck containers. What now?" 18 76 8 \
    "${items[@]}" new "Create another container") || exit 0
  case $choice in
    update*) exec pct exec "${choice#update }" -- tapedeck update ;;
    menu*) exec pct exec "${choice#menu }" -- tapedeck ;;
  esac
fi

storages() { # storages <content>: name and free space of each active storage that holds <content>
  pvesm status -content "$1" | awk 'NR > 1 && $3 == "active" { printf "%s\n%s, %.1f GiB free\n", $1, $2, $6 / 1048576 }'
}
mapfile -t rootdir_storages < <(storages rootdir)
mapfile -t template_storages < <(storages vztmpl)
bridges=()
for path in /sys/class/net/*/bridge; do
  [ -d "$path" ] || continue
  bridge=$(basename "$(dirname "$path")")
  address=$(ip -4 -o addr show dev "$bridge" | awk '{ print $4; exit }')
  bridges+=("$bridge" "${address:-no IPv4 address}")
done

CTID=${CTID:-$(pvesh get /cluster/nextid)}
CT_HOSTNAME=${CT_HOSTNAME:-tapedeck}
BRIDGE=${BRIDGE:-${bridges[0]:-}}
IP=${IP:-dhcp}
# the host's gateway on that bridge is usually the container's too
GATEWAY=${GATEWAY:-$(ip -4 route show default dev "$BRIDGE" 2>/dev/null | awk '{ print $3; exit }' || true)}
STORAGE=${STORAGE:-${rootdir_storages[0]:-}}
DISK=${DISK:-8}
CORES=${CORES:-2}
MEMORY=${MEMORY:-2048}
RECORDINGS=${RECORDINGS:-}
if [ -e /dev/dri/renderD128 ]; then GPU=${GPU:-yes}; else GPU=${GPU:-no}; fi
TIMEZONE=${TIMEZONE:-host}
TEMPLATE_STORAGE=${TEMPLATE_STORAGE:-local}
REPO=${REPO:-https://github.com/ferrichrome/tapedeck.git}

# Checks set why when the prompt doesn't already explain what is wrong.
is_number() { [[ $1 =~ ^[1-9][0-9]*$ ]]; }
is_free_ctid() {
  is_number "$1" && pvesh get /cluster/nextid --vmid "$1" >/dev/null 2>&1 && return
  why="$1 is not a free container ID."
  return 1
}
is_hostname() { [[ $1 =~ ^[a-zA-Z0-9]([a-zA-Z0-9.-]{0,61}[a-zA-Z0-9])?$ ]]; }
is_ipv4() {
  [[ $1 =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$ ]] || return 1
  local octet
  for octet in "${BASH_REMATCH[@]:1}"; do ((10#$octet <= 255)) || return 1; done
}
is_cidr() { [[ $1 =~ ^(.+)/([0-9]{1,2})$ ]] && ((10#${BASH_REMATCH[2]} <= 32)) && is_ipv4 "${BASH_REMATCH[1]}"; }
is_address() { [ "$1" = dhcp ] || is_cidr "$1"; }
is_gateway() { [ "$IP" = dhcp ] || is_ipv4 "$1"; }
is_listed() { # is_listed <value> <name> <description> ...
  local value=$1
  shift
  while (($#)); do
    [ "$1" = "$value" ] && return
    shift 2
  done
  return 1
}
is_bridge() { is_listed "$1" "${bridges[@]}"; }
is_rootdir_storage() { is_listed "$1" "${rootdir_storages[@]}"; }
is_template_storage() { is_listed "$1" "${template_storages[@]}"; }
is_recordings() {
  [ -z "$1" ] && return
  [[ $1 == /* ]] && return
  [[ $1 =~ ^([^:]+):([1-9][0-9]*)$ ]] && is_rootdir_storage "${BASH_REMATCH[1]}" && return
  why="Leave it empty, give a folder on the host (/tank/recordings), or storage:GB for a new volume (local-lvm:500)."
  return 1
}
is_yes_no() { [ "$1" = yes ] || [ "$1" = no ]; }
is_timezone() {
  [ "$1" = host ] || [ -f "/usr/share/zoneinfo/$1" ] && return
  why="$1 is not a timezone. Use host, or a name like Europe/Berlin."
  return 1
}
is_https() { [[ $1 == https://* ]]; }

# input <title> <variable> <check> <text>: asks until <check> accepts the answer; Cancel keeps the old value.
input() {
  local value=${!2}
  while value=$(ui --title "$1" --inputbox "$4" 12 72 "$value"); do
    why=
    if "$3" "$value"; then
      printf -v "$2" %s "$value"
      return
    fi
    ui --title "$1" --msgbox "${why:-"$value" is not valid.}" 12 72
  done
}

# choose <title> <variable> <text> <name> <description> ...: Cancel keeps the old value.
# A menu rather than a radiolist, where Enter would return the marked entry, not the highlighted one.
choose() {
  local title=$1 variable=$2 text=$3 value
  shift 3
  if value=$(ui --title "$title" --default-item "${!variable}" --menu "$text" $(($# / 2 + 8)) 72 $(($# / 2)) "$@"); then
    printf -v "$variable" %s "$value"
  fi
}

# menu entry, variable, check
settings=(
  "Container ID" CTID is_free_ctid
  "Hostname" CT_HOSTNAME is_hostname
  "Bridge" BRIDGE is_bridge
  "IPv4 address" IP is_address
  "Gateway" GATEWAY is_gateway
  "Disk storage" STORAGE is_rootdir_storage
  "Disk size (GB)" DISK is_number
  "CPU cores" CORES is_number
  "Memory (MB)" MEMORY is_number
  "Recordings" RECORDINGS is_recordings
  "GPU for transcodes" GPU is_yes_no
  "Timezone" TIMEZONE is_timezone
  "Template storage" TEMPLATE_STORAGE is_template_storage
  "Repository" REPO is_https
)

shown() { # what the menu shows for a setting
  case $1 in
    GATEWAY) [ "$IP" = dhcp ] && echo "(from DHCP)" || echo "${GATEWAY:-(required)}" ;;
    RECORDINGS) echo "${RECORDINGS:-on the container disk}" ;;
    *) echo "${!1:-(required)}" ;;
  esac
}

menu() { # menu <entry to highlight>
  local items=() i
  for ((i = 0; i < ${#settings[@]}; i += 3)); do
    items+=("${settings[i]}" "$(shown "${settings[i + 1]}")")
  done
  ui --title "New Tapedeck container" --ok-button Select --cancel-button Quit --default-item "$1" \
    --menu "Change what you need, then choose Create." 25 78 16 "${items[@]}" Create "create the container"
}

edit() { # edit <menu entry>
  case $1 in
    "Container ID") input "$1" CTID is_free_ctid "Container ID:" ;;
    Hostname) input "$1" CT_HOSTNAME is_hostname "Hostname of the container:" ;;
    Bridge) choose "$1" BRIDGE "Network bridge for the container:" "${bridges[@]}" ;;
    "IPv4 address") input "$1" IP is_address "dhcp, or an IPv4 address with prefix length, e.g. 192.168.1.50/24:" ;;
    Gateway) input "$1" GATEWAY is_gateway "IPv4 gateway, e.g. 192.168.1.1 (ignored with DHCP):" ;;
    "Disk storage") choose "$1" STORAGE "Storage for the root disk:" "${rootdir_storages[@]}" ;;
    "Disk size (GB)") input "$1" DISK is_number "Root disk size in GB. Recordings go on it too, unless you set Recordings:" ;;
    "CPU cores") input "$1" CORES is_number "Number of CPU cores:" ;;
    "Memory (MB)") input "$1" MEMORY is_number "Memory in MB. Building the app needs about 2048 MB:" ;;
    Recordings) input "$1" RECORDINGS is_recordings "Where recordings go, mounted at /recordings in the container:

  empty                 on the container's disk
  /tank/recordings      a folder on this host
  local-lvm:500         a new 500 GB volume on that storage" ;;
    "GPU for transcodes") choose "$1" GPU "Pass the host's GPU (/dev/dri/renderD128) through for night transcodes?" \
      yes "$([ -e /dev/dri/renderD128 ] && echo "Intel/AMD GPU found" || echo "no GPU found on this host")" no "transcode on the CPU, or not at all" ;;
    Timezone) input "$1" TIMEZONE is_timezone "host, or a timezone like Europe/Berlin. It names recordings and sets the night for transcodes:" ;;
    "Template storage") choose "$1" TEMPLATE_STORAGE "Storage for the Alpine template:" "${template_storages[@]}" ;;
    Repository) input "$1" REPO is_https "Repository to clone, for example a fork (https://…):" ;;
  esac
}

first_invalid() { # sets invalid to the first menu entry whose value fails its check
  local i variable
  for ((i = 0; i < ${#settings[@]}; i += 3)); do
    variable=${settings[i + 1]}
    why=
    "${settings[i + 2]}" "${!variable}" || { invalid=${settings[i]}; return 0; }
  done
  return 1
}

if [ -n "$yes" ]; then
  if first_invalid; then echo "$invalid: ${why:-missing or not valid}" >&2; exit 1; fi
else
  selected=Create
  while true; do
    selected=$(menu "$selected") || { echo "Cancelled, nothing was created."; exit 0; }
    if [ "$selected" != Create ]; then
      edit "$selected"
      continue
    fi
    first_invalid || break
    selected=$invalid
    ui --title "$selected" --msgbox "${why:-$selected is missing or not valid.}" 12 72
  done
fi

log=$(mktemp) failed=$(mktemp) motd=$(mktemp)
finish() {
  local status=$?
  rm -f "$log" "$failed" "$motd"
  if [ "$status" != 0 ] && pct status "$CTID" >/dev/null 2>&1; then
    printf '\nContainer %s is kept for a look. Remove it with: pct stop %s; pct destroy %s\n' "$CTID" "$CTID" "$CTID" >&2
  fi
}
trap finish EXIT

# step <percent> <text> <command> [args]: one step under the progress gauge (a plain line with --yes);
# a failure is noted in $failed.
step() {
  if [ -n "$yes" ]; then echo "$2"; else printf 'XXX\n%d\n%s\nXXX\n' "$1" "$2"; fi
  shift 2
  "$@" >>"$log" 2>&1 || { echo "$*" >"$failed"; return 1; }
}

# The Alpine mirror, rather than ping: ICMP can be blocked or not permitted while the network works.
wait_for_network() {
  local _
  for _ in $(seq 30); do
    pct exec "$CTID" -- apk update --quiet && return
    sleep 1
  done
  return 1
}

download_template() {
  pveam update
  # The index lists templates for several architectures; a newer arm64 build would otherwise win.
  local arch template
  arch=$(dpkg --print-architecture)
  template=$(pveam available --section system | awk -v arch="$arch" '$2 ~ "^alpine-.*_" arch "[.]tar" { print $2 }' | sort -V | tail -n 1)
  [ -n "$template" ] || { echo "no Alpine template for $arch"; return 1; }
  [[ $(pveam list "$TEMPLATE_STORAGE") == *"$template"* ]] || pveam download "$TEMPLATE_STORAGE" "$template"
  echo "$template" >"$log.template"
}

create() {
  local net="name=eth0,bridge=$BRIDGE,ip=$IP"
  [ "$IP" = dhcp ] || net="$net,gw=$GATEWAY"
  pct create "$CTID" "$TEMPLATE_STORAGE:vztmpl/$(cat "$log.template")" \
    --hostname "$CT_HOSTNAME" --unprivileged 1 --onboot 1 --tags tapedeck \
    --cores "$CORES" --memory "$MEMORY" --swap 512 --rootfs "$STORAGE:$DISK" --net0 "$net" \
    --timezone "$TIMEZONE"
  if [[ $RECORDINGS == /* ]]; then
    mkdir -p "$RECORDINGS"
    # the container's root is uid 100000 on the host; files already in the folder keep their owner
    chown 100000:100000 "$RECORDINGS"
    pct set "$CTID" --mp0 "$RECORDINGS,mp=/recordings"
  elif [ -n "$RECORDINGS" ]; then
    pct set "$CTID" --mp0 "$RECORDINGS,mp=/recordings"
  fi
  # mode 0666: the container needs no matching render group (Proxmox VE 8.1 or newer)
  [ "$GPU" = no ] || pct set "$CTID" --dev0 /dev/dri/renderD128,mode=0666
}

prepare() {
  pct exec "$CTID" -- apk add --no-cache git tzdata
  # The Proxmox console attaches to tty1. Proxmox rewrites the getty lines in /etc/inittab on every
  # start unless /etc/.pve-ignore.inittab exists.
  pct exec "$CTID" -- sh -c "sed -i 's|^tty1:.*|tty1::respawn:/bin/login -f root|' /etc/inittab && touch /etc/.pve-ignore.inittab"
  cat >"$motd" <<'EOF'

  Tapedeck     run  tapedeck  for its menu: update, status, logs, settings

EOF
  pct push "$CTID" "$motd" /etc/motd --perms 644
}

{
  step 5 "Downloading the newest Alpine template…" download_template &&
    step 25 "Creating container $CTID…" create &&
    step 45 "Starting it…" pct start "$CTID" &&
    step 55 "Waiting for its network…" wait_for_network &&
    step 70 "Installing git and the console login…" prepare &&
    step 85 "Restarting it with the console login…" pct reboot "$CTID" &&
    step 95 "Waiting for its network…" wait_for_network &&
    step 100 "Ready to install Tapedeck" true
} | if [ -n "$yes" ]; then cat; else whiptail --backtitle "Tapedeck · Proxmox VE" --title "New Tapedeck container" --gauge "Starting…" 8 72 0; fi || true # a failed step is reported below
if [ -s "$failed" ]; then
  [ -n "$yes" ] || clear
  tail -n 30 "$log" >&2
  echo "Failed: $(cat "$failed")" >&2
  exit 1
fi
rm -f "$log.template"
clear 2>/dev/null || true

echo "Cloning $REPO …"
pct exec "$CTID" -- git clone --quiet "$REPO" /opt/tapedeck ||
  { echo "Could not clone $REPO" >&2; exit 1; }
pct exec "$CTID" -- sh /opt/tapedeck/proxmox/install-alpine.sh
echo "  The Proxmox console of container $CTID opens logged in as root; run tapedeck there for its menu."
