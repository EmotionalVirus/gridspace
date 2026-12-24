//! gridspace-hook: the Claude Code hook that reports a pane's agent status.
//!
//! gridspace starts Claude with `--settings <file>` naming this program for
//! SessionStart, UserPromptSubmit, PreToolUse, Notification, Stop and
//! SessionEnd, so it only runs for sessions gridspace launched; the user's own
//! settings.json is never touched. Each pane's shell carries GRIDSPACE_PIPE
//! (the app's named pipe) and GRIDSPACE_PANE (the pane id).
//!
//! Rules: never print anything (stdout of some hooks becomes Claude context),
//! always exit 0, give up fast if the app is gone.
//!
//! `--statusline`: the same settings make this Claude's status line. It sends
//! a "Status" event (cost, tokens, context, plan limits) and then runs the
//! user's own status line command with the same input, printing its output
//! unchanged, so the user's status line still shows. Never prints errors.
//!
//! `--codex`: the Codex CLI hook (see `codex.rs`). Codex runs it for every
//! session, so it always reads all of its input, never prints and exits 0,
//! and reports only from a gridspace pane.
//!
//! `--codex-hooks-json [exe]`: prints the `~/.codex/hooks.json` that runs
//! `exe --codex` (default: this program). Errors go to stderr, exit 1.

#[path = "../codex.rs"]
mod codex;
#[path = "../statusline.rs"]
mod statusline;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long the user's status line command may take.
const USER_STATUSLINE_LIMIT: Duration = Duration::from_secs(3);

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--statusline") => return status_line(),
        Some("--codex") => return codex_hook(),
        Some("--codex-hooks-json") => return print_codex_hooks(args.next()),
        _ => {}
    }
    let (Ok(pipe), Ok(pane)) = (std::env::var("GRIDSPACE_PIPE"), std::env::var("GRIDSPACE_PANE")) else {
        return;
    };
    let Ok(pane) = pane.parse::<u64>() else { return };

    let mut input = String::new();
    let _ = std::io::stdin().take(4 * 1024 * 1024).read_to_string(&mut input);
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&input) else { return };

    let line = summarise(pane, &payload);
    send(&pipe, line.as_bytes());
}

/// The fields gridspace uses, from Claude's hook input.
fn summarise(pane: u64, p: &serde_json::Value) -> String {
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let prompt = s("prompt").map(|t| t.chars().take(200).collect::<String>());
    let msg = serde_json::json!({
        "pane": pane,
        "event": s("hook_event_name").unwrap_or_default(),
        "session_id": s("session_id"),
        "notification_type": s("notification_type"),
        "message": s("message"),
        "tool": s("tool_name"),
        "prompt": prompt,
        "source": s("source"),
    });
    let mut line = msg.to_string();
    line.push('\n');
    line
}

/// `--codex`: one Codex hook. All input is read first, whatever happens:
/// Codex writes it whole and fails the hook when the write breaks. Then it
/// reports to the app, only from a gridspace pane. Never prints, exits 0.
fn codex_hook() {
    let mut input = Vec::new();
    let mut stdin = std::io::stdin().lock();
    let _ = stdin.by_ref().take(4 * 1024 * 1024).read_to_end(&mut input);
    // Anything past the cap is drained, not kept (its JSON will not parse).
    let _ = std::io::copy(&mut stdin, &mut std::io::sink());

    // A team job (team.js sets TEAM_JOB) never reports to a pane, even when
    // it inherited one's GRIDSPACE_PANE/PIPE.
    if std::env::var_os("TEAM_JOB").is_some() {
        return;
    }
    let (Ok(pipe), Ok(pane)) = (std::env::var("GRIDSPACE_PIPE"), std::env::var("GRIDSPACE_PANE")) else {
        return;
    };
    let Ok(pane) = pane.parse::<u64>() else { return };
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&input) else { return };
    if let Some(line) = codex::summary(pane, &payload) {
        send(&pipe, line.as_bytes());
    }
}

/// `--codex-hooks-json [exe]`: prints Codex's hooks.json for `exe` (default:
/// this program). Codex runs the command through `cmd /C` and it cannot be
/// quoted (see `codex::cmd_safe`), so a path with spaces uses its 8.3 name.
fn print_codex_hooks(exe: Option<String>) {
    let Some(exe) = exe.map(PathBuf::from).or_else(|| std::env::current_exe().ok()) else {
        eprintln!("gridspace-hook: cannot tell where gridspace-hook.exe is; pass its path");
        std::process::exit(1);
    };
    // Codex runs hooks from the session's folder, so a relative path breaks.
    let Ok(exe) = std::path::absolute(&exe) else {
        eprintln!("gridspace-hook: cannot make {} absolute", exe.display());
        std::process::exit(1);
    };
    let mut path = exe.display().to_string().replace('/', "\\");
    if !codex::cmd_safe(&path) {
        if let Some(short) = short_path(&exe) {
            path = short;
        }
    }
    if !codex::cmd_safe(&path) {
        eprintln!(
            "gridspace-hook: {path} has spaces or characters cmd.exe cannot take unquoted, and no short (8.3) name; \
             put gridspace-hook.exe in a plain folder"
        );
        std::process::exit(1);
    }
    print!("{}", codex::hooks_json(&path));
}

