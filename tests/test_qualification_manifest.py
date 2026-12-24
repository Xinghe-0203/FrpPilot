"""Read-only fixture assertions for qualification manifest provenance."""
import importlib.util
import pathlib
import unittest

SPEC = importlib.util.spec_from_file_location(
    "qualification_manifest", pathlib.Path(__file__).resolve().parents[1] / "packaging" / "qualification_manifest.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


class Alias:
    """Expose this test's bytes under candidate filenames without writes."""
    def __init__(self, name, source):
        self.name, self.source = name, source
    def lstat(self):
        return self.source.lstat()
    def open(self, mode):
        return self.source.open(mode)


class Directory:
    def __init__(self, paths):
        self.paths = paths
    def iterdir(self):
        return iter(self.paths)


class ManifestTests(unittest.TestCase):
    def setUp(self):
        self.src = pathlib.Path(__file__).resolve()
        self.paths = [Alias(n, self.src) for n in M.expected_names()]
        self.kw = dict(commit="a"*40, run_id=42, run_attempt=2, event="push",
                       ref="refs/heads/main", generated_ns=123)
    def test_exact_six(self):
        m = M.build_manifest(Directory(self.paths), **self.kw)
        self.assertEqual(m["assets"].keys(), M.expected_names())
        self.assertEqual(len(set(m["assets"].values())), 1)
        self.assertEqual(m["commit"], "a"*40)
        self.assertEqual(m["run_attempt"], 2)
    def test_missing_extra(self):
        for paths in (self.paths[:-1], self.paths + [Alias("unexpected", self.src)]):
            with self.assertRaises(ValueError):
                M.build_manifest(Directory(paths), **self.kw)
    def test_wrong_provenance(self):
        for key, value in (("commit", "bad"), ("run_id", True), ("run_attempt", 0),
                           ("event", "pull_request"), ("ref", "refs/tags/v1.0.0"), ("generated_ns", 0)):
            with self.assertRaises(ValueError):
                M.build_manifest(Directory(self.paths), **{**self.kw, key: value})


if __name__ == "__main__":
    unittest.main()
