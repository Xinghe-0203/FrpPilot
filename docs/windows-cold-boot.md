# Windows pre-login cold-boot acceptance (isolated test only)

> **隔离测试方案**　本文供维护者在专用测试环境执行。日常配置请参阅[启动指南](install.md#windows-开机启动登录前)。[正式版验收记录](verification.md#v107-正式版)区分了计划任务按需启动与实际冷启动。

This test complements the native demand-start Session 0 gate; it is not a
replacement. A registered task, task XML, Session 0 launched manually, a
successful probe without a known power cycle, and a sign-in-screen screenshot
are **not** sufficient proof of login-before-boot behavior.

## Preconditions

- Independently controlled, disposable, licensed/evaluation Windows x64 and
  Windows ARM64 VMs; snapshot and test network only. No production host, no
  application or infrastructure credentials, no public-facing ports. Do not
  alter UAC, user rights assignment, batch login policy or security controls to
  manufacture a pass. No access to user devices is implied by this plan.
- Exact candidate commit and exact installer for each architecture; verify and
  record installer SHA-256. Use the product entry point (install and explicitly
  configure the dedicated **standard** account with its intended enrollment).
  No task running as a privileged administrator or system service.
- Independent verifier host and official FRPS on isolated network. Run a
  test-only echo listener on that verifier network, with the dedicated guest's
  FRPC forwarding to the listener. Bind remote forwarded port only to isolated
  verifier network (or loopback on FRPS/verifier when co-located). Unique random
  FRPS token, distinct remote port per run; do not record secrets. Network ACL
  permits the test guest only as FRPS client; no stale/competing clients.
- Guest audit success (Logon and Security State Change), Task Scheduler
  operational logs available before testing; verify audit policy and logs
  already available. Do not treat absence of log records as proof when logging
  is disabled, truncated, missing or unavailable. Do not weaken policies.
  The authorized VM operator records actual power actions, verifies logs and
  signs the final evidence. Use same external verifier clock for phase actions;
  synchronize guest and verifier UTC and record clock error bounds.

## Procedure, each architecture

1. Install, configure using the actual desktop path. From the same dedicated standard user's actual preferences UI (open via tray or the installed executable `--startup-settings`), verify the consent expansion, Enable, Stop, Start, and Remove buttons each change the expected actual task state and real relay; never substitute direct scheduler calls or simulated events for this UI check. If a hosted runner reports `HOSTED_UIA_UNAVAILABLE`, require an observed interactive isolated session for this sequence. Re-enroll and seed a unique FRPC
   auto-start profile with test plaintext echo only over TLS and optional
   compression/encryption from a verified frpc executable. Test task identity,
   limited token, desktop attach, private configuration and independent
   authenticated stop/restore. Run native Session 0 gate first. Test another
   standard local user cannot control the daemon or read credentials. Record
   binary/task identity and guest SID using redaction, never public data dumps.
2. Close desktop, fully power off the VM through hypervisor (not Windows Fast
   Startup, sleep, suspend or saved state). Confirm off independently. Restart
   disposable FRPS to clear old registration. Generate a fresh random verifier
   nonce, for example `python -c "import secrets; print(secrets.token_hex(32))"`.
   Keep same nonce across all three probe phases:
   ```sh
   python tests/cold_boot_verifier.py probe offline --host 127.0.0.1 --port PORT --nonce NONCE --seconds 10 > offline.json
   ```
   Failed TCP on its own is not a power-state proof; verify hypervisor and
   confirm FRPS is healthy and accessible separately. Offline probe fails if
   forwarded port unexpectedly accepts connections.
3. Power on VM without logging in; do not connect RDP, use credentialed guest
   agent, run a guest command, or schedule an extra startup facilitator.
   Capture verifier-clock power-on time. Independently observe firmware/boot
   and VM console sign-in screen without credentials. Test online before
   sending any interactive login input:
   ```sh
   python tests/cold_boot_verifier.py probe online --host 127.0.0.1 --port PORT --nonce NONCE --seconds 180 > prelogin.json
   ```
   Requires 3 real 65536-byte randomized echoes over the real FRPC path; short
   reads are handled, incorrect echo fails. Record FRPS registration, exact
   architecture/installer, observed boot trigger and process provenance; do
   not use a fake fixture in place of real product FRPC.
4. Only after the successful probe, log into the intended desktop. Obtain
   Windows boot evidence (Security event 4608 where available; System startup
   evidence and TaskScheduler Operational for the exact task and execution).
   Inspect Security 4624 records from boot to first successful external probe
   plus uncertainty window: human interactive/remote-interactive/cached logon
   types 2/10/11/12 and unlock 7/13 must not occur; identify and document
   OS-generated virtual/system identities by actual SID, do not omit human
   logons by account name. Batch logon type 4 is expected for this task.
   Verify guest startup and task execution timestamps, actual standard
   non-admin medium token, Session 0 child and parent, exact installed
   executable and configured SID. If logs are ambiguous, fail the test.
   Compare daemon PID **and creation time**, boot instance, and active frpc
   PID before/after desktop attach; authenticated desktop should attach same
   daemon without new data plane. Then run same online command again, saving
   `postlogin.json`. Repeat after induced network outage and successful
   reconnect; verify controlled stop removes forwarding; check reinstall,
   uninstall, failure rollback, no orphaned task/process/data deletion.
5. Save raw evidence on the verifier privately, including power state records,
   logs, actual product outputs and timings. Hash a fixed evidence archive,
   retain it for independent review; no passwords, tokens, private user
   details, host endpoints or full Security event data in public repo or
   Actions artifacts. Make a redacted report with schema 2, commit/arch, qualification_run_id, qualification_run_attempt, candidate_manifest_sha256,
   installer_sha256, nonce, phases [offline.json content, prelogin.json
   content, postlogin.json content], raw_evidence_sha256. `guest` object:
   booleans cold_power_cycle_observed, audit_success_enabled,
   audit_log_complete, standard_sid_verified, medium_integrity_verified,
   session_zero_verified, boot_trigger_verified, no_interactive_before_probe,
   same_daemon_after_login, other_user_denied,
   stop_recovery_uninstall_verified (all only true after review); integer
   power_on_ns (external verifier clock) and first_interactive_ns (external
   verifier operator observes input/guest audit confirms no earlier logon).
   Sign the final report with an externally managed QA reviewer key. Sign
   only after actual reviewed evidence, never sign synthetic/demo report.
   Schema/ordering and package-byte validation:
   ```sh
   python tests/cold_boot_verifier.py validate --report report-x64.json --commit FULL_COMMIT --arch x64 --installer EXACT_INSTALLER --manifest candidate-manifest.json --run-id RUN_ID --run-attempt RUN_ATTEMPT
   openssl dgst -sha256 -verify TRUSTED_REVIEWER_PUBLIC_KEY -signature report-x64.sig report-x64.json
   ```
   ARM64 requires its own fresh VM, nonce, installer digest, reports and
   signature. Script validation alone does not prove VM power state, audit
   completeness or trust; signed report is an operator attestation.

## Release gate integration

Current native workflow's Windows fixtures are on-demand tests only. This branch removes every release-writing job/token and rejects the legacy publish_release dispatch and tag-triggered qualification in preflight. Candidate artifacts are assembled only after both native and independent same-commit security audit gates on main, with explicit architecture-specific downloads, six exact file names, candidate-manifest.json, SHA256SUMS, exact full commit, run ID, attempt, and generation time. No trusted signer is provisioned; no workflow can promote these candidate bytes. The verifier rejects stale/prequalification evidence, wrong commit, run, attempt, manifest digest or architecture, duplicated JSON keys and malformed reports. Candidate run/attempt and manifest must be independently obtained from GitHub's exact successful run and artifact, not from the evidence author. Before
v1.0.0 promotion, require actual isolated cold boot on **both architectures**
in addition to green native + security runs for same commit. Recommended
workflow integration: create candidate artifacts once without publishing;
download those exact artifact bytes; record SHA-256 and test the candidate
installer bytes; gate immutable release promotion on both reviewed report
signatures, same full commit, architecture, exact installer SHA and raw
evidence hashes, plus the existing security and native workflow results.
Publish the same tested artifacts, not newly rebuilt bytes. Retain an
external QA public key whose fingerprint is approved by release maintainer
(e.g. separate protected environment). Absence of trusted key, evidence,
signature, guest environment or exact artifact must block publishing.
GitHub Actions environment/approval may provide an additional review
checkpoint but approval or manual input is not a substitute for evidence.

This repository does not yet provision such a trusted release environment
or VM. Existing GitHub hosted runner VM lifecycle (new instance per job) and
unsupported nested virtualization are not sufficient to establish persistent
power-off/reboot and verify externally. An available cloud Linux machine
without KVM and Windows guest images cannot prove these gates. Do not publish
or claim full cold boot based on the JSON verifier smoke test alone.

References: [GitHub hosted runners](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners),
[Windows 4624 logon types](https://learn.microsoft.com/en-us/windows/security/threat-protection/auditing/event-4624),
[Windows audit logon](https://learn.microsoft.com/en-us/windows/security/threat-protection/auditing/audit-logon),
[Task Scheduler security context](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks).

The hold applies to this workflow revision and cannot override historical workflow definitions at older tags/commits or a maintainer manually creating a release. Protect release refs and permissions at GitHub repository level before any eventual promotion. No repository permission rules were changed by this branch.
