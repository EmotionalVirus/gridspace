//! The first interactive launch starts one private Remote Control server.
//! Shared-server hooks arrive on pane 0. Only a thread id read back on the
//! requesting pane's own connection can claim those events.
use crate::hooks::HookEvent;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Default)]
pub struct CodexHost {
    /// The Remote Control setting. Off = Codex runs as typed, without a server.
    pub enabled: bool,
    child: Option<Child>,
    socket: PathBuf,
    // None while waiting for this launcher's first thread/start response.
    panes: HashMap<u64, Option<String>>,
}

impl CodexHost {
    pub fn new(enabled: bool) -> Self {
        let socket = windows::core::GUID::new()
            .map(|id| {
                std::env::temp_dir()
                    .join("gs-codex")
                    .join(format!("rc-{:016x}.sock", id.to_u128() as u64))
            })
            .unwrap_or_default();
        Self {
            enabled,
            socket,
            ..Self::default()
        }
    }

    pub fn pane_env(&self, env: &mut HashMap<String, String>) {
        if let Some(helper) = helper() {
            env.insert("GRIDSPACE_CODEX".into(), helper.display().to_string());
            env.insert("GRIDSPACE_CODEX_SOCKET".into(), self.socket.display().to_string());
        }
    }

    fn ensure_started(&mut self) -> bool {
        if self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
            return true;
        }
        let Some(helper) = helper() else { return false };
        if self.socket.as_os_str().is_empty() {
            return false;
        }
        // The child's stdin is a lifetime signal. Dropping Child or exiting
        // gridspace closes the write end, including on an abnormal exit.
        self.child = Command::new(helper)
            .arg("--host")
            .env("GRIDSPACE_CODEX_SOCKET", &self.socket)
            .env("GRIDSPACE_PIPE", crate::hooks::pipe_name())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .ok();
        self.child.is_some()
    }

    pub fn launch(&mut self, pane: u64, cmd: &str) -> Option<String> {
        let line = launcher_line(cmd)?;
        if !self.enabled || !self.ensure_started() {
            return None;
        }
        self.panes.insert(pane, None);
        Some(line)
    }

    pub fn forget(&mut self, pane: u64) {
        self.panes.remove(&pane);
    }

    pub fn route(&mut self, mut ev: HookEvent) -> Option<HookEvent> {
        if ev.agent.as_deref() != Some("codex") {
            return None;
        }
        let id = ev.session_id.as_deref().filter(|s| !s.is_empty())?;
        if ev.pane == 0 {
            // Use hooks for the actual prompt and permission details. Session
            // and turn transitions come through the TUI, so an early SessionStart
            // needs no buffering and Stop can't produce a second toast.
            if !matches!(ev.event.as_str(), "UserPromptSubmit" | "Notification") {
                return None;
            }
            let mut owners = self.panes.iter().filter(|(_, bound)| bound.as_deref() == Some(id));
            ev.pane = *owners.next()?.0;
            if owners.next().is_some() {
                // The same chat was opened twice. Never guess its owner.
                return None;
            }
        } else {
            let slot = self.panes.get_mut(&ev.pane)?;
            ev.event = match ev.event.as_str() {
                "CodexBind" => {
                    *slot = Some(id.to_owned());
                    "SessionStart"
                }
                "CodexWorking" if slot.as_deref() == Some(id) => {
                    if ev.prompt.is_some() {
                        "UserPromptSubmit"
                    } else {
                        "PreToolUse"
                    }
                }
                "CodexApproval" if slot.as_deref() == Some(id) => "Notification",
                "CodexDone" if slot.as_deref() == Some(id) => "Stop",
                _ => return None,
            }
            .into();
        }
        Some(ev)
    }
}

fn helper() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.with_file_name("gridspace-codex.exe");
    path.is_file().then_some(path)
}