/// The 8.3 short form of an existing path, if the volume keeps them.
fn short_path(p: &Path) -> Option<String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: `wide` is NUL-terminated; `buf` is writable for `buf.len()` units.
    let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(std::ffi::OsString::from_wide(&buf[..n]).to_string_lossy().into_owned())
}

/// `--statusline`: report to the app, print the user's own status line.
fn status_line() {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(4 * 1024 * 1024).read_to_end(&mut input);

    // Started first, so it runs while the report goes to the app.
    let user = user_command().and_then(|cmd| UserStatusLine::start(&cmd, &input));

    if let (Ok(pipe), Ok(pane)) = (std::env::var("GRIDSPACE_PIPE"), std::env::var("GRIDSPACE_PANE")) {
        if let (Ok(pane), Ok(payload)) = (pane.parse::<u64>(), serde_json::from_slice::<serde_json::Value>(&input)) {
            send(&pipe, status_summary(pane, &payload).as_bytes());
        }
    }

    if let Some(out) = user.and_then(|u| u.finish(USER_STATUSLINE_LIMIT)) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(&out);
        let _ = stdout.flush();
    }
}

/// The user's status line: from the app (per workspace folder; set but empty
/// = none), else looked up here from the session folder (a pane started by
/// an older gridspace has no variable).
fn user_command() -> Option<String> {
    match std::env::var(statusline::USER_STATUSLINE_ENV) {
        Ok(cmd) => Some(cmd).filter(|c| !c.trim().is_empty()),
        Err(_) => {
            let here = std::env::current_dir().ok()?;
            statusline::user_statusline(&here, statusline::home_dir().as_deref())
        }
    }
}

/// The fields gridspace shows, from Claude's status line input.
fn status_summary(pane: u64, p: &serde_json::Value) -> String {
    let at = |path: &[&str]| path.iter().try_fold(p, |v, k| v.get(k));
    let num = |path: &[&str]| at(path).and_then(|v| v.as_f64());
    let count = |path: &[&str]| num(path).map(|f| f.max(0.0).round() as u64);
    // Unix seconds; a numeric string is accepted too.
    let secs = |path: &[&str]| {
        at(path).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.trim().parse().ok()))
    };
    let msg = serde_json::json!({
        "pane": pane,
        "event": "Status",
        "session_id": at(&["session_id"]).and_then(|v| v.as_str()),
        "cost_usd": num(&["cost", "total_cost_usd"]),
        "input_tokens": count(&["context_window", "total_input_tokens"]),
        "output_tokens": count(&["context_window", "total_output_tokens"]),
        "context_pct": num(&["context_window", "used_percentage"]),
        "five_hour_pct": num(&["rate_limits", "five_hour", "used_percentage"]),
        "five_hour_resets_at": secs(&["rate_limits", "five_hour", "resets_at"]),
        "seven_day_pct": num(&["rate_limits", "seven_day", "used_percentage"]),
        "seven_day_resets_at": secs(&["rate_limits", "seven_day", "resets_at"]),
    });
    let mut line = msg.to_string();
    line.push('\n');
    line
}

/// The user's status line command, running.
struct UserStatusLine {
    child: Child,
    out: mpsc::Receiver<Vec<u8>>,
}

impl UserStatusLine {
    /// Runs `cmd` as Claude Code on Windows does: through Git Bash, else cmd.
    fn start(cmd: &str, input: &[u8]) -> Option<Self> {
        keep_own_std_handles();
        let mut c = match find_bash() {
            Some(bash) => {
                let mut c = Command::new(bash);
                c.arg("-c").arg(cmd);
                c
            }
            None => {
                use std::os::windows::process::CommandExt;
                let mut c = Command::new("cmd");
                c.raw_arg(format!("/S /C \"{cmd}\""));
                c
            }
        };
        c.env_remove(statusline::USER_STATUSLINE_ENV).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.spawn().ok()?;
        let stdin = child.stdin.take();
        let data = input.to_vec();
        std::thread::spawn(move || {
            if let Some(mut s) = stdin {
                let _ = s.write_all(&data);
            } // dropped here: end of input
        });
        let mut stdout = child.stdout.take()?;
        let (tx, out) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        Some(Self { child, out })
    }

    /// Its whole output, or None when it ran past `limit` (then it is killed).
    fn finish(mut self, limit: Duration) -> Option<Vec<u8>> {
        match self.out.recv_timeout(limit) {
            Ok(out) => {
                let _ = self.child.wait();
                Some(out)
            }
            Err(_) => {
                let _ = self.child.kill();
                None
            }
        }
    }
}

