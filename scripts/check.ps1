# The full local check, docs/testing.md. Run it before a pull request:
#   powershell -ExecutionPolicy Bypass -File scripts\check.ps1 [-Full] [-StatusLinePattern REGEX] [-LiveFolder PATH]
# Needs Python with psutil, and Claude Code signed in (-Full: Codex too).
# 1. unit tests (app, hook, terminal widget)   2. release build
# 3. the exe is a GUI program (no console window) that needs only Windows DLLs
# 4. hidden-desktop run: a pane auto-starts Claude (Haiku) and its SessionStart
#    hook reaches the app ("ready"); the Settings page saves edits made
#    through its own messages; find in a pane lands on the right match; Codex
#    hook inputs fed to gridspace-hook --codex in two panes reach working ->
#    needs you -> done, with Codex wording in the toast text; rows that fill a
#    narrow pane stay apart when it gets wider.
#    -Full also runs the real Codex preset through ready -> working -> done.
#    In Claude, one tiny prompt (two lines, joined with Shift+Enter's keys)
#    reaches "done" as ONE prompt, its status line reports cost/tokens/plan
#    limits while the user's own status line still shows, a refused file
#    write reaches "needs you", and two board cards
#    (one of two lines) run to Done and are saved in out\board.json; the
#    done/needs-you events also send toasts without a banner (Windows accepts
#    them; whether a banner shows can only be seen by a person).
# -StatusLinePattern: text your own Claude status line prints, to check that
#    gridspace still shows it (skipped when not given).
# -LiveFolder: folder the live Claude and Codex checks run in, this repository unless
#    given. Both must already trust it, or they stop at their trust question.
param([switch]$Full, [string]$StatusLinePattern = "", [string]$LiveFolder = "")
# Not "Stop": PowerShell 5.1 turns cargo's progress lines on stderr into
# terminating errors. Every step below checks its own result instead.
$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if (-not $LiveFolder) { $LiveFolder = $root }
$results = [System.Collections.Generic.List[object]]::new()
function Add-Result($name, [bool]$ok, $detail) {
    $results.Add([pscustomobject]@{ Check = $name; Result = $(if ($ok) { "PASS" } else { "FAIL" }); Detail = $detail })
}

# 1 + 2
$test = cargo test --release --workspace 2>&1 | Out-String
$counts = [regex]::Matches($test, "test result: ok\. (\d+) passed") | ForEach-Object { [int]$_.Groups[1].Value }
$failed = $test -match "test result: FAILED|error(\[|:)"
Add-Result "unit tests" (-not $failed -and $counts.Count -gt 0) "$(($counts | Measure-Object -Sum).Sum) passed"
cargo build --release 2>&1 | Out-Null
Add-Result "release build" ($LASTEXITCODE -eq 0) "exit $LASTEXITCODE"

# 3
$exe = Join-Path $root "target\release\gridspace.exe"
$pe = objdump -p $exe 2>&1 | Out-String
$gui = $pe -match "Subsystem\s+00000002"
Add-Result "no console window" $gui "PE subsystem $(if ($gui) { 'Windows GUI' } else { 'NOT GUI' })"
$dlls = [regex]::Matches($pe, "DLL Name: (\S+)") | ForEach-Object { $_.Groups[1].Value.ToLower() } | Sort-Object -Unique
$foreign = $dlls | Where-Object { $_ -match "^(libgcc|libstdc|libwinpthread|vcruntime|msvcp)" }
Add-Result "standalone exe" (-not $foreign) $(if ($foreign) { "needs $($foreign -join ', ')" } else { "$($dlls.Count) Windows DLLs only" })
Add-Result "hook program built" (Test-Path (Join-Path $root "target\release\gridspace-hook.exe")) "gridspace-hook.exe"
Add-Result "Codex launcher built" (Test-Path (Join-Path $root "target\release\gridspace-codex.exe")) "gridspace-codex.exe"
$signed = @("conpty.dll", "OpenConsole.exe" | Where-Object {
    $s = Get-AuthenticodeSignature (Join-Path $root "target\release\$_")
    $s.Status -eq "Valid" -and $s.SignerCertificate.Subject -match "^CN=Microsoft Corporation," })
Add-Result "bundled console host" ($signed.Count -eq 2) "signed by Microsoft: $($signed -join ', ')"

