import base64
import contextlib
import datetime
import io
import json
import shutil
import tempfile
import unittest
from pathlib import Path

import latest_json as lj

HERE = Path(__file__).resolve().parent
DATA = HERE / "testdata"
APP_CONFIG = HERE.parent.parent / "crates" / "savesync-app" / "tauri.conf.json"
TEST_KEY = (DATA / "test.key.pub").read_text().strip()
APPIMAGE = "SaveSync_9.9.9_amd64.AppImage"
SETUP = "SaveSync_9.9.9_x64-setup.exe"
BASE = "https://github.com/Corrosive35/SaveSync/releases/download/v9.9.9"
NOW = datetime.datetime(2026, 12, 7, 10, 30, 15, 123456, tzinfo=datetime.timezone.utc)


class Dist:
    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        for sub, name in (("appimage", APPIMAGE), ("nsis", SETUP)):
            (root / sub).mkdir()
            for suffix in ("", ".sig"):
                shutil.copy(DATA / (name + suffix), root / sub / (name + suffix))
        (root / "deb").mkdir()
        (root / "deb" / "SaveSync_9.9.9_amd64.deb").write_bytes(b"paquet")
        (root / "SaveSync-decky-9.9.9.zip").write_bytes(b"zip")
        self.root = root
        return root

    def __exit__(self, *exc):
        self.tmp.cleanup()


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = lj.main(list(argv))
    return code, out.getvalue(), err.getvalue()


def resign_comment(encoded, new_comment):
    lines = base64.b64decode(encoded).decode().splitlines()
    lines[2] = "trusted comment: " + new_comment
    return base64.b64encode(("\n".join(lines) + "\n").encode()).decode()


class Ed25519(unittest.TestCase):
    def test_rfc8032_vector(self):
        public = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        signature = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
        self.assertTrue(lj.ed25519_verify(public, b"", signature))
        self.assertFalse(lj.ed25519_verify(public, b"x", signature))
        self.assertFalse(lj.ed25519_verify(public, b"", signature[:63] + b"\x00"))


class Build(unittest.TestCase):
    def test_manifest_from_signed_installers(self):
        with Dist() as root:
            manifest = lj.build("9.9.9", root, BASE + "/", lj.public_key(TEST_KEY), NOW)
        self.assertEqual(manifest["version"], "9.9.9")
        self.assertEqual(manifest["pub_date"], "2026-12-07T10:30:15Z")
        self.assertEqual(set(manifest["platforms"]), {"linux-x86_64-appimage", "windows-x86_64-nsis"})
        linux = manifest["platforms"]["linux-x86_64-appimage"]
        self.assertEqual(linux["url"], f"{BASE}/{APPIMAGE}")
        self.assertEqual(linux["signature"], (DATA / (APPIMAGE + ".sig")).read_text().strip())
        self.assertEqual(manifest["platforms"]["windows-x86_64-nsis"]["url"], f"{BASE}/{SETUP}")
        for entry in manifest["platforms"].values():
            fields = lj.trusted_fields(lj.signature_fields(entry["signature"])[3])
            self.assertEqual(fields["version"], "9.9.9")
        self.assertEqual(manifest, json.loads((DATA / "latest.json").read_text()), "lu aussi par le test Rust de l'app")

    def test_command_line_writes_the_file(self):
        with Dist() as root:
            out = root / "latest.json"
            code, stdout, _ = run(
                "build", "--version", "9.9.9", "--dist", str(root), "--base-url", BASE, "--pubkey", TEST_KEY, "--out", str(out)
            )
            self.assertEqual(code, 0)
            self.assertIn("linux-x86_64-appimage", stdout)
            manifest = json.loads(out.read_text())
        self.assertEqual(sorted(manifest), ["notes", "platforms", "pub_date", "version"])
        datetime.datetime.fromisoformat(manifest["pub_date"].replace("Z", "+00:00"))

    def test_a_changed_installer_is_refused(self):
        with Dist() as root:
            path = root / "appimage" / APPIMAGE
            path.write_bytes(path.read_bytes() + b"!")
            with self.assertRaisesRegex(lj.ManifestError, "signature invalide"):
                lj.build("9.9.9", root, BASE, lj.public_key(TEST_KEY))

    def test_the_key_of_the_app_must_have_signed(self):
        app_key = json.loads(APP_CONFIG.read_text())["plugins"]["updater"]["pubkey"]
        self.assertNotEqual(lj.public_key(app_key)[0], lj.public_key(TEST_KEY)[0])
        with Dist() as root:
            with self.assertRaisesRegex(lj.ManifestError, "autre clé"):
                lj.build("9.9.9", root, BASE, lj.public_key(app_key))
            code, _, err = run(
                "build", "--version", "9.9.9", "--dist", str(root), "--base-url", BASE,
                "--config", str(APP_CONFIG), "--out", str(root / "latest.json"),
            )
            self.assertEqual(code, 1)
            self.assertIn("autre clé", err)
            self.assertFalse((root / "latest.json").exists())

    def test_the_signature_is_bound_to_the_version(self):
        with Dist() as root:
            with self.assertRaisesRegex(lj.ManifestError, "signé pour la version '9.9.9'"):
                lj.build("10.0.0", root, BASE, lj.public_key(TEST_KEY))

    def test_a_changed_trusted_comment_is_refused(self):
        with Dist() as root:
            sig = root / "appimage" / (APPIMAGE + ".sig")
            sig.write_text(resign_comment(sig.read_text(), f"timestamp:1\tfile:{APPIMAGE}\tversion:10.0.0"))
            with self.assertRaisesRegex(lj.ManifestError, "commentaire de confiance"):
                lj.build("10.0.0", root, BASE, lj.public_key(TEST_KEY))

    def test_a_signature_of_another_file_is_refused(self):
        with Dist() as root:
            shutil.copy(DATA / (SETUP + ".sig"), root / "appimage" / (APPIMAGE + ".sig"))
            with self.assertRaises(lj.ManifestError):
                lj.build("9.9.9", root, BASE, lj.public_key(TEST_KEY))

    def test_every_installer_must_be_signed(self):
        with Dist() as root:
            (root / "nsis" / (SETUP + ".sig")).unlink()
            with self.assertRaisesRegex(lj.ManifestError, "sig absent"):
                lj.build("9.9.9", root, BASE, lj.public_key(TEST_KEY))
        with tempfile.TemporaryDirectory() as empty:
            with self.assertRaisesRegex(lj.ManifestError, "aucun installeur"):
                lj.build("9.9.9", empty, BASE, lj.public_key(TEST_KEY))

    def test_bundler_tools_are_ignored(self):
        with Dist() as root:
            tools = root / "appimage" / "tools"
            tools.mkdir(parents=True)
            (tools / "linuxdeploy-07333c6-x86_64.AppImage").write_bytes(b"outil")
            (tools / "linuxdeploy-plugin-appimage.AppImage").write_bytes(b"outil")
            manifest = lj.build("9.9.9", root, BASE, lj.public_key(TEST_KEY))
            self.assertEqual(sorted(manifest["platforms"]), ["linux-x86_64-appimage", "windows-x86_64-nsis"])

    def test_platform_names(self):
        self.assertEqual(lj.platform_of("SaveSync_1.0.0_amd64.AppImage"), "linux-x86_64-appimage")
        self.assertEqual(lj.platform_of("SaveSync_1.0.0-beta.1_x64-setup.exe"), "windows-x86_64-nsis")
        self.assertEqual(lj.platform_of("SaveSync_1.0.0_aarch64.AppImage"), "linux-aarch64-appimage")
        self.assertIsNone(lj.platform_of("SaveSync_1.0.0_amd64.deb"))
        self.assertIsNone(lj.platform_of("SaveSync_1.0.0_amd64.AppImage.sig"))
        with self.assertRaises(lj.ManifestError):
            lj.platform_of("SaveSync_1.0.0_sparc.AppImage")


