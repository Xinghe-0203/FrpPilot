"""Release origin and complete-manifest checks; no GitHub mutation or network."""
import hashlib
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "packaging"))
SPEC = importlib.util.spec_from_file_location("release_candidate", ROOT / "packaging/release_candidate.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


class ReleaseCandidateTests(unittest.TestCase):
    def setUp(self):
        self.sha = "a" * 40
        self.run = {"id": 42, "run_number": 3, "run_attempt": 2, "head_sha": self.sha,
                    "head_branch": "main", "event": "push", "status": "completed", "conclusion": "success",
                    "path": ".github/workflows/build.yml", "repository": {"full_name": M.REPOSITORY},
                    "head_repository": {"full_name": M.REPOSITORY}}

    def test_only_successful_exact_repository_main_push_is_accepted(self):
        self.assertEqual(M.validate_run(self.run, self.sha, "build.yml"), {"id": 42, "attempt": 2})
        for key, value in (("event", "pull_request"), ("event", "workflow_dispatch"), ("head_branch", "other"),
                           ("head_sha", "b" * 40), ("conclusion", "failure"), ("status", "in_progress"),
                           ("path", ".github/workflows/unrelated.yml"), ("head_repository", {"full_name": "fork/FrpPilot"})):
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                M.validate_run({**self.run, key: value}, self.sha, "build.yml")
        with self.assertRaises(ValueError):
            M.select_run([self.run, {**self.run, "id": 43, "run_number": 4, "conclusion": "failure"}], self.sha, "build.yml")

    def test_artifact_provenance_and_archive_members_are_strict(self):
        artifact = {"id": 8, "name": "qualified-windows-x64", "expired": False, "digest": "sha256:" + "a" * 64,
                    "workflow_run": {"id": 42, "head_sha": self.sha, "head_branch": "main"}}
        M.validate_artifact(artifact, name=artifact["name"], sha=self.sha, run_id=42)
        for invalid in ({**artifact, "expired": True}, {**artifact, "digest": None},
                        {**artifact, "workflow_run": {**artifact["workflow_run"], "id": 99}}):
            with self.assertRaises(ValueError):
                M.validate_artifact(invalid, name=artifact["name"], sha=self.sha, run_id=42)
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            archive = directory / "input.zip"
            with zipfile.ZipFile(archive, "w") as z:
                z.writestr("../FRP-Pilot-windows-x64.exe", b"not executable")
            with self.assertRaises(ValueError):
                M.unpack_exact(archive, directory / "output", {"FRP-Pilot-windows-x64.exe"})

    def candidate(self, directory):
        hashes = {}
        for name in M.expected_names():
            data = ("isolated release bytes " + name).encode()
            (directory / name).write_bytes(data)
            hashes[name] = hashlib.sha256(data).hexdigest()
        manifest = {"schema": 1, "commit": self.sha, "run_id": 42, "run_attempt": 2,
                    "event": "push", "ref": "refs/heads/main", "generated_ns": 1, "assets": hashes}
        (directory / "candidate-manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        (directory / "SHA256SUMS").write_bytes("".join(f"{value}  {name}\n" for name, value in sorted(hashes.items())).encode())
        return manifest

    def test_candidate_checks_every_asset_and_binds_run_attempt(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            manifest = self.candidate(directory)
            hashes = M.verify_candidate(directory, sha=self.sha, native={"id": 42, "attempt": 2})
            self.assertEqual(hashes.keys(), M.expected_names() | M.METADATA)
            with self.assertRaises(ValueError):
                M.verify_candidate(directory, sha=self.sha, native={"id": 42, "attempt": 3})
            asset = directory / "FRP-Pilot-Repair.exe"
            self.assertEqual(hashes[asset.name], M.digest(asset))
            original = asset.read_bytes()
            asset.write_bytes(b"modified")
            with self.assertRaises(ValueError):
                M.verify_candidate(directory, sha=self.sha, native={"id": 42, "attempt": 2})
            asset.write_bytes(original)
            manifest["assets"].pop(asset.name)
            (directory / "candidate-manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(ValueError):
                M.verify_candidate(directory, sha=self.sha, native={"id": 42, "attempt": 2})

    def test_publish_handoff_digest_and_prerelease_boundary(self):
        with tempfile.TemporaryDirectory() as temporary, patch.dict(M.os.environ, {"GITHUB_RUN_ID": "123"}):
            directory = Path(temporary)
            self.candidate(directory)
            files = M.verify_candidate(directory, sha=self.sha, native={"id": 42, "attempt": 2})
            record = {"schema": 1, "repository": M.REPOSITORY, "commit": self.sha, "version": "1.0.1",
                      "publication_run_id": 123, "prerelease": True, "windows_cold_boot_independently_verified": False,
                      "files": files, "qualification": {"native": {"id": 42, "attempt": 2}, "audit": {"id": 43, "attempt": 1}}}
            path = directory / M.PROVENANCE
            path.write_text(json.dumps(record), encoding="utf-8")
            expected = M.digest(path)
            M.verify_bundle(directory, sha=self.sha, version="1.0.1", provenance_hash=expected)
            record["windows_cold_boot_independently_verified"] = True
            path.write_text(json.dumps(record), encoding="utf-8")
            with self.assertRaises(ValueError):
                M.verify_bundle(directory, sha=self.sha, version="1.0.1", provenance_hash=expected)
            with self.assertRaises(ValueError):
                M.verify_bundle(directory, sha=self.sha, version="1.0.1", provenance_hash=M.digest(path))


if __name__ == "__main__":
    unittest.main()
