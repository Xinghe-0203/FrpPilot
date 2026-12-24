# Hosted test-only helper. NSIS uninstallers self-copy by default; the
# original parent exit code cannot prove the copied child's result. See
# https://nsis.sourceforge.io/Docs/AppendixD.html
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows'){throw 'Disposable hosted Windows fixture only.'}
function Invoke-FrpTestUninstaller([string]$Uninstaller,[string]$InstallDir) {
    if(-not(Test-Path -LiteralPath $Uninstaller -PathType Leaf)){throw 'Installed uninstaller missing.'}
    $copy=Join-Path $env:RUNNER_TEMP ("frp-nsis-uninstall-"+[Guid]::NewGuid().ToString('N')+'.exe')
    if(Test-Path -LiteralPath $copy){throw 'Unexpected fixture copy collision.'}
    try{
        Copy-Item -LiteralPath $Uninstaller -Destination $copy
        if((Get-FileHash -LiteralPath $copy -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $Uninstaller -Algorithm SHA256).Hash){throw 'Uninstaller copy hash mismatch.'}
        # _?= must be the last raw argument, without quotes even for spaces.
        $process=Start-Process $copy -ArgumentList ("/S _?="+$InstallDir) -Wait -PassThru
        return $process.ExitCode
    }finally{if(Test-Path -LiteralPath $copy){Remove-Item -LiteralPath $copy -Force}}
}
function Get-FrpTestGuardExit([string]$Hook) {
    $source=Get-Content -LiteralPath $Hook -Raw
    $match=[regex]::Match($source,'!define FRP_BOOT_GUARD "([A-Za-z0-9+/=]+)"')
    if(-not $match.Success){throw 'Embedded installer guard missing.'}
    $nativePs=Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $process=Start-Process $nativePs -ArgumentList @('-NoLogo','-NoProfile','-NonInteractive','-EncodedCommand',$match.Groups[1].Value) -WindowStyle Hidden -Wait -PassThru
    return $process.ExitCode
}
