"""Test the notice generator without accessing the network or Cargo's cache."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

script = Path(__file__).resolve().parents[1] / "scripts/collect-licenses.py"
spec = importlib.util.spec_from_file_location("collect_licenses", script)
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)


class NoticesTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)

    def crate(self, name, texts=None, license_file=None):
        folder = self.folder / name
        folder.mkdir()
        for rel, body in (texts or {}).items():
            path = folder / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body, encoding="utf-8")
        return dict(id=name, name=name, version="1.0", license="MIT",
                    license_file=license_file, manifest_path=str(folder / "Cargo.toml"))

    def render(self, *crates):
        graph = dict(root="parent", nodes=[dict(id="parent")] + [dict(id=c["id"]) for c in crates])
        return notices.render(dict(resolve=graph, packages=crates), notices.DEFAULT_TARGET)

    def test_nested_notices_are_indexed_and_deduplicated(self):
        a = self.crate("rust-crate", {"LICENSE": "Common license", "src/native/NOTICE": "Native notice"})
        b = self.crate("build-crate", {"actual-terms.md": "Common license"}, license_file="actual-terms.md")
        result = self.render(a, b)
        self.assertEqual(result, self.render(b, a))
        self.assertIn("2 packages; 2 distinct notices", result)
        self.assertIn("src/native/NOTICE", result)
        self.assertIn("actual-terms.md", result)
        self.assertEqual(result.count("Common license"), 1)
        self.assertNotIn(str(self.folder), result)

    def test_missing_dependency_notice_fails_closed(self):
        with self.assertRaisesRegex(ValueError, "No license"):
            self.render(self.crate("missing-notice"))

    def test_paths_cannot_escape_the_cache(self):
        crate = self.crate("outside-notice")
        outside = self.folder / "test-license.txt"
        outside.write_text("Should not be bundled", encoding="utf-8")
        (self.folder / crate["name"] / "LICENSE").symlink_to(outside)
        with self.assertRaisesRegex(ValueError, "escapes"):
            self.render(crate)


if __name__ == "__main__":
    unittest.main()
