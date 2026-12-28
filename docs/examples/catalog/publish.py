#!/usr/bin/env python3
"""Adds a version of an extension to catalog.json.

    publish.py <version> <address> <folder>

Reads manifest.json. The folder has a program for each system the extension runs on, in a file named after it: `any` for a
script that runs everywhere, or `linux-x86_64`, `linux-aarch64` and so on. <address> is where the files can be downloaded.
What is new comes from the environment variable CHANGES.
"""

import hashlib
import json
import os
import re
import sys
from pathlib import Path

version, address, folder = sys.argv[1:]
if not re.fullmatch(r"\d+(\.\d+)*", version):
    sys.exit(f"{version!r} is no version: use numbers with dots, such as 1.2.0")

catalog_file = Path("catalog.json")
catalog = json.loads(catalog_file.read_text(encoding="utf-8"))
manifest = json.loads(Path("manifest.json").read_text(encoding="utf-8"))

extension = next((e for e in catalog["extensions"] if e["id"] == manifest["id"]), None)
if extension is None:
    sys.exit(f"catalog.json has no extension with the id {manifest['id']!r}: add it first")

release = {"version": version, "manifest": manifest, "files": {}}
changes = os.environ.get("CHANGES", "").replace("\r\n", "\n").strip()
if changes:
    release["changes"] = changes
for program in sorted(Path(folder).iterdir()):
    checksum = hashlib.sha256(program.read_bytes()).hexdigest()
    release["files"][program.name] = {"url": f"{address}/{program.name}", "sha256": checksum}
if not release["files"]:
    sys.exit(f"There is no program in {folder}")

# publishing a version again replaces it
extension["versions"] = [release] + [v for v in extension["versions"] if v["version"] != version]
catalog_file.write_text(json.dumps(catalog, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
