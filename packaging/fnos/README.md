# fnOS packaging (requires NAS acceptance)

The package uses the fnOS unified gateway at `/app/frppilot/`, non-root package user, and `TRIM_APPDEST/app.sock`. No TCP management port, no privileged host changes, no upstream FRP executable embedded. State is stored in `TRIM_PKGVAR/pilot`, including downloaded FRP versions. The web service requires its own login; it does not trust arbitrary identity headers. Require fnOS 1.2.0401+ conservatively based on the official developer template. Socket mode remains owner-only until the real gateway service identity has been verified; do not grant world access to make a test pass.

Build an unsigned test FPK with verified official `fnpack`: `./build.sh /path/to/native/frp-pilot x86 0.1.0 ./artifacts` (use arm for native aarch64). Use an isolated compatible NAS. Verify installer, login and gateway identity, prefix handling, restart, forwarding, upgrade with retained state, failure handling, uninstall and package signature before claiming stable distribution. Until then this template is not an accepted fnOS release.

Official sources: [developer portal](https://developer.fnnas.com/), [FNOSP package templates and references](https://github.com/FNOSP/fnos-developer-skill). No code from the old application is used.

Use the HTTPS NAS management origin; the application sets its own Secure cookie scoped to `/app/frppilot/`. A NAS administrator must retrieve the one-time credential from the package's private `var/pilot/initial-admin-password.txt` using their existing authorized local administration access, then change it after signing in. Do not expose the credential in a package log or bypass app login via gateway headers.