fn launcher_line(cmd: &str) -> Option<String> {
    let mut words = cmd.split_whitespace();
    if words.next() != Some("codex") || !words.any(|w| w == "--no-daemon") {
        return None;
    }
    // Keep quoted prompts and switches intact for the pane's PowerShell.
    Some(format!(
        "& $env:GRIDSPACE_CODEX{}",
        cmd.trim_start().strip_prefix("codex")?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{board::Board, config::Config};

    fn event(pane: u64, kind: &str, id: &str) -> HookEvent {
        serde_json::from_value(serde_json::json!({
            "pane":pane, "event":kind, "agent":"codex", "session_id":id
        }))
        .unwrap()
    }

    #[test]
    fn defaults_legacy_and_board_resume_use_the_launcher() {
        let defaults = Config::default();
        let preset = &defaults.preset("Codex").unwrap().command;
        let old = Config::parse(r#"{"presets":[{"name":"Legacy","command":"codex"}]}"#).unwrap();
        assert_eq!(
            launcher_line(preset).unwrap(),
            "& $env:GRIDSPACE_CODEX --no-daemon"
        );
        assert_eq!(
            launcher_line(&old.preset("Legacy").unwrap().command),
            launcher_line(preset)
        );
        let mut board = Board::default();
        let id = board.add(std::path::Path::new("folder"), "test");
        let card = board.get_mut(id).unwrap();
        card.codex = true;
        assert_eq!(
            launcher_line(&card.resume_command("claude", "abc", true)).unwrap(),
            "& $env:GRIDSPACE_CODEX resume --no-daemon abc"
        );
        assert!(launcher_line("echo codex --no-daemon").is_none());
        assert!(launcher_line("claude --remote-control").is_none());
        assert!(launcher_line("codex-helper --no-daemon").is_none());
        assert!(
            CodexHost::default().launch(1, preset).is_none(),
            "without Remote Control the command runs as typed"
        );
    }

    #[test]
    fn reverse_order_and_unknown_threads_never_cross_panes() {
        let mut host = CodexHost::default();
        host.panes.extend([(1, None), (2, None)]);
        assert!(host.route(event(0, "SessionStart", "a")).is_none());
        assert!(host.route(event(0, "Notification", "b")).is_none());
        assert_eq!(host.route(event(2, "CodexBind", "b")).unwrap().event, "SessionStart");
        assert_eq!(host.route(event(1, "CodexBind", "a")).unwrap().event, "SessionStart");
        assert_eq!(host.route(event(0, "Notification", "a")).unwrap().pane, 1);
        assert_eq!(host.route(event(0, "UserPromptSubmit", "b")).unwrap().pane, 2);
        assert!(host.route(event(0, "Notification", "other")).is_none());
        assert!(host.route(event(1, "CodexDone", "b")).is_none());
        assert_eq!(host.route(event(2, "CodexWorking", "b")).unwrap().event, "PreToolUse");
        let mut prompt = event(1, "CodexWorking", "a");
        prompt.prompt = Some("hi".into());
        assert_eq!(host.route(prompt).unwrap().event, "UserPromptSubmit");
        assert!(host.route(event(2, "CodexApproval", "a")).is_none());
        assert_eq!(
            host.route(event(1, "CodexApproval", "a")).unwrap().event,
            "Notification"
        );
        assert_eq!(host.route(event(2, "CodexDone", "b")).unwrap().event, "Stop");
        assert!(host.route(event(0, "Stop", "b")).is_none(), "one toast per turn");
    }

    #[test]
    fn rebind_close_and_ambiguous_sessions() {
        let mut host = CodexHost::default();
        host.panes.extend([(1, None), (2, None)]);
        host.route(event(1, "CodexBind", "old"));
        host.route(event(1, "CodexBind", "new"));
        assert!(host.route(event(0, "Notification", "old")).is_none());
        host.route(event(2, "CodexBind", "new"));
        assert!(host.route(event(0, "Notification", "new")).is_none());
        host.forget(1);
        assert!(host.route(event(1, "CodexBind", "new")).is_none());
        assert_eq!(host.route(event(0, "Notification", "new")).unwrap().pane, 2);
        host.forget(2);
        assert!(host.route(event(0, "Notification", "new")).is_none());
    }
}
