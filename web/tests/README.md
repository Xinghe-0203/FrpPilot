# Browser UI checks

After building the frontend, run `CHROMIUM=/path/to/chromium python tests/browser_desktop.py` for the disposable desktop bridge contract checks: desktop private-session presentation, browser password protection, embedded startup switches, custom window controls and automatic native session recovery. This uses a test bridge and verifies no actual system startup registration.

After `npm ci && npm run build`, run `CHROMIUM=/path/to/chromium python tests/browser_fixture.py` with Python Playwright installed. Contract fixture runs only in memory, tests the reverse-proxy subpath, and never talks to a real FRP host.

For actual API smoke testing, create an isolated disposable FRP Pilot data directory and service bound to loopback, then set `PILOT_URL`, `PILOT_PASSWORD`, `CHROMIUM` and optionally `SCREENSHOT_DIR` before running `python tests/browser_live.py`. This creates and deletes a disposable configuration, captures actual app screenshots, and does not start the proxy. Do not point it at a production service or use personal credentials. It does not establish real forwarding.

For real forwarding and README screenshots, run `FRP_ARCHIVE=/path/to/official-frp_0.72.1_linux_amd64.tar.gz CHROMIUM=/path/to/chromium python tests/browser_forwarding.py` from this directory after building Rust and the web assets. Optional `PILOT_BINARY` and `SCREENSHOT_DIR` override defaults. It validates the official pinned upstream server archive and asks the real Pilot API to download and verify the official client. It creates and cleans up a disposable temporary data directory, authenticates the web UI, sends real traffic entirely within loopback, and captures screenshots of the real counters, status and configuration. No personal credentials are used.

For real multi-server attribution use the same FRP_ARCHIVE, CHROMIUM, PILOT_BINARY and SCREENSHOT_DIR with `python tests/browser_telemetry.py`: two independently authenticated FRPS sources, separate loopback actual traffic, names shared across sources, verified ownership and interval deltas. The test fixture is disposable only.
