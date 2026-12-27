# Install gridspace like a normal program:
#   %LOCALAPPDATA%\Programs\gridspace\gridspace.exe  + Start menu and desktop shortcuts.
# Works from an unpacked release (the exes sit next to this script) and from a
# source checkout after `cargo build --release`. Run it again to update; close
# gridspace first (a running exe can't be replaced).
#   powershell -ExecutionPolicy Bypass -File install.ps1 [-NoDesktop]
param([switch]$NoDesktop)
$ErrorActionPreference = "Stop"

# gridspace-hook.exe reports Claude's status and gridspace-codex.exe connects
# Codex panes; conpty.dll and OpenConsole.exe are the console host the panes use
# (VENDORED.md). All must sit next to gridspace.exe.
$programs = "gridspace.exe", "gridspace-hook.exe", "gridspace-codex.exe", "conpty.dll", "OpenConsole.exe"
$from = $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $from $programs[0]))) {
    $from = Join-Path (Split-Path -Parent $PSScriptRoot) "target\release"
}
foreach ($p in $programs) {
    if (-not (Test-Path -LiteralPath (Join-Path $from $p))) { throw "$p not found in $from - build first: cargo build --release" }
}

$dir = Join-Path $env:LOCALAPPDATA "Programs\gridspace"
$exe = Join-Path $dir "gridspace.exe"
if (Get-Process gridspace -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) {
    throw "gridspace is running from $exe - close it, then run this again."
}
New-Item -ItemType Directory -Force $dir | Out-Null
# All or nothing: programs of two versions must not end up next to each other.
foreach ($p in $programs) {
    $old = Join-Path $dir $p
    if (Test-Path -LiteralPath $old) {
        try { [IO.File]::Open($old, "Open", "ReadWrite").Close() }
        catch { throw "Cannot replace $old - close the programs started from gridspace, then run this again. $($_.Exception.InnerException.Message)" }
    }
}
foreach ($p in $programs) { Copy-Item -LiteralPath (Join-Path $from $p) (Join-Path $dir $p) -Force }

$shell = New-Object -ComObject WScript.Shell
function New-Link([string]$path) {
    $l = $shell.CreateShortcut($path)
    $l.TargetPath = $exe
    $l.WorkingDirectory = $env:USERPROFILE
    $l.IconLocation = "$exe,0"
    $l.Description = "gridspace - agent terminals"
    $l.Save()
    "shortcut: $path"
}
New-Link (Join-Path ([Environment]::GetFolderPath("Programs")) "gridspace.lnk")
if (-not $NoDesktop) { New-Link (Join-Path ([Environment]::GetFolderPath("Desktop")) "gridspace.lnk") }
"installed: $exe ($([math]::Round((Get-Item -LiteralPath $exe).Length / 1MB, 1)) MB)"
