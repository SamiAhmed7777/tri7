import copy
import hashlib
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("verifier", Path(__file__).with_name("verify-published-release.py"))
v = importlib.util.module_from_spec(spec)
spec.loader.exec_module(v)

class PublishedReleaseTests(unittest.TestCase):
    def setUp(self):
        self.intake = {"release_tag": "v7.0.5", "assets": []}
        self.release = {"tag_name": "v7.0.5", "draft": False, "prerelease": False, "assets": []}
        for i in range(5):
            raw = bytes([i]) * (i + 10)
            name = f"asset-{i}.exe"
            digest = hashlib.sha256(raw).hexdigest()
            self.intake["assets"].append({"filename": name, "length": len(raw), "sha256": digest})
            self.release["assets"].append({"name": name, "size": len(raw), "digest": "sha256:" + digest, "state": "uploaded"})
        self.sums = b"checksums"
        self.release["assets"].append({"name": "SHA256SUMS", "size": len(self.sums),
            "digest": "sha256:" + hashlib.sha256(self.sums).hexdigest(), "state": "uploaded"})

    def test_matching(self):
        v.verify(self.intake, self.release, self.sums)
        # Asset ordering has no effect on release identity.
        self.release["assets"].reverse()
        v.verify(self.intake, self.release, self.sums)

    def test_mismatch_refused(self):
        for edit in [
            lambda r: r["assets"][0].update(digest=None),
            lambda r: r["assets"][0].update(digest="sha256:" + "0" * 64),
            lambda r: r["assets"][0].update(size=999),
            lambda r: r["assets"][0].update(state="starter"),
            lambda r: r["assets"].pop(),
            lambda r: r["assets"].append(copy.deepcopy(r["assets"][0])),
            lambda r: r["assets"].append({"name": "unexpected.exe", "state": "uploaded"}),
            lambda r: r.update(tag_name="v7.0.4"),
            lambda r: r.update(draft=True),
            lambda r: r.update(prerelease=True),
        ]:
            release = copy.deepcopy(self.release)
            edit(release)
            with self.assertRaises(ValueError):
                v.verify(self.intake, release, self.sums)

    def test_changed_checksums_refused(self):
        with self.assertRaises(ValueError):
            v.verify(self.intake, self.release, b"other")

if __name__ == "__main__":
    unittest.main()