/// Children inherit every inheritable handle, Claude's pipes to this process
/// included; a leftover grandchild of a command killed at the time limit would
/// then hold Claude's stdout open. The child gets its own pipes instead.
fn keep_own_std_handles() {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for h in handles {
        if !h.is_null() {
            // SAFETY: a handle this process owns; only its inherit flag changes.
            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Git Bash, which Claude Code on Windows runs status line commands with:
/// CLAUDE_CODE_GIT_BASH_PATH, else a bash.exe on PATH that is not Windows'
/// WSL launcher, else the bash next to git.exe (Git for Windows usually puts
/// only `Git\cmd` on PATH).
fn find_bash() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    if let Some(b) = dirs.iter().map(|d| d.join("bash.exe")).find(|b| b.is_file() && !is_wsl_launcher(b)) {
        return Some(b);
    }
    dirs.iter()
        .filter(|d| d.join("git.exe").is_file())
        .flat_map(|d| d.ancestors().skip(1).take(2).map(|root| root.join("bin").join("bash.exe")).collect::<Vec<_>>())
        .find(|b| b.is_file())
}

/// `C:\Windows\System32\bash.exe` and the WindowsApps alias start WSL, not Git Bash.
fn is_wsl_launcher(p: &Path) -> bool {
    let s = p.to_string_lossy().to_lowercase().replace('/', "\\");
    s.contains("\\windows\\system32\\") || s.contains("\\windows\\syswow64\\") || s.contains("\\windowsapps\\")
}

/// Writes to the app's pipe. A pipe server between connections answers
/// "busy" for a moment, so retry briefly; never block Claude for long.
fn send(pipe: &str, bytes: &[u8]) {
    for _ in 0..25 {
        match std::fs::OpenOptions::new().write(true).open(pipe) {
            Ok(mut f) => {
                let _ = f.write_all(bytes);
                return;
            }
            // 231 = ERROR_PIPE_BUSY; anything else (no app) = give up.
            Err(e) if e.raw_os_error() == Some(231) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_fields_are_kept() {
        let p = serde_json::json!({
            "hook_event_name": "Notification",
            "session_id": "abc",
            "message": "Claude needs your permission to use Bash",
            "notification_type": "permission_prompt",
            "transcript_path": "C:\\x.jsonl"
        });
        let v: serde_json::Value = serde_json::from_str(&summarise(7, &p)).unwrap();
        assert_eq!(v["pane"], 7);
        assert_eq!(v["event"], "Notification");
        assert_eq!(v["notification_type"], "permission_prompt");
        assert!(v.get("transcript_path").is_none());
    }

    #[test]
    fn long_prompts_are_cut() {
        let p = serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "x".repeat(5000)});
        let v: serde_json::Value = serde_json::from_str(&summarise(1, &p)).unwrap();
        assert_eq!(v["prompt"].as_str().unwrap().len(), 200);
    }

    fn status_payload() -> serde_json::Value {
        serde_json::json!({
            "session_id": "s1",
            "cwd": "C:\\work",
            "model": {"id": "claude-haiku", "display_name": "Haiku"},
            "cost": {"total_cost_usd": 0.4213, "total_duration_ms": 5000},
            "context_window": {"total_input_tokens": 18234, "total_output_tokens": 3021, "used_percentage": 8.4}
        })
    }

    #[test]
    fn status_summary_without_plan_limits() {
        let v: serde_json::Value = serde_json::from_str(&status_summary(4, &status_payload())).unwrap();
        assert_eq!(v["pane"], 4);
        assert_eq!(v["event"], "Status");
        assert_eq!(v["session_id"], "s1");
        assert_eq!(v["cost_usd"], 0.4213);
        assert_eq!(v["input_tokens"], 18234);
        assert_eq!(v["output_tokens"], 3021);
        assert_eq!(v["context_pct"], 8.4);
        for k in ["five_hour_pct", "five_hour_resets_at", "seven_day_pct", "seven_day_resets_at"] {
            assert!(v[k].is_null(), "{k}");
        }
        assert!(v.get("model").is_none() && v.get("cwd").is_none());
    }

    #[test]
    fn status_summary_with_plan_limits() {
        let mut p = status_payload();
        p["rate_limits"] = serde_json::json!({
            "five_hour": {"used_percentage": 34.0, "resets_at": 1765000000},
            "seven_day": {"used_percentage": 12.5, "resets_at": "1765500000"}
        });
        let v: serde_json::Value = serde_json::from_str(&status_summary(4, &p)).unwrap();
        assert_eq!(v["five_hour_pct"], 34.0);
        assert_eq!(v["five_hour_resets_at"], 1765000000);
        assert_eq!(v["seven_day_pct"], 12.5);
        assert_eq!(v["seven_day_resets_at"], 1765500000);
    }

    #[test]
    fn wsl_bash_is_not_git_bash() {
        assert!(is_wsl_launcher(Path::new(r"C:\WINDOWS\system32\bash.exe")));
        assert!(is_wsl_launcher(Path::new(r"C:\Users\a\AppData\Local\Microsoft\WindowsApps\bash.exe")));
        assert!(!is_wsl_launcher(Path::new(r"C:\Program Files\Git\usr\bin\bash.exe")));
    }
}
