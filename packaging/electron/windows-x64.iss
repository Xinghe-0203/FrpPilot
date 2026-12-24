; An independent experiment. No machine enrollment, tasks, services, or elevation.
#ifndef Stage
#error Stage must be an absolute path to the validated experiment staging directory.
#endif
#ifndef OutDir
#error OutDir must be an absolute path for the candidate artifact.
#endif
[Setup]
AppId={{A024BB5E-506C-4761-9646-F9674DDA0C89}
AppName=FRP Pilot Electron Experiment
AppVersion=1.0.0-experiment.1
AppPublisher=FrpPilot contributors
DefaultDirName={localappdata}\Programs\FrpPilotElectronExperiment
DefaultGroupName=FRP Pilot Electron Experiment
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2
SolidCompression=yes
OutputDir={#OutDir}
OutputBaseFilename=FRP-Pilot-Electron-Experiment-windows-x64-setup
SetupIconFile={#Stage}\resources\FrpPilot.ico
UninstallDisplayIcon={app}\resources\FrpPilot.ico
CloseApplications=no
RestartApplications=no
[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion
[Icons]
Name: "{userprograms}\FRP Pilot Electron Experiment"; Filename: "{app}\FrpPilotElectron.exe"; IconFilename: "{app}\resources\FrpPilot.ico"
[Code]
{ Open without writing. Windows denies write access to active mapped program images. }
function ImageIsIdle(const Filename: String): Boolean;
var Stream: TFileStream;
begin
  Result := True;
  if not FileExists(Filename) then Exit;
  try
    Stream := TFileStream.Create(Filename, fmOpenReadWrite or fmShareExclusive);
    Stream.Free;
  except
    Result := False;
  end;
end;

function ExperimentIsIdle(const Dir: String): Boolean;
begin
  Result := ImageIsIdle(AddBackslash(Dir) + 'FrpPilotElectron.exe') and
    ImageIsIdle(AddBackslash(Dir) + 'resources\frp-pilot.exe');
end;

function InitializeUninstall(): Boolean;
begin
  Result := ExperimentIsIdle(ExpandConstant('{app}'));
  if not Result then
    SuppressibleMsgBox('Exit FRP Pilot Electron Experiment from its tray before uninstalling. Active tunnels will not be stopped by Setup.', mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(ExpandFileName(WizardDirValue), ExpandFileName(ExpandConstant('{localappdata}\Programs\FrpPilotElectronExperiment'))) <> 0 then
    Result := 'Use the isolated experiment installation directory. Production and custom directories are not supported.'
  else if not ExperimentIsIdle(WizardDirValue) then
    Result := 'Exit FRP Pilot Electron Experiment from its tray before installing. Active tunnels will not be stopped by Setup.';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var Value, Exe: string;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Exe := ExpandConstant('{app}\FrpPilotElectron.exe');
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FrpPilotElectronExperiment', Value) and
      ((CompareText(Value, '"' + Exe + '" --tray') = 0) or
       (CompareText(Value, '"' + Exe + '" "--tray"') = 0) or
       ((Pos(' ', Exe) = 0) and (CompareText(Value, Exe + ' --tray') = 0))) then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FrpPilotElectronExperiment');
  end;
end;
