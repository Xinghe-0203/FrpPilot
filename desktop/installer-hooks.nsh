; Machine-install guard. Enumerate all FRP Pilot boot tasks with the installer token.
; Every registration must be explicitly removed in its owning standard-user desktop.
!define FRP_BOOT_GUARD "dAByAHkAewAkAHMAPQBOAGUAdwAtAE8AYgBqAGUAYwB0ACAALQBDAG8AbQBPAGIAagBlAGMAdAAgAFMAYwBoAGUAZAB1AGwAZQAuAFMAZQByAHYAaQBjAGUAOwAkAHMALgBDAG8AbgBuAGUAYwB0ACgAKQA7AGYAbwByAGUAYQBjAGgAKAAkAHQAIABpAG4AIAAkAHMALgBHAGUAdABGAG8AbABkAGUAcgAoACcAXAAnACkALgBHAGUAdABUAGEAcwBrAHMAKAAxACkAKQB7AGkAZgAoACQAdAAuAE4AYQBtAGUAIAAtAGwAaQBrAGUAIAAnAEYAUgBQAC0AUABpAGwAbwB0AC0AQgBvAG8AdAAtACoAJwApAHsAZQB4AGkAdAAgADIAfQB9ADsAZQB4AGkAdAAgADAAfQBjAGEAdABjAGgAewBlAHgAaQB0ACAAMwB9AA=="

!macro NSIS_HOOK_PREINSTALL
  StrCpy $0 3
  ClearErrors
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand ${FRP_BOOT_GUARD}' $0
  IfErrors 0 +2
  StrCpy $0 3
  StrCmp $0 0 frp_preinstall_ok
  MessageBox MB_OK "FRP Pilot: disable and remove all Windows boot tasks in System Startup Settings before installation or upgrade. Task Scheduler status must be verified." /SD IDOK
  SetErrorLevel 1
  Abort
frp_preinstall_ok:
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $0 3
  ClearErrors
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand ${FRP_BOOT_GUARD}' $0
  IfErrors 0 +2
  StrCpy $0 3
  StrCmp $0 0 frp_preuninstall_ok
  MessageBox MB_OK "FRP Pilot: disable and remove all Windows boot tasks in System Startup Settings before uninstalling." /SD IDOK
  SetErrorLevel 1
  Abort
frp_preuninstall_ok:
!macroend
