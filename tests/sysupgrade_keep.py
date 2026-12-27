"""Stage both core recipes and exercise their keep.d entry with fake keys only."""

from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class SysupgradeKeepTest(unittest.TestCase):
    def test_both_core_recipes_preserve_user_generated_keys(self):
        for recipe in ("Makefile", "openwrt/Makefile"):
            with self.subTest(recipe=recipe), tempfile.TemporaryDirectory() as tmp:
                d = Path(tmp)
                stage = d / "stage"
                (d / "sdk").mkdir()
                (d / "sdk/rules.mk").write_text(
                    "INCLUDE_DIR:=$(TOPDIR)\n"
                    "PKG_BUILD_DIR:=build\n"
                    "BUILD_DIR:=build\n"
                    "PKG_INSTALL_DIR:=build\n"
                    "INSTALL_DIR:=install -d -m0755\n"
                    "INSTALL_BIN:=install -m0755\n"
                    "INSTALL_CONF:=install -m0600\n"
                    "INSTALL_DATA:=install -m0644\n"
                )
                # Run the real recipes' install macros, without SDK compilation.
                (d / "sdk/package.mk").write_text(
                    ".PHONY: stage\n"
                    "stage:\n"
                    "\t$(call Package/streamrelay/install,$(DESTDIR))\n"
                )
                (d / "sdk/rust-package.mk").touch()
                shutil.copyfile(ROOT / recipe, d / "Makefile")
                source = d / ("build/dist" if recipe == "Makefile" else "files")
                source.parent.mkdir(exist_ok=True)
                shutil.copytree(ROOT / "dist", source)
                fixture = d / ("build" if recipe == "Makefile" else "files")
                shutil.copyfile(ROOT / "LICENSE", fixture / "LICENSE")
                shutil.copyfile(ROOT / "THIRD_PARTY_NOTICES.md", fixture / "THIRD_PARTY_NOTICES.md")
                if recipe == "Makefile":
                    shutil.copytree(ROOT / "docs/third-party", fixture / "third-party")
                    (fixture / "vendor/kcp").mkdir(parents=True)
                    shutil.copyfile(ROOT / "vendor/kcp/LICENSE", fixture / "vendor/kcp/LICENSE")
                    (fixture / "bin").mkdir()
                    binary = fixture / "bin/streamrelay"
                else:
                    for notice in (ROOT / "docs/third-party").iterdir():
                        shutil.copyfile(notice, fixture / notice.name)
                    shutil.copyfile(ROOT / "vendor/kcp/LICENSE", fixture / "KCP-LICENSE")
                    binary = fixture / "streamrelay"
                binary.write_text("#!/bin/sh\nexit 0\n")
                subprocess.run(
                    ["make", "stage", "TOPDIR=sdk", f"DESTDIR={stage}"],
                    cwd=d, check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                )
                keep = stage / "lib/upgrade/keep.d/streamrelay"
                self.assertTrue(keep.is_file())
                self.assertFalse((stage / "etc/streamrelay/key").exists())
                self.assertIn("/etc/config/streamrelay", (ROOT / recipe).read_text().splitlines())
                state = stage / "etc/streamrelay"
                state.mkdir(mode=0o700)
                keys = {"key": bytes(range(32)), ".key.Ab12CD": bytes(range(32, 64))}
                for name, data in keys.items():
                    f = state / name
                    f.write_bytes(data)
                    f.chmod(0o600)
                runtime = stage / "var/run/streamrelay/status.json"
                runtime.parent.mkdir(parents=True)
                runtime.write_text("{}")
                # Mirrors OpenWrt list_static_conffiles: read non-comment paths
                # and recurse through each root, including dot files.
                lines = keep.read_text().splitlines()
                paths = [str(stage / s.lstrip("/")) for s in lines if s.strip() and not s.startswith("#")]
                self.assertTrue(paths)
                members = subprocess.check_output(
                    ["find", *paths, "(", "-type", "f", "-o", "-type", "l", ")"],
                    text=True,
                ).splitlines()
                expected = {f"etc/streamrelay/{k}" for k in keys}
                self.assertEqual({str(Path(f).relative_to(stage)) for f in members}, expected)
                archive = d / "backup.tar.gz"
                with tarfile.open(archive, "w:gz") as tar:
                    for f in members:
                        tar.add(f, arcname=str(Path(f).relative_to(stage)))
                with tarfile.open(archive, "r:gz") as tar:
                    for name, data in keys.items():
                        file = tar.getmember(f"etc/streamrelay/{name}")
                        self.assertEqual(stat.S_IMODE(file.mode), 0o600)
                        self.assertEqual(tar.extractfile(file).read(), data)


if __name__ == "__main__":
    unittest.main()
