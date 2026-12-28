# Native desktop launcher

Windows and Linux share the FRP management service and React views, with separate native integration. Tauri 2 uses the operating system WebView. The daemon binds a random loopback port. A one-use secret and private inherited pipe establish and recover the native session. Browser password sessions remain separate. Closing the main window or choosing Quit shuts down the desktop and its interactive daemon. Use Hide to tray to keep connections running. A Windows Task Scheduler-owned background daemon remains alive until explicitly stopped.

## Platform adapters

- Windows: current-user HKCU login registration, low-privilege pre-login Task Scheduler backend, protected enrollment helper, integrated custom titlebar.
- Linux desktop: XDG autostart through the desktop session, native window decorations and tray integration.
- Linux server and fnOS: separate service/package lifecycles. They do not load desktop window or startup integration.

`tauri.conf.json` contains shared identity and resources. `tauri.windows.conf.json` and `tauri.linux.conf.json` provide platform bundle settings. Build on native x64/ARM64 hosts; Linux desktop packages require GTK3 and WebKitGTK 4.1. The Windows build requires WebView2 at runtime and Microsoft C++ Build Tools plus Windows SDK for development.

## Integrated desktop controls

Startup settings are part of the main React interface. The host provides a narrow bridge for startup status/actions and native window controls; it accepts only known operations from the exact managed main WebView origin. It does not expose a general shell, arbitrary file access or commands to external pages. App links and downloads continue to use origin/path filters and authenticated local endpoints.

Only native bootstrap sessions receive `desktop_session: true`. The desktop hides server password/lock controls and renews an expired session through the host; opening the same URL in a browser does not grant native permissions or bypass password authentication. The service still enforces sessions, same-origin policy and CSRF checks.

Normal startup keeps the transitional window hidden and reveals the ready main interface. `--tray-only` starts without a visible window. Startup diagnostics persist without configuration contents or secrets. Backend failure enters the trusted recovery path instead of silently starting another manager against the same data directory.

## Windows startup

Login autostart writes only the current user's Run entry and honors Windows StartupApproved state. An explicit restore can recreate a missing Run entry under the original name. Enable it in Windows Startup Apps, refresh the status, then switch away from any active boot registration. The per-profile startup policy uses a separate revision-checked update without restarting frpc. Use `--autostart-test` only in isolated acceptance environments because it changes and restores the real registration.

Pre-login startup uses a lowest-privilege PASSWORD BootTrigger under the same account. The first registration invokes only the fixed, protected Program Files enrollment helper through UAC, and Windows verifies/stores the account credential. Standard users and UAC administrators with a non-elevated limited token are supported; elevated tokens, enabled administrator-group tokens, built-in identities and non-medium integrity remain rejected. No backend or frpc runs as SYSTEM. An account password is required; a Windows Hello PIN is insufficient.

Registration status, on-demand execution and cold-boot acceptance are separate facts. Verify an actual reboot and forwarding before any interactive login on each target system. Installer guards require outstanding tasks to be removed before replacing the managed binaries. Existing dedicated standard-account deployments remain supported.

## Building

From the repository root use the explicit native distribution profiles:

```sh
python packaging/build.py windows-desktop --check
python packaging/build.py windows-desktop --frp-archive /absolute/path/to/official-native-frp.zip
python packaging/build.py linux-desktop --frp-archive /absolute/path/to/official-native-frp.tar.gz
```

For manual development, build `web`, build the bundled daemon, run `python packaging/prepare.py -`, then `npm ci --ignore-scripts` and `npm run build:windows` or `npm run build:linux` here. Use the locked dependencies. The official FRP archive must match the native target and fixed checksum. Do not describe unsigned installers as signed or local smoke tests as cold-boot evidence.

References: [Tauri sidecar](https://v2.tauri.app/develop/sidecar/), [window customization](https://v2.tauri.app/learn/window-customization/), [Task logon types](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type), [installation and startup](../docs/install.md).
