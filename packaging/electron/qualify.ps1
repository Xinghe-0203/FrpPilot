# Windows disposable CI runner only; never run a lifecycle test on the user's active machine.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Installer,[Parameter(Mandatory)][string]$ExpectedSidecar,[Parameter(Mandatory)][string]$Stage)
$ErrorActionPreference='Stop'
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows'){throw 'Qualification requires an isolated Windows Actions runner'}
$dest=Join-Path $env:LOCALAPPDATA 'Programs\FrpPilotElectronExperiment'
if(Test-Path -LiteralPath $dest){throw 'Expected clean experiment install directory'}
$exe=Join-Path $dest 'FrpPilotElectron.exe'
$side=Join-Path $dest 'resources\frp-pilot.exe'
$unins=Join-Path $dest 'unins000.exe'
$regSubkey='Software\Microsoft\Windows\CurrentVersion\Run'
$key='FrpPilotElectronExperiment'
$stable=Join-Path $env:LOCALAPPDATA 'io.frppilot.desktop'
$experiment=Join-Path $env:LOCALAPPDATA 'FrpPilot-Electron'
$oldRoamingExperiment=Join-Path $env:APPDATA 'FrpPilot-Electron'
$productionInstall=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot'
$marker=[guid]::NewGuid().ToString()
$marks=@()
foreach($dir in @($stable,$experiment,$oldRoamingExperiment)){
  if(Test-Path -LiteralPath $dir){throw 'Expected clean profile fixture'}
  [void](New-Item -Path $dir -ItemType Directory)
  $file=Join-Path $dir 'packaging-isolation-proof.txt'
  [IO.File]::WriteAllText($file,$marker)
  $marks+=$file
}
if(Test-Path -LiteralPath $productionInstall){throw 'Expected clean production install fixture'}
$bootBefore=@(Get-ScheduledTask -ErrorAction Stop | Where-Object TaskName -like 'FRP-Pilot-Boot-*' | Sort-Object TaskName | Select-Object -ExpandProperty TaskName) -join ';'
# GUI shutdown is multiprocess. Microsoft documents that Start-Process -Wait
# includes descendants; Process.WaitForExit only waits for the main PID.
function Show-OwnedImagePids {
  try {
    $owned=@(Get-CimInstance -Query "SELECT ProcessId,ExecutablePath FROM Win32_Process WHERE Name='FrpPilotElectron.exe' OR Name='frp-pilot.exe'" | Where-Object {$_.ExecutablePath -in @($exe,$side)})
    if($owned.Count -eq 0){Write-Output 'No exact installed image PIDs visible'}
    else {foreach($process in $owned){Write-Output ("Installed image PID: "+(Split-Path -Leaf $process.ExecutablePath)+" "+$process.ProcessId)}}
  } catch {Write-Output 'Unable to inspect exact installed image PIDs'}
}
function Wait-InstalledImagesIdle {
  for($attempt=0;$attempt -le 20;$attempt++){
    $blocked=$null
    foreach($file in @($exe,$side)){
      try {
        $handle=[IO.File]::Open($file,[IO.FileMode]::Open,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
        $handle.Dispose()
      } catch {
        $failure=$_.Exception
        while($null -ne $failure.InnerException){$failure=$failure.InnerException}
        $code=$failure.HResult -band 0xffff
        $blocked=[pscustomobject]@{File=(Split-Path -Leaf $file);Win32=$code;HResult=('{0:X8}' -f $failure.HResult)}
        break
      }
    }
    if($null -eq $blocked){
      Write-Output 'PASS exact installed binary handles idle after process tree exited'
      return
    }
    Write-Output ("Installed image busy: "+$blocked.File+" Win32="+$blocked.Win32+" HRESULT="+$blocked.HResult)
    if($blocked.Win32 -notin @(32,33,1224) -or $attempt -eq 20){
      Show-OwnedImagePids
      throw 'Installed image cannot be opened exclusively after smoke test'
    }
    Start-Sleep -Milliseconds 250
  }
}
function Run-InstalledSmoke {
  $p=Start-Process -FilePath $exe -ArgumentList @('--smoke-test') -PassThru -Wait
  if($p.ExitCode -ne 0){throw "Installed Electron smoke exited $($p.ExitCode)"}
  Wait-InstalledImagesIdle
}
# The fixtures use no private config or credentials. Capture each Inno phase
# into a unique test log and require exact guard markers for expected failures.
function Invoke-SetupLogged([string]$program,[string]$expectedRefusal=''){
  $log=Join-Path $env:RUNNER_TEMP ("electron-setup-qualification-"+[guid]::NewGuid().ToString('N')+".log")
  $setupArgs=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/LOG="'+$log+'"'))
  try {
    $p=Start-Process -FilePath $program -ArgumentList $setupArgs -PassThru -Wait
    if(-not(Test-Path -LiteralPath $log)){throw 'Inno setup/uninstall produced no qualification log'}
    if($expectedRefusal -eq ''){
      if($p.ExitCode -ne 0){throw "Setup/uninstall exited $($p.ExitCode)"}
    } else {
      if($p.ExitCode -eq 0){throw "Expected setup/uninstall refusal: $expectedRefusal"}
      $needle='FRP_EXPERIMENT_REFUSE '+$expectedRefusal
      if(-not(Select-String -LiteralPath $log -SimpleMatch -Pattern $needle -Quiet)){throw "Unexpected refusal; missing exact guard marker: $needle"}
      Write-Output ("PASS exact guard refusal: "+$expectedRefusal)
    }
  } catch {
    if(Test-Path -LiteralPath $log){Get-Content -LiteralPath $log -Tail 30 | Write-Output}
    throw
  } finally {
    if(Test-Path -LiteralPath $log){Remove-Item -LiteralPath $log}
  }
}
function Read-InnoLogWhileOpen([string]$path){
  try {
    $stream=[IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
    try {
      $reader=[IO.StreamReader]::new($stream)
      try {return $reader.ReadToEnd()} finally {$reader.Dispose()}
    } finally {$stream.Dispose()}
  } catch {
    $failure=$_.Exception
    while($null -ne $failure.InnerException){$failure=$failure.InnerException}
    if($failure -is [IO.IOException]){return ''}
    throw
  }
}
function Test-TransientSidecarLock {
  # Assert the same image checks pass before creating our deterministic lock,
  # so the intentional sidecar is the only known competing handle.
  Wait-InstalledImagesIdle
  $log=Join-Path $env:RUNNER_TEMP ("electron-transient-qualification-"+[guid]::NewGuid().ToString('N')+".log")
  $setupArgs=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/LOG="'+$log+'"'))
  $held=[IO.File]::Open($side,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
  try {
    $p=Start-Process -FilePath $Installer -ArgumentList $setupArgs -PassThru
    $deadline=[Diagnostics.Stopwatch]::StartNew()
    $sawOwnLock=$false
    while($deadline.Elapsed.TotalSeconds -lt 30 -and -not $p.HasExited){
      $live=Read-InnoLogWhileOpen $log
      if($live.Contains('FRP_EXPERIMENT_WAIT BUSY resources\frp-pilot.exe')){
        $sawOwnLock=$true
        break
      }
      Start-Sleep -Milliseconds 50
    }
    if(-not $sawOwnLock){throw 'Transient lock test did not observe the installer wait on its own sidecar handle'}
    # Release *after* the guard sampled our held handle, never before.
    $held.Dispose()
    $held=$null
    if(-not $p.WaitForExit(180000) -or $p.ExitCode -ne 0){throw 'Installer did not recover after release of transient sidecar lock'}
    if(-not(Select-String -LiteralPath $log -SimpleMatch -Pattern 'FRP_EXPERIMENT_IDLE_AFTER_WAIT' -Quiet)){throw 'Missing proof of actual re-check after temporary lock'}
    Write-Output 'PASS temporary sidecar file lock was observed, released, re-checked exclusively, and reinstall completed'
  } catch {
    if(Test-Path -LiteralPath $log){((Read-InnoLogWhileOpen $log) -split '\r?\n' | Select-Object -Last 30) | Write-Output}
    throw
  } finally {
    if($null -ne $held){$held.Dispose()}
    if(Test-Path -LiteralPath $log){Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue}
  }
}
function Check-Exact([string]$a,[string]$b){
  if((Get-FileHash -LiteralPath $a -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath $b -Algorithm SHA256).Hash){throw "Installed file differs: $(Split-Path -Leaf $a)"}
}
function Check-ProfileIsolation {
  foreach($file in $marks){
    if([IO.File]::ReadAllText($file) -ne $marker){throw 'Existing profile data was modified'}
  }
  if(Test-Path -LiteralPath $productionInstall){throw 'Production installation directory was modified'}
  $after=@(Get-ScheduledTask -ErrorAction Stop | Where-Object TaskName -like 'FRP-Pilot-Boot-*' | Sort-Object TaskName | Select-Object -ExpandProperty TaskName) -join ';'
  if($after -cne $bootBefore){throw 'Stable boot task inventory modified'}
}
function Check-InstalledFiles {
  Check-Exact $exe (Join-Path $Stage 'FrpPilotElectron.exe')
  Check-Exact $side $ExpectedSidecar
  foreach($name in @('main.cjs','service.cjs','lifecycle.cjs','login.cjs','policy.cjs','save.cjs','package.json','icon.png')){
    Check-Exact (Join-Path $dest "resources\app\$name") (Join-Path $Stage "resources\app\$name")
  }
}
function Qualify-Install {
  Invoke-SetupLogged $Installer
  Check-InstalledFiles
  # Exercise the exact installed lifecycle helper under the runner's actual
  # Windows LocalAppData, already seeded with an isolated preservation marker.
  # --smoke-test separately uses temporary state and does not test this path.
  & node -e 'const a=require("node:assert/strict"),f=require("node:fs"),p=require("node:path");const l=require(process.argv[1]);const root=l.prepareRoot(process.platform,process.env.APPDATA,process.env.LOCALAPPDATA);a.equal(p.relative(p.join(f.realpathSync.native(process.env.LOCALAPPDATA),"FrpPilot-Electron"),root),"");console.log("PASS actual installed LocalAppData lifecycle path")' (Join-Path $dest 'resources\app\lifecycle.cjs')
  if($LASTEXITCODE -ne 0){throw 'Installed application data path qualification failed'}
  python packaging/check_runtime.py $side
  if($LASTEXITCODE -ne 0){throw 'Installed Rust desktop backend smoke failed'}
  Run-InstalledSmoke
  Check-ProfileIsolation
}
function Check-Uninstall {
  # Inno removes files in a child process in TEMP; the first phase can return
  # before usPostUninstall executes. On Windows -Wait includes all descendants.
  Invoke-SetupLogged $unins
  if((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $side)){throw 'Uninstaller left program binaries'}
  Check-ProfileIsolation
}
# HKCU 64-bit view matches the native experiment installer. PS provider's
# Get-ItemPropertyValue throws for absent properties even with SilentlyContinue.
# Test presence via enumeration; registry access failures still stop qualification.
function Read-RunEntry {
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser,[Microsoft.Win32.RegistryView]::Registry64)
  try {
    $run=$base.OpenSubKey($regSubkey,$false)
    if($null -eq $run){return [pscustomobject]@{Present=$false;Kind=$null;Value=$null}}
    try {
      if($run.GetValueNames() -notcontains $key){return [pscustomobject]@{Present=$false;Kind=$null;Value=$null}}
      $kind=$run.GetValueKind($key)
      $value=$run.GetValue($key,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
      return [pscustomobject]@{Present=$true;Kind=$kind;Value=$value}
    } finally {$run.Dispose()}
  } finally {$base.Dispose()}
}
function Write-RunEntry([string]$value,[Microsoft.Win32.RegistryValueKind]$kind=[Microsoft.Win32.RegistryValueKind]::String){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser,[Microsoft.Win32.RegistryView]::Registry64)
  try {
    $run=$base.CreateSubKey($regSubkey)
    try {$run.SetValue($key,$value,$kind)}
    finally {$run.Dispose()}
  } finally {$base.Dispose()}
  $read=Read-RunEntry
  if(-not $read.Present -or $read.Kind -ne $kind -or $read.Value -cne $value){throw 'Registry fixture not created'}
}
function Remove-RunFixture([string]$value,[Microsoft.Win32.RegistryValueKind]$kind=[Microsoft.Win32.RegistryValueKind]::String){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser,[Microsoft.Win32.RegistryView]::Registry64)
  try {
    $run=$base.OpenSubKey($regSubkey,$true)
    if($null -eq $run){return}
    try {
      if(($run.GetValueNames() -contains $key) -and $run.GetValueKind($key) -eq $kind -and $run.GetValue($key,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames) -ceq $value){
        $run.DeleteValue($key,$true)
      }
    } finally {$run.Dispose()}
  } finally {$base.Dispose()}
}
# Native login helper qualification. The caller is a disposable Windows
# Actions runner; use the exact installed JS and its fixed registry probe.
$approvalPath='Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$approvalRun32='Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32'
$userHive=[Microsoft.Win32.RegistryHive]::CurrentUser
$machineHive=[Microsoft.Win32.RegistryHive]::LocalMachine
$view64=[Microsoft.Win32.RegistryView]::Registry64
$view32=[Microsoft.Win32.RegistryView]::Registry32
$stringKind=[Microsoft.Win32.RegistryValueKind]::String
$binaryKind=[Microsoft.Win32.RegistryValueKind]::Binary
function Read-StartupFixture($hive,$view,[string]$subkey){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view)
  try {
    $regKey=$base.OpenSubKey($subkey,$false)
    if($null -eq $regKey){return [pscustomobject]@{Present=$false;Kind=$null;Value=$null}}
    try {
      if($regKey.GetValueNames() -notcontains $key){return [pscustomobject]@{Present=$false;Kind=$null;Value=$null}}
      return [pscustomobject]@{Present=$true;Kind=$regKey.GetValueKind($key);Value=$regKey.GetValue($key,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)}
    } finally {$regKey.Dispose()}
  } finally {$base.Dispose()}
}
function Match-StartupFixture($read,$kind,$value){
  if(-not $read.Present -or $read.Kind -ne $kind){return $false}
  if($kind -eq $binaryKind){
    return ($read.Value -is [byte[]] -and [Convert]::ToBase64String($read.Value) -ceq [Convert]::ToBase64String($value))
  }
  return ($read.Value -is [string] -and $read.Value -ceq $value)
}
function Write-StartupFixture($hive,[string]$subkey,$kind,$value){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view64)
  try {
    $regKey=$base.CreateSubKey($subkey)
    try {
      if($regKey.GetValueNames() -contains $key){throw 'Refusing to overwrite a pre-existing test-name registration'}
      $regKey.SetValue($key,$value,$kind)
    } finally {$regKey.Dispose()}
  } finally {$base.Dispose()}
  if(-not (Match-StartupFixture (Read-StartupFixture $hive $view64 $subkey) $kind $value)){throw 'Startup fixture bytes mismatch'}
}
function Remove-StartupFixture($hive,[string]$subkey,$kind,$value){
  $base=[Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view64)
  try {
    $regKey=$base.OpenSubKey($subkey,$true)
    if($null -eq $regKey){return}
    try {
      if($regKey.GetValueNames() -contains $key){
        $read=[pscustomobject]@{Present=$true;Kind=$regKey.GetValueKind($key);Value=$regKey.GetValue($key,$null,[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)}
        if(-not(Match-StartupFixture $read $kind $value)){throw 'Refusing to remove foreign or modified test-name registration'}
        $regKey.DeleteValue($key,$true)
      }
    } finally {$regKey.Dispose()}
  } finally {$base.Dispose()}
}
function Invoke-InstalledLoginProbe([string]$operation,[string]$expected){
  $installed=Join-Path $dest 'resources\app\login.cjs'
  & node -e 'const a=require("node:assert/strict");const {runLoginProbe}=require(process.argv[1]);(async()=>{const [, ,operation,expected]=process.argv.slice(1);if(operation==="refuse"){await a.rejects(runLoginProbe(process.argv[2],true),e=>typeof e.stderr==="string"&&e.stderr.includes("Expected an absent Run value and exact disabled approval"));}else{a.equal(await runLoginProbe(process.argv[2],operation==="repair"),expected);}console.log("PASS native installed login probe: "+operation+" "+expected);})().catch(()=>{console.error("Installed native login probe failed");process.exitCode=1;});' $installed $exe $operation $expected
  if($LASTEXITCODE -ne 0){throw "Native installed login probe failed: $operation $expected"}
}
# Exact test value, not the user's actual Windows approval: disabled (0x03)
# and a distinctive 8-byte Windows timestamp. All observed views/buckets
# must start vacant; no existing registration is overwritten.
foreach($hive in @($userHive,$machineHive)){
  foreach($view in @($view32,$view64)){
    foreach($subkey in @($regSubkey,$approvalPath,$approvalRun32)){
      if((Read-StartupFixture $hive $view $subkey).Present){throw 'Expected clean startup registration fixture in both hives and views'}
    }
  }
}
$disabledBytes=[byte[]](@(3,0,0,0)+[BitConverter]::GetBytes(([DateTime]::new(2026,12,24,0,0,0,[DateTimeKind]::Utc)).ToFileTimeUtc()))
$foreignApproval='foreign-test-approval'
$machineFixture='"C:\foreign-fixture\not-FrpPilot.exe" --tray'
function Test-DisabledLoginRepair {
  Invoke-InstalledLoginProbe 'read' 'off'
  Write-StartupFixture $userHive $approvalPath $stringKind $foreignApproval
  try {
    Invoke-InstalledLoginProbe 'read' 'blocked'
    Invoke-InstalledLoginProbe 'refuse' 'blocked'
    if((Read-RunEntry).Present -or -not(Match-StartupFixture (Read-StartupFixture $userHive $view64 $approvalPath) $stringKind $foreignApproval)){throw 'Foreign approval was modified'}
  } finally {Remove-StartupFixture $userHive $approvalPath $stringKind $foreignApproval}
  Write-StartupFixture $userHive $approvalPath $binaryKind $disabledBytes
  Invoke-InstalledLoginProbe 'read' 'disabled_missing'
  Write-StartupFixture $machineHive $regSubkey $stringKind $machineFixture
  try {
    Invoke-InstalledLoginProbe 'read' 'conflict'
    Invoke-InstalledLoginProbe 'refuse' 'conflict'
    if((Read-RunEntry).Present -or -not(Match-StartupFixture (Read-StartupFixture $machineHive $view64 $regSubkey) $stringKind $machineFixture)){throw 'Machine registration was modified'}
  } finally {Remove-StartupFixture $machineHive $regSubkey $stringKind $machineFixture}
  Invoke-InstalledLoginProbe 'read' 'disabled_missing'
  Invoke-InstalledLoginProbe 'repair' 'disabled'
  Invoke-InstalledLoginProbe 'read' 'disabled'
  if(-not(Match-StartupFixture (Read-RunEntry) $stringKind $owned)){throw 'Missing exact literal disabled Run registration'}
  if(-not(Match-StartupFixture (Read-StartupFixture $userHive $view64 $approvalPath) $binaryKind $disabledBytes)){throw 'Disabled approval changed during repair'}
  Invoke-InstalledLoginProbe 'refuse' 'disabled'
  if(-not(Match-StartupFixture (Read-RunEntry) $stringKind $owned)){throw 'Repeated repair changed Run registration'}
  Write-Output 'PASS actual installed native helper repairs only exact disabled registration; foreign approval and machine conflict preserved'
}
if((Read-RunEntry).Present){throw 'Unexpected pre-existing experiment login entry'}
$owned='"'+$exe+'" "--tray"'
$foreign='"C:\foreign-fixture\not-FrpPilot.exe" --tray'
# A disposable target unrelated to the install/data directories: each test
# proves setup refuses redirected paths and never populates the destination.
$outside=Join-Path $env:RUNNER_TEMP ("electron-reparse-proof-"+[guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $outside)
$outsideMark=Join-Path $outside 'must-not-change.txt'
[IO.File]::WriteAllText($outsideMark,$marker)
function Check-JunctionTarget {
  $files=@(Get-ChildItem -LiteralPath $outside -Force)
  if($files.Count -ne 1 -or $files[0].Name -cne 'must-not-change.txt' -or [IO.File]::ReadAllText($outsideMark) -cne $marker){throw 'Redirected destination was modified'}
}
function Add-TestJunction([string]$link){
  if(Test-Path -LiteralPath $link){throw 'Junction fixture path is not vacant'}
  [void](New-Item -ItemType Junction -Path $link -Target $outside)
}
function Remove-TestJunction([string]$link){
  $item=Get-Item -LiteralPath $link -Force
  if(-not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.LinkType -ne 'Junction'){throw 'Refuse to remove non-fixture directory'}
  $resolved=$item.ResolveLinkTarget($true)
  if($null -eq $resolved -or [IO.Path]::GetFullPath($resolved.FullName) -ine [IO.Path]::GetFullPath($outside)){throw 'Refuse to remove foreign junction'}
  # Non-recursive deletion of the exact junction removes the link only.
  [IO.Directory]::Delete($link,$false)
  Check-JunctionTarget
}
function Expect-ReparseRefusal([string]$program){
  Invoke-SetupLogged $program 'UNSAFE_PATH'
  Check-JunctionTarget
}
try {
  $installParent=Split-Path -Parent $dest
  if(-not(Test-Path -LiteralPath $installParent)){[void](New-Item -ItemType Directory -Path $installParent)}
  Add-TestJunction $dest
  try {Expect-ReparseRefusal $Installer}
  finally {Remove-TestJunction $dest}
  Check-ProfileIsolation
  $savedData=$experiment+'-qualification-original-'+[guid]::NewGuid().ToString('N')
  [IO.Directory]::Move($experiment,$savedData)
  try {
    Add-TestJunction $experiment
    try {Expect-ReparseRefusal $Installer}
    finally {Remove-TestJunction $experiment}
  } finally {[IO.Directory]::Move($savedData,$experiment)}
  Check-ProfileIsolation
  Write-Output 'PASS install root and local data junctions refused before any writes into their target'
  Qualify-Install
  $resources=Join-Path $dest 'resources'
  $savedResources=$resources+'-qualification-original-'+[guid]::NewGuid().ToString('N')
  [IO.Directory]::Move($resources,$savedResources)
  try {
    Add-TestJunction $resources
    try {
      Expect-ReparseRefusal $Installer
      Expect-ReparseRefusal $unins
      Check-Exact $exe (Join-Path $Stage 'FrpPilotElectron.exe')
    } finally {Remove-TestJunction $resources}
  } finally {[IO.Directory]::Move($savedResources,$resources)}
  Check-InstalledFiles
  Check-ProfileIsolation
  Write-Output 'PASS nested installation junction refused by both reinstaller and uninstaller'
  python tests/first_launch_e2e.py --pilot $side --archive "$env:FRP_ARCHIVE"
  if($LASTEXITCODE -ne 0){throw 'Offline seeded first launch and real FRP relay failed'}
  # Simulate a file in use without terminating any GUI or tunnel. Setup must
  # refuse before replacing any binary. The real installed GUI smoke is above.
  $hold=[IO.File]::Open($side,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
  try {
    Invoke-SetupLogged $Installer 'BUSY'
    Check-InstalledFiles
    Check-ProfileIsolation
    Invoke-SetupLogged $unins 'BUSY'
    Check-InstalledFiles
    Check-ProfileIsolation
    Write-Output 'PASS busy reinstall/uninstall refused before overwriting installed files'
  } finally {$hold.Dispose()}
  Test-TransientSidecarLock
  Check-InstalledFiles
  Check-ProfileIsolation
  Qualify-Install
  Test-DisabledLoginRepair
  Check-Uninstall
  if((Read-RunEntry).Present){throw 'Owned login entry not removed'}
  if(-not(Match-StartupFixture (Read-StartupFixture $userHive $view64 $approvalPath) $binaryKind $disabledBytes)){throw 'Uninstall modified preserved Windows disabled approval'}
  Remove-StartupFixture $userHive $approvalPath $binaryKind $disabledBytes
  Qualify-Install
  Write-RunEntry $foreign
  Check-Uninstall
  $read=Read-RunEntry
  if(-not $read.Present -or $read.Kind -ne [Microsoft.Win32.RegistryValueKind]::String -or $read.Value -cne $foreign){throw 'Foreign login entry modified'}
  Remove-RunFixture $foreign
  Qualify-Install
  # Exact-looking command, foreign registry kind: must not be deleted.
  Write-RunEntry $owned ([Microsoft.Win32.RegistryValueKind]::ExpandString)
  Check-Uninstall
  $read=Read-RunEntry
  if(-not $read.Present -or $read.Kind -ne [Microsoft.Win32.RegistryValueKind]::ExpandString -or $read.Value -cne $owned){throw 'Foreign expandable login entry modified'}
  Write-Output 'PASS exact installer, authenticated GUI, offline frpc forwarding, reinstall, uninstall, owned/foreign login entry cleanup, stable profile/task inventory.'
} finally {
  Remove-RunFixture $foreign
  Remove-RunFixture $owned
  Remove-RunFixture $owned ([Microsoft.Win32.RegistryValueKind]::ExpandString)
  $approval=Read-StartupFixture $userHive $view64 $approvalPath
  if(Match-StartupFixture $approval $binaryKind $disabledBytes){Remove-StartupFixture $userHive $approvalPath $binaryKind $disabledBytes}
  elseif(Match-StartupFixture $approval $stringKind $foreignApproval){Remove-StartupFixture $userHive $approvalPath $stringKind $foreignApproval}
  if(Match-StartupFixture (Read-StartupFixture $machineHive $view64 $regSubkey) $stringKind $machineFixture){Remove-StartupFixture $machineHive $regSubkey $stringKind $machineFixture}
  foreach($file in $marks){
    if((Test-Path -LiteralPath $file) -and [IO.File]::ReadAllText($file) -ceq $marker){Remove-Item -LiteralPath $file}
  }
  Check-JunctionTarget
  [IO.File]::Delete($outsideMark)
  [IO.Directory]::Delete($outside,$false)
}
