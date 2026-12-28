# shellcheck shell=sh
# The look shared by install.sh, proxmox/install-alpine.sh and the tapedeck admin command: gum
# spinners and prompts on a terminal, plain lines without one (pct exec from a script, CI, logs).
# Source it after setting `log` to a temporary file. POSIX sh, so busybox ash runs it too.

GUM_VERSION=2.0.2

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  bold=$(printf '\033[1m') dim=$(printf '\033[2m') red=$(printf '\033[31m')
  green=$(printf '\033[32m') reset=$(printf '\033[0m')
else
  bold='' dim='' red='' green='' reset=''
fi

fetch() { if command -v curl >/dev/null; then curl -fsSL "$1"; else wget -qO- "$1"; fi; }

# ensure_gum <bin dir>: installs the pinned gum release there unless one is on PATH. Only for a
# terminal; without gum everything still works, just plainer.
ensure_gum() {
  [ -t 1 ] && ! command -v gum >/dev/null || return 0
  case $(uname -m) in
    x86_64) arch=x86_64 sum=d842e06d93dbed90af48cb8dd10698db6f22e331fc40346bb37bbc753109edc2 ;;
    aarch64 | arm64) arch=arm64 sum=8ebf8b54ec1e8c81f2bb58b59ff9b70998186a4d11375f0cf357b80e0ccfa1d5 ;;
    *) return 0 ;;
  esac
  name=gum_${GUM_VERSION}_Linux_$arch
  tmp=$(mktemp -d)
  if fetch "https://github.com/charmbracelet/gum/releases/download/v$GUM_VERSION/$name.tar.gz" >"$tmp/gum.tar.gz" &&
    echo "$sum  $tmp/gum.tar.gz" | sha256sum -c - >/dev/null 2>&1 &&
    tar -xzf "$tmp/gum.tar.gz" -C "$tmp" && mkdir -p "$1" && mv "$tmp/$name/gum" "$1/gum"; then
    case :$PATH: in *:"$1":*) ;; *) PATH=$1:$PATH ;; esac
  fi
  rm -rf "$tmp"
}

fancy() { [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && command -v gum >/dev/null; }

# header <title> <subtitle>
header() {
  if fancy; then
    gum style --border rounded --border-foreground 99 --padding "0 2" --margin "1 0" --bold "$1" "$(gum style --faint "$2")"
  else
    printf '\n%s%s%s · %s\n\n' "$bold" "$1" "$reset" "$2"
  fi
}

ok() { printf '  %s✓%s %s\n' "$green" "$reset" "$1"; }
note() { printf '  %s%s%s\n' "$dim" "$1" "$reset"; }
fail() { printf '  %s✗ %s%s\n' "$red" "$1" "$reset" >&2; exit 1; }

# run <title> <command> [args]: a spinner while it runs; its output shows only when it fails.
run() {
  title=$1
  shift
  if fancy; then
    # shellcheck disable=SC2016,SC2154 # the inner sh expands them; log comes from the sourcing script
    gum spin --spinner dot --spinner.foreground 99 --title " $title" -- sh -c '"$@" >"$0" 2>&1' "$log" "$@"
  else
    printf '  … %s\n' "$title"
    "$@" >"$log" 2>&1
  fi || {
    tail -n 30 "$log" >&2
    fail "failed: $title"
  }
}

# ask <prompt> <default>: the answer, or the default without a terminal or with --yes ($yes).
ask() {
  if [ -n "${yes:-}" ] || ! fancy; then
    echo "$2"
  else
    gum input --header "$1" --value "$2" --prompt "› " --prompt.foreground 99
  fi
}

# confirm <question>: yes with --yes ($yes); without it and a terminal to ask on, the script fails.
confirm() {
  [ -z "${yes:-}" ] || return 0
  fancy || fail "$1 Confirm with --yes."
  gum confirm --prompt.foreground 99 "$1"
}

is_port() {
  case $1 in '' | *[!0-9]* | ??????*) return 1 ;; esac
  [ "$1" -ge 1 ] && [ "$1" -le 65535 ]
}
