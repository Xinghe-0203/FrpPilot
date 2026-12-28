"""Exercise distribution boundaries and the actual portable service archive."""
import hashlib
import importlib.util
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("pilot_packaging", ROOT / "packaging/build.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)


class PlatformPackagingTests(unittest.TestCase):
    def test_only_windows_x64_builds_and_hashes_the_repair_tool(self):
        for profile in build.PROFILES:
            for arch in ("x64", "arm64"):
                with self.subTest(profile=profile, arch=arch), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    primary = root / "package"
                    primary.write_bytes(b"primary")
                    repair = root / "FRP-Pilot-Repair.exe"
                    (root / "unrelated.exe").write_bytes(b"stale")
                    outputs = [primary]
                    with patch("builtins.print"), patch.object(build, "run", side_effect=lambda *args, **kw: repair.write_bytes(b"tool")) as run:
                        build.finalize_package(profile, arch, primary, {})
                    if (profile, arch) == ("windows-desktop", "x64"):
                        run.assert_called_once_with([sys.executable, "packaging/windows/build_repair.py", str(root)], env={})
                        outputs.append(repair)
                    else:
                        run.assert_not_called()
                    sums = "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in sorted(outputs))
                    self.assertEqual((root / "SHA256SUMS").read_bytes(), sums.encode())

    def test_server_archive_has_executable_service_tools_without_desktop_dependencies(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "test-daemon"
            binary.write_bytes(b"isolated package fixture")
            result = root / "service.tar.gz"
            build.server_archive(binary, result)
            with tarfile.open(result) as archive:
                self.assertEqual(set(archive.getnames()), {
                    "frp-pilot", "install-web.sh", "uninstall-web.sh", "frp-pilot.service", "README.md", "FRP-LICENSE.txt"
                })
                for name in ("frp-pilot", "install-web.sh", "uninstall-web.sh"):
                    self.assertEqual(archive.getmember(name).mode, 0o755)
                self.assertEqual(archive.extractfile("frp-pilot").read(), binary.read_bytes())
                self.assertIn(b"systemctl --user", archive.extractfile("install-web.sh").read())
                self.assertIn(b"127.0.0.1:8765", archive.extractfile("frp-pilot.service").read())

    def test_foreign_platform_fails_before_building_or_writing_output(self):
        import platform
        profile = "linux-desktop" if platform.system() == "Windows" else "windows-desktop"
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "must-not-exist"
            result = subprocess.run([sys.executable, str(ROOT / "packaging/build.py"), profile, "--check", "--output", str(output)], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("must be built on", result.stderr)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
