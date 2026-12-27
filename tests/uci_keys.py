"""Exercise the production launch script with isolated config and synthetic keys."""
from pathlib import Path
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest


class KeyLaunchTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.d = Path(tmp.name)
        self.conf = self.d / "config"
        self.legacy = self.d / "legacy"
        self.runtime = self.d / "runtime"
        self.legacy.mkdir()
        self.capture = self.d / "backend-key"
        self.old_key = bytes(range(32))
        self.new_key = bytes(reversed(range(32)))
        self.launch = self.d / "launch"
        script = Path("dist/streamrelay-launch").read_text()
        fd_path = "/proc/self/fd/3" if sys.platform.startswith("linux") else "/dev/fd/3"
        self.launch.write_text(script
            .replace("base=/etc/streamrelay", f"base={self.legacy}")
            .replace("conf=/etc/config/streamrelay", f"conf={self.conf}")
            .replace("runtime=/var/run/streamrelay", f"runtime={self.runtime}")
            .replace("relay=/usr/bin/streamrelay", f"relay={self.d}/backend")
            .replace("/proc/self/fd/3", fd_path))
        self.tool("backend", '''
import os, pathlib, sys
expected_path = os.environ["FD_PATH"]
assert sys.argv[sys.argv.index("-key") + 1:] == [expected_path]
assert all(os.environ["SYNTHETIC_HEX"] not in arg for arg in sys.argv)
assert not list(pathlib.Path(os.environ["TEST_RUNTIME"]).glob(".key.*"))
pathlib.Path(os.environ["TEST_CAPTURE"]).write_bytes(pathlib.Path(expected_path).read_bytes())
''')
        self.tool("uci", '''
import os, pathlib, shlex, sys
def read_options(file):
    opts = {}
    for line in file.read_text().splitlines():
        parts = shlex.split(line, comments=True)
        if parts and parts[0] == "option": opts[parts[1]] = parts[2]
    return opts
args = sys.argv[1:]
if "get" in args:
    pkg, section, option = args[-1].split(".")
    file = (pathlib.Path(args[args.index("-c")+1]) / pkg if "-c" in args
            else pathlib.Path(os.environ["TEST_CONF"]))
    try:
        print(read_options(file)[option])
    except (KeyError, FileNotFoundError):
        sys.exit(1)
elif "batch" in args:
    folder = pathlib.Path(args[args.index("-c")+1])
    changes=[]
    for line in sys.stdin:
        op, param = shlex.split(line)
        changes.append((op, param))
    pkg = changes[-1][1]
    opts = read_options(folder / pkg)
    for op, param in changes:
        if op == "set":
            path, value=param.split("=",1)
            opts[path.split(".")[-1]]=value
        elif op == "delete":
            del opts[param.split(".")[-1]]
        elif op == "commit" and "DROP_COMMIT" not in os.environ:
            with (folder / pkg).open("w") as f:
                f.write("config relay 'main'\\n")
                for k, v in opts.items(): f.write(f"option {k} '{v}'\\n")
else:
    sys.exit(1)
''')
        # Some desktop hosts have no hexdump in their PATH.
        if not shutil.which("hexdump"):
            self.tool("hexdump", 'import pathlib, sys; print(pathlib.Path(sys.argv[-1]).read_bytes().hex(), end="")')
        self.env = dict(os.environ, PATH=f"{self.d}:{os.environ['PATH']}",
            TEST_CONF=str(self.conf), TEST_RUNTIME=str(self.runtime), TEST_CAPTURE=str(self.capture),
            FD_PATH=fd_path, SYNTHETIC_HEX=self.new_key.hex())

    def tool(self, name, code):
        p = self.d / name
        p.write_text(f"#!{sys.executable}\n{code}\n")
        p.chmod(0o700)

    def config(self, more=""):
        self.conf.write_text("config relay 'main'\noption enabled '1'\noption role 'receiver'\n"
                             "option remote_host 'relay.example.org'\n" + more)
        self.conf.chmod(0o600)

    def run_launch(self, *args, ok=True, **extra):
        r = subprocess.run(["sh", str(self.launch), *args], env={**self.env, **extra},
                           capture_output=True, text=True, timeout=10)
        self.assertEqual(r.returncode == 0, ok, r.stderr)
        return r

    def test_inline_key_exec_opens_unlinked_file_and_never_prints_secret(self):
        self.config(f"option key_hex '{self.new_key.hex()}'\n")
        r = self.run_launch()
        self.assertEqual(self.capture.read_bytes(), self.new_key)
        self.assertNotIn(self.new_key.hex(), r.stdout + r.stderr)
        self.assertFalse(list(self.runtime.glob(".key.*")))
        self.assertEqual(stat.S_IMODE(self.runtime.stat().st_mode), 0o700)

    def test_legacy_and_slot_migrate_and_remain_available_to_rollback(self):
        for slot in ("", "X7HFmQ"):
            with self.subTest(slot=slot):
                self.config(f"option key_slot '{slot}'\n" if slot else "")
                old = self.legacy / (f".key.{slot}" if slot else "key")
                old.write_bytes(self.old_key)
                old.chmod(0o600)
                initial = self.conf.read_bytes()
                self.run_launch(STREAMRELAY_CONFIG_CHECK="1")
                self.assertEqual(self.conf.read_bytes(), initial)
                self.assertFalse(self.capture.exists())
                self.run_launch()
                self.assertEqual(self.capture.read_bytes(), self.old_key)
                self.assertIn(f"option key_hex '{self.old_key.hex()}'", self.conf.read_text())
                if slot:
                    self.assertIn(f"option key_slot '{slot}'", self.conf.read_text())
                else:
                    self.assertNotIn("key_slot", self.conf.read_text())
                self.assertEqual(stat.S_IMODE(self.conf.stat().st_mode), 0o600)
                self.assertEqual(old.read_bytes(), self.old_key)
                self.capture.unlink()
                self.conf.write_bytes(initial)  # simulate restoring a pre-migration config
                self.run_launch("--migrate-key")
                self.assertIn(f"option key_hex '{self.old_key.hex()}'", self.conf.read_text())

    def test_invalid_inline_slot_or_legacy_is_rejected_without_writing(self):
        (self.legacy / "key").write_bytes(self.old_key)
        for line in ("option key_hex 'malformed'\n", "option key_hex ''\n", "option key_slot '../bad'\n",
                     "option key_slot 'absent'\n"):
            self.config(line)
            before = self.conf.read_bytes()
            self.run_launch(ok=False)
            self.assertEqual(self.conf.read_bytes(), before)
            self.assertFalse(self.capture.exists())
        (self.legacy / "key").write_bytes(b"too short")
        self.config()
        self.run_launch(ok=False)
        self.assertFalse(self.capture.exists())

    def test_failed_commit_cannot_replace_the_committed_config(self):
        (self.legacy / "key").write_bytes(self.old_key)
        self.config()
        before = self.conf.read_bytes()
        self.run_launch("--migrate-key", DROP_COMMIT="1", ok=False)
        self.assertEqual(self.conf.read_bytes(), before)
        self.assertFalse(list(self.d.glob(".streamrelay-migrate.*")))


if __name__ == "__main__":
    unittest.main()
