# Installs what SysBar needs for the CPU temperature (needs admin; re-launches itself elevated):
# - PawnIO, the signed driver (winget namazso.PawnIO), if it is not installed yet;
# - the helper sysbar_sensor.exe (built by install_sysbar.ps1) and PawnIO's IntelMSR.bin in C:\Program Files\SysBar,
#   where a normal user cannot replace them;
# - a scheduled task that starts the helper elevated at logon (no UAC prompt then).
# -Uninstall removes the task and the folder (PawnIO stays: winget uninstall namazso.PawnIO).
param([switch]$Uninstall)
$ErrorActionPreference = 'Continue'
$log = Join-Path $PSScriptRoot 'install_cpu_sensor.log'
function Write-Log($m) { $line = "$(Get-Date -Format 'HH:mm:ss') $m"; $line; Add-Content -Path $log -Value $line -Encoding utf8 }

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $a = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    if ($Uninstall) { $a += ' -Uninstall' }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $a -Wait
    return
}

$dest = 'C:\Program Files\SysBar'
$taskPath = '\SysBar\'
$taskName = 'SysBar sensor'
$user = "$env:USERDOMAIN\$env:USERNAME"   # the full name: Task Scheduler refuses a bare user name

Get-ScheduledTask -TaskPath $taskPath -TaskName $taskName -ErrorAction SilentlyContinue | ForEach-Object {
    Stop-ScheduledTask -TaskPath $taskPath -TaskName $taskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskPath $taskPath -TaskName $taskName -Confirm:$false
    Write-Log 'removed the old task'
}
Get-Process -Name sysbar_sensor -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$dest\*" } | ForEach-Object { Stop-Process -Id $_.Id -Force; $_.WaitForExit(5000) | Out-Null }

if ($Uninstall) {
    Remove-Item -LiteralPath $dest -Recurse -Force -ErrorAction SilentlyContinue
    Write-Log "uninstalled (folder left: $(Test-Path $dest)); PawnIO stays installed"
    Start-Sleep 3
    return
}

Write-Log '--- installing the CPU temperature sensor'
if (-not (Get-Service -Name PawnIO -ErrorAction SilentlyContinue)) {
    Write-Log 'installing PawnIO with winget'
    $out = winget install --id namazso.PawnIO -e --silent --accept-package-agreements --accept-source-agreements --disable-interactivity 2>&1 | Out-String
    Write-Log $out.Trim()
}
$svc = Get-Service -Name PawnIO -ErrorAction SilentlyContinue
Write-Log "PawnIO service: $(if ($svc) { $svc.Status } else { 'NOT FOUND' })"

New-Item -ItemType Directory -Force $dest | Out-Null
foreach ($f in 'sysbar_sensor.exe', 'IntelMSR.bin', 'IntelMSR-LICENSE.txt') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot "sensor\$f") -Destination $dest -Force
}
Write-Log "copied the helper to $dest"

try {
    $action = New-ScheduledTaskAction -Execute "$dest\sysbar_sensor.exe"
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
    $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) `
        -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskPath $taskPath -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal `
        -Settings $settings -Force -ErrorAction Stop | Out-Null
    Write-Log "task registered: $([bool](Get-ScheduledTask -TaskPath $taskPath -TaskName $taskName -ErrorAction SilentlyContinue))"
    Start-ScheduledTask -TaskPath $taskPath -TaskName $taskName -ErrorAction Stop
} catch {
    Write-Log "TASK FAILED: $($_.Exception.Message)"
}
Start-Sleep 3
if (-not (Get-Process -Name sysbar_sensor -ErrorAction SilentlyContinue)) {
    # Without the task it still works until the next logon.
    Start-Process "$dest\sysbar_sensor.exe"
    Start-Sleep 2
    Write-Log 'started the helper directly'
}
Write-Log "helper running: $([bool](Get-Process -Name sysbar_sensor -ErrorAction SilentlyContinue))"
Start-Sleep 3
