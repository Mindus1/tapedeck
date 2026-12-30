#!/usr/bin/env python3
"""Adds a version of an extension to catalog.json, and signs it.

    publish.py <version> <address> <folder> [<key file>]
    publish.py sign <key file>
    publish.py new-key <key file> [ml-dsa-65]
    publish.py change-key <key file> <new key file>

The first one reads manifest.json. The folder has a program for each system the extension runs on, in a file named after it:
`any` for a script that runs everywhere, or `linux-x86_64`, `linux-aarch64` and so on. <address> is where the files can be
downloaded. What is new comes from the environment variable CHANGES. With a key file, it shows what it is about to sign and asks.

`sign` is for a catalog that lists what others publish, or that has versions from before it had a key: it loads the programs of
the versions that aren't signed yet, shows what it is about to sign, and asks.

`new-key` makes a key pair and says what its public key is: an Ed25519 one, or with `ml-dsa-65` one that is also safe from
quantum computers, which older versions of Tapedeck don't know. As its public key is long, it says its fingerprint.
`change-key` signs the new key with the old one, and the versions that are signed with the old one with the new one. The keys may
be of different kinds. All of this needs OpenSSL 3, and ML-DSA needs OpenSSL 3.5.

A key file has the private key: whoever gets it can publish in your name. Keep it out of the repository, and a copy of it in a
safe place. Its password is asked for, or taken from the environment variable KEY_PASSWORD.
"""

import base64
import functools
import getpass
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

CATALOG = Path("catalog.json")
# what a signature is for is signed with it, so that one can't pass as the other
FOR_VERSION = "tapedeck-extension-v1"
FOR_KEY = "tapedeck-key-v1"
# the kinds of keys, by what OpenSSL writes before the key itself
KINDS = {
    bytes.fromhex("302a300506032b6570032100"): "ed25519:",
    bytes.fromhex("308207b2300b0609608648016503040312038207a100"): "ml-dsa-65:",
}


def publish(version, address, folder, key=None):
    if not re.fullmatch(r"\d+(\.\d+)*", version):
        sys.exit(f"{version!r} is no version: use numbers with dots, such as 1.2.0")
    catalog = read()
    manifest = json.loads(Path("manifest.json").read_text(encoding="utf-8"))
    if "key" in catalog and not key:
        sys.exit(f"{CATALOG} has a key, so this version has to be signed: name the key's file, too")
    if key and catalog.get("key", public(key)) != public(key):
        sys.exit(f"{CATALOG} has another key than {key}: sign the change first, with change-key")

    extension = next((e for e in catalog["extensions"] if e["id"] == manifest["id"]), None)
    if extension is None:
        sys.exit(f"{CATALOG} has no extension with the id {manifest['id']!r}: add it first")

    release = {"version": version, "manifest": manifest, "files": {}}
    changes = os.environ.get("CHANGES", "").replace("\r\n", "\n").strip()
    if changes:
        release["changes"] = changes
    for program in sorted(Path(folder).iterdir()):
        checksum = hashlib.sha256(program.read_bytes()).hexdigest()
        release["files"][program.name] = {"url": f"{address}/{program.name}", "sha256": checksum}
    if not release["files"]:
        sys.exit(f"There is no program in {folder}")

    if key:
        catalog = signed(catalog, [(manifest["id"], release)], key)

    # publishing a version again replaces it
    extension["versions"] = [release] + [v for v in extension["versions"] if v["version"] != version]
    save(catalog)


def sign_listed(key):
    catalog = read()
    if catalog.get("key", public(key)) != public(key):
        sys.exit(f"{CATALOG} has another key than {key}: sign the change first, with change-key")
    versions = [(extension["id"], version) for extension in catalog["extensions"] for version in extension["versions"]]
    unsigned = [(id, version) for id, version in versions if not is_ours(version, key)]
    if not unsigned:
        sys.exit("Every version is signed")
    for id, version in unsigned:
        for system, file in version["files"].items():
            # as the program is, not as the catalog says it is
            if hashlib.sha256(load(file["url"])).hexdigest() != file["sha256"].lower():
                sys.exit(f"{id} {version['version']} for {system} isn't what the catalog says: its checksum is another one")
    save(signed(catalog, unsigned, key))


