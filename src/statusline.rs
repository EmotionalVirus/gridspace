//! The user's own Claude Code status line.
//!
//! gridspace's `--settings` file sets its own `statusLine` (gridspace-hook.exe
//! `--statusline`, which reports cost and usage to the app). That replaces the
//! user's status line for the session, so the hook runs the user's command
//! afterwards and prints its output unchanged. Shared by the app (which looks
//! it up per workspace folder and passes it to the pane as
//! `GRIDSPACE_USER_STATUSLINE`) and the hook (which looks it up itself when an
//! older gridspace started the pane without that variable).

use std::path::Path;

/// Env var naming the user's status line command for a pane.
pub const USER_STATUSLINE_ENV: &str = "GRIDSPACE_USER_STATUSLINE";

/// The first `statusLine.command` (type "command") in, in Claude Code's order of
/// precedence: `<folder>\.claude\settings.local.json`,
/// `<folder>\.claude\settings.json`, `<home>\.claude\settings.json`.
pub fn user_statusline(folder: &Path, home: Option<&Path>) -> Option<String> {
    let mut files = vec![
        folder.join(".claude").join("settings.local.json"),
        folder.join(".claude").join("settings.json"),
    ];
    if let Some(h) = home {
        files.push(h.join(".claude").join("settings.json"));
    }
    files.iter().find_map(|f| {
        let text = std::fs::read_to_string(f).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let sl = v.get("statusLine")?;
        if sl.get("type")?.as_str()? != "command" {
            return None;
        }
        let cmd = sl.get("command")?.as_str()?.trim();
        (!cmd.is_empty()).then(|| cmd.to_string())
    })
}

/// `%USERPROFILE%`, where Claude Code keeps `~/.claude` on Windows.
pub fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gridspace-sl-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".claude")).unwrap();
        d
    }

    fn write(dir: &Path, file: &str, json: &str) {
        std::fs::write(dir.join(".claude").join(file), json).unwrap();
    }

    #[test]
    fn statusline_lookup_order() {
        let folder = scratch("folder");
        let home = scratch("home");
        let sl = |c: &str| format!(r#"{{"statusLine": {{"type": "command", "command": "{c}"}}}}"#);

        assert_eq!(user_statusline(&folder, Some(&home)), None);
        write(&home, "settings.json", &sl("home"));
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("home"));
        assert_eq!(user_statusline(&folder, None), None);
        write(&folder, "settings.json", &sl("project"));
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("project"));
        write(&folder, "settings.local.json", &sl("local"));
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("local"));

        // A file without a usable statusLine (other type, broken JSON, no
        // statusLine) falls through to the next one.
        write(&folder, "settings.local.json", r#"{"statusLine": {"type": "static", "command": "x"}}"#);
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("project"));
        write(&folder, "settings.json", "{ not json");
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("home"));
        write(&folder, "settings.json", r#"{"model": "opus"}"#);
        assert_eq!(user_statusline(&folder, Some(&home)).as_deref(), Some("home"));

        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&home);
    }
}
