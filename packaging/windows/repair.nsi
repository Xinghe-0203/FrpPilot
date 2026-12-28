; Build with makensis /DOUTPUTFILE=<absolute-path> packaging\windows\repair.nsi
Unicode true
RequestExecutionLevel user
Name "FRP Pilot · 安装前检查"
Icon "..\..\desktop\icons\icon.ico"
!ifndef OUTPUTFILE
  !define OUTPUTFILE "FRP-Pilot-Repair.exe"
!endif
OutFile "${OUTPUTFILE}"

; No installation, elevation or command-line forwarding. /S is audit-only.
Function .onInit
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "repair-orphaned-task.ps1"
  StrCpy $0 "$WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" 0 +2
    StrCpy $0 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  StrCpy $1 ""
  IfSilent +2
    StrCpy $1 "-Interactive"
  nsExec::Exec '"$0" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\repair-orphaned-task.ps1" $1'
  Pop $2
  StrCmp $2 "0" done
  StrCmp $2 "2" failed
  MessageBox MB_OK|MB_ICONSTOP "安装前检查未能启动。请确认 64 位 Windows PowerShell 和 .NET Framework 可用，并检查系统策略。" /SD IDOK
failed:
  SetErrorLevel 1
  Quit
done:
  SetErrorLevel 0
  Quit
FunctionEnd

Section
SectionEnd
