param([string]$encoded)
$ErrorActionPreference = 'Stop'
Import-Module Microsoft.PowerShell.Management, Microsoft.PowerShell.Utility
$PSModuleAutoLoadingPreference = 'None'
$definition = Join-Path $PSScriptRoot 'task.json'
$calls = Join-Path $PSScriptRoot 'calls'
$ps = Join-Path $PSHOME 'powershell.exe'
function Get-ScheduledTask {
    [CmdletBinding()]param([string]$TaskName, [string]$TaskPath)
    if (Test-Path -LiteralPath $definition) {
        $value = Get-Content -Raw -LiteralPath $definition | ConvertFrom-Json
        if ((!$TaskName -or $value.TaskName -eq $TaskName) -and (!$TaskPath -or $value.TaskPath -eq $TaskPath)) { $value }
    }
}
function New-ScheduledTaskAction {
    param([string]$Execute, [string]$Argument)
    [pscustomobject]@{Execute = $Execute; Arguments = $Argument}
}
function New-ScheduledTaskTrigger {
    param([switch]$AtLogOn, [string]$User, [switch]$Once, [datetime]$At, [timespan]$RepetitionInterval)
    if ($AtLogOn -and $User) { 'logon'; return }
    if ($Once -and $At -and $RepetitionInterval.TotalMinutes -eq 1) { 'retry'; return }
    throw 'unexpected trigger'
}
function New-ScheduledTaskPrincipal {
    param([string]$UserId, [string]$LogonType, [string]$RunLevel)
    if (!$UserId -or $LogonType -ne 'Interactive' -or $RunLevel -ne 'Limited') { throw 'unexpected principal' }
    'interactive limited'
}
function New-ScheduledTaskSettingsSet {
    param([string]$MultipleInstances, [switch]$StartWhenAvailable, [switch]$AllowStartIfOnBatteries,
          [switch]$DontStopIfGoingOnBatteries, [timespan]$ExecutionTimeLimit)
    if ($MultipleInstances -ne 'IgnoreNew' -or !$StartWhenAvailable -or !$AllowStartIfOnBatteries -or
        !$DontStopIfGoingOnBatteries -or $ExecutionTimeLimit.TotalMinutes -ne 1) { throw 'unexpected settings' }
    'settings'
}
function Register-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\', $Action, [string[]]$Trigger, $Principal, $Settings, [switch]$Force)
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ($TaskName -ne "Agentpack Gateway-$sid" -or $TaskPath -ne '\' -or $Principal -ne 'interactive limited' -or
        ($Trigger -join ',') -ne 'logon,retry' -or $Settings -ne 'settings' -or !$Force) { throw 'unexpected task registration' }
    @{TaskName=$TaskName; TaskPath=$TaskPath; Actions=@($Action); Enabled=$true} | ConvertTo-Json -Compress |
        Set-Content -LiteralPath $definition -Encoding UTF8
    Add-Content -LiteralPath $calls -Value 'register'
}
function Start-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\')
    $current = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath
    if (!$current.Enabled -or $current.Actions[0].Arguments -notmatch ' -EncodedCommand ([A-Za-z0-9+/=]+)$') { throw 'missing launcher' }
    Add-Content -LiteralPath $calls -Value 'start'
    & ([scriptblock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))))
}
function New-CimInstance {
    param([string]$ClassName, [switch]$ClientOnly, $Property)
    if ($ClassName -ne 'Win32_ProcessStartup' -or !$ClientOnly -or
        $Property.CreateFlags -ne 1024 -or $Property.ShowWindow -ne 0) { throw 'unexpected launcher options' }
    $Property
}
function Invoke-CimMethod {
    param([string]$ClassName, [string]$MethodName, $Arguments)
    if ($ClassName -ne 'Win32_Process' -or $MethodName -ne 'Create' -or
        $Arguments.CommandLine -notmatch ' -EncodedCommand ([A-Za-z0-9+/=]+)$') { throw 'unexpected launcher' }
    $launch = $Matches[1]
    Add-Content -LiteralPath $calls -Value 'launch'
    Start-Process -FilePath $ps -ArgumentList "-NoProfile -NonInteractive -EncodedCommand $launch" -WindowStyle Hidden
    @{ ReturnValue = 0 }
}
function Disable-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\')
    $current = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath
    if (!$current) { throw 'missing task' }
    $current.Enabled = $false
    $current | ConvertTo-Json -Compress | Set-Content -LiteralPath $definition -Encoding UTF8
    Add-Content -LiteralPath $calls -Value 'disable'
}
function Unregister-ScheduledTask {
    param([string]$TaskName, [string]$TaskPath = '\', [switch]$Confirm)
    if (!(Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskPath)) { throw 'missing task' }
    Remove-Item -LiteralPath $definition
    Add-Content -LiteralPath $calls -Value 'unregister'
}
& ([scriptblock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($encoded))))
