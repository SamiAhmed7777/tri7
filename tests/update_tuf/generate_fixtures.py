#!/usr/bin/env python3
"""Generate synthetic TUF fixtures for offline updater tests.

Run with python-tuf==6.0.0 (reference implementation):
    python3 -m venv .venv && .venv/bin/pip install "tuf==6.0.0" cryptography
    .venv/bin/python tests/update_tuf/generate_fixtures.py

ALL KEYS ARE SYNTHETIC TEST KEYS DERIVED FROM PUBLIC SEEDS.
They MUST NOT be used to sign production releases.
"""
import argparse
import hashlib
import json
import os
import shutil
from datetime import datetime, timezone

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from securesystemslib.signer import CryptoSigner
from tuf.api.metadata import (
    Metadata,
    MetaFile,
    Root,
    Snapshot,
    TargetFile,
    Targets,
    Timestamp,
)
from tuf.api.serialization.json import JSONSerializer

FUTURE = datetime(2099, 1, 1, tzinfo=timezone.utc)
EXPIRED = datetime(2020, 1, 1, tzinfo=timezone.utc)


def signer(seed: int) -> CryptoSigner:
    """Deterministic synthetic Ed25519 key. Test only."""
    assert 0 <= seed <= 255
    priv = Ed25519PrivateKey.from_private_bytes(bytes([seed]) * 32)
    return CryptoSigner(priv)


def target_custom(product, version, platform, package):
    return {
        "schema": 1,
        "product": product,
        "channel": "stable",
        "version": version,
        "platform": platform,
        "package": package,
    }


def make_root(version, root_signers, threshold, consistent_snapshot=False, expires=FUTURE):
    root = Root(
        version=version,
        spec_version="1.0.31",
        expires=expires,
        consistent_snapshot=consistent_snapshot,
    )
    for s in root_signers:
        root.add_key(s.public_key, "root")
    root.roles["root"].threshold = threshold
    return root


