# Render-cost benchmark: 4 panes, each filled with ~45 lines of text, then
# Claude-like spinner load (one line redrawn 10x a second) for 15 s.
# Prints gridspace.exe CPU use over the spinner window. Hidden desktop only.
#   powershell -ExecutionPolicy Bypass -File scripts\perf_run.ps1 [-Label perf] [-Runs 2]
param([string]$Label = "perf", [int]$Runs = 2)
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$load = Join-Path $root "scripts\load_test.ps1"
$cmd = "1..45|%{'text ' + `$_ + ' | ' + ('abcdefghij' * 8) + ' |'}; & '$load' -Mode spinner -Seconds 15"
$exec = @()
foreach ($n in 0..3) { $exec += "--exec"; $exec += "$n=$cmd" }
$env:GRIDSPACE_CPU_WINDOW = "8,19"
foreach ($i in 1..$Runs) {
    python scripts\hidden_run.py "${Label}_$i" --auto none --panes 4 --exec-delay 2500 --shot-after 20000 @exec |
        Select-String "cpu window|peak WS"
}
Remove-Item Env:\GRIDSPACE_CPU_WINDOW
