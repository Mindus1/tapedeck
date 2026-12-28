#!/usr/bin/env python3
"""Prints the licenses of what is built into Tapedeck, for the Docker image.

    third-party.py crates   the Rust crates in the server, run in backend/
    third-party.py web      the packages and the font in the web UI, run in web/ after the build
"""

import json
import subprocess
import sys
from pathlib import Path

LICENSE_FILES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")
# what ends up in the browser; everything else is there to build it
BROWSER = ["next", "react", "react-dom", "scheduler", "@swc/helpers", "hls.js", "tailwindcss"]


def crates():
    """Name and folder of each crate the server needs, leaving out those of its tests and build scripts."""
    run = lambda *command: subprocess.run(command, check=True, capture_output=True, text=True, encoding="utf-8").stdout
    here = next(line.removeprefix("host: ") for line in run("rustc", "--version", "--verbose").splitlines() if line.startswith("host: "))
    metadata = json.loads(run("cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", here))
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node["deps"] for node in metadata["resolve"]["nodes"]}
    linked, left = set(), [metadata["resolve"]["root"]]
    while left:
        for needed in nodes[left.pop()]:
            if needed["pkg"] not in linked and any(kind["kind"] is None for kind in needed["dep_kinds"]):
                linked.add(needed["pkg"])
                left.append(needed["pkg"])
    for package in sorted((packages[id] for id in linked), key=lambda package: package["name"]):
        yield f"{package['name']} {package['version']} ({package['license']}), {package['repository']}", Path(package["manifest_path"]).parent


def web():
    """The same for the packages in the browser."""
    for name in BROWSER:
        folder = next(Path("node_modules/.pnpm").glob(f"{name.replace('/', '+')}@*/node_modules/{name}"))
        package = json.loads((folder / "package.json").read_text(encoding="utf-8"))
        yield f"{name} {package['version']} ({package['license']}), {package.get('homepage', '')}", folder


texts = {}
for name, folder in {"crates": crates, "web": web}[sys.argv[1]]():
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(LICENSE_FILES))
    for text in [f.read_text(encoding="utf-8", errors="replace").strip() for f in files] or ["The package has no license text."]:
        texts.setdefault(text, []).append(name)

sys.stdout.reconfigure(encoding="utf-8")
for text, names in texts.items():
    print(*names, "-" * 100, text, "=" * 100, sep="\n")
