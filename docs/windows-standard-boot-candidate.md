# Dedicated standard account Windows boot enrollment (candidate)

**Not qualified or released.** Existing v0.1.0 does not implement this feature.
This branch deliberately removes the per-user encoded-command elevation flow.
The Windows package candidate is a per-machine install in `C:\Program Files\FRP Pilot`.
The owner of a boot task is a dedicated standard local user; it is also the
desktop operator. Different-user dashboard management is not supported.

Before enrollment, sign into that local standard account once to initialize
its ordinary local profile, then close its desktop manager. Use the
machine-installed enrollment utility from a native **administrator** Windows
PowerShell session started with -NoProfile, not an untrusted downloaded copy:

```powershell
& "$([Environment]::GetFolderPath('ProgramFiles'))\FRP Pilot\boot-enrollment.ps1"
```

The utility asks for the selected account's Windows credential using
Get-Credential. It verifies the actual token is the local account and does not
have a split/admin token, then registers a disabled boot task. Windows Task
Scheduler receives the password for TASK_LOGON_PASSWORD credential storage.
The application does not store it or put it in command line arguments,
environment, files or logs; an unavoidable transient managed string is used
at the COM boundary. A password change may require removal and re-enrollment.
No account is created or group/policy changed by this utility. The administrator
must ensure this exact account has the Windows “Log on as a batch job” user
right, with no applicable “Deny log on as a batch job” policy. Hosted native
probes returned Win32 1385 / NTSTATUS 0xc000015b when that right was absent.
Do not broaden rights to the Users group or override organizational policy.

Sign into the same standard user and enable via Startup Settings. The GUI
stops its authenticated interactive manager, then enables/starts the one
known task. The daemon independently verifies its identity/owner, and the
same-user GUI continues to attach via its private HMAC endpoint. Do not use
another account to access the private endpoint. Stop/remove the task through
that GUI before upgrade/uninstall; the installer rejects all outstanding
FRP Pilot boot registrations. Old candidate S4U tasks are not accepted or
overwritten by this implementation. Redirected user profiles and arbitrary
install paths are intentionally unsupported.

Acceptance outstanding:
* Native Windows x64 and ARM64: actual standard-account credential prompt,
  installed path ownership and action, disabled registration, GUI handoff,
  Session0 medium token, external FRPS echo, stop/rollback, installer
  re-run and uninstall.
* Reject admin/split-token, wrong credentials, cross-account reads,
  conflicting task (including old S4U), modified or user-writable install
  path, symlinks/reparse points, concurrent or active task removal.
* Isolated cold boot verified by independent outside-guest FRPS/client before
  any interactive login. Hosted demand start does not establish cold boot.

Sources:
- https://learn.microsoft.com/en-us/windows/win32/taskschd/taskfolder-registertaskdefinition
- https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks
- https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type
- https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-logonuserw
