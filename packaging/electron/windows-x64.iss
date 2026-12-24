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
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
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
{ RegQueryStringValue accepts both REG_SZ and REG_EXPAND_SZ.
  Electron only owns literal REG_SZ. Refuse expansion or unknown value kinds. }
function RegGetValueW(hKey: LongWord; SubKey, ValueName: String;
  Flags: LongWord; var ValueType: LongWord; Data: LongWord;
  var DataSize: LongWord): Longint;
  external 'RegGetValueW@advapi32.dll stdcall';

function OwnedLoginValueType(): Boolean;
var ValueType, DataSize: LongWord;
begin
  ValueType := 0;
  DataSize := 0;
  { HKCU, 64-bit view, RRF_RT_REG_SZ | RRF_NOEXPAND.
    Without RRF_NOEXPAND, RegGetValueW can expand REG_EXPAND_SZ and report
    REG_SZ. NULL data asks for the actual unexpanded type and size. }
  Result := (RegGetValueW($80000001, 'Software\Microsoft\Windows\CurrentVersion\Run',
    'FrpPilotElectronExperiment', $10010002, ValueType, 0, DataSize) = 0) and
    (ValueType = 1);
end;

{ Never follow a junction/symlink/reparse point or an inaccessible target.
  Check parents top-down before touching a child. Nonexistent components are
  permitted, but a broken link is still an existing reparse point. }
function GetFileAttributesW(const Filename: String): LongWord;
  external 'GetFileAttributesW@kernel32.dll stdcall';

function ReadAttributes(const Filename: String; var Attr: LongWord; var Present: Boolean): Boolean;
var ErrorCode: Longint;
begin
  Attr := GetFileAttributesW(Filename);
  ErrorCode := DLLGetLastError;
  Present := Attr <> $FFFFFFFF;
  Result := Present or (ErrorCode = 2) or (ErrorCode = 3);
end;

