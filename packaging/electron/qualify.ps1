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
function Run-Logged([string]$file,[string[]]$arguments,[int]$seconds=180){
  $p=Start-Process -FilePath $file -ArgumentList $arguments -PassThru
  if(-not $p.WaitForExit($seconds*1000)){throw "Timeout waiting for $(Split-Path -Leaf $file)"}
  $p.Refresh();if($p.ExitCode -ne 0){throw "$(Split-Path -Leaf $file) exited $($p.ExitCode)"}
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
  Run-Logged $exe @('--smoke-test')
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
  Qualify-Install
  Write-RunEntry $owned
  Check-Uninstall
  if((Read-RunEntry).Present){throw 'Owned login entry not removed'}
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
  foreach($file in $marks){
    if((Test-Path -LiteralPath $file) -and [IO.File]::ReadAllText($file) -ceq $marker){Remove-Item -LiteralPath $file}
  }
  Check-JunctionTarget
  [IO.File]::Delete($outsideMark)
  [IO.Directory]::Delete($outside,$false)
}
