"""Synthetic verifier tests only; do not treat as native Windows evidence."""
import copy
import pathlib
import socket
import threading
import unittest
from unittest.mock import Mock
from cold_boot_verifier import probe, assert_offline, check_report, file_digest, strict_json


class VerifyTests(unittest.TestCase):
    def test_echo(self):
        with socket.socket() as srv:
            srv.bind(("127.0.0.1", 0))
            srv.listen()
            srv.settimeout(10)

            def serve():
                for _ in range(3):
                    with srv.accept()[0] as conn:
                        conn.settimeout(3)
                        size = 0
                        while size < 65536:
                            chunk = conn.recv(4096)
                            if not chunk:
                                return
                            size += len(chunk)
                            conn.sendall(chunk)
            worker = threading.Thread(target=serve, daemon=True)
            worker.start()
            self.assertEqual(probe("127.0.0.1", srv.getsockname()[1], 5, "a"*64), 196608)
            worker.join(3)
            self.assertFalse(worker.is_alive())

    def test_offline_rejects_listener(self):
        with socket.socket() as srv:
            srv.bind(("127.0.0.1", 0))
            srv.listen()
            with self.assertRaisesRegex(ValueError, "accepted"):
                assert_offline("127.0.0.1", srv.getsockname()[1], 1)

    def test_offline_closed(self):
        with socket.socket() as srv:
            srv.bind(("127.0.0.1", 0))
            # Windows may spend the full connection timeout rejecting a bound
            # but non-listening port. Allow three real probes on either OS.
            self.assertGreaterEqual(assert_offline("127.0.0.1", srv.getsockname()[1], 4), 3)

    def test_strict_json(self):
        path = Mock()
        path.stat.return_value.st_size = 40
        for text in ('{"run_id": 123, "run_id": 124}', '{"value": NaN}', '{"value": Infinity}'):
            path.read_text.return_value = text
            with self.assertRaises(ValueError):
                strict_json(path)
        path.stat.return_value.st_size = 999999
        with self.assertRaisesRegex(ValueError, 'too large'):
            strict_json(path)

    def test_malformed_reports_rejected(self):
        # Read-only fixture text; byte-hash validation only. Not an installer.
        asset = pathlib.Path(__file__).resolve()
        nonce = "a"*64
        def phase(kind, start, finish, **kwargs):
            return dict(phase=kind, nonce=nonce, host="127.0.0.1", port=18000,
                        started_ns=start, finished_ns=finish, **kwargs)
        guest = {k: True for k in (
            "cold_power_cycle_observed", "audit_success_enabled", "audit_log_complete",
            "standard_sid_verified", "medium_integrity_verified", "session_zero_verified",
            "boot_trigger_verified", "no_interactive_before_probe", "same_daemon_after_login",
            "other_user_denied", "stop_recovery_uninstall_verified")}
        guest.update(power_on_ns=3, first_interactive_ns=6)
        report = dict(schema=2, qualification_run_id=123, qualification_run_attempt=1, candidate_manifest_sha256="f"*64, commit="b"*40, arch="x64", installer_sha256=file_digest(asset),
                      nonce=nonce, raw_evidence_sha256="c"*64, guest=guest, phases=[
                          phase("offline", 1, 2, attempts=5),
                          phase("online", 4, 5, verified_bytes=196608),
                          phase("online", 7, 8, verified_bytes=196608)])
        # Synthetic epoch units for ordering only; real reports use verifier timestamps.
        kw = dict(run_id=123, run_attempt=1, manifest_sha="f"*64, qualified_ns=1, now_ns=9)
        self.assertTrue(check_report(report, "b"*40, asset, "x64", **kw))
        variations = [
            lambda r: r.update(commit="d"*40),
            lambda r: r.update(qualification_run_id=124),
            lambda r: r.update(qualification_run_attempt=2),
            lambda r: r.update(candidate_manifest_sha256="d"*64),
            lambda r: r.update(qualification_run_id=True),
            lambda r: r.update(installer_sha256="d"*64),
            lambda r: r.update(arch="arm64"),
            lambda r: r["guest"].update(first_interactive_ns=5),
            lambda r: r["guest"].update(audit_log_complete=False),
            lambda r: r["guest"].update(standard_sid_verified=False),
            lambda r: r["phases"][1].update(nonce="e"*64),
            lambda r: r["phases"][2].update(verified_bytes=65536),
            lambda r: r["phases"][0].update(port=0),
        ]
        for mutate in variations:
            bad = copy.deepcopy(report)
            mutate(bad)
            with self.assertRaises(ValueError):
                check_report(bad, "b"*40, asset, "x64", **kw)
        with self.assertRaisesRegex(ValueError, "stale"):
            check_report(report, "b"*40, asset, "x64", **{**kw, "qualified_ns": 2})
        with self.assertRaisesRegex(ValueError, "freshness"):
            check_report(report, "b"*40, asset, "x64", **{**kw, "now_ns": 31*24*60*60*10**9})


if __name__ == "__main__":
    unittest.main()
