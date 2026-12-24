"""Synthetic verifier tests only; do not treat as native Windows evidence."""
import copy
import pathlib
import socket
import threading
import unittest
from cold_boot_verifier import probe, assert_offline, check_report, file_digest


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
            self.assertGreaterEqual(assert_offline("127.0.0.1", srv.getsockname()[1], .6), 3)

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
        report = dict(schema=1, commit="b"*40, arch="x64", installer_sha256=file_digest(asset),
                      nonce=nonce, raw_evidence_sha256="c"*64, guest=guest, phases=[
                          phase("offline", 1, 2, attempts=5),
                          phase("online", 4, 5, verified_bytes=196608),
                          phase("online", 7, 8, verified_bytes=196608)])
        self.assertTrue(check_report(report, "b"*40, asset, "x64"))
        variations = [
            lambda r: r.update(commit="d"*40),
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
                check_report(bad, "b"*40, asset, "x64")


if __name__ == "__main__":
    unittest.main()
