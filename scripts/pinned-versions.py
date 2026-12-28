"""Updates one of the versions that are pinned where Dependabot doesn't look, with its checksums:

    python3 scripts/pinned-versions.py pnpm      rewrites the files and prints the pull request's title, or nothing
    python3 scripts/pinned-versions.py --check   finds every pin, offline: CI runs it, so none is moved without this list

.github/workflows/pinned-versions.yml runs it once a week. A version has to be a week old, as for Dependabot.
"""

import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OLD_ENOUGH = timedelta(days=7)
SHA256, SHA512 = "([0-9a-f]{64})", "([0-9a-f]{128})"

# name: where its releases are, and its pins: the file, what the group in it holds, and the pattern. The first is the version;
# a checksum is that of the package on npm or of the named file in the GitHub release, and "commit" the one its tag is on.
PINS = {
    "whisper.cpp": ("github:ggml-org/whisper.cpp", [
        ("Dockerfile", "version", r"--branch v([\d.]+) https://github\.com/ggml-org/whisper\.cpp"),
        ("Dockerfile", "commit", r"git -C /whisper rev-parse HEAD\)\" = ([0-9a-f]{40}) "),
    ]),
    "s6-overlay": ("github:just-containers/s6-overlay", [
        ("Dockerfile", "version", r"s6-overlay/releases/download/v([\d.]+)"),
        ("Dockerfile", "s6-overlay-noarch.tar.xz", rf"{SHA256}  /tmp/noarch"),
        ("Dockerfile", "s6-overlay-x86_64.tar.xz", rf"arch=x86_64 sum={SHA256}"),
        ("Dockerfile", "s6-overlay-aarch64.tar.xz", rf"arch=aarch64 sum={SHA256}"),
    ]),
    "corepack": ("npm:corepack", [
        ("Dockerfile", "version", r"corepack-([\d.]+)\.tgz"),
        ("Dockerfile", "sha256", rf"--checksum=sha256:{SHA256}"),
    ]),
    "pnpm": ("npm:pnpm", [
        ("web/package.json", "version", r'"pnpm@([\d.]+)\+'),
        ("web/package.json", "sha512", rf"\+sha512\.{SHA512}"),
    ]),
    "gum": ("github:charmbracelet/gum", [
        ("scripts/ui.sh", "version", r"GUM_VERSION=([\d.]+)"),
        ("scripts/ui.sh", "gum_{version}_Linux_x86_64.tar.gz", rf"arch=x86_64 sum={SHA256}"),
        ("scripts/ui.sh", "gum_{version}_Linux_arm64.tar.gz", rf"arch=arm64 sum={SHA256}"),
    ]),
}


def read(path):
    with open(ROOT / path, encoding="utf-8", newline="") as file:
        return file.read()


def find(path, pattern):
    found = list(re.finditer(pattern, read(path)))
    if len(found) != 1:
        sys.exit(f"{path}: {len(found)} matches instead of one for {pattern}")
    return found[0]


def replace(path, pattern, value):
    match, text = find(path, pattern), read(path)
    with open(ROOT / path, "w", encoding="utf-8", newline="") as file:
        file.write(text[: match.start(1)] + value + text[match.end(1) :])


def fetch(url):
    headers = {"User-Agent": "tapedeck-pinned-versions"}
    if url.startswith("https://api.github.com/") and os.environ.get("GH_TOKEN"):
        headers["Authorization"] = f"Bearer {os.environ['GH_TOKEN']}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=60) as answer:
        return answer.read()


def number(version):
    return [int(part) for part in version.split(".")]


def newest(times):
    """The highest plain version among {version: when it came out} that is old enough."""
    before = datetime.now(timezone.utc) - OLD_ENOUGH
    old = [v for v, at in times.items() if re.fullmatch(r"\d+(\.\d+)+", v) and datetime.fromisoformat(at) <= before]
    return max(old, key=number)


def github(repo):
    releases = json.loads(fetch(f"https://api.github.com/repos/{repo}/releases?per_page=50"))
    releases = {r["tag_name"].removeprefix("v"): r for r in releases if not r["draft"] and not r["prerelease"]}
    version = newest({v: r["published_at"] for v, r in releases.items()})

    def checksum(name):
        if name == "commit":
            return json.loads(fetch(f"https://api.github.com/repos/{repo}/commits/{releases[version]['tag_name']}"))["sha"]
        return next(a["digest"] for a in releases[version]["assets"] if a["name"] == name).removeprefix("sha256:")

    return version, checksum


def npm(package):
    about = json.loads(fetch(f"https://registry.npmjs.org/{package}"))
    version = newest({v: about["time"][v] for v, details in about["versions"].items() if "deprecated" not in details})
    dist = about["versions"][version]["dist"]

    def checksum(name):
        archive = fetch(dist["tarball"])
        sha512 = hashlib.sha512(archive).digest()
        if dist["integrity"] != "sha512-" + base64.b64encode(sha512).decode():
            sys.exit(f"{dist['tarball']} isn't what the registry says")
        return hashlib.new(name, archive).hexdigest()

    return version, checksum


def update(name):
    source, pins = PINS[name]
    kind, place = source.split(":", 1)
    now = find(pins[0][0], pins[0][2])[1]
    version, checksum = (github if kind == "github" else npm)(place)
    if number(version) <= number(now):
        return
    values = [version if what == "version" else checksum(what.format(version=version)) for _, what, _ in pins]
    for (path, _, pattern), value in zip(pins, values):
        replace(path, pattern, value)
    if name == "pnpm":
        # the lockfile names the pnpm version too, and `--frozen-lockfile` refuses another one
        subprocess.run([shutil.which("npx"), "--yes", f"pnpm@{version}", "install", "--lockfile-only"], cwd=ROOT / "web", check=True, stdout=sys.stderr)
    print(f"deps: bump {name} from {now} to {version}")


if sys.argv[1:] == ["--check"]:
    for _, pins in PINS.values():
        for path, _, pattern in pins:
            find(path, pattern)
elif len(sys.argv) == 2 and sys.argv[1] in PINS:
    update(sys.argv[1])
else:
    sys.exit(__doc__)
