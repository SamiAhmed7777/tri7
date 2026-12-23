#!/usr/bin/env python3
"""Describe verified release inputs for a separate authorized signer.

This file is an unsigned receipt, not TUF metadata. It never signs or publishes.
"""
import argparse
import hashlib
import json
import re
import tarfile
import zipfile
from pathlib import Path

VERSION = r"(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})"
MAX_BYTES = 512 * 1024 * 1024
MAPPING = {
    "win64-setup.exe": ("windows-x64", "installer", "nsis"),
    "win64-gui-portable.exe": ("windows-x64", "portable", "pe"),
    "linux-x64.tar.gz": ("linux-x64", "portable", "elf"),
    "macos-arm64.tar.gz": ("macos-arm64", "portable", "mach"),
}

def validate(path, kind):
    with path.open("rb") as stream:
        header = stream.read(64)
        if kind in ("pe", "nsis"):
            if len(header) != 64 or header[:2] != b"MZ":
                raise ValueError("missing PE header")
            offset = int.from_bytes(header[60:64], "little")
            if not 64 <= offset <= path.stat().st_size - 6:
                raise ValueError("invalid PE offset")
            stream.seek(offset)
            pe = stream.read(6)
            if kind == "pe":
                if pe != b"PE\0\0\x64\x86":
                    raise ValueError("invalid portable PE or not x64")
            else:
                # NSIS uses a 32-bit installer bootstrap even for the x64
                # payload. The exact successful Windows CI run supplies the
                # payload; the launcher header alone does not prove its arch.
                if pe not in (b"PE\0\0\x4c\x01", b"PE\0\0\x64\x86"):
                    raise ValueError("invalid NSIS PE launcher")
                stream.seek(0)
                if b"\xef\xbe\xad\xdeNullsoftInst" not in stream.read(4 * 1024 * 1024):
                    raise ValueError("missing NSIS header signature")
            return
        if header[:2] != b"\x1f\x8b":
            raise ValueError("missing gzip magic")
    with tarfile.open(path, mode="r:gz") as archive:
        matches = []
        size = 0
        for member in archive:
            size += member.size
            if size > MAX_BYTES * 4:
                raise ValueError("archive exceeds unpacked limit")
            if member.name.removeprefix("./") == "tri7_wallet_gui":
                if not member.isfile():
                    raise ValueError("wallet member is not a regular file")
                with archive.extractfile(member) as binary:
                    matches.append(binary.read(64))
        if len(matches) != 1:
            raise ValueError("missing or duplicate wallet member")
    header = matches[0]
    if kind == "elf":
        if len(header) < 20 or header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\x3e\x00":
            raise ValueError("not Linux ELF x64")
    elif kind == "mach":
        if header[:8] != b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01":
            raise ValueError("not macOS Mach-O arm64")
    else:
        raise ValueError("unsupported payload kind")

def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for part in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(part)
    return h.hexdigest()

def build(dist, version, source, run_id):
    if not re.fullmatch(VERSION, version):
        raise ValueError("invalid version")
    if not re.fullmatch("[a-f0-9]{40}", source) or not re.fullmatch("[1-9][0-9]*", run_id):
        raise ValueError("invalid source/run")
    prefix = f"CryptographicTriangles-{version}-"
    expected = {prefix + name for name in MAPPING} | {prefix + "win64-gui-portable-tor.zip"}
    if {p.name for p in dist.iterdir()} - {"SHA256SUMS"} != expected:
        raise ValueError("missing or unexpected assets")
    assets, targets = [], []
    for name in sorted(expected):
        path = dist / name
        if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= MAX_BYTES:
            raise ValueError("invalid asset size/type")
        record = {"filename": name, "length": path.stat().st_size, "sha256": digest(path)}
        assets.append(record)
        suffix = name.removeprefix(prefix)
        if suffix in MAPPING:
            platform, package, kind = MAPPING[suffix]
            validate(path, kind)
            targets.append({**record, "custom": {
                "schema": 1, "product": "tri7", "channel": "stable",
                "version": version, "platform": platform, "package": package,
            }})
        elif not zipfile.is_zipfile(path):
            raise ValueError("invalid Windows bundle ZIP")
    return {"schema": 1, "source_commit": source, "ci_run_id": int(run_id),
            "release_tag": "v" + version, "assets": assets, "targets": targets}

def main():
    p = argparse.ArgumentParser()
    p.add_argument("dist", type=Path)
    p.add_argument("version")
    p.add_argument("source")
    p.add_argument("run_id")
    p.add_argument("output", type=Path)
    a = p.parse_args()
    a.output.write_text(json.dumps(build(a.dist, a.version, a.source, a.run_id),
                                  sort_keys=True, indent=2) + "\n", encoding="utf-8")

if __name__ == "__main__":
    main()

