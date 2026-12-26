# Actual native Windows accessibility control invocation, disposable host only.
# No DOM event injection, no direct native command invocation, no elevation.
param([Parameter(Mandatory=$true)][int]$ProcessId,
      [Parameter(Mandatory=$true)][ValidateSet('Inspect','Enable','Remove')][string]$Action)
$ErrorActionPreference='Stop'
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
   $env:RUNNER_OS -ne 'Windows' -or $env:FRP_BOOT_FIXTURE_WORKER -ne '1'){throw 'Disposable dedicated standard user fixture only.'}
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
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
    while($watch.Elapsed.TotalSeconds -lt $Seconds){
        try { $e=$Root.FindFirst($Scope,$Filter); if($null -ne $e){return $e} }catch{}
        Start-Sleep -Milliseconds 200
    }
    throw 'Native accessible GUI element not observed within deadline.'
}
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
function Invoke-Visible($Element) {
    $scroll=$null
    if($Element.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern,[ref]$scroll)){
        ([System.Windows.Automation.ScrollItemPattern]$scroll).ScrollIntoView()
    }
    if(-not $Element.Current.IsEnabled -or $Element.Current.IsOffscreen){throw 'Action control unavailable or offscreen.'}
    $invoke=$null
    if(-not $Element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$invoke)){throw 'Accessible link does not expose native InvokePattern.'}
    ([System.Windows.Automation.InvokePattern]$invoke).Invoke()
}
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
    Invoke-Visible (Named '启用开机自启')
    # The GUI sends the change to the native worker asynchronously. Wait for
    # the returned registration state before the external scheduler probe.
    $null=Named '关闭开机自启' 40
}else{
    Invoke-Visible (Named '移除开机任务')
    $null=Named '移除开机任务？'
    Invoke-Visible (Named '确认停止并移除')
}
Write-Output "PASS actual native accessible control invoked: $Action (independent task/relay check follows)"
