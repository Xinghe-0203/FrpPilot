; Read-only machine-wide guard retained for the dedicated cross-account tests.
!define FRP_BOOT_GUARD "dAByAHkAewAkAHMAPQBOAGUAdwAtAE8AYgBqAGUAYwB0ACAALQBDAG8AbQBPAGIAagBlAGMAdAAgAFMAYwBoAGUAZAB1AGwAZQAuAFMAZQByAHYAaQBjAGUAOwAkAHMALgBDAG8AbgBuAGUAYwB0ACgAKQA7ACQAdABzAD0AJABzAC4ARwBlAHQARgBvAGwAZABlAHIAKAAnAFwAJwApAC4ARwBlAHQAVABhAHMAawBzACgAMQApADsAZgBvAHIAKAAkAGkAPQAxADsAJABpACAALQBsAGUAIAAkAHQAcwAuAEMAbwB1AG4AdAA7ACQAaQArACsAKQB7AGkAZgAoACQAdABzAC4ASQB0AGUAbQAoACQAaQApAC4ATgBhAG0AZQAgAC0AbABpAGsAZQAgACcARgBSAFAALQBQAGkAbABvAHQALQBCAG8AbwB0AC0AKgAnACkAewBlAHgAaQB0ACAAMgB9AH0AOwBlAHgAaQB0ACAAMAB9AGMAYQB0AGMAaAB7AGUAeABpAHQAIAAzAH0A"

; Bind the exact bytes extracted from each NSIS payload. Never run a script
; from disk by filename with elevation. The loader verifies the complete byte
; array before creating a script block. Paths are passed as data, not code.
!tempfile FRP_TEMP_HASH
!system '"$%WINDIR%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "${TAURIDIR}\maintenance.ps1" -Mode Digest -Output "${FRP_TEMP_HASH}"' = 0
!define /file FRP_MAINT_HASH "${FRP_TEMP_HASH}"
!delfile "${FRP_TEMP_HASH}"
!undef FRP_TEMP_HASH

; Tauri loads this file before the MUI pages and the product defines.
!define MUI_WELCOMEPAGE_TITLE "欢迎安装 FRP Pilot"
!define MUI_WELCOMEPAGE_TEXT "管理 FRP 隧道、查看网络流量和运行日志。$\r$\n$\r$\n安装程序会为这台电脑上的所有用户安装 FRP Pilot。每个 Windows 账户独立保存配置和登录设置。$\r$\n$\r$\n单击“下一步”选择安装位置。"
!define MUI_DIRECTORYPAGE_TEXT_TOP "建议使用默认目录。需要登录前启动时，请安装到系统的 Program Files 目录下的 FRP Pilot 文件夹。"
!define MUI_FINISHPAGE_TITLE "FRP Pilot 安装完成"
!define MUI_FINISHPAGE_TEXT "单击“完成”关闭安装程序。启动后可在“设置”中配置随系统启动，在“运行日志”中查看连接诊断。"
!define MUI_FINISHPAGE_RUN_TEXT "立即启动 FRP Pilot"
!define MUI_UNCONFIRMPAGE_TEXT_TOP "卸载会停止受管连接并移除本账户的启动登记。默认保留配置和日志，如需一并删除，请先导出备份。"

; Tauri's interactive upgrade choice can launch the old uninstaller *before*
; PREINSTALL. Both flags are needed: PassiveMode skips wizard pages and
; UpdateMode forces PageLeaveReinstall to retain the existing installation.
; Keep the progress page visible. The desktop also passes /R to reopen as
; the logged-in user only after successful completion.
!define MUI_CUSTOMFUNCTION_GUIINIT FrpDefaultUpgrade
!macro NSIS_HOOK_PREFINISHPAGE
  Function FrpDefaultUpgrade
    Push $0
    ReadRegStr $0 HKLM "${UNINSTKEY}" "DisplayVersion"
    StrCmp $0 "" frp_upgrade_done
    nsis_tauri_utils::SemverCompare "${VERSION}" $0
    Pop $0
    StrCmp $0 1 frp_upgrade
    StrCmp $0 0 frp_same_version
    ; The template checks /S, /P and /UPDATE. Refuse interactive downgrades
    ; as well, instead of inviting users to uninstall a working newer build.
    MessageBox MB_OK|MB_ICONSTOP "已安装更高版本，或无法核对版本。请使用最新的 FRP Pilot 安装包。"
    SetErrorLevel 1
    Quit
frp_same_version:
    ; Keep the interactive repair/uninstall page. A passive repair must
    ; never infer "uninstall" from a radio button that wasn't created.
    StrCmp $PassiveMode 1 frp_upgrade
    StrCmp $UpdateMode 1 frp_upgrade frp_upgrade_done
frp_upgrade:
    ; The WiX migration branch would invoke an unrelated uninstaller before
    ; the update flag is consulted. Never silently migrate overlapping keys.
    Call FindWixInstall
    StrCmp $WixSearchResult "" +4
    MessageBox MB_OK|MB_ICONSTOP "检测到多个安装登记，无法安全覆盖。请在 Windows 的已安装应用中核对 FRP Pilot。"
    SetErrorLevel 1
    Quit
    StrCpy $PassiveMode 1
    StrCpy $UpdateMode 1
