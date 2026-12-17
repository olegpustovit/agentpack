$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$user = [Security.Principal.WindowsIdentity]::GetCurrent()
$name = 'Agentpack Gateway-' + $user.User.Value
$task = Get-ScheduledTask | Where-Object { $_.TaskPath -eq '\' -and $_.TaskName -eq $name }

# Read the launcher as data. Both hosts put the home in its first line.
function Get-AgentpackTaskHome {
    param($registered)
    if (@($registered.Actions).Count -ne 1) { return }
    $action = $registered.Actions[0]
    if ([IO.Path]::GetFileName($action.Execute) -ine 'powershell.exe') { return }
    if ($action.Arguments -notmatch '^-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand ([A-Za-z0-9+/=]+)$') { return }
    $bootstrap = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))
    if (!$bootstrap.Contains('Win32_ProcessStartup') -or !$bootstrap.Contains('Invoke-CimMethod -ClassName Win32_Process -MethodName Create')) { return }
    if ($bootstrap -notmatch '(?m)^\$command = .* -EncodedCommand ([A-Za-z0-9+/=]+)''\r?$') { return }
    $launch = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))
    if (!$launch.Contains(' service run ')) { return }
    $line = ($launch -split '\r?\n', 2)[0]
    if ($line -match '^\$apHome = ''([A-Za-z0-9+/=]+)''$') {
        return [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Matches[1]))
    }
    if ($line -match '^\$env:AGENTPACK_HOME = ''((?:[^'']|'''')+)''$') {
        return $Matches[1].Replace("''", "'")
    }
}

$relationship = 'missing'
if ($task) {
    $relationship = 'other'
    $registeredHome = Get-AgentpackTaskHome $task
    if ($registeredHome -and [string]::Equals([IO.Path]::GetFullPath($registeredHome), $expectedHome, [StringComparison]::OrdinalIgnoreCase)) {
        $relationship = 'matching'
    }
}
