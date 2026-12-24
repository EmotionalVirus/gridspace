# gridspace

[![CI](https://github.com/EmotionalVirus/gridspace/actions/workflows/ci.yml/badge.svg)](https://github.com/EmotionalVirus/gridspace/actions/workflows/ci.yml)
[![License: MIT + Commons Clause](https://img.shields.io/badge/license-MIT%20%2B%20Commons%20Clause-blue.svg)](LICENSE)
![Platform: Windows](https://img.shields.io/badge/platform-Windows%20x64-lightgrey.svg)

**Run several Claude Code and Codex agents side by side on Windows, and see at a glance which one needs you.**

gridspace is a small native app with a grid of real terminals. It knows which agent is working, which one is done
and which one is waiting for an answer, so you don't have to keep checking each window.

![gridspace with agents running in a grid of panes](docs/screenshot.png)

[Install](#install) · [Quick start](#quick-start) · [Shortcuts](#shortcuts) · [Privacy](#privacy) ·
[Troubleshooting](#troubleshooting) · [Documentation](#documentation)

## Features

- **Status on every pane**: `ready`, `working`, `needs you` or `done`, reported by the agents' own hooks.
- **Needs you inbox**: every pane that is waiting or finished, one click away, with a Windows notification when
  gridspace is in the background.
- **Workspaces**: one per project folder, each with its own grid. Split, drag, resize and maximise panes.
- **Task board**: a Kanban board per workspace. **Run** hands a card to Claude, and the card moves to *Needs you*
  and *Done* by itself. **Resume** reopens its session later.
- **Cost and usage**: cost, tokens and context for each Claude pane, and your 5-hour and weekly plan limits.
- **Launch buttons**: your own commands, one click each.
- **A proper terminal**: copy and paste like Windows Terminal, screenshots pasted or dropped straight into Claude,
  find in scrollback, clickable links and file paths, nine colour themes.
- **Light**: native Rust, no browser engine. Four idle panes take about 85-120 MB of memory.

## Install

**You need** 64-bit Windows 10 or 11 (developed and tested on 11), and
[Claude Code](https://claude.com/claude-code) or [Codex CLI](https://github.com/openai/codex) on your PATH.

1. Download the zip from [Releases](https://github.com/EmotionalVirus/gridspace/releases) and unpack it.
2. Open PowerShell in the unpacked folder and run:

   ```powershell
   powershell -ExecutionPolicy Bypass -File install.ps1
   ```

This copies gridspace to `%LOCALAPPDATA%\Programs\gridspace` and adds Start menu and desktop shortcuts
(`-NoDesktop` skips the desktop one). It needs no admin rights.

**Update**: close gridspace and do the same with the new zip. Your settings are kept.

<details>
<summary><b>Build from source</b></summary>

You need Rust with the `stable-x86_64-pc-windows-gnu` toolchain, and a MinGW-w64 `gcc` and `windres` on PATH, for
example from [WinLibs](https://winlibs.com).

```powershell
git clone https://github.com/EmotionalVirus/gridspace
cd gridspace
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

</details>

<details>
<summary><b>Uninstall</b></summary>

Close gridspace, then delete:

- `%LOCALAPPDATA%\Programs\gridspace` and the shortcuts
- `%LOCALAPPDATA%\gridspace` (hook files, crash log)
- `%APPDATA%\gridspace` (your settings and board)
- the registry key `HKCU\Software\Classes\AppUserModelId\EmotionalVirus.gridspace` (notification name and icon)

If you set up [Codex status](#codex-status), also remove gridspace's entries from `%USERPROFILE%\.codex\hooks.json`.

</details>

## Quick start

gridspace opens with a *Home* workspace of two plain shells.

1. Click **+ Workspace** and pick a project folder.
2. Click **Claude** in the top bar to start it in the focused pane.
3. To start an agent in every new pane, choose it under **New panes start**.

Claude panes report their status with no setup. Codex needs one step, below.

### Codex status

Codex reads hooks only from your user folder, so add them once:

```powershell
$hooks = "$env:USERPROFILE\.codex\hooks.json"
$new = & "$env:LOCALAPPDATA\Programs\gridspace\gridspace-hook.exe" --codex-hooks-json
if (Test-Path $hooks) { "You already have $hooks. Merge this into it:"; $new } else { $new | Out-File $hooks -Encoding ascii }
```

Codex asks you to review the new hooks the next time it starts. Outside gridspace they do nothing.

### Settings

Everything is on the **Settings** page and saved in `%APPDATA%\gridspace\config.json`
([all fields](docs/how-it-works.md#configjson)). Two worth knowing:

- **Launch presets** are commands typed into the pane, so any flag works. The default ones leave the agents'
  permission prompts on.
- **Remote Control** is off by default. When it is on, Claude and Codex sessions started from gridspace can also be
  reached from your phone or browser through your Claude or OpenAI account.

## Shortcuts

| Keys | Does |
|---|---|
| Ctrl+Shift+T / Ctrl+Shift+W | new pane / close pane |
| Ctrl+Shift+M | maximise / restore pane |
| Alt+Arrows | move focus between panes |
| Ctrl+Tab / Ctrl+Shift+Tab | next / previous workspace |
| Ctrl+Shift+I | Needs you inbox |
| Ctrl+Shift+B | board / panes |
| Ctrl+Shift+E | fold / open the workspaces sidebar |
| Ctrl+F (or Ctrl+Shift+F) | find in the focused pane; F3 / Shift+F3 for older / newer, Escape closes |
| Ctrl+V, Shift+Insert, right-click | paste |
| Ctrl+C | copy selection, else interrupt |
| Shift+Enter | new line in Claude's input box (Enter at a shell) |
| Alt+key | ESC + key (Claude's Alt+V image paste works) |
| Ctrl+= / Ctrl+- / Ctrl+0 | font bigger / smaller / reset |

## Privacy

- gridspace has no telemetry and makes no network requests of its own. The agents you run in it do.
- It never edits your Claude settings. Panes start `claude` with an extra `--settings` file whose hooks are merged
  with yours, and your own status line is still shown.
- It writes only to its folders and the registry key listed under Uninstall, plus two folders in `%TEMP%`:
  `gridspace-paste` (pasted images) and `gs-codex` (the local connection to Codex).

## Limitations

- Windows only, and every pane is a PowerShell session.
- Closing gridspace ends the terminals in it. Pick a Claude session up again with the **Continue** or **Resume**
  button.
- Cost is Claude Code's own estimate, not a bill. Codex panes show status but no cost or usage.

## Troubleshooting

- **SmartScreen warns on the first start**: the programs are not code-signed. Choose *More info*, then *Run anyway*,
  or build from source.
- **My own Claude status line is missing**: gridspace runs it through Git Bash, so install
  [Git for Windows](https://git-scm.com/download/win).
- **A Codex pane shows no status**: do the [Codex status](#codex-status) step, then accept the hooks when Codex asks.
- **gridspace closed by itself**: please [open an issue](https://github.com/EmotionalVirus/gridspace/issues) with the
  last entry of `%LOCALAPPDATA%\gridspace\crash.log`. Check it for private paths first.

## Documentation

- [How it works](docs/how-it-works.md): status hooks, usage counters, config file, scripting panes, code layout
- [Testing](docs/testing.md): the checks and the test-only flags
- [Team tab](docs/team-tab.md): an optional, experimental view of agents that work together through files

## Contributing

Bug reports and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md).

## License and credits

gridspace is free to use, change and share, at home and at work. **You may not sell it**, or a product or service
that is substantially gridspace. The license is [MIT with the Commons Clause](LICENSE); because of that condition
it is *source-available*, not "open source" in the strict sense.

It is built on [iced](https://github.com/iced-rs/iced),
[alacritty_terminal](https://github.com/alacritty/alacritty) and a patched copy of
[iced_term](https://github.com/Harzu/iced_term) (© Ilia Shvyrialkin; changes in [VENDORED.md](VENDORED.md)). That
copy in `vendor/iced_term` stays under its own plain MIT license.

gridspace is an independent project, not affiliated with Anthropic or OpenAI.
