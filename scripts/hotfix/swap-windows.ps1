# Swap in %USERPROFILE%\AppData\Local\Temp\ap-new.exe (__VERSION__) and restart the gateway task;
# roll back unless it is healthy in 90 s. ap.exe stays in place throughout: a failed copy must
# never leave the machine without it.
$ErrorActionPreference = 'Stop'
$version = '__VERSION__'
$home_ = Join-Path $env:LOCALAPPDATA 'agentpack'
$bin = Join-Path $env:USERPROFILE '.local\bin'
$new = Join-Path $env:USERPROFILE 'AppData\Local\Temp\ap-new.exe'
if (-not ((& $new --version) -match [regex]::Escape($version))) { throw "ap-new.exe is not $version" }
$task = Get-ScheduledTask | Where-Object { $_.TaskName -like 'Agentpack Gateway-S-*' }
function Stop-Gateway {
    Stop-ScheduledTask -TaskName $task.TaskName -ErrorAction SilentlyContinue
    Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'service run' -and $_.Name -match '^ap' } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
    Start-Sleep -Seconds 2
}
function Test-Healthy {
    try {
        $node = Get-Content (Join-Path $home_ 'network\node.json') -Raw | ConvertFrom-Json
        (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 ('http://' + $node.address + '/api/status')).Content -match '"claimed":true'
    } catch { $false }
}
Stop-Gateway
Copy-Item $new (Join-Path $bin 'ap.exe.next') -Force
Copy-Item (Join-Path $bin 'ap.exe') (Join-Path $bin 'ap.exe.prev') -Force
Move-Item (Join-Path $bin 'ap.exe.next') (Join-Path $bin 'ap.exe') -Force
Start-ScheduledTask -TaskName $task.TaskName
foreach ($i in 1..30) {
    Start-Sleep -Seconds 3
    if (Test-Healthy) { "$($env:COMPUTERNAME): healthy on $version"; exit 0 }
}
Stop-Gateway
Copy-Item (Join-Path $bin 'ap.exe.prev') (Join-Path $bin 'ap.exe') -Force
Start-ScheduledTask -TaskName $task.TaskName
"$($env:COMPUTERNAME): not healthy on $version; rolled back"
exit 1
