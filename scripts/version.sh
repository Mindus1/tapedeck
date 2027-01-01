# shellcheck shell=sh
# Which version the clone is on. Source it after scripts/ui.sh, from the clone.

latest_release() { git tag --list 'v*' --sort=-v:refname | grep -xE 'v[0-9]+\.[0-9]+\.[0-9]+' | head -n 1; }

# switch_version <Installing|Updating> [version]: a version is a release tag or a branch. Without one, a clone on a
# branch follows it, and any other goes to the latest release, as does a new clone, which starts on main.
switch_version() {
  before=$(git rev-parse --short HEAD)
  # an install from before Tapedeck moved still has its old address
  case $(git remote get-url origin) in
    https://github.com/Mindus1/tapedeck | https://github.com/Mindus1/tapedeck.git)
      git remote set-url origin https://github.com/ferrichrome/tapedeck.git ;;
  esac
  run "Fetching updates" git fetch --prune --tags origin
  version=${2:-} branch=$(git branch --show-current)
  case $1/$branch in */ | Installing/main) version=${version:-$(latest_release)} ;; esac
  if [ -z "$version" ]; then
    [ -z "$branch" ] || run "Updating $branch" git merge --ff-only
    note "This follows ${branch:-no branch}, not the releases. The latest release is $(latest_release | grep . || echo "still to come")."
  elif git show-ref --verify --quiet "refs/remotes/origin/$version"; then
    run "Switching to $version" git checkout -B "$version" "origin/$version"
  elif git show-ref --verify --quiet "refs/tags/$version"; then
    run "Switching to $version" git checkout --detach "$version"
  else
    fail "$version is neither a release nor a branch"
  fi
  after=$(git rev-parse --short HEAD)
  if [ "$before" = "$after" ]; then
    # shellcheck disable=SC2154 # dim and reset come from scripts/ui.sh
    ok "already up to date ${dim}($after)${reset}"
  else
    ok "$before → $after"
    git --no-pager log --format="    ${dim}%h %s${reset}" "$before..$after"
  fi
}