# 4
New-Item -ItemType Directory -Force out | Out-Null
$cfg = Join-Path $root "out\check-config.json"
function Invoke-Hidden($label, [string[]]$extra, $panes, $folder = $root, [string[]]$codexPrompt = @()) {
    # Never the live team bus: a run without its own --team-dir gets an empty one.
    if ($extra -notcontains "--team-dir") {
        $emptyTeam = Join-Path $root "out\empty-team"
        New-Item -ItemType Directory -Force $emptyTeam | Out-Null
        $extra = @($extra) + @("--team-dir", $emptyTeam)
    }
    python scripts\test_config.py $cfg $panes "--permission-mode default" $folder @codexPrompt | Out-Null
    python scripts\hidden_run.py $label --config $cfg @extra | Out-Null
    $dump = Join-Path $root "out\$label.txt"
    if (Test-Path $dump) { Get-Content $dump -Raw -Encoding UTF8 } else { "" }
}
# At 20 s an image is dropped on the pane: Claude must attach it ([Image #1]).
$icon = Join-Path $root "assets\icon-256.png"
$d = Invoke-Hidden "check_smoke" @("--drop", "800,500=$icon", "--exec-delay", "18000", "--shot-after", "25000") 1 $LiveFolder
Add-Result "Claude starts in a pane" ($d -match "pane 1 \| status: \w+ \| title: \S* ?Claude Code") ($d -split "`n" | Select-String "^===== pane 1" | Select-Object -First 1)
Add-Result "status hooks reach the app" ($d -match "pane 1 \| status: ready") (($d -split "`n")[0])
Add-Result "dropped image -> Claude" ($d -match "dropped: pane 1 <- " -and $d -match "\[Image #1\]") "$(($d -split "`n") | Select-String '\[Image #1\]' | Select-Object -First 1)".Trim()

# Settings page: rename workspace + preset, add a preset and a workspace, Save
# (sent as the page's own messages; no Claude needed).
$d = Invoke-Hidden "check_settings" @("--settings-test", "--auto", "none", "--shot-after", "5000") 1
$ok = ($d -match ('workspace: Renamed \| ' + [regex]::Escape($root) + ' \| new panes: "" \| panes at start: 1')) -and
      ($d -match 'workspace: Second \| .+ \| new panes: "Renamed preset" \| panes at start: 2') -and
      ($d -match 'preset: Renamed preset = claude') -and ($d -match 'preset: Echo = echo hi') -and
      ($d -match 'view: Panes \| unsaved settings: false')
Add-Result "settings page saves" $ok ((($d -split "`n") | Select-String "^(workspace|preset):") -join " ; ")
# The page also picked Nord: the pane that was already open is recoloured.
Add-Type -AssemblyName System.Drawing
function Get-Rgb($png, $x, $y) {
    $img = [System.Drawing.Bitmap]::new($png)
    try { $c = $img.GetPixel($x, $y); "$($c.R),$($c.G),$($c.B)" } finally { $img.Dispose() }
}
$nord = Get-Rgb (Join-Path $root "out\check_settings.png") 900 800
Add-Result "theme from Settings" (($d -match "look: theme Nord \| terminal background #2e3440") -and $nord -eq "46,52,64") "open pane now $nord (Nord = 46,52,64)"

