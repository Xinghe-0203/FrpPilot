; Current-user Task Scheduler guard. No script file or elevated execution.
; Any existing normal boot registration must be explicitly removed via app.
!define FRP_BOOT_GUARD "dAByAHkAewAkAHMAPQBOAGUAdwAtAE8AYgBqAGUAYwB0ACAALQBDAG8AbQBPAGIAagBlAGMAdAAgAFMAYwBoAGUAZAB1AGwAZQAuAFMAZQByAHYAaQBjAGUAOwAkAHMALgBDAG8AbgBuAGUAYwB0ACgAKQA7ACQAbgA9ACcARgBSAFAALQBQAGkAbABvAHQALQBCAG8AbwB0AC0AJwArAFsAUwBlAGMAdQByAGkAdAB5AC4AUAByAGkAbgBjAGkAcABhAGwALgBXAGkAbgBkAG8AdwBzAEkAZABlAG4AdABpAHQAeQBdADoAOgBHAGUAdABDAHUAcgByAGUAbgB0ACgAKQAuAFUAcwBlAHIALgBWAGEAbAB1AGUAOwB0AHIAeQB7ACQAbgB1AGwAbAA9ACQAcwAuAEcAZQB0AEYAbwBsAGQAZQByACgAJwBcACcAKQAuAEcAZQB0AFQAYQBzAGsAKAAkAG4AKQA7AGUAeABpAHQAIAAyAH0AYwBhAHQAYwBoAHsAJABlAD0AJABfAC4ARQB4AGMAZQBwAHQAaQBvAG4AOwB3AGgAaQBsAGUAKAAkAGUAKQB7AGkAZgAoACQAZQAuAEgAUgBlAHMAdQBsAHQAIAAtAGkAbgAgAEAAKAAtADIAMQA0ADcAMAAyADQAOAA5ADQALAAtADIAMQA0ADcAMgAxADYANgAyADUAKQApAHsAZQB4AGkAdAAgADAAfQA7ACQAZQA9ACQAZQAuAEkAbgBuAGUAcgBFAHgAYwBlAHAAdABpAG8AbgB9ADsAZQB4AGkAdAAgADMAfQB9AGMAYQB0AGMAaAB7AGUAeABpAHQAIAAzAH0A"

!macro NSIS_HOOK_PREINSTALL
  StrCpy $0 3
  ClearErrors
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand ${FRP_BOOT_GUARD}' $0
  IfErrors 0 +2
  StrCpy $0 3
  StrCmp $0 0 frp_preinstall_ok
  MessageBox MB_OK "FRP Pilot: disable and remove the Windows boot task in System Startup Settings before installation or upgrade. Task Scheduler status must be verified." /SD IDOK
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
  MessageBox MB_OK "FRP Pilot: disable and remove the Windows boot task in System Startup Settings before uninstalling." /SD IDOK
  SetErrorLevel 1
  Abort
frp_preuninstall_ok:
!macroend
