param([ValidateSet('On','Off')][string]$DesiredState)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$radio = [Windows.Devices.Radios.Radio,Windows.System.Devices,ContentType=WindowsRuntime]
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
} | Select-Object -First 1
function Wait-RadioOperation($operation, $type) {
    $task = $asTask.MakeGenericMethod($type).Invoke($null, @($operation))
    $task.Wait()
    $task.Result
}
$radios = Wait-RadioOperation ($radio::GetRadiosAsync()) ([Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]])
$bluetooth = @($radios | Where-Object Kind -eq Bluetooth)
if ($DesiredState -eq 'On' -and ($bluetooth | Where-Object State -eq On)) { exit 0 }
if ($DesiredState -eq 'Off') {
    $bluetooth = @($bluetooth | Where-Object State -eq On)
    if (!$bluetooth.Count) { exit 0 }
}
if (!$bluetooth.Count) { exit 1 }
$access = [Windows.Devices.Radios.RadioAccessStatus]
if ((Wait-RadioOperation ($radio::RequestAccessAsync()) $access) -ne 'Allowed') { exit 1 }
$failed = $false
foreach ($device in $bluetooth) {
    if ((Wait-RadioOperation ($device.SetStateAsync($DesiredState)) $access) -eq 'Allowed') {
        if ($DesiredState -eq 'On') { exit 0 }
    } else {
        $failed = $true
    }
}
if ($DesiredState -eq 'Off' -and !$failed) { exit 0 }
exit 1
