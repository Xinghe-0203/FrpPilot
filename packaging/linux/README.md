# Linux Web service

Use the native archive for your architecture. Verify the published SHA256SUMS, extract into a private directory, and run `./install-web.sh` as the intended non-root user. Enable the service via `systemctl --user enable --now frp-pilot.service`; access on the host via http://127.0.0.1:8765. For a remote host, use a local SSH tunnel (`ssh -L 8765:127.0.0.1:8765 your-host`) rather than opening an unauthenticated port. Application authentication is required. Do not expose the management service directly to the public Internet.

Use `systemctl --user status frp-pilot.service`, `systemctl --user stop frp-pilot.service` and `journalctl --user -u frp-pilot.service`. The service is per-user, starts at user login, and normally stops on the last logout; a system administrator may deliberately enable lingering for boot startup. Uninstallation intentionally preserves the state directory. Before reinstalling, stop the service. This installation is separate from the native desktop installation.

The FRP binary is not included in the archive. The manager downloads upstream FRP on first run, subject to its verification requirements and network availability.

Reference: [systemd.exec](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html), [systemd.service](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html).

On a fresh install the initial login credential is available in the private state directory's `initial-admin-password.txt`. Read it as the installing user, then change the password in the application.
