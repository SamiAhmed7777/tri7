"""Offline post-authentication conformance examples; not an updater client."""
import hashlib
import re
import unittest
from dataclasses import dataclass

PAYLOAD = b"TRI synthetic release test fixture, not an executable"
DIGEST = hashlib.sha256(PAYLOAD).hexdigest()
COMPONENTS = {"tri7": 3, "triangles_v5": 4}


def version_tuple(product, value):
    count = COMPONENTS.get(product)
    if count is None or not isinstance(value, str):
        raise ValueError("unknown product or version type")
    parts = value.split(".")
    if len(parts) != count or any(
        not re.fullmatch(r"0|[1-9][0-9]{0,8}", p) for p in parts
    ):
        raise ValueError("noncanonical version")
    return tuple(int(p) for p in parts)


@dataclass(frozen=True)
class LocalPolicy:
    product: str
    channel: str
    platform: str
    package: str
    installed: str
    high_water: str


def check_authenticated_target(local, custom, length, digest, payload):
    """Model checks AFTER an independent metadata verifier has succeeded.

    Never call this as a substitute for verification of signed metadata.
    Payload is synthetic fixture bytes; no filesystem or network access.
    """
    fields = {"schema", "product", "channel", "version", "platform", "package"}
    if set(custom) != fields or type(custom["schema"]) is not int or custom["schema"] != 1:
        raise ValueError("unsupported schema")
    if local.channel != "stable":
        raise ValueError("unsupported channel")
    for field in ("product", "channel", "platform", "package"):
        if custom[field] != getattr(local, field):
            raise ValueError("incompatible target")
    candidate = version_tuple(local.product, custom["version"])
    if candidate <= version_tuple(local.product, local.installed):
        raise ValueError("not newer")
    if candidate < version_tuple(local.product, local.high_water):
        raise ValueError("below high-water")
    if type(length) is not int or length <= 0 or length != len(payload):
        raise ValueError("incorrect length")
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("invalid digest")
    if hashlib.sha256(payload).hexdigest() != digest:
        raise ValueError("hash mismatch")
    return candidate


class TargetPolicyTests(unittest.TestCase):
    def setUp(self):
        self.local = LocalPolicy("tri7", "stable", "windows-x64", "portable", "7.0.3", "7.0.4")
        self.metadata = dict(schema=1, product="tri7", channel="stable",
                             platform="windows-x64", package="portable", version="7.0.4")

    def check(self, **changes):
        return check_authenticated_target(
            self.local, dict(self.metadata, **changes), len(PAYLOAD), DIGEST, PAYLOAD
        )

    def test_retry_same_high_water(self):
        self.assertEqual(self.check(), (7, 0, 4))

    def test_numeric_order(self):
        self.assertEqual(self.check(version="7.0.10"), (7, 0, 10))

    def test_classic_four_component(self):
        self.local = LocalPolicy("triangles_v5", "stable", "linux-x64", "package",
                                 "6.2.6.8", "6.2.6.8")
        self.metadata.update(product="triangles_v5", platform="linux-x64",
                             package="package", version="6.2.6.9")
        self.assertEqual(self.check(), (6, 2, 6, 9))

    def test_wrong_product(self):
        with self.assertRaises(ValueError):
            self.check(product="triangles_v5")

    def test_wrong_channel(self):
        with self.assertRaises(ValueError):
            self.check(channel="preview")

    def test_wrong_platform_or_package(self):
        for changes in (dict(platform="macos-arm64"), dict(package="installer")):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.check(**changes)

    def test_same_or_older_installed(self):
        for value in ("7.0.3", "7.0.2"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.check(version=value)

    def test_high_water_after_local_rollback(self):
        self.local = LocalPolicy("tri7", "stable", "windows-x64", "portable", "7.0.3", "7.0.9")
        with self.assertRaises(ValueError):
            self.check(version="7.0.8")

    def test_malformed_versions(self):
        for value in ("v7.0.4", "7.00.4", "7.0.4-rc1", "7.0.4.1", "7.0.1000000000", "7.0.٤", None):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.check(version=value)

    def test_unknown_schema(self):
        for value in (True, 2, "1"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.check(schema=value)

    def test_missing_and_extra_fields(self):
        missing = dict(self.metadata)
        del missing["version"]
        for custom in (missing, dict(self.metadata, unexpected=True)):
            with self.subTest(custom=custom), self.assertRaises(ValueError):
                check_authenticated_target(self.local, custom, len(PAYLOAD), DIGEST, PAYLOAD)

    def test_payload_integrity(self):
        for length, digest, payload in (
            (len(PAYLOAD) + 1, DIGEST, PAYLOAD),
            (len(PAYLOAD), "0" * 64, PAYLOAD),
            (len(PAYLOAD), "not-hex", PAYLOAD),
            (len(PAYLOAD), DIGEST, b"X" + PAYLOAD[1:]),
        ):
            with self.subTest(length=length, digest=digest), self.assertRaises(ValueError):
                check_authenticated_target(self.local, self.metadata, length, digest, payload)


if __name__ == "__main__":
    unittest.main()
