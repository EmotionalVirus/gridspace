# How it works

## Agent status

At startup gridspace writes `%LOCALAPPDATA%\gridspace\claude-hooks.json` and
`pane-profile.ps1` (with the test flag `--config`, into a `hooks` folder next to that
config instead). Every pane's PowerShell dot-sources the profile, which:

- wraps `claude` so it starts with `--settings claude-hooks.json`. Those hooks run
  `gridspace-hook.exe` and **merge with your own hooks**; `~/.claude/settings.json` is
  never edited, and Claude started outside gridspace is unaffected;
- sets the console title to `gridspace-idle|<number>|<folder>` at each prompt, so gridspace
  knows the pane is back at its shell (that is when a queued launch is typed). The number
  goes up at each prompt. PowerShell puts the last title back after every program it runs,
  so a marker with a number gridspace has already seen means a command is still going.

Notifications: an unpackaged program needs a registered app id to show them. At the first
notification gridspace registers `EmotionalVirus.gridspace` under
`HKCU\Software\Classes\AppUserModelId` (name + icon, the icon written to
`%LOCALAPPDATA%\gridspace\icon.png`), as the Windows Community Toolkit does for unpackaged
apps; no shortcut property is needed. Loading Windows' notification runtime costs ~5 MB,
so it only happens when the first notification is sent.

A card's prompt is typed, not pasted: line breaks go in as Ctrl+J (a new line in Claude's
input box). Claude Code wraps a multi-line bracketed paste in `<pasted_content>` tags and
treats it as text someone else wrote, which a task you wrote yourself is not.

`gridspace-hook.exe` sends one line per event (SessionStart, UserPromptSubmit,
PreToolUse, Notification, Stop, SessionEnd) to the app's named pipe
`\\.\pipe\gridspace-<pid>`. As a hook it prints nothing and always exits 0.

With Remote Control on, the first Codex preset or board resume starts one private Codex
app-server with Remote Control. It exits with gridspace. Each pane connects over its own local socket
and reads its thread ID from the server's response. That ID ties turn progress,
prompt text and permission requests to the right pane, even during simultaneous starts.

Gridspace adds `--no-daemon` to Codex presets that lack it. At launch `gridspace-codex.exe` swaps that flag for the private connection and passes
the pane's working directory. If the helper is missing or the server fails to start,
the original command runs with pane status and without Remote Control, exactly as when the
setting is off. For a manual shell launch, `codex --no-daemon` also gives pane status. Codex
status needs the hooks from the README's "Codex status" section.

Cost and usage: `claude-hooks.json` also sets Claude's `statusLine` to
`gridspace-hook.exe --statusline`. Claude runs it after each reply with the session's
numbers on stdin; the hook sends a `Status` line (cost, input/output tokens, context %,
5-hour and weekly limits with their reset times) to the pipe. It changes no pane status.
A status line in `--settings` replaces your own for that session, so the hook then runs
**your** status line command with the same input and prints its output unchanged. gridspace
finds it per workspace folder (the first `statusLine` of type `command` in
`<folder>\.claude\settings.local.json`, `<folder>\.claude\settings.json`,
`%USERPROFILE%\.claude\settings.json`) and gives it to the pane as
`GRIDSPACE_USER_STATUSLINE`; a pane started by an older gridspace has no such variable, and
the hook looks it up itself from the session folder. Like Claude Code on Windows it runs the
command with Git Bash (`CLAUDE_CODE_GIT_BASH_PATH`, else a `bash.exe` on PATH that is not
the WSL launcher in System32 / WindowsApps, else `Git\bin\bash.exe` next to `git.exe`), else
`cmd /C`. A command slower than 3 s is stopped and prints nothing; errors are never printed;
the hook always exits 0.

## config.json

`%APPDATA%\gridspace\config.json` holds everything on the Settings page. After editing it by hand, click
**Reload from file** there. A file that does not parse is kept as `config.broken-<time>.json` and defaults are used.

