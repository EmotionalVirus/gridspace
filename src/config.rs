//! User settings: launch presets and workspaces, in %APPDATA%\gridspace\config.json.
//! Written with defaults on first run so it can be edited by hand.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preset {
    /// Button label.
    pub name: String,
    /// Typed into the pane's PowerShell, followed by Enter.
    pub command: String,
}

pub fn is_remote_control_arg(arg: &str) -> bool {
    arg == "--remote-control" || arg.starts_with("--remote-control=")
}

/// Apply the same launch flags to saved presets, Settings edits and card commands:
/// `--no-daemon` for Codex, and `--remote-control` for Claude when that is on.
pub fn with_launch_flags(mut command: String, remote_control: bool) -> String {
    let mut words = command.split_whitespace();
    match words.next() {
        Some("claude") if remote_control && !words.any(is_remote_control_arg) => command.push_str(" --remote-control"),
        Some("codex") if !words.any(|word| word == "--no-daemon") => command.push_str(" --no-daemon"),
        _ => {}
    }
    command
}

/// `command` around a `--remote-control` that has no session name after it.
pub fn split_unnamed_remote_control(command: &str) -> Option<(&str, &str)> {
    command
        .rsplit_once(" --remote-control")
        .filter(|(_, after)| after.trim().is_empty() || after.starts_with(" --") || after.starts_with(" '--"))
}

/// Undoes what `with_launch_flags` adds; a named session stays as written.
pub fn without_remote_control(command: &str) -> String {
    match split_unnamed_remote_control(command) {
        Some((before, after)) if is_claude_command(command) => format!("{before}{after}"),
        _ => command.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceConf {
    pub name: String,
    pub folder: PathBuf,
    /// Preset name started in every new pane; "" = plain shell.
    #[serde(default)]
    pub auto_launch: String,
    /// Panes opened when the workspace is first shown.
    #[serde(default = "default_panes")]
    pub panes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_presets")]
    pub presets: Vec<Preset>,
    #[serde(default = "default_workspaces")]
    pub workspaces: Vec<WorkspaceConf>,
    /// Flash the taskbar when a pane needs you while the window is in the background.
    #[serde(default = "yes")]
    pub flash_taskbar: bool,
    /// Windows notification when a pane needs you or finishes while the window
    /// is in the background.
    #[serde(default = "yes")]
    pub toasts: bool,
    /// Colour theme (theme.rs); an unknown name means "Dark".
    #[serde(default = "default_theme")]
    pub theme: String,
    /// The workspaces sidebar folded to a thin strip.
    #[serde(default)]
    pub sidebar_folded: bool,
    /// Lines one mouse-wheel notch scrolls; 0 = the Windows setting (3 unless changed).
    #[serde(default)]
    pub scroll_lines: u32,
    /// Start Claude with `--remote-control`, and Codex through one private
    /// server with Remote Control. Off in a new config; a file without the
    /// field predates the setting, when it was always on.
    #[serde(default = "yes")]
    pub remote_control: bool,
    /// Folder the Team tab reads (docs/team-tab.md); None hides the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_dir: Option<PathBuf>,
}

fn default_theme() -> String {
    crate::theme::DEFAULT.into()
}

fn default_panes() -> usize {
    4
}
fn default_font_size() -> f32 {
    14.0
}
fn yes() -> bool {
    true
}

fn default_presets() -> Vec<Preset> {
    let p = |name: &str, command: &str| Preset { name: name.into(), command: command.into() };
    vec![
        p("Claude", "claude"),
        p("Continue", "claude --continue"),
        p("Resume", "claude --resume"),
        p("Codex", "codex --no-daemon"),
    ]
}

/// The home folder with two plain shells: nothing starts an agent (and spends
/// tokens) before the user has picked a project folder.
fn default_workspaces() -> Vec<WorkspaceConf> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\"));
    vec![WorkspaceConf { name: "Home".into(), folder: home, auto_launch: String::new(), panes: 2 }]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_size: default_font_size(),
            presets: default_presets(),
            workspaces: default_workspaces(),
            flash_taskbar: true,
            toasts: true,
            theme: default_theme(),
            sidebar_folded: false,
            scroll_lines: 0,
            remote_control: false,
            team_dir: None,
        }
    }
}

