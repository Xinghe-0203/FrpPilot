# Actual native Windows accessibility control invocation, disposable host only.
# No DOM event injection, no direct native command invocation, no elevation.
param([Parameter(Mandatory=$true)][int]$ProcessId,
      [Parameter(Mandatory=$true)][ValidateSet('Inspect','Enable','Remove')][string]$Action)
$ErrorActionPreference='Stop'
$script:UiaPhase='preflight'
$script:UiaBudget=[Diagnostics.Stopwatch]::StartNew()
trap {
    $e=$_.Exception
    while($null -ne $e.InnerException){$e=$e.InnerException}
    Write-Output ("UIA_FAILURE action={0} phase={1} hresult={2}" -f $Action,$script:UiaPhase,$e.HResult)
    exit 1
}
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
   $env:RUNNER_OS -ne 'Windows' -or $env:FRP_BOOT_FIXTURE_WORKER -ne '1'){throw 'Disposable dedicated standard user fixture only.'}
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$script:UiaPhase='identity'
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$process=Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId"
$expectedExe=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'FRP Pilot\frp-pilot-desktop.exe'
if($null -eq $process -or $process.ExecutablePath -ine $expectedExe -or
   (Invoke-CimMethod -InputObject $process -MethodName GetOwnerSid).Sid -cne $identity.User.Value){throw 'Target GUI does not have expected installed image and same user identity.'}
$windowFilter=[System.Windows.Automation.AndCondition]::new([System.Windows.Automation.Condition[]]@(
    [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ProcessIdProperty,$ProcessId),
    [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty,[System.Windows.Automation.ControlType]::Window),
    [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::IsOffscreenProperty,$false)))
function Wait-Element($Root,$Scope,$Filter,[int]$Seconds) {
    $watch=[Diagnostics.Stopwatch]::StartNew()
    while($watch.Elapsed.TotalSeconds -lt $Seconds -and $script:UiaBudget.Elapsed.TotalSeconds -lt 100){
        try { $e=$Root.FindFirst($Scope,$Filter); if($null -ne $e){return $e} }catch{}
        Start-Sleep -Milliseconds 200
    }
    throw 'Native accessible GUI element not observed within deadline.'
}
$script:UiaPhase='window'
Write-Output "UIA_PHASE action=$Action phase=window"
try{
    $window=Wait-Element ([System.Windows.Automation.AutomationElement]::RootElement) ([System.Windows.Automation.TreeScope]::Children) $windowFilter 40
}catch{
    if($Action -eq 'Inspect'){Write-Output 'HOSTED_UIA_UNAVAILABLE window-not-accessible';exit 31}
    throw
}
function Named([string]$Name,[int]$Seconds=20) {
    $condition=[System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,$Name)
    return Wait-Element $window ([System.Windows.Automation.TreeScope]::Descendants) $condition $Seconds
}
function Uia-Boolean($Value) {
    if($null -eq $Value){return 'unknown'}
    return ([bool]$Value).ToString().ToLowerInvariant()
}
function Write-UiaState($Found,$Enabled,$Offscreen,$CanInvoke) {
    Write-Output ("UIA_STATE action={0} found={1} enabled={2} offscreen={3} invoke={4}" -f $Action,(Uia-Boolean $Found),(Uia-Boolean $Enabled),(Uia-Boolean $Offscreen),(Uia-Boolean $CanInvoke))
}
function Invoke-ActionButton([string]$Name,[int]$Seconds=40) {
    $condition=[System.Windows.Automation.AndCondition]::new([System.Windows.Automation.Condition[]]@(
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty,$Name),
        [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::ControlTypeProperty,[System.Windows.Automation.ControlType]::Button)))
    $watch=[Diagnostics.Stopwatch]::StartNew()
    Write-Output "UIA_PHASE action=$Action phase=ready"
    $found=$null;$enabled=$null;$offscreen=$null;$canInvoke=$null
    $scrollRequested=$false
    while($watch.Elapsed.TotalSeconds -lt $Seconds -and $script:UiaBudget.Elapsed.TotalSeconds -lt 100){
        $script:UiaPhase='ready'
        $invokeToUse=$null
        $found=$null;$enabled=$null;$offscreen=$null;$canInvoke=$null
        try {
            # React may replace or temporarily disable a control during a focus
            # refresh. Reacquire it on every poll, including after scrolling.
            $element=$window.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$condition)
            $found=($null -ne $element)
            if($found){
                $enabled=$element.Current.IsEnabled
                $offscreen=$element.Current.IsOffscreen
                $invoke=$null
                $canInvoke=$element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$invoke)
                if($offscreen -and -not $scrollRequested){
                    $scrollRequested=$true
                    $scroll=$null
                    if($element.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern,[ref]$scroll)){
                        $script:UiaPhase='scroll'
                        ([System.Windows.Automation.ScrollItemPattern]$scroll).ScrollIntoView()
                    }
                } elseif($enabled -and $canInvoke){
                    # InvokePattern is an accessibility action. It can activate
                    # an enabled button below the fold on a small runner display.
                    $invokeToUse=$invoke
                }
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
        } catch [System.Runtime.InteropServices.COMException] {
        } catch [System.InvalidOperationException] {
        }
        if($null -ne $invokeToUse){
            Write-UiaState $found $enabled $offscreen $canInvoke
            $script:UiaPhase='invoke'
            Write-Output "UIA_PHASE action=$Action phase=invoke"
            # Never retry Invoke: an exception here may follow a committed action.
            ([System.Windows.Automation.InvokePattern]$invokeToUse).Invoke()
            return
        }
        Start-Sleep -Milliseconds 200
    }
    $script:UiaPhase='ready'
    Write-UiaState $found $enabled $offscreen $canInvoke
    throw 'Native action control did not become enabled and invokable within deadline.'
}
$script:UiaPhase='panel'
Write-Output "UIA_PHASE action=$Action phase=panel"
if($Action -eq 'Inspect'){
    $all=$window.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition)
    if($all.Count -eq 0){Write-Output 'HOSTED_UIA_UNAVAILABLE no-accessibility-descendants';exit 31}
    if(-not $window.Current.Name.StartsWith('FRP Pilot')){throw 'Main dashboard window title not observed.'}
    $null=Named '启动与后台运行' 45
    $null=Named '已登记，未启用'
    $null=Named '启用开机自启'
    Write-Output 'PASS actual native startup preferences accessible'
    exit 0
}
if($Action -eq 'Enable'){
    $null=Named '启动与后台运行' 45
    Invoke-ActionButton '启用开机自启'
    # The GUI sends the change to the native worker asynchronously. Wait for
    # the returned registration state before the external scheduler probe.
    $script:UiaPhase='post-state'
    Write-Output "UIA_PHASE action=$Action phase=post-state"
    $null=Named '关闭开机自启' 40
}else{
    Invoke-ActionButton '移除开机任务'
    $script:UiaPhase='post-state'
    Write-Output "UIA_PHASE action=$Action phase=post-state"
    $null=Named '移除开机任务？'
    Invoke-ActionButton '确认停止并移除'
}
Write-Output "PASS actual native accessible control invoked: $Action (independent task/relay check follows)"