```json
{
  "font_size": 14.0,
  "presets": [
    { "name": "Claude", "command": "claude" },
    { "name": "Continue", "command": "claude --continue" },
    { "name": "Resume", "command": "claude --resume" },
    { "name": "Codex", "command": "codex --no-daemon" }
  ],
  "workspaces": [
    { "name": "my-app", "folder": "C:\\code\\my-app", "auto_launch": "Claude", "panes": 4 }
  ],
  "flash_taskbar": true,
  "toasts": true,
  "theme": "Dark",
  "sidebar_folded": false,
  "scroll_lines": 0,
  "remote_control": false
}
```

- `panes`: how many panes the workspace opens with. `auto_launch`: the preset new panes start, `""` for a plain shell.
- `scroll_lines`: lines per mouse-wheel notch, 0 for the Windows setting.
- `remote_control`: adds `--remote-control` to Claude commands, named after the workspace and pane (`my-app 1`)
  unless the command names the session itself, and gives Codex panes a private server with Remote Control. A file
  without this field counts as `true`, because older versions always did it.
- `team_dir`: folder for the [Team tab](team-tab.md). Left out = no Team tab.

Cards are in `board.json` next to it. A panic is written to `%LOCALAPPDATA%\gridspace\crash.log`.

## Scripting panes

Programs in a pane can open and close panes. `GRIDSPACE_FEATURES` in their environment lists what this version
supports (`open-pane close-pane`), `GRIDSPACE_PANE` is their pane and `GRIDSPACE_PIPE` a named pipe that takes one
JSON object per line:

```json
{"event": "OpenPane", "pane": 3, "cwd": "C:\\code\\my-app", "args": ["--model", "haiku", "Read notes.md and carry on"]}
{"event": "ClosePane", "pane": 3}
```

`OpenPane` splits the given pane and runs `claude` with `args` in the new half. With `"pane": 0` (a program outside
gridspace) it splits the focused pane. `ClosePane` closes a pane and everything in it. A chat can use the two to hand its work to a fresh chat that takes over its tile.

## Rendering

gridspace forces wgpu's DX12 backend (`WGPU_BACKEND` overrides it), since the default loads Vulkan too and costs about
80 MB more. Measured at 1600×960, `gridspace.exe` only:

| | Memory | CPU |
|---|---|---|
| 4 idle PowerShell panes | ~85-120 MB | ~0 |
| 4 panes full of text with a spinner each (`scripts\perf_run.ps1`) | ~137 MB | 7-10% of one core |
| Software renderer (`ICED_BACKEND=tiny-skia`) | ~60 MB | a full core under load |

## Console host

Windows connects a terminal to the programs in it through a console host (ConPTY). gridspace ships the one from
Windows Terminal (`conpty.dll` and `OpenConsole.exe`, next to `gridspace.exe`) instead of using the one built into
Windows, which can lose the line break after a row that fills the pane's width. Making the pane wider then glued such
rows together. Without the two files gridspace uses the built-in one.

## Code layout

- `src/main.rs` - app: workspaces, panes, top bar, sidebar, inbox, shortcuts, test flags
- `src/workspace.rs` - pane/workspace model, status rules, grid layout
- `src/hooks.rs` - hook settings + pane profile, named-pipe listener
- `src/statusline.rs` - finds your own status line command (used by the app and the hook)
- `src/board.rs` - Kanban cards, board.json, how a card follows its pane
- `src/notify.rs` - Windows notifications (app id registration, click → pane)
- `src/settings.rs` - the Settings page (draft, checks, view)
- `src/config.rs` - config.json
- `src/bin/gridspace-hook.rs` - the hook program (`--statusline`: the status line)
- `src/codex_host.rs`, `src/bin/gridspace-codex.rs` - Codex server lifetime, pane connections and hook routing
- `src/theme.rs` - colour themes
- `src/codex.rs` - Codex hook events
- `src/team.rs`, `src/team_view.rs` - the Team tab: reading its folder, drawing it
- `vendor/iced_term/` - the terminal widget, patched; see [VENDORED.md](../VENDORED.md)
- `vendor/conpty/` - Microsoft's console host, copied next to the exe by `build.rs`
