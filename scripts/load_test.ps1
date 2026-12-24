# Load generator for gridspace panes.
#   -Mode flood   : print lines as fast as possible for -Seconds
#   -Mode spinner : redraw one status line 10x a second, like Claude Code's
#                   "thinking" spinner, plus a new output line every second
param([string]$Mode = "spinner", [int]$Seconds = 10)
$e = [char]27
$frames = @([char]0x00B7, [char]0x2722, [char]0x2733, [char]0x2736, [char]0x273B, [char]0x273D)
$sw = [Diagnostics.Stopwatch]::StartNew()
$n = 0
if ($Mode -eq "flood") {
    while ($sw.Elapsed.TotalSeconds -lt $Seconds) {
        $n++
        "line $n $e[38;2;120;180;255mcoloured text$e[0m and a long tail of ordinary characters to fill the width ........"
    }
} else {
    while ($sw.Elapsed.TotalSeconds -lt $Seconds) {
        $n++
        $f = $frames[$n % $frames.Length]
        [Console]::Write("`r$e[38;2;215;119;87m$f$e[0m Thinking... ($([int]$sw.Elapsed.TotalSeconds)s, esc to interrupt)   ")
        if ($n % 10 -eq 0) { [Console]::Write("`r$e[2K"); "output line $($n / 10)" }
        Start-Sleep -Milliseconds 100
    }
}
""
"done $Mode n=$n"