class AppKey(unittest.TestCase):
    def test_the_app_embeds_a_minisign_public_key(self):
        config = json.loads(APP_CONFIG.read_text())
        key_id, public = lj.public_key(config["plugins"]["updater"]["pubkey"])
        self.assertEqual((len(key_id), len(public)), (8, 32))
        self.assertIsNotNone(lj._point(public))

    def test_garbage_is_not_a_key(self):
        for text in ("pas du base64 !", base64.b64encode(b"untrusted comment: x\nAAAA\n").decode()):
            with self.assertRaises(lj.ManifestError):
                lj.public_key(text)


class Newer(unittest.TestCase):
    def test_semver_order(self):
        ordered = ["0.2.0-beta.2", "0.2.0-beta.10", "0.2.0-rc.1", "0.2.0", "0.2.1", "0.10.0", "1.0.0-alpha", "1.0.0"]
        for older, newer in zip(ordered, ordered[1:]):
            self.assertTrue(lj.is_newer(newer, older), (newer, older))
            self.assertFalse(lj.is_newer(older, newer), (older, newer))
        self.assertFalse(lj.is_newer("1.0.0", "1.0.0+build.2"))
        self.assertTrue(lj.is_newer("1.0.0-beta.a", "1.0.0-beta.9"))

    def test_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "new.json").write_text(json.dumps({"version": "1.0.1"}))
            (tmp / "beta.json").write_text(json.dumps({"version": "1.1.0-beta.1"}))
            (tmp / "old.json").write_text(json.dumps({"version": "1.0.0"}))
            (tmp / "broken.json").write_text("{")
            self.assertEqual(run("newer", str(tmp / "new.json"), str(tmp / "old.json"))[1].strip(), "true")
            self.assertEqual(run("newer", str(tmp / "new.json"), str(tmp / "beta.json"))[1].strip(), "false")
            self.assertEqual(run("newer", str(tmp / "new.json"), str(tmp / "absent.json"))[1].strip(), "true")
            self.assertEqual(run("newer", str(tmp / "new.json"), str(tmp / "broken.json"))[1].strip(), "true")


if __name__ == "__main__":
    unittest.main()
