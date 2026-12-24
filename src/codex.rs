//! Codex CLI hooks (Codex 0.177.4, `~/.codex/hooks.json`).
//! The private server uses pane 0 and session IDs. The --no-daemon fallback
//! lets hooks inherit GRIDSPACE_PIPE and GRIDSPACE_PANE directly from the pane.
//!
//! `gridspace-hook --codex` is the command for Codex's SessionStart,
//! UserPromptSubmit, PermissionRequest and Stop hooks. Unlike Claude's, these
//! hooks are user-wide: Codex runs them for every session, gridspace's or not,
//! through `cmd /C`. So the hook is a silent no-op everywhere else:
//! - it reads all of stdin (Codex marks the hook failed when its write breaks),
//! - it never prints (JSON on stdout is a decision, and text on stdout after
//!   UserPromptSubmit goes into the model's context),
//! - it always exits 0.
//!
//! Each event becomes the Claude event gridspace already understands, tagged
//! `"agent":"codex"`; anything else is dropped.

use serde_json::{json, Value};

/// Codex hook events gridspace listens to.
pub const EVENTS: [&str; 5] = ["SessionStart", "UserPromptSubmit", "PermissionRequest", "Stop", "SessionEnd"];

/// The line to send to the app for one Codex hook input, or None for an
/// event gridspace does not show.
pub fn summary(pane: u64, p: &Value) -> Option<String> {
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let mut msg = json!({
        "pane": pane,
        "agent": "codex",
        "session_id": s("session_id"),
    });
    match p.get("hook_event_name").and_then(|v| v.as_str())? {
        "SessionStart" => {
            msg["event"] = "SessionStart".into();
            msg["source"] = s("source").into();
        }
        "UserPromptSubmit" => {
            msg["event"] = "UserPromptSubmit".into();
            msg["prompt"] = s("prompt").map(|t| t.chars().take(200).collect::<String>()).into();
        }
        "PermissionRequest" => {
            let tool = s("tool_name").filter(|t| !t.trim().is_empty());
            let mut text = format!("Codex needs your permission to use {}", tool.as_deref().unwrap_or("a tool"));
            if let Some(cmd) = p.get("tool_input").and_then(command_of) {
                text.push_str(": ");
                text.push_str(&cut(&cmd, 120));
            }
            msg["event"] = "Notification".into();
            msg["notification_type"] = "permission_prompt".into();
            msg["message"] = text.into();
            msg["tool"] = tool.into();
        }
        "Stop" => msg["event"] = "Stop".into(),
        "SessionEnd" => msg["event"] = "SessionEnd".into(),
        _ => return None,
    }
    let mut line = msg.to_string();
    line.push('\n');
    Some(line)
}

/// The shell command in a tool's input (a string, or an argv list).
fn command_of(input: &Value) -> Option<String> {
    let cmd = match input.get("command")? {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(" "),
        _ => return None,
    };
    let one_line = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(one_line).filter(|c| !c.is_empty())
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}...", s.chars().take(max).collect::<String>())
    }
}

/// True when `path` can stand bare in a `cmd /C` command line. Codex passes
/// the whole command as one argument, and Rust escapes inner quotes as `\"`,
/// which cmd does not understand, so the path cannot be quoted at all. cmd
/// also splits or rewrites at separators (`, ; =`), groups (`( )`), escapes
/// (`^ !`), operators (`& | < >`), variables (`%`) and quotes.
pub fn cmd_safe(path: &str) -> bool {
    !path.is_empty() && !path.chars().any(|c| c.is_whitespace() || ",;=()!^&|<>%\"'`".contains(c))
}

/// Seconds Codex waits for the hook. Codex 0.177 clamps SessionEnd hooks to
/// 3 s (and warns on every run when asked for more); the hook only writes one
/// status line, so 3 s is plenty for every event.
const HOOK_TIMEOUT_SECS: u64 = 3;

