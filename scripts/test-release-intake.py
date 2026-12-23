import importlib.util
import io
import pathlib
import tarfile
import tempfile
import unittest
import zipfile

spec = importlib.util.spec_from_file_location("release_intake", pathlib.Path(__file__).with_name("release-intake.py"))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
VERSION = "7.0.5"
PREFIX = "CryptographicTriangles-" + VERSION + "-"
SHA = "a" * 40

def pe():
    b = bytearray(80)
    b[:2] = b"MZ"
    b[60:64] = (64).to_bytes(4, "little")
    b[64:70] = b"PE\0\0\x64\x86"
    return b

def nsis():
    b = pe()
    b[68:70] = b"\x4c\x01"
    return b + b"\xef\xbe\xad\xdeNullsoftInst"


def elf():
    b = bytearray(64)
    b[:6] = b"\x7fELF\x02\x01"
    b[18:20] = b"\x3e\x00"
    return b

def mach():
    return b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01" + bytes(56)

def tar(path, data, name="./tri7_wallet_gui"):
    with tarfile.open(path, "w:gz") as f:
        i = tarfile.TarInfo(name)
        i.size = len(data)
        f.addfile(i, io.BytesIO(data))

class IntakeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dist = pathlib.Path(self.tmp.name)
        self.put("win64-setup.exe", nsis())
        self.put("win64-gui-portable.exe", pe())
        tar(self.path("linux-x64.tar.gz"), elf())
        tar(self.path("macos-arm64.tar.gz"), mach())
        with zipfile.ZipFile(self.path("win64-gui-portable-tor.zip"), "w") as z:
            z.writestr("tri7_wallet_gui.exe", pe())

    def path(self, suffix):
        return self.dist / (PREFIX + suffix)

    def put(self, suffix, b):
        self.path(suffix).write_bytes(b)

    def build(self, version=VERSION, sha=SHA, run="123"):
        return m.build(self.dist, version, sha, run)

    def test_exact_assets(self):
        result = self.build()
        self.assertEqual(len(result["assets"]), 5)
        self.assertEqual(len(result["targets"]), 4)
        self.assertEqual({(t["custom"]["platform"], t["custom"]["package"]) for t in result["targets"]},
                         {("windows-x64","installer"),("windows-x64","portable"),("linux-x64","portable"),("macos-arm64","portable")})
        for asset in result["assets"]:
            self.assertEqual(asset["sha256"], m.digest(self.dist / asset["filename"]))

    def test_raw_elf_rejected(self):
        self.put("linux-x64.tar.gz", elf())
        with self.assertRaises(ValueError):
            self.build()

    def test_wrong_arch_rejected(self):
        tar(self.path("linux-x64.tar.gz"), mach())
        with self.assertRaises(ValueError):
            self.build()

    def test_nsis_bootstrap_does_not_make_x86_portable_valid(self):
        self.put("win64-gui-portable.exe", nsis())
        with self.assertRaises(ValueError):
            self.build()

    def test_non_nsis_setup_rejected(self):
        self.put("win64-setup.exe", pe())
        with self.assertRaises(ValueError):
            self.build()

    def test_wrong_pe_rejected(self):
        self.put("win64-gui-portable.exe", b"PK\x03\x04")
        with self.assertRaises(ValueError):
            self.build()

    def test_missing_binary_rejected(self):
        tar(self.path("macos-arm64.tar.gz"), mach(), "not-the-wallet")
        with self.assertRaises(ValueError):
            self.build()

    def test_missing_asset_rejected(self):
        self.path("win64-setup.exe").unlink()
        with self.assertRaises(ValueError):
            self.build()

    def test_extra_asset_rejected(self):
        (self.dist / "other.exe").write_bytes(pe())
        with self.assertRaises(ValueError):
            self.build()

    def test_wrong_identity_rejected(self):
        for version, sha, run in [("07.0.5", SHA, "123"), (VERSION, "bad", "123"), (VERSION, SHA, "0")]:
            with self.subTest(version=version,sha=sha,run=run), self.assertRaises(ValueError):
                self.build(version,sha,run)

if __name__ == "__main__":
    unittest.main()

