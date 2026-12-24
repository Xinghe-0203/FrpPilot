# Windows 开机后、登录前启动连接（独立标准账户）

**Shipped in [v1.0.0](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0); independent no-login cold boot remains unverified on both x64 and ARM64.** Native Session 0 demand-start is not a power-cycle test. v0.1.0 did not include this feature.

## 我该选哪一种启动方式？

| 目标 | 选哪一项 | 应看到什么 |
| --- | --- | --- |
| 登录自己的 Windows 账户后打开托盘和管理器 | 「系统启动设置 → 登录后启动」 | 登录时出现托盘。停在 Windows 登录屏幕时，这项不会启动连接。 |
| 开机后无人登录也要运行隧道 | 「系统启动设置 → 开机启动（登录前）」 | **后台管理器**由计划任务启动；桌面窗口不会出现在登录屏幕。需再为每条目标配置开启自动启动。 |

两种方式互斥。不需要无人值守时，选第一项即可。下面的设置只适用于第二项，先在隔离测试机验证，不要为测试断开唯一的远程管理路径。

1. **作为专用标准用户准备连接。** 先使用这个本地标准账户登录一次。打开机器级安装的 FRP Pilot，检查所需核心与配置，手动启动并从另一端确认能访问预期服务。目标配置必须同时处于**已启用**、**自动启动**；「自动启动」不是为 Windows 登记任务。完成后停止测试连接并退出桌面管理器。
2. **由管理员登记。** 在本机管理员 Windows PowerShell（`-NoProfile`）运行下文给出的程序安装目录内登记工具。在 Windows 凭据提示中选择的是**专用标准账户**，不是管理员。程序不会创建账户或修改安全策略。若该账户没有批处理登录权限，或组织策略明确拒绝，请联系管理员或改用登录后启动，勿给整个 Users 组加权。
3. **回到同一个标准账户启用。** 从托盘打开「系统启动设置」，选择「开机启动（登录前）→ 刷新状态」。初次登记后的任务是**禁用**的。展开「启用前：权限与运行说明」，选择「确认并启用开机任务」。核对任务登记、运行状态和最近运行结果，并从另一端再试一次连接。此时证明的是按需启动，不是冷启动。
4. **验证无人登录运行。** 在隔离测试机上按[冷启动验收步骤](windows-cold-boot.md)完全关机，由独立设备见证开机；不要登录 Windows 或连接远程桌面，在外部访问预期服务。仅锁屏、退出账户或在计划任务里点「运行」不能替代这一步。

如果显示任务正在运行但服务不通，先检查这条配置是否**已启用且自动启动**、frpc 核心能否运行、frps 及本地目标服务是否可达；不要把管理器的运行状态当成隧道可用。关闭窗口/退出托盘不会停止已登记的独立后台。如需停止当前连接，用「停止当前后台」；如以后也不需要，按下方恢复说明关闭任务，在安装或升级前确认已移除登记。

## Enrollment details

This design removes the per-user encoded-command elevation flow.
The Windows package is a per-machine install in `C:\Program Files\FRP Pilot`.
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

### v1.0.0 qualification status

- The release build's [Windows x64 job](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51597846854/job/159478999229) and [Windows ARM64 job](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51597846854/job/159478999289) passed scheduled **on-demand** execution in noninteractive Session 0, owner identity, real FRP relay, same-user desktop attachment and task lifecycle checks.
- Neither job exercised an independently observed power-off boot before any user signed in. Both reported `HOSTED_UIA_UNAVAILABLE` for the actual startup-window click sequence. Treat both checks as outstanding, not as a reason to weaken any security policy. See [the isolated acceptance procedure](windows-cold-boot.md).

Sources:
- https://learn.microsoft.com/en-us/windows/win32/taskschd/taskfolder-registertaskdefinition
- https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks
- https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type
- https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-logonuserw

## Upgrade and recovery boundaries

The machine installer does **not** automatically remove old per-user
installations. Before using it, in every account that previously installed
v0.1.0, export a backup, disable login-autostart, stop connections and quit,
then uninstall that per-user application. Preserve its user profile. The new
machine package uses the same per-user profile directory. There are two supported migration paths:

1. **Existing dedicated standard account:** keep the same Windows user profile, export a backup, stop/disable login startup, uninstall old per-user package, install the protected machine package, then review saved profiles in that same account before enrollment.
2. **Daily/admin account to new dedicated standard account:** export a full profile backup while signed into the source account; it may contain FRP tokens, so transfer it privately (never share publicly). Stop all old connections, disable the old login startup and quit. Sign into the dedicated standard user, install the needed official frpc versions, preview/import the backup, and verify imported profiles have new IDs and are disabled with auto-start off. Review server addresses, credentials and local services; explicitly enable each chosen profile and its auto-start only after verifying normal forwarding. Do not share/copy the old private endpoint descriptor, runtime directory, credentials database or instance locks across accounts. Remove the temporary backup after migration.

The native fixture exports a real, synthetic profile from the immutable v0.1.0 binary under the source account, stops that process, transfers only the synthetic backup to the dedicated account, imports it disabled, checks profile equivalence, edits test endpoints and explicitly enables auto-start, then verifies the registered task's real FRP relay. No real user data is involved. The native migration
fixture checks the immutable public v0.1.0 package, actual old/new GUI launch,
uninstall/install, and profile sentinel preservation; it is not a substitute
for backing up real configurations. Do not run old and new managers concurrently.

