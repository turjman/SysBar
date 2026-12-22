# Builds SysBar (Rust) and installs it for this user, no admin needed:
# - the build goes to C:\Users\<you>\sb_rust_build, outside OneDrive, so OneDrive does not sync it;
# - SysBar.exe goes to %LOCALAPPDATA%\Programs\SysBar and the Run key starts it at logon;
# - the CPU temperature helper is staged in sensor\ for install_cpu_sensor.ps1 (that one needs admin).
# The SysBar that runs from the install folder is restarted; nothing else is touched.
$target = Join-Path $env:USERPROFILE 'sb_rust_build'
$dest = Join-Path $env:LOCALAPPDATA 'Programs\SysBar'

# Cargo writes its progress to stderr: Windows PowerShell must not take that for an error.
Push-Location $PSScriptRoot
try { cmd /c "cargo build --release --target-dir `"$target`" 2>&1" } finally { Pop-Location }
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
$ErrorActionPreference = 'Stop'

$exe = Join-Path $dest 'SysBar.exe'
Get-Process -Name SysBar -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } | ForEach-Object {
    Stop-Process -Id $_.Id -Force
    $_.WaitForExit(5000) | Out-Null
}
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item (Join-Path $target 'release\SysBar.exe') $dest -Force
Copy-Item (Join-Path $target 'release\sysbar_sensor.exe') (Join-Path $PSScriptRoot 'sensor') -Force
Set-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name SysBar -Value "`"$exe`""
Start-Process $exe
"installed $exe and started it"