impl Config {
    /// Reads config.json's text and adds the launch flags its presets lack.
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        let mut c: Config = serde_json::from_str(text)?;
        for p in &mut c.presets {
            p.command = with_launch_flags(std::mem::take(&mut p.command), c.remote_control);
        }
        Ok(c)
    }

    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("gridspace").join("config.json")
    }

    /// Loads `path`, creating it with defaults when missing. A file that does
    /// not parse is kept aside as config.broken-<time>.json and defaults are used,
    /// so a typo never stops the app from opening.
    pub fn load_or_create(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Config::parse(&text) {
                Ok(mut c) => {
                    c.workspaces.retain(|w| !w.name.trim().is_empty());
                    if c.presets.is_empty() {
                        c.presets = default_presets();
                    }
                    (c, None)
                }
                Err(e) => {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let aside = path.with_file_name(format!("config.broken-{stamp}.json"));
                    let _ = std::fs::rename(path, &aside);
                    let c = Config::default();
                    let _ = c.save(path);
                    (c, Some(format!("config.json had an error ({e}); saved it as {} and started with defaults", aside.display())))
                }
            },
            Err(_) => {
                let c = Config::default();
                let _ = c.save(path);
                (c, None)
            }
        }
    }

    /// For an explicitly named file (`--config`, used by tests): any error is
    /// returned instead of falling back to defaults.
    pub fn load_strict(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("config serialises"))?;
        std::fs::rename(&tmp, path)
    }

    pub fn preset(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name)
    }

    /// Command a board card runs with: the preset named `preferred` (the
    /// workspace's auto-launch) when it starts a fresh Claude session, else the
    /// first preset that does, else plain `claude`.
    pub fn claude_command(&self, preferred: &str) -> String {
        let fresh = |p: &&Preset| {
            let mut words = p.command.split_whitespace();
            words.next() == Some("claude") && !words.any(|w| matches!(w, "--resume" | "-r" | "--continue" | "-c"))
        };
        self.preset(preferred)
            .filter(fresh)
            .or_else(|| self.presets.iter().find(fresh))
            .map(|p| p.command.clone())
            .unwrap_or_else(|| with_launch_flags("claude".into(), self.remote_control))
    }
}