The installer intentionally refuses any outstanding root-level
`FRP-Pilot-Boot-<SID>` registration, including disabled ones, to avoid replacing
a binary that a task might execute. Normally the owning standard user's desktop
performs verified graceful shutdown and task removal.

If that account has been removed, disabled, or promoted, the administrator
must not delete tasks by wildcard or force-end active tasks. First use read-only
Task Scheduler inspection, e.g. from a trusted administrative PowerShell:

```powershell
$s = New-Object -ComObject Schedule.Service
$s.Connect()
# Replace with the actual known account SID; never use a wildcard.
$t = $s.GetFolder('\').GetTask('FRP-Pilot-Boot-S-1-5-21-...')
$t.Xml
$t.GetSecurityDescriptor(5)
$t.State
$t.GetInstances(0).Count
```

Only after independently verifying **all** of the following may the administrator
disable and, when inactive with zero instances, remove that exact task in the
Windows Task Scheduler GUI:
- Exact root task name and intended account SID (not an arbitrary name or group).
- Source `io.frppilot.desktop.boot.standard.v2`, exact same SID in its
  `FRP Pilot same-user pre-login manager (<SID>)` description, password logon,
  lowest run level; legacy candidate S4U source `io.frppilot.desktop.boot.v1`
  is not automatically adopted.
- Exactly one Exec action to the actual protected machine-installed
  `frp-pilot.exe`, working directory its parent, fixed arguments
  `--desktop-background --bind 127.0.0.1:0 --data-dir "<that user's known service path>"`.
  If its original account/profile path can no longer be established, stop and
  report the conflict instead of guessing.
- One enabled Boot trigger with 15-second delay, IgnoreNew, unlimited execution,
  bounded retry of three attempts one minute apart, demand-start allowed,
  network availability not required, no battery stop policy.
- Protected task DACL permits only SYSTEM, Administrators, the exact user SID;
  trusted owner; no unrelated or unresolved access-control entry.
- Disabled, inactive, zero instances, and no surviving manager/frpc process
  or uncertain storage/session state. Do not force-stop an active manager.

Unknown, mismatched, inaccessible, or active registrations require manual
investigation instead of uninstall bypass. The administrator recovery does not
modify another account's files, group membership or batch-logon policy.
Domain accounts and ordinary administrator accounts remain usable for manual
operation or login-after-startup only; pre-login enrollment is intentionally
limited to the dedicated local standard account.

### Native scheduler descriptor normalization

The disposable dual-architecture inert probe [51496342966](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51496342966) verified that Task Scheduler initially reports a COM descriptor without the protected flag even though the actual task-file ACL is already protected and contains only SYSTEM, Administrators and the exact standard-account SID, each with canonical full access (0x1F01FF), no inherited ACE. The administrative enrollment now checks the actual protected file ACL read-only and full disabled task identity, uses the documented `IRegisteredTask.SetSecurityDescriptor(sddl, TASK_DONT_ADD_PRINCIPAL_ACE)` only on that newly created exact inactive task if its logical descriptor requires canonicalization, and then requires both strict COM descriptor and actual effective file ACL protection. It never writes the backing task file ACL directly. Both broker and standard-user worker use the same strongly typed indexed ACL validator; unknown identities, deny/inherited entries and partial-right mismatches fail closed. The inert probe did **not** execute a scheduled FRP binary; full installed product validation and cold boot are still separate release gates.

Native installer guard tests exercise the exact embedded Scheduler query from an administrative account while a different standard account owns the disabled task. They also invoke the exact copied NSIS uninstaller with the documented `_?=` switch to obtain the **actual uninstaller process** exit code; NSIS normally self-copies, so the original launcher exit alone cannot establish refusal. The tests require unchanged binary hashes, task XML and task security descriptor after rejected reinstall and uninstall. [NSIS exit-code behavior](https://nsis.sourceforge.io/Docs/AppendixD.html).

Hosted product qualification [51499540041](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51499540041) established actual installed Windows x64 success: protected standard-account enrollment, exact cross-account machine guard refusal (2/1/1), source-account migration, explicit manual and scheduled encrypted/compressed TLS TCP relay, Session0/SID, actual GUI attach and graceful stop/restart/remove, right revocation, reinstall/uninstall. Linux x64/ARM64 jobs also succeeded. The corresponding ARM64 job stopped early on a disposable legacy-uninstaller-copy cleanup lock, before its independent scheduled FRP relay; no ARM64 full product or cold-boot acceptance is inferred. The next fixture revision separates cleanup warnings from actual process results and verifies legacy ordinary uninstall by installed-file/profile invariants.


历史候选 e22670ad805472d1348877c6ba66d4b5e6f858a9 [原生验收 51501999395](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395) 四架构全部成功；Windows [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395/job/159162607964) 与 [ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395/job/159162608004) 均通过实际已安装受保护登记工具的 SHA-256 绑定、严格任务 ACL、跨账户机器安装/卸载拒绝且文件/任务不变、v0.1.0 实际源账户导出与专用账户禁用导入再显式启用、Session 0 非交互任务真实官方 FRP TLS/加密/压缩 TCP 回环、实际原生桌面认证接管、关闭/停用/重新启用/启动/移除、临时精确账户权利撤销和原生重装卸载。该次证据是调度器按需启动，不是重启或登录前冷启动，也不是启动设置按钮的实际可访问性点击。最终集成提交须重新验收。

These historical runs did not verify a full power cycle. See the v1.0.0 qualification status above for the released version; an unavailable hosted desktop is not a passing UI test.