# Find in pane: three "needle"s (the middle one upper case, so the lower-case
# query must ignore case), the older two far up the scrollback. The typed
# command builds each word from halves so it does not match itself. --find
# takes the newest match, then steps one older: NEEDLE two, selected and
# scrolled into view, with the keys in the find box. Case-sensitive match.
$exec = "0=1..300|%{'row ' + `$_}; 'nee'+'dle one'; 1..10|%{'x'}; 'NEE'+'DLE two'; 1..80|%{'y'}; 'nee'+'dle three'"
$d = Invoke-Hidden "check_find" @("--auto", "none", "--exec", $exec, "--exec-delay", "4000", "--find", "needle", "--shot-after", "11000") 1
$ok = $d -cmatch "find: 2 / 3 \| selected: NEEDLE \|.*\| box focused: Some\(true\)"
Add-Result "find in pane" $ok "$(($d -split "`n") | Select-String '^find:' | Select-Object -First 1)"

# Drag and drop, a theme and the folded sidebar (no Claude needed). Two panes
# side by side; a file dropped over each must land in that pane, the one with
# a space quoted. --drop gives the point a real drop gets from Windows.
$dropDir = Join-Path $root "out\drop test"
New-Item -ItemType Directory -Force $dropDir | Out-Null
$fa = Join-Path $dropDir "a b.txt"; Set-Content $fa "x"
$fb = Join-Path $root "out\drop-plain.txt"; Set-Content $fb "y"
$d = Invoke-Hidden "check_look" @("--auto", "none", "--theme", "Light", "--sidebar-folded", "--drop", "430,500=$fa", "--drop", "1200,500=$fb", "--exec-delay", "2500", "--shot-after", "9000") 2
$pane = { param($n) [regex]::Match($d, "(?s)===== pane $n \|[^\n]*\n(.*?)(?=\n===== pane |\z)").Groups[1].Value }
$ok = ($d -match ("dropped: pane 1 <- `"" + [regex]::Escape($fa) + "`"")) -and ($d -match ("dropped: pane 2 <- " + [regex]::Escape($fb))) -and
      ((& $pane 1).Contains("`"$fa`"")) -and ((& $pane 2).Contains($fb)) -and -not ((& $pane 1).Contains($fb))
Add-Result "drop -> pane under pointer" $ok ((($d -split "`n") | Select-String "^dropped:") -join " ; ")
# Pixels of the screenshot: Light's terminal background (#fafafa) inside pane 1,
# also at x=60 (the folded sidebar is 44 px), and not on the sidebar itself.
# Counter-proof: the Dark run above (find) keeps the original #181818.
$look = Join-Path $root "out\check_look.png"
$inPane = Get-Rgb $look 600 800; $nearSide = Get-Rgb $look 60 800; $onSide = Get-Rgb $look 20 600
$dark = Get-Rgb (Join-Path $root "out\check_find.png") 900 900
$ok = ($inPane -eq "250,250,250") -and ($nearSide -eq "250,250,250") -and ($onSide -ne "250,250,250") -and ($dark -eq "24,24,24") -and
      ($d -match "look: theme Light \| terminal background #fafafa \| sidebar folded 44px")
Add-Result "theme + folded sidebar" $ok "Light pane $inPane, x=60 $nearSide, sidebar $onSide; Dark pane $dark"

# Closing a pane must never take the app down. The terminal's
# event stream used to panic when its pane was dropped before iced dropped the
# stream; a busy UI thread makes that happen every time, so each close here holds
# the UI thread 300 ms. Before the fix the app died at the first close (3/3 runs).
$d = Invoke-Hidden "check_close" @("--auto", "none", "--churn", "11", "--close-stall", "300", "--shot-after", "15000") 1
Add-Result "closing panes keeps the app" ($d -match "churn: 6 panes closed") "$(($d -split "`n") | Select-String '^churn:' | Select-Object -First 1)$(if (-not $d) { 'app gone: no dump' })"

# A chat outside gridspace sends OpenPane with pane 0. Those messages used to go
# to the Codex router, which dropped them. `claude --version` costs no prompt.
$exec = "0=`$c=[IO.Pipes.NamedPipeClientStream]::new('.', `$env:GRIDSPACE_PIPE.Substring(9), 'Out'); `$c.Connect(3000); `$w=[IO.StreamWriter]::new(`$c); `$w.WriteLine((@{pane=0; event='OpenPane'; args=@('--version')} | ConvertTo-Json -Compress)); `$w.Dispose()"
$d = Invoke-Hidden "check_open_pane" @("--auto", "none", "--exec", $exec, "--exec-delay", "4000", "--shot-after", "14000") 1
Add-Result "OpenPane from outside a pane" ($d -match "handover panes opened: 1 \| panes open: 2") "$(($d -split "`n") | Select-String '^handover' | Select-Object -First 1)"

# Rows that fill the pane's width stay separate rows when the pane gets wider.
# Windows' own console host drops the line break after such a row when the row
# below it was drawn first, as Claude does all the time, so the two were glued
# together. The bundled one (vendor\conpty) does not. Pane 2 draws them, then
# pane 1 closes and pane 2 takes its space.
$exec = "1=`$e=[char]27; `$w=[Console]::WindowWidth; cls; [Console]::Write([char]10+'  lower row'+[char]13+`$e+'[1A'+'upper row'.PadRight(`$w)); sleep 60"
$d = Invoke-Hidden "check_widen" @("--auto", "none", "--exec", $exec, "--exec-delay", "4000", "--close-at", "8000", "--shot-after", "11000") 2
$rows = @(($d -split "`n") | Select-String "(upper|lower) row" | ForEach-Object { "$_".Trim() })
Add-Result "wider pane keeps rows apart" (($d -match "churn: 1 panes closed") -and ($rows -join "|") -eq "upper row|lower row") ($rows -join " | ")

# Links and paths in pane text: what a click on each would open (--no-open:
# nothing is started). Plain words open nothing.
$sp = Join-Path $root "out\drop test\a b.txt"
$exec = "0='see https://example.com/a?b=1.'; 'file $root\src\main.rs:744 here'; 'rel src/hooks.rs:12 x'; 'sp $sp end'"
$d = Invoke-Hidden "check_links" @("--auto", "none", "--exec", $exec, "--exec-delay", "4000", "--click", "0=example.com", "--click", "0=main.rs", "--click", "0=hooks.rs", "--click", "0=a b.txt", "--click", "0=end", "--no-open", "--shot-after", "10000") 1
$opened = @(($d -split "`n") | Select-String "^opened: " | ForEach-Object { "$_".Substring(8) })
$want = @('Url("https://example.com/a?b=1")', ('Path("' + "$root\src\main.rs".Replace('\', '\\') + '")'),
          ('Path("' + "$root\src\hooks.rs".Replace('\', '\\') + '")'), ('Path("' + $sp.Replace('\', '\\') + '")'), 'click "end": Some(Ignore)')
Add-Result "links + paths open on click" (($opened -join '|') -eq ($want -join '|')) ($opened -join ' ; ')
Add-Result "wheel lines per notch" ($d -match "wheel: (\d+) lines per notch \| setting 0 \| Windows \1") "$(($d -split "`n") | Select-String '^wheel:' | Select-Object -First 1)"

# Team tab on the fixture bus (tests\fixtures\team): both project groups, the
# crawl-1 job page with its thread and live steps, and the one unanswered
# question toasted once ("Question <middle dot> Skylark"). Whether s-live counts
# as live depends on the clock, so it is not checked.
$d = Invoke-Hidden "check_team" @("--auto", "none", "--team-dir", "$root\tests\fixtures\team", "--team", "--team-job", "crawl-1", "--quiet-toasts", "--shot-after", "5000") 1
$lines = @(($d -split "`n") | Select-String "^team ")
Add-Result "team: project groups" (($d -match "(?m)^team group skylark ") -and ($d -match "(?m)^team group gridspace ")) ((@($lines | Select-String "^team group") | ForEach-Object { "$_".Trim() }) -join " ; ")
$job = [regex]::Match($d, "(?m)^team job crawl-1 state=\S+ msgs=(\d+) steps=(\d+) ")
Add-Result "team: job page thread + steps" ($job.Success -and [int]$job.Groups[1].Value -eq 4 -and [int]$job.Groups[2].Value -gt 0) "$(@($lines | Select-String '^team (view|job)') | ForEach-Object { "$_".Trim() })"
Add-Result "team: question toasted once" (($d -match "(?m)^team question 20261214-030405-skylark notified=true") -and ($d -match "(?m)^team toast Question \u00B7 Skylark") -and @($lines | Select-String '^team toast ').Count -eq 1) "$(@($lines | Select-String '^team (question|toast)') | ForEach-Object { "$_".Trim() })"

# Codex panes (no Codex needed): each pane feeds gridspace-hook.exe --codex
# Codex 0.143.0 hook inputs on stdin, as ~/.codex/hooks.json runs it. Pane 1
# stops at a permission request, pane 2 runs to Stop. Both end in a long sleep
# so the pane does not go back to "shell" before the dump.
$cx = Join-Path $root "out\codex"
New-Item -ItemType Directory -Force $cx | Out-Null
$common = '"session_id":"019b-codex-check","turn_id":"t1","transcript_path":null,"cwd":"C:\\work","model":"gpt-5.5","permission_mode":"default"'
$inputs = [ordered]@{
    start  = '"hook_event_name":"SessionStart","source":"startup"'
    prompt = '"hook_event_name":"UserPromptSubmit","prompt":"fix the build"'
    ask    = '"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"cargo test"}'
    stop   = '"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"Fixed."'
}
foreach ($k in $inputs.Keys) { Set-Content (Join-Path $cx "$k.json") "{$common,$($inputs[$k])}" -Encoding Ascii }
$hookExe = Join-Path $root "target\release\gridspace-hook.exe"
function Get-CodexSteps([string[]]$names) {
    "`$h = '$hookExe'; cd '$cx'; " + (($names | ForEach-Object { "gc $_.json | & `$h --codex; sleep 1" }) -join "; ") + "; sleep 120"
}
$e0 = "0=" + (Get-CodexSteps @("start", "prompt", "ask"))
$e1 = "1=" + (Get-CodexSteps @("start", "prompt", "ask", "stop"))
$d = Invoke-Hidden "check_codex" @("--auto", "none", "--exec", $e0, "--exec", $e1, "--exec-delay", "4000", "--shot-after", "15000", "--quiet-toasts") 2
$lines = $d -split "`n"
$toast1 = "$($lines | Select-String '^toast: pane 1 ' | Select-Object -First 1)".Trim()
$trail2 = "$($lines | Select-String '^trail: pane 2 ' | Select-Object -First 1)".Trim()
$toast2 = "$($lines | Select-String '^toast: pane 2 ' | Select-Object -First 1)".Trim()
Add-Result "codex: needs you" ($d -match "pane 1 \| status: needs you" -and $toast1 -match '\| Codex needs you . .* pane 1 \| "Codex needs your permission to use Bash: cargo test"') $toast1
Add-Result "codex: working > needs you > done" ($d -match "pane 2 \| status: done" -and $trail2 -match "agent: Codex \|.*ready > working > needs you > done$") $trail2
Add-Result "codex: done toast" ($toast2 -match '\| Codex finished . .* pane 2 \| "fix the build"') $toast2

if ($Full) {
    # The actual preset, with the prompt on its command line: Codex can open on
    # its list of sessions, which takes typed letters as its own shortcuts.
    $prompt = "Reply with the single word hi. Do not run any commands."
    $d = Invoke-Hidden "check_codex_live" @("--auto", "Codex", "--shot-after", "75000", "--quiet-toasts") 1 $LiveFolder @($prompt)
    $trail = "$(($d -split "`n") | Select-String '^trail: pane 1 ' | Select-Object -First 1)".Trim()
    $ok = ($d -match '(?m)^===== pane 1 \| status: done \|') -and
          ($trail -match 'agent: Codex \|.*ready > working > done$') -and
          ($d -match '(?m)^toast: pane 1 \| Codex finished ')
    Add-Result "codex: live preset" $ok $trail

    $write = "1=Use the Write tool to create the file $root\out\needs-test.txt containing the word hi"
    # {shift-enter} = the keys Shift+Enter sends (ESC + CR while Claude is open).
    $d = Invoke-Hidden "check_full" @("--exec", "0=Reply with only the word OK{shift-enter}and nothing else", "--exec", $write, "--exec-delay", "20000", "--shot-after", "50000", "--quiet-toasts") 2 $LiveFolder
    Add-Result "prompt -> done" ($d -match "pane 1 \| status: done") (($d -split "`n") | Select-String "^===== pane 1" | Select-Object -First 1)
    Add-Result "Shift+Enter = new line" ($d -match 'pane 1 \| status: done .*prompt: Some\("Reply with only the word OK\\nand nothing else"\)') "one prompt with a line break"
    # The toast shows that prompt as one clean line (workspace::prompt_line).
    $toast = ($d -split "`n") | Select-String "^toast: pane 1 " | Select-Object -First 1
    Add-Result "toast text is one line" ("$toast" -match '^toast: pane 1 \| Done [^|]*\| "Reply with only the word OK and nothing else"$') "$toast"

    # Usage from Claude's status line (gridspace-hook --statusline), and the
    # user's own status line still drawn through it (-StatusLinePattern).
    $u = [regex]::Match($d, '(?m)^usage: pane 1 \| cost \$([\d.]+) \| in (\d+) \| out (\d+)')
    Add-Result "pane usage counted" ($u.Success -and [double]$u.Groups[1].Value -gt 0 -and [long]$u.Groups[2].Value -gt 0) "$(($d -split "`n") | Select-String '^usage: pane 1 ' | Select-Object -First 1)"
    $plan = ($d -split "`n") | Select-String "^plan: " | Select-Object -First 1
    Add-Result "plan limits shown" ([bool]$plan) "$plan"
    $pane1 = [regex]::Match($d, '(?s)===== pane 1 \|[^\n]*\n(.*?)(?=\n===== pane |\z)').Groups[1].Value
    if ($StatusLinePattern) {
        $own = ($pane1 -split "`n") | Select-String $StatusLinePattern | Select-Object -First 1
        Add-Result "own status line still shown" ([bool]$own) "$own".Trim()
    }
    Add-Result "permission -> needs you" ($d -match "pane 2 \| status: needs you") (($d -split "`n") | Select-String "^===== pane 2" | Select-Object -First 1)
    Add-Result "file write was not done" (-not (Test-Path "$root\out\needs-test.txt")) "needs-test.txt absent"

    # Toasts (sent without a banner): Windows took one per attention event.
    # This proves the calls succeed, NOT that a banner shows: only a person can see that.
    $toastLine = ($d -split "`n") | Select-String "^toasts sent" | Select-Object -First 1
    $m = [regex]::Match("$toastLine", "toasts sent: (\d+) \| in notification list: (\d+)")
    Add-Result "toasts accepted by Windows" ($m.Success -and [int]$m.Groups[1].Value -ge 2 -and [int]$m.Groups[2].Value -ge 2) "$toastLine"
    $reg = Get-ItemProperty "HKCU:\Software\Classes\AppUserModelId\EmotionalVirus.gridspace" -ErrorAction SilentlyContinue
    Add-Result "app id registered" ($reg.DisplayName -eq "gridspace" -and (Test-Path $reg.IconUri)) "$($reg.DisplayName) $($reg.IconUri)"
    [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
    $left = @([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory("EmotionalVirus.gridspace") | Where-Object { $_.Group -eq "gridspace-test" }).Count
    Add-Result "test toasts cleaned up" ($left -eq 0) "$left left in the notification list"

    # Board: card 1 goes to the auto-started pane, card 2 (two lines) gets a new
    # pane; both must reach Done and be saved with their Claude session.
    Remove-Item (Join-Path $root "out\board.json") -ErrorAction SilentlyContinue
    $d = Invoke-Hidden "check_board" @("--run-card", "Reply with only the word ALPHA", "--run-card", "Reply with only the word BETA.\nUse no tools.", "--shot-after", "55000") 1 $LiveFolder
    $cards = ($d -split "`n") | Select-String "^card "
    Add-Result "card -> starting pane -> Done" ($d -match "card 1 \| lane: Done \| pane: 1 \| session: yes") ($cards | Select-Object -First 1)
    Add-Result "card -> new pane -> Done" ($d -match "card 2 \| lane: Done \| pane: 2 \| session: yes") ($cards | Select-Object -Skip 1 -First 1)
    Add-Result "2-line card = one plain prompt" ($d -match 'pane 2 \| status: done .*prompt: Some\("Reply with only the word BETA\.\\nUse no tools\."\)') "no <pasted_content> wrapper"
    $saved = Get-Content (Join-Path $root "out\board.json") -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
    $doneSaved = @($saved.cards | Where-Object { $_.lane -eq "done" -and $_.session }).Count
    Add-Result "board.json saved" ($doneSaved -eq 2) "$doneSaved done cards with a session"

    # Mouse wheel in Claude's fullscreen mode (`tui: fullscreen`): Claude
    # tracks the mouse, so the wheel must arrive as wheel reports, not arrow
    # keys. 40 lines up must leave the end of a 150-line answer off screen.
    $d = Invoke-Hidden "check_wheel" @("--exec", "0=Print the numbers 1 to 150, one per line, and nothing else.", "--exec-delay", "20000", "--wheel", "0=40", "--shot-after", "55000", "--quiet-toasts") 1 $LiveFolder
    $mode = ($d -split "`n") | Select-String "^mode: pane 1 " | Select-Object -First 1
    $nums = @(($d -split "`n") | Where-Object { $_ -match '^\s*(\d{1,3})\s*$' } | ForEach-Object { [int]$Matches[1] })
    $shown = if ($nums.Count) { "numbers $($nums[0])-$($nums[-1]) on screen" } else { "no numbers on screen" }
    if ("$mode" -match "mouse: true") {
        Add-Result "wheel scrolls Claude's chat" ($d -match "pane 1 \| status: done" -and $nums.Count -gt 10 -and ($nums | Measure-Object -Maximum).Maximum -lt 150) "$shown | $mode"
    } else {
        # Claude not in fullscreen mode: the wheel scrolls gridspace's own scrollback.
        Add-Result "wheel scrolls Claude's chat" $true "SKIPPED: Claude is not tracking the mouse (tui not fullscreen) | $mode"
    }
}

$results | Format-Table -AutoSize -Wrap
if ($results.Result -contains "FAIL") { Write-Host "CHECK FAILED" -ForegroundColor Red; exit 1 }
Write-Host "ALL CHECKS PASSED" -ForegroundColor Green
