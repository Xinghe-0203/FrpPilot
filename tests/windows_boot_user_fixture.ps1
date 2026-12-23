param(
    [switch]$Worker,
    [switch]$DiagnosticOnly,
    [string]$Pilot,
    [string]$Desktop,
    [string]$Archive,
    [string]$Python,
    [string]$TestId
)
# Disposable GitHub-hosted Windows qualification ONLY. Production has no
# identity override. Never alter UAC, token integrity, desktop ACL or policy.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Ordinary-user boot fixture restricted to disposable CI.' }
function Get-IdentityFacts {
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    $admin=$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $groups=@(& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv /nh)
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect actual Windows token.' }
    $medium=@($groups | Where-Object { $_ -match 'S-1-16-8192(?:,|")' }).Count -gt 0
    $high=@($groups | Where-Object { $_ -match 'S-1-16-(12288|16384)(?:,|")' }).Count -gt 0
    return @{sid=$sid; ordinary=($sid -match '^S-1-5-21-(\d+-){3}\d+$' -and -not $sid.EndsWith('-500')); rid500=$sid.EndsWith('-500'); admin=$admin; medium=$medium; high=$high}
}
function Safe-Facts($facts,[string]$label) {
    Write-Output ("{0}: ordinary={1} rid500={2} admin_token={3} medium={4} high={5}" -f $label,$facts.ordinary,$facts.rid500,$facts.admin,$facts.medium,$facts.high)
}
function Get-Lua {
    return Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name EnableLUA
}
if ($Worker) {
    # Never inherit the metadata token into the preliminary identity/UAC
    # subprocesses. Restore only immediately before Python's seed harness.
    $metadata=$env:FRP_PILOT_CI_METADATA_TOKEN
    Remove-Item Env:FRP_PILOT_CI_METADATA_TOKEN -ErrorAction SilentlyContinue
    $facts=Get-IdentityFacts
    Safe-Facts $facts 'BOOT_WORKER_IDENTITY'
    $sameSid=$facts.sid -ceq $env:FRP_BOOT_EXPECTED_SID
    Write-Output "BOOT_WORKER_SAME_SID=$sameSid"
    if (-not $sameSid -or -not $facts.ordinary -or $facts.admin -or -not $facts.medium -or $facts.high -or (Get-Lua) -ne 1) {
        throw 'Worker must be ordinary same-user split-token medium, with existing UAC enabled.'
    }
    # Alternate credential processes can inherit parent environment. Resolve
    # the loaded account's real profile through known-folder APIs instead.
    $local=[Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
    $profile=[Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)
    if ([string]::IsNullOrWhiteSpace($local) -or [string]::IsNullOrWhiteSpace($profile)) { throw 'Worker profile was not loaded.' }
    $profileMatches=$local.StartsWith($profile+'\',[StringComparison]::OrdinalIgnoreCase)
    Write-Output "BOOT_WORKER_PROFILE_MATCH=$profileMatches"
    if (-not $profileMatches) { throw 'Worker known-folder profile mismatch.' }
    $env:LOCALAPPDATA=$local; $env:USERPROFILE=$profile
    $env:TEMP=Join-Path $local 'Temp'; $env:TMP=$env:TEMP
    $null=New-Item -ItemType Directory -Path $env:TEMP -Force
    # Prove same-user UAC elevation is possible on this unchanged runner.
    # This is a read-only token check, not the background service.
    $probe = @'
$e=[Security.Principal.WindowsIdentity]::GetCurrent()
$p=[Security.Principal.WindowsPrincipal]::new($e)
if($e.User.Value -cne $env:FRP_BOOT_EXPECTED_SID -or -not $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){exit 1}
exit 0
'@
    # UAC may not inherit custom env; bind exact expected SID in fixed script
    # (SID is not a credential; it is never printed).
    $probe=$probe.Replace('$env:FRP_BOOT_EXPECTED_SID',("'"+$facts.sid+"'"))
    $encoded=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($probe))
    try {
        $elevated=Start-Process -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -ArgumentList @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-EncodedCommand',$encoded) -Verb RunAs -WindowStyle Hidden -PassThru
        if(-not $elevated.WaitForExit(90000)){throw 'Same-user UAC probe timed out.'}
        if($elevated.ExitCode -ne 0){throw 'Same-user UAC token identity/elevation proof failed.'}
    } catch { Write-Output 'BOOT_WORKER_UAC_PROBE_FAILED'; throw 'Same-user UAC probe did not succeed on this runner.' }
    Write-Output 'PASS same-user ordinary split-token UAC registration context'
    if ($DiagnosticOnly) { return }
    if ($TestId -cnotmatch '^[a-f0-9]{32}$') { throw 'Invalid worker test ID.' }
    $env:FRP_BOOT_TEST_ID=$TestId
    $env:FRP_BOOT_FIXTURE_WORKER='1'
    $env:PYTHONDONTWRITEBYTECODE='1'
    # Python imports scrub scoped metadata token from child environment;
    # only the actual seed manager receives the credential.
    try {
        if($metadata){$env:FRP_PILOT_CI_METADATA_TOKEN=$metadata}
        & $Python (Join-Path $PSScriptRoot 'boot_daemon_e2e.py') --pilot $Pilot --archive $Archive --scheduler-script (Join-Path $PSScriptRoot 'windows_boot_task.ps1') --desktop $Desktop
        if($LASTEXITCODE -ne 0){throw "Ordinary-user boot fixture failed (exit=$LASTEXITCODE)."}
    } finally {
        Remove-Item Env:FRP_PILOT_CI_METADATA_TOKEN -ErrorAction SilentlyContinue
        $metadata=$null
    }
    return
}

$runner=Get-IdentityFacts
Safe-Facts $runner 'BOOT_RUNNER_IDENTITY'
$lua=Get-Lua
Write-Output "BOOT_RUNNER_ENABLE_LUA=$lua"
if($lua -ne 1){
    throw 'Existing hosted Windows runner has UAC disabled. Production split-token pre-login qualification cannot be proven; no UAC changes made.'
}
if(-not $runner.admin){throw 'CI account provisioning requires runner administrator privileges.'}
$id=[Guid]::NewGuid().ToString('N')
$name="frpbt"+$id.Substring(0,12)
$random=New-Object byte[] 32
$rng=[Security.Cryptography.RandomNumberGenerator]::Create()
$rng.GetBytes($random); $rng.Dispose()
$password=[SecureString]::new()
foreach($char in ("Aa1!"+[Convert]::ToBase64String($random)).ToCharArray()){ $password.AppendChar($char) }
$password.MakeReadOnly(); [Array]::Clear($random,0,$random.Length)
$stage=Join-Path ([Environment]::GetFolderPath([Environment+SpecialFolder]::CommonApplicationData)) ("frp-pilot-ci-"+$id)
$user=$null; $userSid=''; $created=$false; $process=$null; $canCleanup=$true; $phase='account'
function Check-NativeExit([string]$phase) { if($LASTEXITCODE -ne 0){throw "$phase failed (exit=$LASTEXITCODE)"} }
function Write-TaskAdminEvents([string]$taskName) {
    try {
        $channel=Get-WinEvent -ListLog 'Microsoft-Windows-TaskScheduler/Operational' -ErrorAction Stop
        if(-not $channel.IsEnabled){Write-Output 'BOOT_TASK_ADMIN_EVENTS disabled';return}
        $events=@(Get-WinEvent -FilterHashtable @{LogName='Microsoft-Windows-TaskScheduler/Operational';StartTime=(Get-Date).AddMinutes(-5);Id=@(100,101,102,103,107,110,111,129,140,141,200,201,202,203,204,205,311,322)} -MaxEvents 256 -ErrorAction Stop)
        $count=0
        foreach($event in $events){
            $xml=[xml]$event.ToXml()
            $node=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='TaskName']")
            if($null -eq $node -or $node.InnerText -ine ("\"+$taskName)){continue}
            $count++
            if($count -gt 16){break}
            $code='none'
            foreach($field in @('ResultCode','ErrorValue','ErrorCode','ExitCode','Result')){
                $fieldNode=$xml.SelectSingleNode("//*[local-name()='Data' and @Name='$field']")
                if($null -ne $fieldNode -and $fieldNode.InnerText -match '^(0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})$'){$code=$fieldNode.InnerText;break}
            }
            Write-Output ("BOOT_TASK_ADMIN_EVENT id={0} result={1}" -f $event.Id,$code)
        }
        if($count -eq 0){Write-Output 'BOOT_TASK_ADMIN_EVENTS none'}
    } catch { Write-Output 'BOOT_TASK_ADMIN_EVENTS unavailable' }
}
function Copy-Verified([string]$src,[string]$dest) {
    Copy-Item -LiteralPath $src -Destination $dest
    if((Get-FileHash -LiteralPath $src -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash){throw 'Staged file hash mismatch.'}
}
try {
    if(Get-LocalUser -Name $name -ErrorAction SilentlyContinue){throw 'Unexpected test account collision.'}
    $user=New-LocalUser -Name $name -Password $password -Description 'Disposable FRP Pilot hosted CI user'
    $created=$true
    $userSid=$user.SID.Value
    if($userSid.EndsWith('-500') -or $userSid -notmatch '^S-1-5-21-(\d+-){3}\d+$'){throw 'Not an ordinary created account.'}
    $phase='membership'
    $admins=Get-LocalGroup -SID ([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
    Add-LocalGroupMember -Group $admins -Member $user
    $phase='stage'
    $null=New-Item -ItemType Directory -Path $stage
    # Dedicated stage: private ACL grants only this test account read/execute,
    # runner administrators and SYSTEM full control. No user profile ACL changes.
    & "$env:SystemRoot\System32\icacls.exe" $stage /inheritance:r /grant:r "*${userSid}:(OI)(CI)RX" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
    Check-NativeExit 'Private staged fixture ACL'
    Copy-Verified $PSCommandPath (Join-Path $stage 'windows_boot_user_fixture.ps1')
    if(-not $DiagnosticOnly){
        Copy-Verified $Pilot (Join-Path $stage 'frp-pilot.exe')
        Copy-Verified $Desktop (Join-Path $stage 'frp-pilot-desktop.exe')
        Copy-Verified $Archive (Join-Path $stage 'frp-archive')
        Copy-Verified (Join-Path $PSScriptRoot 'boot_daemon_e2e.py') (Join-Path $stage 'boot_daemon_e2e.py')
        Copy-Verified (Join-Path $PSScriptRoot 'loopback_e2e.py') (Join-Path $stage 'loopback_e2e.py')
        Copy-Verified (Join-Path $PSScriptRoot '../desktop/src/windows_boot_task.ps1') (Join-Path $stage 'windows_boot_task.ps1')
    }
    $psi=[Diagnostics.ProcessStartInfo]::new()
    $psi.FileName="$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $psi.UseShellExecute=$false
    $psi.CreateNoWindow=$true
    $psi.RedirectStandardOutput=$true; $psi.RedirectStandardError=$true
    $psi.UserName=$name; $psi.Domain=$env:COMPUTERNAME; $psi.Password=$password; $psi.LoadUserProfile=$true
    $psi.WorkingDirectory=$stage
    $workerScript=Join-Path $stage 'windows_boot_user_fixture.ps1'
    $psi.Arguments="-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$workerScript`" -Worker"
    if($DiagnosticOnly){$psi.Arguments+=" -DiagnosticOnly"}
    else{
        $pythonPath=(Get-Command python.exe -ErrorAction Stop).Source
        $p=Join-Path $stage 'frp-pilot.exe'; $d=Join-Path $stage 'frp-pilot-desktop.exe'; $a=Join-Path $stage 'frp-archive'
        $psi.Arguments+=" -Pilot `"$p`" -Desktop `"$d`" -Archive `"$a`" -Python `"$pythonPath`" -TestId $id"
    }
    # No ambient secrets. Only the already narrowly scoped metadata token,
    # in environment (never command line, staged file, account password or log).
    $psi.EnvironmentVariables.Clear()
    foreach($key in @('SystemRoot','WINDIR','PATH','COMSPEC','PATHEXT','ProgramData','COMPUTERNAME','SystemDrive','PROCESSOR_ARCHITECTURE','PROCESSOR_ARCHITEW6432','NUMBER_OF_PROCESSORS','ProgramFiles','ProgramFiles(x86)','CommonProgramFiles')){
        $value=[Environment]::GetEnvironmentVariable($key)
        if($null -ne $value){$psi.EnvironmentVariables[$key]=$value}
    }
    $psi.EnvironmentVariables['GITHUB_ACTIONS']='true'
    $psi.EnvironmentVariables['FRP_BOOT_EXPECTED_SID']=$userSid
    if(-not $DiagnosticOnly -and $env:FRP_PILOT_CI_METADATA_TOKEN){
        $psi.EnvironmentVariables['FRP_PILOT_CI_METADATA_TOKEN']=$env:FRP_PILOT_CI_METADATA_TOKEN
    }
    $phase='worker-launch'
    $process=[Diagnostics.Process]::Start($psi)
    $null=$psi.EnvironmentVariables.Remove('FRP_PILOT_CI_METADATA_TOKEN')
    $phase='worker-result'
    $out=$process.StandardOutput.ReadToEndAsync()
    $err=$process.StandardError.ReadToEndAsync()
    $timeout=if($DiagnosticOnly){180000}else{900000}
    if(-not $process.WaitForExit($timeout)){
        $canCleanup=$false
        $process.Kill()
        throw 'Ordinary-user qualification worker timed out.'
    }
    $lines=($out.GetAwaiter().GetResult()+"`n"+$err.GetAwaiter().GetResult()) -split '\r?\n'
    foreach($line in $lines | Select-Object -Last 80){
        if($line -match '^(PASS (same-user ordinary split-token UAC registration context|actual medium-user seed private root owner|official FRP boot-owned TLS/encrypted/compressed TCP relay with no desktop attached|authenticated desktop attach and independently owned graceful shutdown|registered S4U BootTrigger on-demand in noninteractive Session 0, verified SID, actual native desktop attach, active-task overwrite/remove rejection, disable/stop/re-enable/start/remove \(not cold reboot\))|BOOT_WORKER_(IDENTITY: ordinary=(True|False) rid500=(True|False) admin_token=(True|False) medium=(True|False) high=(True|False)|SAME_SID=(True|False)|PROFILE_MATCH=(True|False)|UAC_PROBE_FAILED)|FRP_TASK_ERROR (preflight|identity|paths|scheduler|lookup|ownership|mutation|snapshot) -?[0-9]+|FRP_TASK_IDENTITY match=(true|false) ordinary=(true|false) rid500=(true|false)|FRP_FIXTURE_ERROR [a-z-]{1,40} [A-Za-z0-9_.]{1,80} -?[0-9]+|WARNING disposable task cleanup requires runner teardown)$'){
            Write-Output $line
        } elseif($line -match '^(BOOT_TASK_STATUS (unavailable|phase=(register|start|waiting|failed) state=(missing|disabled|ready|queued|running) enabled=(true|false) instances=[0-9]{1,3} result=0x[0-9A-F]{8})|BOOT_STARTUP_STATUS (unavailable|stale|phase=[a-z-]{1,32} state=(starting|ready|failed|stopped) reason=[a-z][a-z0-9-]{0,47} os_code=-?[0-9]{1,11})|BOOT_DAEMON_PROCESS (unavailable|matches=[0-9]{1,5} session0=[0-9]{1,5} sid_match=[0-9]{1,5} sid_unknown=[0-9]{1,5})|BOOT_TASK_EVENT id=[0-9]{1,5} result=(none|0x[0-9a-fA-F]{1,8}|-?[0-9]{1,10})|BOOT_TASK_EVENTS (unavailable|none|disabled))$'){
            Write-Output $line
        } elseif($line -match '^(RuntimeError|AssertionError):'){
            # No arbitrary exception message (could contain URLs or paths).
            $kind=$Matches[1]
            if($line -match '(PowerShell fixture [a-z-]{1,40} failed \(exit=[0-9]+\)|Production scheduler (Status|Register|Start|Disable|Enable|Remove) failed \(exit=[0-9]+\)|Condition not satisfied after [0-9]+s|Scheduled boot task exited before readiness \(result=0x[0-9A-F]{8}\)|Scheduled boot task did not publish endpoint within [0-9]+s|Native GUI boot attach qualification failed|Boot task is not running in noninteractive Session 0|Unexpected boot worker SID|Seed root owner differs from ordinary test account|Expected same-user medium worker|Worker known-folder mismatch|Original task daemon still running|Stale descriptor key reused|Unexpected status [0-9]+|Unexpected success for (Register|Remove) on active owned task)'){
                Write-Output "Boot worker $kind : $($Matches[1])"
            } else { Write-Output "Boot worker $kind (see fixture trace line)" }
        } elseif($line -match '^\s*File "[^"]+", line ([0-9]+), in ([A-Za-z0-9_<>]+)'){
            Write-Output "Boot fixture trace line $($Matches[1]) function $($Matches[2])"
        } elseif($line -match 'FullyQualifiedErrorId\s*:\s*([A-Za-z0-9_.-]{1,80})'){
            Write-Output "Boot worker error id=$($Matches[1])"
        }
    }
    if($process.ExitCode -ne 0){throw "Ordinary-user qualification failed (exit=$($process.ExitCode))."}
} catch {
    $e=$_.Exception
    while($null -ne $e.InnerException){$e=$e.InnerException}
    Write-Output "BOOT_WRAPPER_ERROR phase=$phase type=$($e.GetType().Name) HRESULT=$($e.HResult)"
    if($created -and -not $DiagnosticOnly -and $phase -eq 'worker-result') {
        Write-TaskAdminEvents "FRP-Pilot-Boot-$userSid-test-$id"
    }
    throw 'Ordinary-user Windows boot qualification failed; see sanitized phase diagnostic above.'
} finally {
    # Only remove our exact isolated task/account. Never force-stop a task;
    # uncertain active state stays for disposable runner teardown.
    if($created -and -not $DiagnosticOnly){
        try{
            $svc=New-Object -ComObject Schedule.Service; $svc.Connect(); $folder=$svc.GetFolder('\')
            $task=$null; $taskName="FRP-Pilot-Boot-$userSid-test-$id"
            try{$task=$folder.GetTask($taskName)}catch{
                $e=$_.Exception;$missing=$false
                while($null -ne $e){if($e.HResult -in @(-2147024894,-2147024893,-2147216625)){$missing=$true;break};$e=$e.InnerException}
                if(-not $missing){throw}
            }
            if($null -ne $task){
                $d=$task.Definition
                if($d.RegistrationInfo.Source -cne 'io.frppilot.desktop.boot.v1' -or $d.Actions.Count -ne 1 -or $d.Actions.Item(1).Path -ine (Join-Path $stage 'frp-pilot.exe')){throw 'Unexpected test-task ownership.'}
                $task.Enabled=$false
                if($task.State -in @(2,4) -or $task.GetInstances(0).Count -ne 0){throw 'Test task still active.'}
                $folder.DeleteTask($taskName,0)
            }
        } catch {
            $canCleanup=$false
            Write-Output 'WARNING disposable task cleanup requires runner teardown'
        }
    }
    if($canCleanup){
        if($created){try{Remove-LocalUser -SID $user.SID}catch{Write-Output 'WARNING disposable account cleanup requires runner teardown'}}
        if(Test-Path -LiteralPath $stage){Remove-Item -LiteralPath $stage -Recurse -Force}
    }
    $password.Dispose()
    if($null -ne $process){$process.Dispose()}
}