def load(url):
    if not re.match(r"https://|http://(127\.0\.0\.1|localhost)[:/]", url):
        sys.exit(f"Tapedeck doesn't load from {url}: use https")
    with urllib.request.urlopen(url, timeout=60) as answer:
        return answer.read()


def signed(catalog, versions, key):
    """The catalog with these versions signed, each with the id of its extension."""
    for id, version in versions:
        checksums = {system: file["sha256"] for system, file in version["files"].items()}
        promise = {"id": id, "version": version["version"], "manifest": version["manifest"], "files": checksums}
        if "changes" in version:
            promise["changes"] = version["changes"]
        print(json.dumps(promise, indent=2, ensure_ascii=False))
        version["signed"] = json.dumps(promise)
    confirm(f"Sign {'this' if len(versions) == 1 else f'these {len(versions)} versions'} with {readable(public(key))}?")
    for _, version in versions:
        version["signature"] = sign(key, FOR_VERSION, version["signed"])
    return {"name": catalog["name"], "key": public(key), **catalog}


def is_ours(version, key):
    signature = decoded(version.get("signature"))
    if "signed" not in version or signature is None:
        return False
    # not signed again and compared: an ML-DSA signature is another one each time
    return b"Successfully" in pkeyutl(key, FOR_VERSION, version["signed"], signature)


def new_key(key, kind="ed25519"):
    if Path(key).exists():
        sys.exit(f"{key} is there already")
    password = os.environ.get("KEY_PASSWORD")
    if password is None:
        password = getpass.getpass("Password for the key (empty for none): ")
        if password != getpass.getpass("Again: "):
            sys.exit("These are two different passwords")
    protect = ["-aes256", "-pass", "env:KEY_PASSWORD"] if password else []
    openssl(password, "genpkey", "-algorithm", kind, *protect, "-out", key)
    shown = "Its public key" if kind == "ed25519" else "The fingerprint of its public key"
    print(f"The private key is in {key}. {shown}, for your page and the catalog's address:\n{readable(public(key))}")


def change_key(old, new):
    catalog = read()
    if catalog.get("key") != public(old):
        sys.exit(f"{CATALOG} isn't signed with {old}: its key is {readable(catalog.get('key'))}")
    if public(new) == public(old):
        sys.exit(f"{old} and {new} are the same key")
    versions = [version for extension in catalog["extensions"] for version in extension["versions"]]
    # what the old key hasn't signed may be someone else's
    ours = [version for version in versions if is_ours(version, old)]
    for promise in (json.loads(version["signed"]) for version in ours):
        print(promise["id"], promise["version"], json.dumps(promise["files"]))
    confirm(f"Sign these versions and the change from {readable(public(old))} to {readable(public(new))}?")
    for version in ours:
        version["signature"] = sign(new, FOR_VERSION, version["signed"])
    step = {"key": public(new), "signed_by": public(old), "signature": sign(old, FOR_KEY, public(new))}
    save({**catalog, "key": public(new), "key_history": catalog.get("key_history", []) + [step]})


def read():
    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
    # to Tapedeck, a key that is null is none
    if catalog.get("key") is None:
        catalog.pop("key", None)
    return catalog


def save(catalog):
    CATALOG.write_bytes((json.dumps(catalog, indent=2, ensure_ascii=False) + "\n").encode())
    for extension in catalog["extensions"]:
        for version in extension["versions"]:
            if "key" in catalog and "signature" not in version:
                print(f"{extension['id']} {version['version']} isn't signed, so it isn't offered any more")


