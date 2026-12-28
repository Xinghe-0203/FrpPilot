"""Isolated fixture assertions for qualification manifest provenance."""
import importlib.util
import pathlib
import tempfile
import unittest
from unittest.mock import patch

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
    def test_six_platform_packages_and_one_repair_tool(self):
        m = M.build_manifest(Directory(self.paths), **self.kw)
        self.assertEqual(m["assets"].keys(), M.expected_names())
        self.assertEqual(len(m["assets"]), 7)
        self.assertIn("FRP-Pilot-Repair.exe", m["assets"])
        self.assertEqual(len(set(m["assets"].values())), 1)
        self.assertEqual(m["commit"], "a"*40)
        self.assertEqual(m["run_attempt"], 2)
    def test_repair_must_come_from_windows_x64_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            source, destination = root / "input", root / "output"
            for arch in ("x64", "arm64"):
                windows, linux = source / f"windows-{arch}", source / f"linux-{arch}"
                windows.mkdir(parents=True)
                linux.mkdir()
                (windows / f"FRP-Pilot-windows-{arch}.exe").write_bytes(b"windows")
                (linux / f"FRP-Pilot-linux-{arch}.deb").write_bytes(b"desktop")
                (linux / f"FRP-Pilot-web-linux-{arch}.tar.gz").write_bytes(b"server")
            with self.assertRaises(ValueError):
                M.collect_inputs(source, destination)
            repair = "FRP-Pilot-Repair.exe"
            misplaced = source / "windows-arm64" / repair
            misplaced.write_bytes(b"repair")
            with self.assertRaises(ValueError):
                M.collect_inputs(source, destination)
            misplaced.rename(source / "windows-x64" / repair)
            M.collect_inputs(source, destination)
            self.assertEqual((destination / repair).read_bytes(), b"repair")
            self.assertEqual({p.name for p in destination.iterdir()}, M.expected_names())

    def test_replacement_during_hashing_is_rejected(self):
        asset = self.paths[0]
        other = pathlib.Path(M.__file__)
        with patch.object(asset, "lstat", side_effect=[asset.lstat(), other.lstat()]):
            with self.assertRaisesRegex(ValueError, "asset changed during hashing"):
                M.build_manifest(Directory(self.paths), **self.kw)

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