frp_upgrade_done:
    Pop $0
  FunctionEnd
!macroend

Var FrpResume
!macro FRP_ENV key reg
  System::Call 'kernel32::SetEnvironmentVariableW(w "${key}", w ${reg}) i .r3'
  StrCmp $3 0 0 +3
  SetErrorLevel 1
  Quit
!macroend

!macro FRP_MAINTAIN phase
  Push $0
  Push $1
  Push $2
  Push $3
  Push $OUTDIR
  InitPluginsDir
  !if "${phase}" != "Restore"
    File "/oname=$PLUGINSDIR\frp-maintenance.ps1" "${TAURIDIR}\maintenance.ps1"
  !endif
  SetOutPath "$SYSDIR"
  StrCpy $0 "$PLUGINSDIR\frp-maintenance.ps1"
  !insertmacro FRP_ENV FRP_PAYLOAD r0
  StrCpy $0 "$INSTDIR"
  !insertmacro FRP_ENV FRP_INSTALL r0
  StrCpy $0 "$FrpResume"
  !insertmacro FRP_ENV FRP_RESTORE r0
  StrCpy $1 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists "$1" +2
    StrCpy $1 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  nsExec::ExecToStack /TIMEOUT=150000 '"$1" -NoLogo -NoProfile -NonInteractive -Command "try { $$b=[IO.File]::ReadAllBytes($$env:FRP_PAYLOAD); $$h=[BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($$b)).Replace($\'-$\',$\'$\'); if($$h -cne $\'${FRP_MAINT_HASH}$\'){exit 4}; & ([scriptblock]::Create([Text.Encoding]::UTF8.GetString($$b))) -Mode ${phase}; exit 4 } catch {exit 4}"'
  Pop $0
  Pop $2
  System::Call 'kernel32::SetEnvironmentVariableW(w "FRP_PAYLOAD", p 0)'
  System::Call 'kernel32::SetEnvironmentVariableW(w "FRP_INSTALL", p 0)'
  System::Call 'kernel32::SetEnvironmentVariableW(w "FRP_RESTORE", p 0)'
  !if "${phase}" == "Install"
    StrCmp $0 11 0 +3
    StrCpy $FrpResume "orphan"
    Goto frp_${phase}_ok
    StrCmp $0 10 0 +3
    StrCpy $FrpResume "$2"
    Goto frp_${phase}_ok
  !endif
  StrCmp $0 0 frp_${phase}_ok
  !if "${phase}" == "Restore"
    MessageBox MB_OK|MB_ICONEXCLAMATION "程序文件已安装，但开机任务登记发生变化或恢复失败。请在“启动与后台运行”中核对并重新启用开机任务。" /SD IDOK
  !else
    StrCmp $0 2 frp_${phase}_conflict
    MessageBox MB_OK|MB_ICONSTOP "无法确认 FRP Pilot 已安全退出，操作已停止。请检查是否有其他账户在使用程序，或先从托盘退出、在启动设置中移除开机任务后重试。若程序文件已丢失，请用原账户普通双击 FRP-Pilot-Repair.exe。" /SD IDOK
    Goto frp_${phase}_blocked
frp_${phase}_conflict:
    MessageBox MB_OK|MB_ICONEXCLAMATION "发现属于其他账户或与预期不符的登录前任务，已停止操作。请在对应账户的“启动与后台运行”中移除任务。若程序文件已丢失，请用原账户普通双击 FRP-Pilot-Repair.exe。无需删除数据目录。" /SD IDOK
frp_${phase}_blocked:
  !endif
  SetErrorLevel 1
  Quit
frp_${phase}_ok:
  Pop $3
  SetOutPath "$3"
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  StrCmp $UpdateMode 1 0 frp_install_prepare
  !insertmacro MUI_HEADER_TEXT "正在更新 FRP Pilot" "保留现有配置和启动设置，更新期间连接将短暂中断。"
  DetailPrint "正在安全停止后台服务和受管连接…"
frp_install_prepare:
  StrCpy $FrpResume ""
  !insertmacro FRP_MAINTAIN Install
  DetailPrint "正在安装 FRP Pilot ${VERSION}…"
!macroend
!macro NSIS_HOOK_POSTINSTALL
  StrCmp $FrpResume "" frp_post_done
  StrCmp $FrpResume "orphan" 0 +3
  MessageBox MB_OK|MB_ICONINFORMATION "已修复缺失的程序文件，原登录前任务已保留并停用。若需开机连接，请在“启动与后台运行”中重新启用并验证任务。" /SD IDOK
  Goto frp_post_done
  DetailPrint "正在恢复原有的开机启动登记…"
  !insertmacro FRP_MAINTAIN Restore
frp_post_done:
  DetailPrint "FRP Pilot ${VERSION} 安装完成。"
!macroend
!macro NSIS_HOOK_PREUNINSTALL
  DetailPrint "正在停止受管连接并清理启动登记…"
  !insertmacro FRP_MAINTAIN Uninstall
!macroend