function PlainDirectoryPath(const Dir: String): Boolean;
var Parent: String; Attr: LongWord; Present: Boolean;
begin
  Result := False;
  { The experiment only accepts a local drive absolute path. }
  if (Length(Dir) < 3) or (Dir[2] <> ':') or (Dir[3] <> '\') then Exit;
  if Length(Dir) > 3 then
  begin
    Parent := ExtractFileDir(RemoveBackslashUnlessRoot(Dir));
    if Length(Parent) = 2 then Parent := Parent + '\';
    if (Parent = Dir) or (Length(Parent) < 3) then Exit;
    if not PlainDirectoryPath(Parent) then Exit;
  end;
  if not ReadAttributes(Dir, Attr, Present) then Exit;
  Result := (not Present) or (((Attr and $10) <> 0) and ((Attr and $400) = 0));
end;

function PlainInstallTree(const Dir: String): Boolean;
var Entry: TFindRec; Attr: LongWord; Present: Boolean;
begin
  Result := False;
  if not ReadAttributes(Dir, Attr, Present) then Exit;
  if not Present then
  begin
    Result := True;
    Exit;
  end;
  if ((Attr and $10) = 0) or ((Attr and $400) <> 0) then Exit;
  { Fail closed if an existing directory cannot be enumerated. }
  if not FindFirst(AddBackslash(Dir) + '*', Entry) then Exit;
  try
    repeat
      if (Entry.Name <> '.') and (Entry.Name <> '..') then
      begin
        if (Entry.Attributes and $400) <> 0 then Exit;
        if ((Entry.Attributes and $10) <> 0) and
          (not PlainInstallTree(AddBackslash(Dir) + Entry.Name)) then Exit;
      end;
    until not FindNext(Entry);
    Result := True;
  finally
    FindClose(Entry);
  end;
end;

function SafeExperimentPaths(const Dir: String): Boolean;
var Target, DataRoot: String;
begin
  Target := RemoveBackslashUnlessRoot(ExpandFileName(Dir));
  DataRoot := ExpandConstant('{localappdata}\FrpPilot-Electron');
  Result := False;
  if CompareText(Target, ExpandConstant('{localappdata}\Programs\FrpPilotElectronExperiment')) <> 0 then Exit;
  if not PlainDirectoryPath(Target) then Exit;
  if not PlainDirectoryPath(DataRoot) then Exit;
  if not PlainDirectoryPath(AddBackslash(DataRoot) + 'data') then Exit;
  Result := PlainInstallTree(Target);
end;

{ An exclusive read/write open, without writing or truncating anything.
  Windows reports sharing/locking conflicts; inaccessible or unknown errors
  fail closed. Chromium cleanup and antivirus can briefly retain file handles
  after the primary application process has exited. Retry only mapped-file
  or sharing/lock conflicts, never terminate a process or bypass the guard. }
function CreateFileW(const Filename: String; DesiredAccess, ShareMode,
  SecurityAttributes, CreationDisposition, FlagsAndAttributes,
  TemplateFile: LongWord): LongWord;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseHandle(Handle: LongWord): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function ImageIsIdle(const Filename: String; var WinError: LongWord): Boolean;
var Attr, Handle: LongWord; Present: Boolean;
begin
  Result := False;
  WinError := 0;
  if not ReadAttributes(Filename, Attr, Present) then
  begin
    WinError := DLLGetLastError;
    Exit;
  end;
  if not Present then
  begin
    Result := True;
    Exit;
  end;
  if (Attr and $410) <> 0 then
  begin
    WinError := 123; { Invalid filename: directory or reparse point. }
    Exit;
  end;
  { GENERIC_READ | GENERIC_WRITE, no sharing, OPEN_EXISTING,
    FILE_FLAG_OPEN_REPARSE_POINT | FILE_ATTRIBUTE_NORMAL. }
  Handle := CreateFileW(Filename, $C0000000, 0, 0, 3, $200080, 0);
  if Handle = $FFFFFFFF then
  begin
    WinError := DLLGetLastError;
    Exit;
  end;
  { Release the probe handle immediately. This detects a busy image at this
    instant; it does not reserve the installation against a subsequent launch. }
  Result := CloseHandle(Handle);
  if not Result then WinError := DLLGetLastError;
end;

function ExperimentIsIdle(const Dir: String; var Blocked: String;
  var WinError: LongWord): Boolean;
begin
  Result := False;
  Blocked := 'FrpPilotElectron.exe';
  if not ImageIsIdle(AddBackslash(Dir) + Blocked, WinError) then Exit;
  Blocked := 'resources\frp-pilot.exe';
  Result := ImageIsIdle(AddBackslash(Dir) + Blocked, WinError);
end;

function WaitForExperimentIdle(const Dir: String): Boolean;
var Attempt: Integer; WinError: LongWord; Blocked: String;
begin
  Result := False;
  { At most 5 seconds, two fresh exclusive opens every attempt. }
  for Attempt := 0 to 20 do
  begin
    if ExperimentIsIdle(Dir, Blocked, WinError) then
    begin
      Result := True;
      if Attempt <> 0 then Log('FRP_EXPERIMENT_IDLE_AFTER_WAIT');
      Exit;
    end;
    Log('FRP_EXPERIMENT_BLOCKED ' + Blocked + ' Win32=' + IntToStr(WinError));
    if (WinError <> 32) and (WinError <> 33) and (WinError <> 1224) then Exit;
    if Attempt = 20 then Exit;
    if Attempt = 0 then Log('FRP_EXPERIMENT_WAIT BUSY ' + Blocked);
    Sleep(250);
  end;
end;

function InitializeUninstall(): Boolean;
begin
  if not SafeExperimentPaths(ExpandConstant('{app}')) then
  begin
    Log('FRP_EXPERIMENT_REFUSE UNSAFE_PATH');
    Result := False;
    SuppressibleMsgBox('Unsafe or redirected experiment installation/data path. No files or startup entries were changed.', mbError, MB_OK, IDOK);
    Exit;
  end;
  Result := WaitForExperimentIdle(ExpandConstant('{app}'));
  if not Result then
  begin
    Log('FRP_EXPERIMENT_REFUSE BUSY');
    SuppressibleMsgBox('Exit FRP Pilot Electron Experiment from its tray before uninstalling. Active tunnels will not be stopped by Setup.', mbError, MB_OK, IDOK);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(ExpandFileName(WizardDirValue), ExpandFileName(ExpandConstant('{localappdata}\Programs\FrpPilotElectronExperiment'))) <> 0 then
    Result := 'Use the isolated experiment installation directory. Production and custom directories are not supported.'
  else if not SafeExperimentPaths(WizardDirValue) then
  begin
    Log('FRP_EXPERIMENT_REFUSE UNSAFE_PATH');
    Result := 'Unsafe or redirected experiment installation/data path. No files or startup entries were changed.';
  end
  else if not WaitForExperimentIdle(WizardDirValue) then
  begin
    Log('FRP_EXPERIMENT_REFUSE BUSY');
    Result := 'Exit FRP Pilot Electron Experiment from its tray before installing. Active tunnels will not be stopped by Setup.';
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var Value, Exe: string;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Exe := ExpandConstant('{app}\FrpPilotElectron.exe');
    if OwnedLoginValueType() and RegQueryStringValue(HKCU64, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FrpPilotElectronExperiment', Value) and
      ((CompareText(Value, '"' + Exe + '" --tray') = 0) or
       (CompareText(Value, '"' + Exe + '" "--tray"') = 0) or
       ((Pos(' ', Exe) = 0) and (CompareText(Value, Exe + ' --tray') = 0))) then
      RegDeleteValue(HKCU64, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FrpPilotElectronExperiment');
  end;
end;