/// True when `cmd` starts Claude Code (so its hooks will report status).
pub fn is_claude_command(cmd: &str) -> bool {
    cmd.split_whitespace().next() == Some("claude")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_gets_defaults() {
        let c = Config::parse(r#"{"workspaces":[{"name":"X","folder":"C:\\X"}]}"#).unwrap();
        assert_eq!(c.font_size, 14.0);
        // A file from before the setting existed keeps Remote Control on.
        assert!(c.remote_control);
        for name in ["Claude", "Continue", "Resume"] {
            let cmd = &c.preset(name).unwrap().command;
            assert_eq!(cmd.split_whitespace().filter(|w| *w == "--remote-control").count(), 1);
        }
        assert_eq!(c.preset("Codex").unwrap().command, "codex --no-daemon");
        assert_eq!(c.team_dir, None);
        assert_eq!(c.workspaces[0].panes, 4);
        assert_eq!(c.workspaces[0].auto_launch, "");
        assert_eq!(c.theme, "Dark");
        assert!(!c.sidebar_folded);
    }

    /// A first run must not skip permission prompts, open Remote Control or
    /// start an agent by itself.
    #[test]
    fn new_config_is_safe() {
        let c = Config::parse(&serde_json::to_string(&Config::default()).unwrap()).unwrap();
        assert!(!c.remote_control);
        for p in &c.presets {
            for flag in ["--dangerously-skip-permissions", "--yolo", "--remote-control"] {
                assert!(!p.command.contains(flag), "{}: {}", p.name, p.command);
            }
        }
        assert_eq!(c.workspaces[0].auto_launch, "");
    }

    #[test]
    fn remote_control_goes_on_and_off_a_command() {
        for cmd in ["claude", "claude --model haiku", "codex --no-daemon"] {
            let on = with_launch_flags(cmd.into(), true);
            assert_eq!(without_remote_control(&on), cmd);
            assert_eq!(with_launch_flags(cmd.into(), false), cmd);
        }
        assert_eq!(without_remote_control("claude --remote-control --resume s1"), "claude --resume s1");
        assert_eq!(without_remote_control("claude --remote-control 'My chat'"), "claude --remote-control 'My chat'");
    }

    #[test]
    fn loading_presets_adds_no_daemon_once_to_codex_only() {
        let c = Config::parse(r#"{"presets":[
            {"name":"Old","command":"codex --yolo"},
            {"name":"Bare","command":"codex"},
            {"name":"Custom","command":"  codex --model example"},
            {"name":"Already","command":"codex --no-daemon --yolo"},
            {"name":"Codex","command":"echo codex"},
            {"name":"Other","command":"codex-helper"}
        ]}"#).unwrap();
        assert_eq!(c.preset("Old").unwrap().command, "codex --yolo --no-daemon");
        assert_eq!(c.preset("Bare").unwrap().command, "codex --no-daemon");
        assert_eq!(c.preset("Custom").unwrap().command, "  codex --model example --no-daemon");
        assert_eq!(c.preset("Already").unwrap().command, "codex --no-daemon --yolo");
        assert_eq!(c.preset("Codex").unwrap().command, "echo codex");
        assert_eq!(c.preset("Other").unwrap().command, "codex-helper");
    }

    #[test]
    fn claude_presets_get_remote_control_once_and_keep_names() {
        let c = Config::parse(r#"{"presets":[
            {"name":"Bare","command":"claude"},
            {"name":"Auto","command":"  claude --model haiku"},
            {"name":"Named","command":"claude --remote-control 'My chat' --continue"},
            {"name":"Inline","command":"claude --remote-control=Mine"},
            {"name":"Other","command":"echo claude"},
            {"name":"Prefix","command":"claudex"}
        ]}"#).unwrap();
        let c = Config::parse(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(c.preset("Bare").unwrap().command, "claude --remote-control");
        assert_eq!(c.preset("Auto").unwrap().command, "  claude --model haiku --remote-control");
        assert_eq!(c.preset("Named").unwrap().command, "claude --remote-control 'My chat' --continue");
        assert_eq!(c.preset("Inline").unwrap().command, "claude --remote-control=Mine");
        assert_eq!(c.preset("Other").unwrap().command, "echo claude");
        assert_eq!(c.preset("Prefix").unwrap().command, "claudex");
    }

    #[test]
    fn cards_run_with_a_fresh_claude_preset() {
        let mut c = Config::default();
        c.presets.push(Preset { name: "Haiku".into(), command: "claude --model haiku".into() });
        assert_eq!(c.claude_command("Haiku"), "claude --model haiku");
        for name in ["Codex", "Continue", "Resume", ""] {
            assert_eq!(c.claude_command(name), "claude");
        }
        let only_codex = Config { presets: vec![Preset { name: "X".into(), command: "codex".into() }], ..Config::default() };
        assert_eq!(only_codex.claude_command("X"), "claude");
        assert_eq!(Config { remote_control: true, ..only_codex }.claude_command("X"), "claude --remote-control");
        assert!(is_claude_command("  claude --model haiku"));
        assert!(!is_claude_command("claudex"));
    }

    #[test]
    fn broken_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("gridspace-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ not json").unwrap();
        let (c, warning) = Config::load_or_create(&path);
        assert!(warning.is_some());
        assert_eq!(c.workspaces[0].name, "Home");
        assert!(std::fs::read_dir(&dir).unwrap().flatten().any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with("config.broken-")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
