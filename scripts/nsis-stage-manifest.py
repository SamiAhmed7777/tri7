#!/usr/bin/env python3
"""Build the authenticated, exact Windows staged installer payload manifest."""
import argparse
import hashlib
import json
import re
from pathlib import Path

REQUIRED = {
    "bin/tri7_wallet_gui.exe": "tri7_wallet_gui.exe",
    "bin/trust/tri7-update-root.json": "tri7-update-root.json",
    "tor/tor.exe": "tor-bundle/tor.exe",
    "tor/TOR-LICENSE.txt": "tor-bundle/README.md",
    "i2pd/i2pd.exe": "i2pd-bundle/i2pd.exe",
    "i2pd/I2PD-LICENSE.txt": "i2pd-bundle/I2PD-LICENSE.txt",
}

def file_record(root, source, destination):
    path = root / source
    if not path.is_file() or path.is_symlink():
        raise ValueError("invalid installer source: " + source)
    h = hashlib.sha256()
    length = 0
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            length += len(block)
            h.update(block)
    if length <= 0:
        raise ValueError("empty installer source: " + source)
    return {"path": destination, "length": length, "sha256": h.hexdigest()}

def build(root, version):
    if not re.fullmatch(r"(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})", version):
        raise ValueError("invalid installer version")
    entries = dict(REQUIRED)
    for folder, glob in (("reseed", "*.crt"), ("family", "*")):
        src = "i2pd-bundle/certificates/" + folder
        files = sorted((root / src).glob(glob))
        if not files:
            raise ValueError("missing certificate payload: " + folder)
        for p in files:
            if not p.is_file() or p.is_symlink() or not re.fullmatch(r"[A-Za-z0-9_.-]+", p.name):
                raise ValueError("invalid certificate filename: " + p.name)
            if p.name in (".", "..") or p.name.endswith("."):
                raise ValueError("invalid certificate path")
            entries["i2pd/certificates/" + folder + "/" + p.name] = src + "/" + p.name
    if len({x.casefold() for x in entries}) != len(entries):
        raise ValueError("case-insensitive destination collision")
    return {"schema": 1, "version": version,
            "files": [file_record(root, source, dest) for dest, source in sorted(entries.items())]}

if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("root", type=Path)
    p.add_argument("version")
    p.add_argument("output", type=Path)
    a = p.parse_args()
    try:
        manifest = build(a.root, a.version)
        a.output.write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    except (OSError, ValueError) as error:
        raise SystemExit(str(error)) from None
