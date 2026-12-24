# Render check for gridspace panes: the glyphs and colour modes Claude Code uses.
# Characters are built from code points so the file stays plain ASCII
# (Windows PowerShell 5.1 reads BOM-less scripts as ANSI).
$e = [char]27
function U([int[]]$cps) { -join ($cps | ForEach-Object { [char]$_ }) }

"Claude glyphs : " + (U 0x273B,0x20,0x23FA,0x20,0x23BF,0x20,0x25B6,0x20,0x2714,0x20,0x2718,0x20,0x2026,0x20,0x00B7)
"Box drawing   : " + (U 0x250C,0x2500,0x2500,0x2510,0x20,0x2502,0x20,0x2502,0x20,0x2514,0x2500,0x2500,0x2518,0x20,0x256D,0x2500,0x256E,0x20,0x2570,0x2500,0x256F)
"Blocks        : " + (U 0x2588,0x2593,0x2592,0x2591,0x20,0x2580,0x2584,0x20,0x28FF,0x2847)
"Wide (CJK)    : " + (U 0x65E5,0x672C,0x8A9E) + " <- 3 wide chars, then this"
"Truecolor     : $e[38;2;255;120;0morange$e[0m $e[38;2;80;200;120mgreen$e[0m $e[48;2;40;60;140m blue bg $e[0m"
"256 colours   : " + (-join (16..51 | ForEach-Object { "$e[48;5;${_}m $e[0m" }))
"Styles        : $e[1mbold$e[0m $e[2mdim$e[0m $e[3mitalic$e[0m $e[4munderline$e[0m $e[7minverse$e[0m $e[9mstrike$e[0m"
"Link (OSC 8)  : $e]8;;https://example.com$e\example.com$e]8;;$e\"
"done render_test"
