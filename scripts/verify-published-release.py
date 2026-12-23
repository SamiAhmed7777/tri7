"""Fail-closed comparison of published GitHub assets with reviewed release intake."""

import argparse
import hashlib
import json
import re
from pathlib import Path


def verify(intake, release, checksums):
    if (release.get("tag_name") != intake["release_tag"]
            or release.get("draft") is not False
            or release.get("prerelease") is not False):
        raise ValueError("Unexpected published release identity")
    expected = {}
    for record in intake["assets"]:
        name = record["filename"]
        if name in expected or name == "SHA256SUMS":
            raise ValueError("Duplicate or reserved intake asset")
        if not re.fullmatch("[a-f0-9]{64}", record["sha256"]):
            raise ValueError("Invalid intake digest")
        expected[name] = (record["length"], "sha256:" + record["sha256"])
    if len(expected) != 5:
        raise ValueError("Intake must have five release assets")
    expected["SHA256SUMS"] = (len(checksums), "sha256:" + hashlib.sha256(checksums).hexdigest())

    actual = {}
    for asset in release["assets"]:
        name = asset["name"]
        if name in actual:
            raise ValueError("Duplicate published asset")
        if asset.get("state") != "uploaded":
            raise ValueError("Unfinished published asset")
        actual[name] = (asset.get("size"), asset.get("digest"))

    if actual.keys() != expected.keys():
        raise ValueError("Published asset set does not match reviewed intake")
    for name, metadata in expected.items():
        if actual[name] != metadata:
            raise ValueError("Published asset digest/length mismatch: " + name)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("intake", type=Path)
    p.add_argument("release", type=Path)
    p.add_argument("checksums", type=Path)
    args = p.parse_args()
    try:
        verify(json.loads(args.intake.read_text(encoding="utf-8")),
               json.loads(args.release.read_text(encoding="utf-8")),
               args.checksums.read_bytes())
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise SystemExit(str(exc)) from None
    print("All five release assets and SHA256SUMS match reviewed intake.")
