//! Agent status from Claude Code hooks.
//!
//! How it fits together:
//! - At startup gridspace writes two files to %LOCALAPPDATA%\gridspace:
//!   `claude-hooks.json` (hook settings naming gridspace-hook.exe) and
//!   `pane-profile.ps1` (dot-sourced by every pane's PowerShell).
//! - The profile wraps `claude` so it starts with `--settings claude-hooks.json`:
//!   the hooks run only for sessions in gridspace panes and merge with the
//!   user's own hooks; ~/.claude/settings.json is never edited.
//! - It also sets the console title to `gridspace-idle|<n>|<cwd>` at every prompt,
//!   which tells the app the pane is back at its shell (and ready for a launch).
//!   `n` goes up at each prompt: PowerShell puts the last title back after every
//!   program it runs, so the same marker also arrives in the middle of a command.
//! - gridspace-hook.exe sends one JSON line per event to this process's named
//!   pipe; `subscription` turns those into `HookEvent`s.
//! - The same settings make `gridspace-hook.exe --statusline` Claude's status
//!   line: it sends a "Status" event (cost, tokens, context, plan limits), then
//!   runs the user's own status line (see `statusline.rs`) and prints its output.

use iced::futures::stream::BoxStream;
use iced::futures::{SinkExt, StreamExt};
use iced::Subscription;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::ServerOptions;

/// The prompt number and folder in a title the pane profile set at a prompt,
/// None for any other title.
pub fn prompt_marker(title: &str) -> Option<(u64, &str)> {
    let (n, cwd) = title.strip_prefix("gridspace-idle|")?.split_once('|')?;
    Some((n.parse().ok()?, cwd))
}

#[derive(Debug, Clone, Deserialize)]
pub struct HookEvent {
    pub pane: u64,
    pub event: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub notification_type: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    /// "codex" for events from Codex CLI (`gridspace-hook --codex`); None = Claude.
    #[serde(default)]
    pub agent: Option<String>,
    // "Status" events (gridspace-hook --statusline, from Claude's status line):
    /// Session cost estimate at API list prices.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    /// Context window used, 0-100.
    #[serde(default)]
    pub context_pct: Option<f64>,
    /// Plan limits (Pro/Max): percent used and reset time (Unix seconds).
    #[serde(default)]
    pub five_hour_pct: Option<f64>,
    #[serde(default)]
    pub five_hour_resets_at: Option<i64>,
    #[serde(default)]
    pub seven_day_pct: Option<f64>,
    #[serde(default)]
    pub seven_day_resets_at: Option<i64>,
    // "OpenPane" (a chat handover, ~/.claude/bin/handover.ps1): open a pane
    // next to `pane`, in `cwd`, that runs `claude <args>`. "ClosePane": close
    // `pane` (the old chat's tile once the new chat is up).
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

/// What panes tell scripts this build understands (env GRIDSPACE_FEATURES).
pub const FEATURES: &str = "open-pane close-pane";

pub struct HookFiles {
    pub settings: PathBuf,
    pub profile: PathBuf,
    /// None when gridspace-hook.exe is missing next to gridspace.exe.
    pub hook_exe: Option<PathBuf>,
}

pub fn pipe_name() -> String {
    format!(r"\\.\pipe\gridspace-{}", std::process::id())
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("gridspace")
}

/// Writes the hook settings and pane profile to `dir`. Safe to call on every
/// start; several windows of one build write identical files.
pub fn prepare(dir: &Path) -> std::io::Result<HookFiles> {
    // Panes read them from their own folder, so the paths must be absolute.
    let dir = std::path::absolute(dir)?;
    std::fs::create_dir_all(&dir)?;
    let hook_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("gridspace-hook.exe")))
        .filter(|p| p.exists());

    let settings = dir.join("claude-hooks.json");
    let profile = dir.join("pane-profile.ps1");
    let json = match &hook_exe {
        Some(exe) => hook_settings_json(exe),
        None => "{}".to_string(),
    };
    write_if_changed(&settings, &json)?;
    write_if_changed(&profile, PANE_PROFILE)?;
    Ok(HookFiles { settings, profile, hook_exe })
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

fn hook_settings_json(exe: &Path) -> String {
    // Forward slashes work whether Claude runs the hook through bash or cmd.
    let command = format!("\"{}\"", exe.display().to_string().replace('\\', "/"));
    let entry = |matcher: Option<&str>| {
        let mut group = serde_json::json!({
            "hooks": [{ "type": "command", "command": command, "timeout": 5 }]
        });
        if let Some(m) = matcher {
            group["matcher"] = m.into();
        }
        serde_json::json!([group])
    };
    let settings = serde_json::json!({
        "hooks": {
            "SessionStart": entry(None),
            "UserPromptSubmit": entry(None),
            "PreToolUse": entry(Some("*")),
            "Notification": entry(None),
            "Stop": entry(None),
            "SessionEnd": entry(None),
        },
        // Cost and usage for the app. Replaces the user's status line for the
        // session, so the hook runs that afterwards and prints its output.
        "statusLine": { "type": "command", "command": format!("{command} --statusline") },
    });
    serde_json::to_string_pretty(&settings).expect("hook settings serialise")
}