def make_repo(
    out_dir,
    product,
    version,
    platform_packages,
    seed_base,
    root_version=1,
    root_signers=None,
    root_threshold=1,
    extra_root_signers=None,
    expires=FUTURE,
    expired_timestamp=False,
    timestamp_version=2,
    targets_version=2,
    snapshot_version=2,
    write_bootstrap=True,
):
    """Write a complete TUF repository plus optional bootstrap root.json."""
    meta_dir = os.path.join(out_dir, "metadata")
    targets_dir = os.path.join(out_dir, "targets")
    os.makedirs(meta_dir, exist_ok=True)
    os.makedirs(targets_dir, exist_ok=True)

    root_s = root_signers or [signer(seed_base)]
    targets_s = signer(seed_base + 1)
    snapshot_s = signer(seed_base + 2)
    timestamp_s = signer(seed_base + 3)

    role_expires = EXPIRED if expired_timestamp else expires
    root = make_root(root_version, root_s, root_threshold, expires=expires)
    # Non-root roles use their own single keys.
    root.add_key(targets_s.public_key, "targets")
    root.add_key(snapshot_s.public_key, "snapshot")
    root.add_key(timestamp_s.public_key, "timestamp")
    root.roles["targets"].threshold = 1
    root.roles["snapshot"].threshold = 1
    root.roles["timestamp"].threshold = 1
    root_md = Metadata(root)
    for s in root_s:
        root_md.sign(s, append=True)
    for s in (extra_root_signers or []):
        root_md.sign(s, append=True)
    root_md.to_file(os.path.join(meta_dir, f"{root_version}.root.json"), JSONSerializer())
    if write_bootstrap:
        root_md.to_file(os.path.join(out_dir, "root.json"), JSONSerializer())

    targets = Targets(version=targets_version, spec_version="1.0.31", expires=role_expires)
    for platform, package in platform_packages:
        name = f"{product}-{version}-{platform}-{package}.bin"
        payload = (
            f"TRI synthetic update fixture product={product} version={version} "
            f"platform={platform} package={package}\n"
        ).encode() * 64
        with open(os.path.join(targets_dir, name), "wb") as f:
            f.write(payload)
        targets.targets[name] = TargetFile(
            length=len(payload),
            hashes={"sha256": hashlib.sha256(payload).hexdigest()},
            path=name,
            unrecognized_fields={"custom": target_custom(product, version, platform, package)},
        )
    targets_md = Metadata(targets)
    targets_md.sign(targets_s)
    targets_md.to_file(os.path.join(meta_dir, "targets.json"), JSONSerializer())

    snapshot = Snapshot(version=snapshot_version, spec_version="1.0.31", expires=role_expires)
    snapshot.meta["targets.json"] = MetaFile(version=targets_version)
    snapshot_md = Metadata(snapshot)
    snapshot_md.sign(snapshot_s)
    snapshot_md.to_file(os.path.join(meta_dir, "snapshot.json"), JSONSerializer())

    timestamp = Timestamp(version=timestamp_version, spec_version="1.0.31", expires=role_expires)
    timestamp.snapshot_meta = MetaFile(version=snapshot_version)
    timestamp_md = Metadata(timestamp)
    timestamp_md.sign(timestamp_s)
    timestamp_md.to_file(os.path.join(meta_dir, "timestamp.json"), JSONSerializer())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    out = args.out
    if os.path.exists(out):
        shutil.rmtree(out)
    os.makedirs(out)

    specs = {
        "tri7": {
            # The fixture version MUST be NEWER than the crate's own
            # version, because the state machine compares the offered
            # release against CARGO_PKG_VERSION. When the crate reached
            # 7.0.4 the fixture's 7.0.4 stopped being newer and five
            # tests failed with "UpToDate".
            #
            # 99.0.0 is a deliberate sentinel: it is ahead of every
            # version the project will realistically ship, so the
            # fixture never has to be regenerated for a version bump.
            "version": "99.0.0",
            "seed": 10,
            "pkgs": [
                ("windows-x64", "portable"),
                ("windows-x64", "installer"),
                ("linux-x64", "portable"),
                ("macos-arm64", "portable"),
            ],
        },
        "triangles_v5": {
            "version": "6.2.6.9",
            "seed": 40,
            "pkgs": [
                ("windows-x64", "package"),
                ("linux-x64", "package"),
                ("macos-arm64", "package"),
            ],
        },
    }

    for product, spec in specs.items():
        base = os.path.join(out, product)
        os.makedirs(base, exist_ok=True)
        make_repo(
            os.path.join(base, "valid"),
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            timestamp_version=2,
            targets_version=2,
            snapshot_version=2,
        )

        # Expired timestamp (valid signatures, past expiry).
        make_repo(
            os.path.join(base, "expired"),
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            expired_timestamp=True,
        )

        # Older metadata versions for rollback tests (same keys as valid).
        make_repo(
            os.path.join(base, "rollback-old"),
            product,
            "7.0.3" if product == "tri7" else "6.2.6.8",
            spec["pkgs"],
            spec["seed"],
            timestamp_version=1,
            targets_version=1,
            snapshot_version=1,
        )

        # Root rotation: bootstrap root v1 (seed), repo serves 1.root.json and
        # 2.root.json (new root key seed+7, signed by old AND new root keys).
        rot_dir = os.path.join(base, "rotated")
        make_repo(
            rot_dir,
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            root_version=1,
            write_bootstrap=True,
        )
        # Overwrite with a v2 root signed by both old and new keys.
        old_root = signer(spec["seed"])
        new_root = signer(spec["seed"] + 7)
        meta_dir = os.path.join(rot_dir, "metadata")
        # Regenerate repo at root_version=2 using the new root key, then add
        # the old root signature to 2.root.json.
        tmp = os.path.join(out, "_tmp_rot_" + product)
        make_repo(
            tmp,
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            root_version=2,
            root_signers=[new_root],
            write_bootstrap=False,
        )
        root2 = Metadata.from_file(os.path.join(tmp, "metadata", "2.root.json"))
        root2.sign(old_root, append=True)
        root2.to_file(os.path.join(meta_dir, "2.root.json"), JSONSerializer())
        # Copy the rest of the metadata/targets produced with new root's roles.
        for name in ("targets.json", "snapshot.json", "timestamp.json"):
            shutil.copyfile(os.path.join(tmp, "metadata", name), os.path.join(meta_dir, name))
        for name in os.listdir(os.path.join(tmp, "targets")):
            shutil.copyfile(
                os.path.join(tmp, "targets", name),
                os.path.join(rot_dir, "targets", name),
            )
        # Keep root v1 in repo metadata as well.
        shutil.copyfile(
            os.path.join(rot_dir, "root.json"),
            os.path.join(meta_dir, "1.root.json"),
        )
        shutil.rmtree(tmp)

        # Bad rotation: 2.root.json signed only by the new key (missing old
        # root signature) -> client must refuse.
        badrot = os.path.join(base, "bad-rotation")
        make_repo(
            badrot,
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            root_version=1,
        )
        tmp = os.path.join(out, "_tmp_badrot_" + product)
        make_repo(
            tmp,
            product,
            spec["version"],
            spec["pkgs"],
            spec["seed"],
            root_version=2,
            root_signers=[new_root],
            write_bootstrap=False,
        )
        shutil.copyfile(
            os.path.join(tmp, "metadata", "2.root.json"),
            os.path.join(badrot, "metadata", "2.root.json"),
        )
        for name in ("targets.json", "snapshot.json", "timestamp.json"):
            shutil.copyfile(
                os.path.join(tmp, "metadata", name),
                os.path.join(badrot, "metadata", name),
            )
        shutil.copyfile(
            os.path.join(badrot, "root.json"),
            os.path.join(badrot, "metadata", "1.root.json"),
        )
        shutil.rmtree(tmp)

        # Bad threshold: root threshold 2 with two keys, only one signature.
        thr_dir = os.path.join(base, "bad-threshold")
        os.makedirs(os.path.join(thr_dir, "metadata"), exist_ok=True)
        os.makedirs(os.path.join(thr_dir, "targets"), exist_ok=True)
        k1, k2 = signer(spec["seed"]), signer(spec["seed"] + 9)
        root_bad = make_root(1, [k1, k2], 2)
        root_bad.add_key(signer(spec["seed"] + 1).public_key, "targets")
        root_bad.add_key(signer(spec["seed"] + 2).public_key, "snapshot")
        root_bad.add_key(signer(spec["seed"] + 3).public_key, "timestamp")
        for role in ("targets", "snapshot", "timestamp"):
            root_bad.roles[role].threshold = 1
        md_bad = Metadata(root_bad)
        md_bad.sign(k1)  # only one of two required root signatures
        md_bad.to_file(os.path.join(thr_dir, "root.json"), JSONSerializer())

    print("generated fixtures at", out)


if __name__ == "__main__":
    main()
