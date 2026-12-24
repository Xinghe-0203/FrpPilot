# Native disposable GitHub runner only: verify the documented v0.1.0
# per-user uninstall -> per-machine install migration. No production install.
param([Parameter(Mandatory=$true)][ValidateSet('x64','arm64')][string]$Arch,[Parameter(Mandatory=$true)][string]$ExportBackup)
$ErrorActionPreference='Stop'
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows'){throw 'Disposable hosted Windows migration fixture only.'}
. (Join-Path $PSScriptRoot 'windows_nsis_test_helpers.ps1')
$expected=if($Arch -eq 'arm64'){'65f1d3b0512ce44e275724e0c24d9d477692df92c8d192825ef8e100e573ef05'}else{'7ef6c3d60e90546a5f7067076d011951dfe029ecfc8e6c1b00cb5a0dab2a4174'}
$asset=Join-Path $env:RUNNER_TEMP ("FRP-Pilot-v0.1.0-$Arch.exe")
$dest=Join-Path $env:LOCALAPPDATA 'FRP Pilot'
$data=Join-Path $env:LOCALAPPDATA 'io.frppilot.desktop'
$marker=Join-Path $data 'migration-probe-v010.txt'
if((Test-Path -LiteralPath $dest) -or (Test-Path -LiteralPath $data)){throw 'Migration fixture requires clean disposable user profile.'}
try {
    Invoke-WebRequest -UseBasicParsing -Uri "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0/FRP-Pilot-windows-$Arch.exe" -OutFile $asset
    if((Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant() -cne $expected){throw 'Legacy immutable installer digest mismatch.'}
    $p=Start-Process $asset -ArgumentList @('/S',"/D=$dest") -Wait -PassThru
    if($p.ExitCode -ne 0){throw 'Actual legacy installation failed.'}
    $exe=Join-Path $dest 'frp-pilot-desktop.exe'
    if(-not(Test-Path -LiteralPath $exe -PathType Leaf)){throw 'Legacy executable missing.'}
    $app=Start-Process $exe -ArgumentList '--smoke-test' -PassThru
    if(-not $app.WaitForExit(180000)){throw 'Legacy actual GUI smoke did not finish.'}
    if($app.ExitCode -ne 0){throw 'Legacy GUI smoke failed.'}
    $disable=Start-Process $exe -ArgumentList '--autostart-disable' -PassThru
    if(-not $disable.WaitForExit(90000) -or $disable.ExitCode -ne 0){throw 'Legacy login startup disable failed.'}
    if(-not(Test-Path -LiteralPath $data -PathType Container)){throw 'Legacy profile was not created.'}
    Set-Content -LiteralPath $marker -Value 'legacy-profile-preserved'
    & python tests/windows_cross_account_export.py --pilot (Join-Path $dest 'frp-pilot.exe') --out $ExportBackup
    if($LASTEXITCODE -ne 0){throw 'Legacy cross-account profile export failed.'}
    # Legacy successful migration uses its ordinary installed uninstaller.
    # The self-copy parent exit is NOT an actual child guard-exit proof.
    $legacyUninstaller=Join-Path $dest 'uninstall.exe'
    $parent=Start-Process $legacyUninstaller -ArgumentList '/S' -Wait -PassThru
    Write-Output "LEGACY_UNINSTALL_PARENT_EXIT=$($parent.ExitCode)"
    if($parent.ExitCode -ne 0){throw 'Legacy uninstaller parent reported failure.'}
    $deadline=[DateTime]::UtcNow.AddSeconds(30)
    while(((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $legacyUninstaller)) -and [DateTime]::UtcNow -lt $deadline){Start-Sleep -Milliseconds 250}
    if((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $legacyUninstaller)){throw 'Legacy uninstall did not actually remove installed binaries.'}
    if(-not(Test-Path -LiteralPath $marker -PathType Leaf) -or (Get-Content -LiteralPath $marker -Raw).Trim() -cne 'legacy-profile-preserved'){throw 'Legacy uninstall removed user profile.'}
    Write-Output 'PASS immutable v0.1.0 actual install, GUI, login startup disable, uninstall, user profile preservation'
} finally {
    if(Test-Path -LiteralPath $asset){Remove-Item -LiteralPath $asset -Force}
}