def confirm(question):
    if input(f"{question} [y/N] ").strip().lower() != "y":
        sys.exit("Nothing was signed")


@functools.lru_cache(None)
def program():
    # macOS calls LibreSSL openssl, which can't do this, and Homebrew's isn't on the PATH
    for place in ["openssl", "/opt/homebrew/opt/openssl@3/bin/openssl", "/usr/local/opt/openssl@3/bin/openssl"]:
        found = shutil.which(place)
        said = subprocess.run([found, "version"], stdout=subprocess.PIPE).stdout.decode() if found else ""
        version = re.match(r"OpenSSL (([3-9]|\d\d)\.\d+)", said)
        if version:
            return found, version[1]
    sys.exit("This needs OpenSSL 3 (on macOS: brew install openssl@3)")


def openssl(password, *command):
    # by the environment, as every user of the computer can read a program's arguments
    env = {**os.environ, "KEY_PASSWORD": password}
    found, version = program()
    run = subprocess.run([found, *command], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if run.returncode and b"Signature Verification Failure" not in run.stdout:
        why = run.stderr.decode(errors="replace")
        if re.match(r"3\.[0-4]$", version):
            why += f"If this is about an ML-DSA key: that needs OpenSSL 3.5 or newer, and this is {version}"
        sys.exit(f"openssl {command[0]} failed:\n{why}")
    return run.stdout


@functools.lru_cache(None)
def password_of(key):
    if not Path(key).is_file():
        sys.exit(f"There is no key file {key}")
    if "ENCRYPTED" not in Path(key).read_text():
        return ""
    return os.environ.get("KEY_PASSWORD") or getpass.getpass(f"Password of {key}: ")


@functools.lru_cache(None)
def public(key):
    der = openssl(password_of(key), "pkey", "-in", key, "-passin", "env:KEY_PASSWORD", "-pubout", "-outform", "DER")
    for start, kind in KINDS.items():
        if der.startswith(start):
            return kind + encoded(der[len(start):])
    sys.exit(f"{key} is no Ed25519 or ML-DSA-65 key")


def readable(key):
    """A public key as Tapedeck shows it: the fingerprint of one that is too long to compare."""
    kind, _, text = (key or "").partition(":")
    data = decoded(text)
    return f"sha256:{encoded(hashlib.sha256(data).digest())}" if kind == "ml-dsa-65" and data else key


def sign(key, purpose, text):
    return encoded(pkeyutl(key, purpose, text))


def pkeyutl(key, purpose, text, signature=None):
    """Signs the text, or says whether that is a signature of it."""
    with tempfile.TemporaryDirectory() as folder:
        message = Path(folder, "message")
        message.write_bytes(f"{purpose}\n{text}".encode())
        what = ["-sign"]
        if signature is not None:
            Path(folder, "signature").write_bytes(signature)
            what = ["-verify", "-sigfile", str(Path(folder, "signature"))]
        command = ["pkeyutl", *what, "-rawin", "-inkey", key, "-passin", "env:KEY_PASSWORD", "-in", str(message)]
        return openssl(password_of(key), *command)


def encoded(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def decoded(text):
    """Its bytes, or none if it isn't written in the one way that Tapedeck reads."""
    try:
        data = base64.urlsafe_b64decode(f"{text}==")
    except ValueError:
        return None
    return data if encoded(data) == text else None


if __name__ == "__main__":
    # a console that can't show a character of the changes still shows the rest
    sys.stdout.reconfigure(errors="backslashreplace")
    args = sys.argv[1:]
    if args[:1] == ["new-key"] and (len(args) == 2 or args[2:] == ["ml-dsa-65"]):
        new_key(*args[1:])
    elif args[:1] == ["sign"] and len(args) == 2:
        sign_listed(args[1])
    elif args[:1] == ["change-key"] and len(args) == 3:
        change_key(*args[1:])
    elif len(args) in (3, 4):
        publish(*args)
    else:
        sys.exit(__doc__)
