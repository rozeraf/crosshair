<#
.SYNOPSIS
Build and install crosshair for the current user on Windows.
.DESCRIPTION
Builds a release binary, copies it to -BinDir and adds a Start menu shortcut.
Restarts the overlay if it is running.
.PARAMETER BinDir
Where crosshair.exe goes.
.PARAMETER Autostart
Also start the overlay at logon.
#>
param(
    [string]$BinDir = "$env:LOCALAPPDATA\Programs\crosshair",
    [switch]$Autostart
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot
$exe = Join-Path $BinDir 'crosshair.exe'

cargo build --release --manifest-path "$root\Cargo.toml"
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$all = @(Get-Process crosshair -ErrorAction SilentlyContinue)
$running = @($all | Where-Object Path -eq $exe)
# Started as administrator: we can neither see its path nor close it.
$elevated = @($all | Where-Object { -not $_.Path })
foreach ($p in $running) {
    # Asks the windows to close first, so that the tray icon goes away too.
    taskkill /PID $p.Id | Out-Null
    if (-not $p.WaitForExit(3000)) { $p | Stop-Process -Force; $p.WaitForExit() }
}

New-Item -ItemType Directory -Force $BinDir | Out-Null
$old = "$exe.old"
Remove-Item $old -Force -ErrorAction SilentlyContinue
# A running program can't be overwritten, but it can be renamed.
if ($elevated -and (Test-Path $exe)) { Move-Item $exe $old -Force }
Copy-Item "$root\target\release\crosshair.exe" $exe -Force

function New-Shortcut($folder, $arguments) {
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $folder 'Crosshair.lnk'))
    $link.TargetPath = $exe
    $link.Arguments = $arguments
    $link.Description = 'Crosshair overlay'
    $link.Save()
}
New-Shortcut ([Environment]::GetFolderPath('Programs')) ''
if ($Autostart) { New-Shortcut ([Environment]::GetFolderPath('Startup')) '--overlay' }

if ($running) {
    Start-Process $exe '--overlay'
    'overlay restarted'
}
"installed $exe"
if ($elevated) {
    Write-Warning 'the old version still runs as administrator: choose Quit in its tray menu, then start Crosshair again'
}
