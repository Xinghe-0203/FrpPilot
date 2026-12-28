; Machine-install guard. Enumerate all FRP Pilot boot tasks with the installer token.
; Every registration must be explicitly removed in its owning standard-user desktop.
!define FRP_BOOT_GUARD "dAByAHkAewAkAHMAPQBOAGUAdwAtAE8AYgBqAGUAYwB0ACAALQBDAG8AbQBPAGIAagBlAGMAdAAgAFMAYwBoAGUAZAB1AGwAZQAuAFMAZQByAHYAaQBjAGUAOwAkAHMALgBDAG8AbgBuAGUAYwB0ACgAKQA7ACQAdABzAD0AJABzAC4ARwBlAHQARgBvAGwAZABlAHIAKAAnAFwAJwApAC4ARwBlAHQAVABhAHMAawBzACgAMQApADsAZgBvAHIAKAAkAGkAPQAxADsAJABpACAALQBsAGUAIAAkAHQAcwAuAEMAbwB1AG4AdAA7ACQAaQArACsAKQB7AGkAZgAoACQAdABzAC4ASQB0AGUAbQAoACQAaQApAC4ATgBhAG0AZQAgAC0AbABpAGsAZQAgACcARgBSAFAALQBQAGkAbABvAHQALQBCAG8AbwB0AC0AKgAnACkAewBlAHgAaQB0ACAAMgB9AH0AOwBlAHgAaQB0ACAAMAB9AGMAYQB0AGMAaAB7AGUAeABpAHQAIAAzAH0A"

!macro FRP_CHECK_BOOT_TASKS phase operation
  Push $0
  StrCpy $0 3
  ClearErrors
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand ${FRP_BOOT_GUARD}' $0
  IfErrors 0 +2
  StrCpy $0 3
  StrCmp $0 0 frp_${phase}_ok
  StrCmp $0 2 frp_${phase}_registered
  MessageBox MB_OK|MB_ICONSTOP "无法检查 Windows 计划任务，已停止${operation}。请确认 Windows PowerShell 可用、任务计划程序服务正在运行且有权限读取任务后再试。" /SD IDOK
  Goto frp_${phase}_blocked
frp_${phase}_registered:
  MessageBox MB_OK|MB_ICONEXCLAMATION "仍有 FRP Pilot 登录前任务，已停止${operation}。仅停用任务无法解除拦截。$\r$\n$\r$\n请使用登记账户，在“设置 / 关于 → 常规 → 启动与后台运行”中选择“移除开机任务”，再退出程序。$\r$\n$\r$\n若程序文件已丢失，请用原账户普通双击发行版中的 FRP-Pilot-Repair.exe。多个账户需分别处理。无需删除数据目录。" /SD IDOK
frp_${phase}_blocked:
  SetErrorLevel 1
  Quit
frp_${phase}_ok:
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro FRP_CHECK_BOOT_TASKS preinstall "安装或升级"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro FRP_CHECK_BOOT_TASKS preuninstall "卸载"
!macroend