/// `~/.codex/hooks.json` naming `exe --codex` for every event in `EVENTS`.
/// `exe` must pass `cmd_safe`.
pub fn hooks_json(exe: &str) -> String {
    let command = format!("{exe} --codex");
    let mut hooks = serde_json::Map::new();
    for ev in EVENTS {
        hooks.insert(
            ev.into(),
            json!([{ "hooks": [{ "type": "command", "command": command, "timeout": HOOK_TIMEOUT_SECS }] }]),
        );
    }
    let file = json!({
        "description": "gridspace: shows Codex's status (working, needs you, done) on its pane. Does nothing outside gridspace.",
        "hooks": hooks,
    });
    let mut text = serde_json::to_string_pretty(&file).expect("hooks.json serialises");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(p: Value) -> Value {
        serde_json::from_str(&summary(5, &p).expect("mapped")).unwrap()
    }

    fn base(event: &str) -> Value {
        json!({
            "session_id": "019b-thread",
            "turn_id": "t1",
            "transcript_path": null,
            "cwd": "C:\\work",
            "hook_event_name": event,
            "model": "gpt-5.5",
            "permission_mode": "default",
        })
    }

    #[test]
    fn session_start_keeps_source() {
        let mut p = base("SessionStart");
        p["source"] = "startup".into();
        let v = line(p);
        assert_eq!((v["pane"].as_u64(), v["event"].as_str()), (Some(5), Some("SessionStart")));
        assert_eq!((v["agent"].as_str(), v["source"].as_str()), (Some("codex"), Some("startup")));
        assert_eq!(v["session_id"], "019b-thread");
        assert!(v.get("cwd").is_none() && v.get("model").is_none());
    }

    #[test]
    fn prompt_submit_is_cut_to_200_chars() {
        let mut p = base("UserPromptSubmit");
        p["prompt"] = "é".repeat(5000).into();
        let v = line(p);
        assert_eq!(v["event"], "UserPromptSubmit");
        assert_eq!(v["agent"], "codex");
        assert_eq!(v["prompt"].as_str().unwrap().chars().count(), 200);
    }

    #[test]
    fn permission_request_becomes_a_permission_prompt() {
        let mut p = base("PermissionRequest");
        p["tool_name"] = "Bash".into();
        p["tool_input"] = json!({"command": "cargo   build\n--release", "description": "build"});
        let v = line(p);
        assert_eq!(v["event"], "Notification");
        assert_eq!(v["notification_type"], "permission_prompt");
        assert_eq!(v["message"], "Codex needs your permission to use Bash: cargo build --release");
        assert_eq!(v["tool"], "Bash");
        assert_eq!(v["agent"], "codex");
    }

    #[test]
    fn permission_request_without_command_or_tool() {
        let mut p = base("PermissionRequest");
        p["tool_name"] = "apply_patch".into();
        p["tool_input"] = json!({"patch": "..."});
        assert_eq!(line(p)["message"], "Codex needs your permission to use apply_patch");
        let mut p = base("PermissionRequest");
        p["tool_input"] = json!({"command": ["git", "push"]});
        let v = line(p);
        assert_eq!(v["message"], "Codex needs your permission to use a tool: git push");
        assert!(v["tool"].is_null());
    }

    #[test]
    fn long_commands_are_cut() {
        let mut p = base("PermissionRequest");
        p["tool_name"] = "Bash".into();
        p["tool_input"] = json!({"command": "x".repeat(1000)});
        let msg = line(p)["message"].as_str().unwrap().to_string();
        assert!(msg.ends_with("...") && msg.len() < 200, "{msg}");
    }

    #[test]
    fn stop_and_session_end() {
        let mut p = base("Stop");
        p["stop_hook_active"] = false.into();
        p["last_assistant_message"] = "All done".into();
        let v = line(p);
        assert_eq!((v["event"].as_str(), v["agent"].as_str()), (Some("Stop"), Some("codex")));
        assert!(v.get("message").is_none());
        assert_eq!(line(base("SessionEnd"))["event"], "SessionEnd");
    }

    #[test]
    fn other_events_and_garbage_are_dropped() {
        for ev in ["PreToolUse", "PostToolUse", "PreCompact", "PostCompact", "SubagentStart", "SubagentStop", "", "Nope"] {
            assert!(summary(1, &base(ev)).is_none(), "{ev}");
        }
        for junk in [json!(null), json!(42), json!("Stop"), json!([1, 2]), json!({}), json!({"hook_event_name": 7})] {
            assert!(summary(1, &junk).is_none(), "{junk}");
        }
    }

    #[test]
    fn lines_parse_as_the_apps_events() {
        // The app reads one JSON object per line; the line must be exactly one.
        let mut p = base("UserPromptSubmit");
        p["prompt"] = "two\nlines".into();
        let l = summary(1, &p).unwrap();
        assert_eq!(l.matches('\n').count(), 1);
        assert!(l.ends_with('\n'));
    }

    #[test]
    fn cmd_safe_paths() {
        assert!(cmd_safe(r"C:\Users\a\AppData\Local\Programs\gridspace\gridspace-hook.exe"));
        assert!(cmd_safe(r"C:\PROGRA~1\GRIDSP~1\gridspace-hook.exe"));
        for bad in ["", r"C:\Program Files\g\gridspace-hook.exe", r#"C:\a"b\h.exe"#, r"C:\a&b\h.exe", r"C:\%x%\h.exe", "C:\\a\tb\\h.exe"] {
            assert!(!cmd_safe(bad), "{bad}");
        }
        // Separators and groups: cmd splits at `;` and parses `(x86)` as a group.
        for bad in [r"C:\tools;old\h.exe", r"C:\Tools(x86)\h.exe", r"C:\a,b\h.exe", r"C:\a=b\h.exe", r"C:\a!b\h.exe", r"C:\a^b\h.exe", r"C:\a'b\h.exe"] {
            assert!(!cmd_safe(bad), "{bad}");
        }
    }

    #[test]
    fn hooks_json_shape() {
        let exe = r"C:\Users\a\AppData\Local\Programs\gridspace\gridspace-hook.exe";
        let text = hooks_json(exe);
        let v: Value = serde_json::from_str(&text).unwrap();
        // Codex rejects any other top-level key.
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["description", "hooks"]);
        assert_eq!(v["hooks"].as_object().unwrap().len(), EVENTS.len());
        for ev in EVENTS {
            let groups = v["hooks"][ev].as_array().unwrap();
            assert_eq!(groups.len(), 1, "{ev}");
            assert!(groups[0].get("matcher").is_none(), "{ev}");
            let h = &groups[0]["hooks"][0];
            assert_eq!(h["type"], "command");
            assert_eq!(h["command"].as_str().unwrap(), format!("{exe} --codex"));
            assert_eq!(h["timeout"], 3, "Codex clamps SessionEnd to 3 s and warns above it");
            assert!(h.get("async").is_none());
        }
        assert!(!text.contains("\\\""), "no quotes inside the command");
    }
}
