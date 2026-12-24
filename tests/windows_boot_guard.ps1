param([Parameter(Mandatory=$true)][string]$Installer,[Parameter(Mandatory=$true)][string]$InstallDir)
# Disposable GitHub Windows runner only. Never test an actual enabled task,
# and never replace/delete a task we did not create.
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Installer guard fixture is restricted to disposable CI.' }
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'windows_nsis_test_helpers.ps1')
$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$name="FRP-Pilot-Boot-$sid"
$source="frp-pilot-ci-disabled-guard-$([Guid]::NewGuid())"
$scheduler=New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder=$scheduler.GetFolder('\')
function Lookup {
    try { return $folder.GetTask($name) }
    catch {
        $e=$_.Exception
        while ($null -ne $e) {
            if ($e.HResult -in @(-2147024894,-2147024893,-2147216625)) { return $null }
            $e=$e.InnerException
        }
        throw
    }
}
if ($null -ne (Lookup)) { throw 'Unexpected pre-existing normal task; not touching it.' }
$d=$scheduler.NewTask(0)
$d.RegistrationInfo.Source=$source
$d.Principal.UserId=$sid
$d.Principal.LogonType=3 # interactive token (never run fixture)
$d.Principal.RunLevel=0
$d.Settings.Enabled=$false
$d.Settings.AllowDemandStart=$false
$a=$d.Actions.Create(0)
$a.Path="$env:SystemRoot\System32\cmd.exe"
$a.Arguments='/c exit 0'
try {
    $task=$folder.RegisterTaskDefinition($name,$d,2,$sid,$null,3,$null)
    if ($task.Enabled -or $task.Definition.RegistrationInfo.Source -cne $source -or $task.GetInstances(0).Count -ne 0) {
        throw 'Inert test task invalid.'
    }
    $exe=Join-Path $InstallDir 'frp-pilot-desktop.exe'
    $sidecar=Join-Path $InstallDir 'frp-pilot.exe'
    $uninstaller=Join-Path $InstallDir 'uninstall.exe'
    foreach($p in @($exe,$sidecar,$uninstaller)){if(-not(Test-Path $p -PathType Leaf)){throw 'Installed fixture file missing.'}}
    $before=(Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
    $beforeSidecar=(Get-FileHash -LiteralPath $sidecar -Algorithm SHA256).Hash
    if((Get-FrpTestGuardExit (Join-Path $PSScriptRoot '../desktop/installer-hooks.nsh')) -ne 2){throw 'Exact guard did not identify inert fixture.'}
    $install=Start-Process $Installer -ArgumentList @('/S',"/D=$InstallDir") -Wait -PassThru
    if ($install.ExitCode -eq 0) { throw 'Installer accepted conflicting boot registration.' }
    $uninstallExit=Invoke-FrpTestUninstaller $uninstaller $InstallDir
    if ($uninstallExit -eq 0) { throw 'Uninstaller accepted conflicting boot registration.' }
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $before -or (Get-FileHash -LiteralPath $sidecar -Algorithm SHA256).Hash -ne $beforeSidecar) {
        throw 'Installer guard modified existing program.'
    }
    $task=Lookup
    if ($null -eq $task -or $task.Definition.RegistrationInfo.Source -cne $source -or $task.Enabled -or $task.GetInstances(0).Count -ne 0) { throw 'Installer guard modified inert task.' }
    Write-Output 'Actual NSIS install/uninstall guard rejected conflicting disabled boot task and preserved files.'
} finally {
    $task=Lookup
    if ($null -ne $task) {
        if ($task.Definition.RegistrationInfo.Source -cne $source -or $task.Enabled -or $task.GetInstances(0).Count -ne 0) {
            throw 'Refusing to remove changed or active test task.'
        }
        $folder.DeleteTask($name,0)
    }
}
