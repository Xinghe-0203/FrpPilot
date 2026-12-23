# Native desktop launcher

The Windows and Linux GUI use Tauri 2 and the system WebView, not Electron. The packaged Rust service runs on a dynamically allocated loopback port as the current user. A one-time bootstrap secret is passed only in the child environment and exchanged for an HttpOnly session. The webview cannot invoke native commands or navigate to another origin. Closing the window hides it; choosing Quit from the tray requests graceful service termination. The headless service is a separate deployment, not a second process sharing this data directory.

Package with the daemon binary named `frp-pilot-<host-target>` (add `.exe` on Windows) at `desktop/binaries/`. Run `cargo tauri build --bundles nsis` on Windows or `cargo tauri build --bundles deb` on Linux, from this directory. Use architecture-native runners. GUI testing needs a graphical session and system WebView dependencies. The startup and tray UI are intentionally small, and the real dashboard is served by the same embedded backend as headless mode.

References: [Tauri sidecar](https://v2.tauri.app/develop/sidecar/), [capabilities](https://v2.tauri.app/security/capabilities/), [prerequisites](https://v2.tauri.app/start/prerequisites/). Unsigned installers must not be represented as signed. 

Tray menu “登录后自动启动（当前用户）” registers the native launcher with the OS via Tauri's autostart integration. It is opt-in, reports registration failure, and is **not** privileged pre-login boot startup. Turn it off before uninstalling. `--autostart-test` toggles and restores the actual registration state for isolated native acceptance runners.
If the Linux desktop does not display system tray icons, relaunch the application to reveal its existing window; invoke `frp-pilot-desktop --quit` to request graceful exit from the existing single instance.

For reproducible packaging, install the exact native Tauri CLI using `npm ci --ignore-scripts` in this directory, then `npm run build:windows` or `npm run build:linux`. The lockfile includes all supported CLI architectures. CI uses Rust 1.100.1 and the locked dependencies rather than recompiling a moving CLI on every runner.
