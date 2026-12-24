# Hosted test-only helper. NSIS uninstallers self-copy by default; the
# original parent exit code cannot prove the copied child's result. See
# https://nsis.sourceforge.io/Docs/AppendixD.html
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows'){throw 'Disposable hosted Windows fixture only.'}
function Invoke-FrpTestUninstaller([string]$Uninstaller,[string]$InstallDir) {
    if(-not(Test-Path -LiteralPath $Uninstaller -PathType Leaf)){throw 'Installed uninstaller missing.'}
    $tempDir=Join-Path $env:RUNNER_TEMP ("frp-nsis-uninstall-"+[Guid]::NewGuid().ToString('N'))
    if(Test-Path -LiteralPath $tempDir){throw 'Unexpected fixture directory collision.'}
    $null=New-Item -ItemType Directory -Path $tempDir
    $copy=Join-Path $tempDir 'uninstall.exe'
    $process=$null
    try{
        Copy-Item -LiteralPath $Uninstaller -Destination $copy
        if((Get-FileHash -LiteralPath $copy -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $Uninstaller -Algorithm SHA256).Hash){throw 'Uninstaller copy hash mismatch.'}
        # _?= must be the last raw argument, without quotes even for spaces.
        # Use the actual process handle instead of ShellExecute/parent exit.
        $psi=[Diagnostics.ProcessStartInfo]::new()
        $psi.FileName=$copy
        $psi.Arguments="/S _?="+$InstallDir
        $psi.WorkingDirectory=$tempDir
        $psi.UseShellExecute=$false
        $psi.CreateNoWindow=$true
        $process=[Diagnostics.Process]::Start($psi)
        if(-not $process.WaitForExit(120000)){throw 'Actual uninstaller did not exit within deadline.'}
        $result=$process.ExitCode
        Write-Host "NSIS_ACTUAL_CHILD_EXIT=$result"
        return $result
    }finally{
        if($null -ne $process){$process.Dispose()}
        # Windows may briefly retain a mapped executable or scan it. Cleanup
        # this exact disposable copy, but never mask the observed process
        # outcome or exception. No force-kill or ACL/policy adjustment.
        for($i=0;$i -lt 20;$i++){
            if(-not(Test-Path -LiteralPath $tempDir)){break}
            try{
                if(Test-Path -LiteralPath $copy){Remove-Item -LiteralPath $copy -Force -ErrorAction Stop}
                Remove-Item -LiteralPath $tempDir -Force -ErrorAction Stop
                break
            }catch{Start-Sleep -Milliseconds 250}
        }
        if(Test-Path -LiteralPath $tempDir){Write-Warning 'Disposable NSIS copy cleanup deferred to hosted runner teardown.'}
    }
}
function Get-FrpTestGuardExit([string]$Hook) {
    $source=Get-Content -LiteralPath $Hook -Raw
    $match=[regex]::Match($source,'!define FRP_BOOT_GUARD "([A-Za-z0-9+/=]+)"')
    if(-not $match.Success){throw 'Embedded installer guard missing.'}
    $nativePs=Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $process=Start-Process $nativePs -ArgumentList @('-NoLogo','-NoProfile','-NonInteractive','-EncodedCommand',$match.Groups[1].Value) -WindowStyle Hidden -Wait -PassThru
    return $process.ExitCode
}
