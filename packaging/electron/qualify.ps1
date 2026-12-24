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
$reg='HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$key='FrpPilotElectronExperiment'
$stable=Join-Path $env:LOCALAPPDATA 'io.frppilot.desktop'
if(Test-Path -LiteralPath $stable){throw 'Expected clean stable desktop test fixture'}
[void](New-Item -Path $stable -ItemType Directory)
$mark=Join-Path $stable 'packaging-isolation-proof.txt'
$marker=[guid]::NewGuid().ToString()
[IO.File]::WriteAllText($mark,$marker)
$bootBefore=@(Get-ScheduledTask -ErrorAction Stop | Where-Object TaskName -like 'FRP-Pilot-Boot-*' | Sort-Object TaskName | Select-Object -ExpandProperty TaskName) -join ';'
function Run-Logged([string]$file,[string[]]$arguments,[int]$seconds=180){
  $p=Start-Process -FilePath $file -ArgumentList $arguments -PassThru
  if(-not $p.WaitForExit($seconds*1000)){throw "Timeout waiting for $(Split-Path -Leaf $file)"}
  $p.Refresh();if($p.ExitCode -ne 0){throw "$(Split-Path -Leaf $file) exited $($p.ExitCode)"}
}
function Check-Exact([string]$a,[string]$b){
  if((Get-FileHash -LiteralPath $a -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath $b -Algorithm SHA256).Hash){throw "Installed file differs: $(Split-Path -Leaf $a)"}
}
function Qualify-Install {
  Run-Logged $Installer @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
  Check-Exact $exe (Join-Path $Stage 'FrpPilotElectron.exe')
  Check-Exact $side $ExpectedSidecar
  foreach($name in @('main.cjs','service.cjs','login.cjs','policy.cjs','save.cjs','package.json','icon.png')){
    Check-Exact (Join-Path $dest "resources\app\$name") (Join-Path $Stage "resources\app\$name")
  }
  python packaging/check_runtime.py $side
  if($LASTEXITCODE -ne 0){throw 'Installed Rust desktop backend smoke failed'}
  Run-Logged $exe @('--smoke-test')
}
function Check-Uninstall {
  Run-Logged $unins @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
  for($i=0; $i -lt 60 -and ((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $side)); $i++){ Start-Sleep -Seconds 1 }
  if((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $side)){throw 'Uninstaller left program binaries'}
  if([IO.File]::ReadAllText($mark) -ne $marker){throw 'Stable user profile modified'}
  $after=@(Get-ScheduledTask -ErrorAction Stop | Where-Object TaskName -like 'FRP-Pilot-Boot-*' | Sort-Object TaskName | Select-Object -ExpandProperty TaskName) -join ';'
  if($after -cne $bootBefore){throw 'Stable boot task inventory modified'}
}
if(-not(Test-Path -LiteralPath $reg)){[void](New-Item -Path $reg -Force)}
if($null -ne (Get-ItemPropertyValue -LiteralPath $reg -Name $key -ErrorAction SilentlyContinue)){throw 'Unexpected pre-existing experiment login entry'}
try {
  Qualify-Install
  python tests/first_launch_e2e.py --pilot $side --archive "$env:FRP_ARCHIVE"
  if($LASTEXITCODE -ne 0){throw 'Offline seeded first launch and real FRP relay failed'}
  # Simulate a file in use without terminating any GUI or tunnel. Setup must
  # refuse before replacing any binary. The real installed GUI smoke is above.
  $hold=[IO.File]::Open($side,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
  try {
    $denied=Start-Process $Installer -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART') -PassThru
    if(-not $denied.WaitForExit(60000) -or $denied.ExitCode -eq 0){throw 'Busy install was not refused'}
    Check-Exact $exe (Join-Path $Stage 'FrpPilotElectron.exe')
  } finally {$hold.Dispose()}
  Qualify-Install
  $owned='"'+$exe+'" "--tray"'
  [void](New-ItemProperty -LiteralPath $reg -Name $key -Value $owned -PropertyType String -Force)
  Check-Uninstall
  if($null -ne (Get-ItemPropertyValue -LiteralPath $reg -Name $key -ErrorAction SilentlyContinue)){throw 'Owned login entry not removed'}
  Qualify-Install
  $foreign='"C:\foreign-fixture\not-FrpPilot.exe" --tray'
  [void](New-ItemProperty -LiteralPath $reg -Name $key -Value $foreign -PropertyType String -Force)
  Check-Uninstall
  if((Get-ItemPropertyValue -LiteralPath $reg -Name $key) -cne $foreign){throw 'Foreign login entry modified'}
  Write-Output 'PASS exact installer, authenticated GUI, offline frpc forwarding, reinstall, uninstall, owned/foreign login entry cleanup, stable profile/task inventory.'
} finally {
  $v=Get-ItemPropertyValue -LiteralPath $reg -Name $key -ErrorAction SilentlyContinue
  if($v -and $v -ceq $foreign){Remove-ItemProperty -LiteralPath $reg -Name $key}
  if((Test-Path -LiteralPath $mark) -and [IO.File]::ReadAllText($mark) -ceq $marker){Remove-Item -LiteralPath $mark}
}