/// Dot-sourced after the user's own $PROFILE in every pane.
const PANE_PROFILE: &str = r#"# gridspace pane setup. Generated by gridspace at startup; edits are overwritten.

# Tell gridspace when the pane is back at its prompt (title marker), then run
# the user's own prompt function unchanged.
$global:__gsUserPrompt = $function:prompt
$global:__gsPromptNumber = 0
function global:prompt {
    $global:__gsPromptNumber++
    $here = $executionContext.SessionState.Path.CurrentLocation.ProviderPath
    try { $Host.UI.RawUI.WindowTitle = "gridspace-idle|$($global:__gsPromptNumber)|$here" } catch { }
    if ($global:__gsUserPrompt) { & $global:__gsUserPrompt } else { "PS $here> " }
}

# Start Claude with gridspace's status hooks (merged with your own hooks).
# Subcommands like `claude mcp` take no --settings, so they run unchanged.
$global:__gsPlain = @('mcp', 'config', 'update', 'doctor', 'install', 'plugin', 'plugins',
    'migrate-installer', 'setup-token', 'auth', 'agents', '-v', '--version', '-h', '--help')
function global:claude {
    $real = Get-Command claude -CommandType ExternalScript, Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $real) { Write-Host "gridspace: 'claude' was not found on PATH" -ForegroundColor Red; return }
    $hooks = $env:GRIDSPACE_CLAUDE_SETTINGS
    if ($hooks -and (Test-Path -LiteralPath $hooks) -and ($args.Count -eq 0 -or $global:__gsPlain -notcontains $args[0])) {
        & $real.Source --settings $hooks @args
    } else {
        & $real.Source @args
    }
}
"#;

pub fn subscription(pipe: String) -> Subscription<HookEvent> {
    Subscription::run_with(pipe, listen)
}

fn listen(pipe: &String) -> BoxStream<'static, HookEvent> {
    let pipe = pipe.clone();
    iced::stream::channel(256, async move |mut out| {
        let Ok(mut server) = ServerOptions::new().first_pipe_instance(true).create(&pipe) else {
            return;
        };
        loop {
            if server.connect().await.is_err() {
                match ServerOptions::new().create(&pipe) {
                    Ok(s) => server = s,
                    Err(_) => return,
                }
                continue;
            }
            let mut conn = server;
            // Open the next instance before reading, so the next hook can connect.
            server = match ServerOptions::new().create(&pipe) {
                Ok(s) => s,
                Err(_) => return,
            };
            let mut buf = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(2), conn.read_to_end(&mut buf)).await;
            for line in buf.split(|b| *b == b'\n') {
                if let Ok(ev) = serde_json::from_slice::<HookEvent>(line) {
                    let _ = out.send(ev).await;
                }
            }
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_settings_cover_the_status_events() {
        let json = hook_settings_json(Path::new(r"C:\Apps\gridspace\gridspace-hook.exe"));
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        for ev in ["SessionStart", "UserPromptSubmit", "PreToolUse", "Notification", "Stop", "SessionEnd"] {
            let cmd = v["hooks"][ev][0]["hooks"][0]["command"].as_str().unwrap();
            assert_eq!(cmd, "\"C:/Apps/gridspace/gridspace-hook.exe\"", "{ev}");
        }
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert_eq!(v["statusLine"]["type"], "command");
        assert_eq!(v["statusLine"]["command"], "\"C:/Apps/gridspace/gridspace-hook.exe\" --statusline");
    }

    #[test]
    fn prompt_markers_carry_a_number_and_the_folder() {
        assert_eq!(prompt_marker(r"gridspace-idle|12|C:\work"), Some((12, r"C:\work")));
        for other in ["gridspace-idle|", r"gridspace-idle|C:\work", "✳ Claude Code", ""] {
            assert_eq!(prompt_marker(other), None, "{other}");
        }
    }

    #[test]
    fn status_events_parse_with_and_without_plan_limits() {
        let full = r#"{"pane":3,"event":"Status","session_id":"s","cost_usd":0.42,"input_tokens":18000,
            "output_tokens":3000,"context_pct":8.0,"five_hour_pct":34.0,"five_hour_resets_at":1700000000,
            "seven_day_pct":12.0,"seven_day_resets_at":1700500000}"#;
        let ev: HookEvent = serde_json::from_str(full).unwrap();
        assert_eq!((ev.cost_usd, ev.input_tokens, ev.five_hour_resets_at), (Some(0.42), Some(18000), Some(1700000000)));
        let bare: HookEvent = serde_json::from_str(r#"{"pane":3,"event":"Status","five_hour_pct":null}"#).unwrap();
        assert_eq!((bare.cost_usd, bare.five_hour_pct, bare.seven_day_resets_at), (None, None, None));
    }

    #[test]
    fn codex_events_carry_their_agent() {
        let ev: HookEvent = serde_json::from_str(
            r#"{"pane":2,"agent":"codex","session_id":"t","event":"Notification","notification_type":"permission_prompt",
            "message":"Codex needs your permission to use Bash","tool":"Bash"}"#,
        )
        .unwrap();
        assert_eq!((ev.agent.as_deref(), ev.event.as_str()), (Some("codex"), "Notification"));
        let claude: HookEvent = serde_json::from_str(r#"{"pane":2,"event":"Stop"}"#).unwrap();
        assert_eq!(claude.agent, None);
    }
}
