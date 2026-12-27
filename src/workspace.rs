//! Workspaces, panes and agent status.

use crate::hooks::HookEvent;
use iced::widget::pane_grid::{self, Axis, Configuration};
use std::path::PathBuf;
use std::time::Instant;

/// What a pane is doing, as far as gridspace can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// PowerShell at its prompt.
    Shell,
    /// A program we launched or the user ran; no hook reports yet.
    Running,
    /// Claude is open and waiting for the first prompt.
    Ready,
    /// Claude is working on a prompt.
    Working,
    /// Claude is waiting on you (permission prompt or a question).
    NeedsYou,
    /// Claude finished its turn.
    Done,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Shell => "shell",
            Status::Running => "running",
            Status::Ready => "ready",
            Status::Working => "working",
            Status::NeedsYou => "needs you",
            Status::Done => "done",
        }
    }
}

pub struct Pane {
    pub id: u64,
    pub workspace: u64,
    /// 1-based number shown in the title bar, unique within the workspace.
    pub number: usize,
    pub term: iced_term::Terminal,
    /// Terminal title (Claude sets its own).
    pub title: String,
    /// Shell's current folder, from the prompt marker.
    pub cwd: String,
    pub at_prompt: bool,
    /// Number of the last prompt the shell printed, from the prompt marker.
    prompt_number: Option<u64>,
    /// Typed as soon as the shell shows its first prompt.
    pub pending_launch: Option<String>,
    /// A board card's prompt, typed once Claude has started (SessionStart).
    pub pending_prompt: Option<String>,
    /// A `claude` command was typed and its SessionStart has not arrived yet.
    pub awaiting_claude: bool,
    /// The last `claude` command typed into this pane.
    pub launched: Option<String>,
    pub status: Status,
    pub tool: Option<String>,
    pub last_prompt: Option<String>,
    /// Claude session id, from the hooks (for resuming later).
    pub session: Option<String>,
    pub message: Option<String>,
    pub changed: Instant,
    /// The user has looked at the current Done/NeedsYou state.
    pub seen: bool,
    /// Cost and tokens of the pane's Claude session, from its status line.
    pub usage: Option<Usage>,
    /// The last agent event came from Codex CLI, not Claude.
    pub codex: bool,
    /// The last few statuses, oldest first (for the dump).
    pub trail: Vec<Status>,
}

/// How many statuses `Pane::trail` keeps.
const TRAIL_LEN: usize = 8;

/// A Claude session's counters, from its status line ("Status" events).
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub session: Option<String>,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub context_pct: Option<f64>,
}

impl Usage {
    /// None when the event carries no counters.
    pub fn from_event(ev: &HookEvent) -> Option<Usage> {
        if ev.cost_usd.is_none() && ev.input_tokens.is_none() && ev.output_tokens.is_none() {
            return None;
        }
        Some(Usage {
            session: ev.session_id.clone(),
            cost_usd: ev.cost_usd.unwrap_or(0.0),
            input_tokens: ev.input_tokens.unwrap_or(0),
            output_tokens: ev.output_tokens.unwrap_or(0),
            context_pct: ev.context_pct,
        })
    }

    /// `$0.42 · 18k in / 3k out · ctx 8%`
    pub fn label(&self) -> String {
        let mut s = format!("{} · {} in / {} out", money(self.cost_usd), tokens(self.input_tokens), tokens(self.output_tokens));
        if let Some(c) = self.context_pct {
            s.push_str(&format!(" · ctx {c:.0}%"));
        }
        s
    }
}

/// One plan limit window: percent used, reset time (Unix seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limit {
    pub pct: f64,
    pub resets_at: Option<i64>,
}

/// The subscription's limits (Pro/Max), latest from any pane's status line.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Plan {
    pub five_hour: Option<Limit>,
    pub seven_day: Option<Limit>,
}

impl Plan {
    pub fn update(&mut self, ev: &HookEvent) {
        if let Some(pct) = ev.five_hour_pct {
            self.five_hour = Some(Limit { pct, resets_at: ev.five_hour_resets_at });
        }
        if let Some(pct) = ev.seven_day_pct {
            self.seven_day = Some(Limit { pct, resets_at: ev.seven_day_resets_at });
        }
    }

    /// `5h 34% · week 12%`, None before any data.
    pub fn label(&self) -> Option<String> {
        let parts: Vec<String> = [("5h", self.five_hour), ("week", self.seven_day)]
            .into_iter()
            .filter_map(|(name, l)| l.map(|l| format!("{name} {:.0}%", l.pct)))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// Either window at 80% or more.
    pub fn hot(&self) -> bool {
        [self.five_hour, self.seven_day].iter().flatten().any(|l| l.pct >= 80.0)
    }

    /// `5-hour limit resets in 2 h 10 min · weekly resets in 3 d 4 h`
    pub fn tooltip(&self, now: i64) -> String {
        let parts: Vec<String> = [("5-hour limit", self.five_hour), ("weekly", self.seven_day)]
            .into_iter()
            .filter_map(|(name, l)| Some(format!("{name} resets {}", until(l?.resets_at? - now))))
            .collect();
        if parts.is_empty() {
            "Plan usage from Claude's status line".into()
        } else {
            parts.join(" · ")
        }
    }
}

/// `$0.42`; under a cent shows `<$0.01`.
pub fn money(usd: f64) -> String {
    if usd > 0.0 && usd < 0.005 {
        "<$0.01".into()
    } else {
        format!("${usd:.2}")
    }
}

/// `950`, `1.2k`, `18k`, `1.3M`
pub fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_949 => format!("{:.1}k", n as f64 / 1e3),
        9_950..=999_499 => format!("{:.0}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// `in 2 h 10 min`, `in 3 d 4 h`, `in 5 min`, `now`
pub fn until(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, (secs % 3600 + 59) / 60);
    if d > 0 {
        format!("in {d} d {h} h")
    } else if h > 0 {
        format!("in {h} h {} min", m.min(59))
    } else {
        format!("in {} min", m.max(1))
    }
}

impl Pane {
    pub fn new(id: u64, workspace: u64, number: usize, term: iced_term::Terminal, cwd: String) -> Self {
        Self {
            id,
            workspace,
            number,
            term,
            title: String::new(),
            cwd,
            at_prompt: false,
            prompt_number: None,
            pending_launch: None,
            pending_prompt: None,
            awaiting_claude: false,
            launched: None,
            status: Status::Shell,
            tool: None,
            last_prompt: None,
            session: None,
            message: None,
            changed: Instant::now(),
            seen: true,
            usage: None,
            codex: false,
            trail: Vec::new(),
        }
    }

    fn set(&mut self, status: Status) {
        if self.status != status {
            self.status = status;
            self.changed = Instant::now();
            self.seen = !matches!(status, Status::NeedsYou | Status::Done);
            if self.trail.len() == TRAIL_LEN {
                self.trail.remove(0);
            }
            self.trail.push(status);
        }
    }

    /// Who the pane's agent is, for toasts: "Codex" or "Claude".
    pub fn agent_name(&self) -> &'static str {
        if self.codex {
            "Codex"
        } else {
            "Claude"
        }
    }

    /// `agent: Codex | ready > working > needs you > done`, for the dump.
    pub fn trail_line(&self) -> String {
        let steps: Vec<&str> = self.trail.iter().map(|s| s.label()).collect();
        format!("agent: {} | {}", self.agent_name(), steps.join(" > "))
    }

    /// A Codex event that would take over this pane's Claude chat. Codex run
    /// from inside Claude (`codex exec`) inherits the pane's GRIDSPACE_PANE and
    /// GRIDSPACE_PIPE; its events belong to no pane. Codex started from the
    /// pane's shell (Shell/Running) or a pane already on Codex still counts.
    pub fn ignores(&self, ev: &HookEvent) -> bool {
        ev.agent.as_deref() == Some("codex")
            && !self.codex
            && self.session.is_some()
            && matches!(self.status, Status::Ready | Status::Working | Status::NeedsYou | Status::Done)
    }

    /// Applies a hook event. Returns true when the pane now wants attention.
    /// An event the pane `ignores` changes nothing.
    pub fn apply_hook(&mut self, ev: &HookEvent) -> bool {
        if self.ignores(ev) {
            return false;
        }
        if ev.session_id.is_some() {
            self.session = ev.session_id.clone();
        }
        if ev.event != "Status" {
            self.codex = ev.agent.as_deref() == Some("codex");
        }
        match ev.event.as_str() {
            // Status line update: counters only, never status or attention.
            "Status" => {
                if let Some(u) = Usage::from_event(ev) {
                    self.usage = Some(u);
                }
            }
            "SessionStart" => {
                // A new session's counters start over (its status line refills them).
                if self.usage.as_ref().is_some_and(|u| u.session != ev.session_id) {
                    self.usage = None;
                }
                self.awaiting_claude = false;
                self.tool = None;
                self.message = None;
                self.set(Status::Ready);
            }
            "UserPromptSubmit" => {
                // A background task reporting back keeps the last request:
                // the toast and inbox should say what the user asked for.
                let prompt = ev.prompt.clone().filter(|p| !p.trim().is_empty());
                if !prompt.as_deref().is_some_and(is_task_report) {
                    self.last_prompt = prompt;
                }
                self.tool = None;
                self.message = None;
                self.set(Status::Working);
            }
            "PreToolUse" => {
                self.tool = ev.tool.clone();
                if self.status != Status::NeedsYou {
                    self.set(Status::Working);
                }
            }
            "Notification" => match ev.notification_type.as_deref() {
                // Waiting for input after finishing: already shown as Done.
                Some("idle_prompt") | Some("auth_success") => {}
                _ => {
                    self.message = ev.message.clone();
                    self.set(Status::NeedsYou);
                    return true;
                }
            },
            "Stop" => {
                self.tool = None;
                self.set(Status::Done);
                return true;
            }
            "SessionEnd" => {
                self.tool = None;
                self.message = None;
                self.set(if self.at_prompt { Status::Shell } else { Status::Running });
            }
            _ => {}
        }
        false
    }

    /// The shell's prompt marker arrived. Returns false, and changes nothing,
    /// when it is the last prompt's marker again: PowerShell puts the title back
    /// after every program, also in the middle of a command.
    pub fn back_at_prompt(&mut self, number: u64, cwd: &str) -> bool {
        if self.prompt_number == Some(number) {
            return false;
        }
        self.prompt_number = Some(number);
        self.at_prompt = true;
        self.awaiting_claude = false;
        self.cwd = cwd.to_string();
        // A Claude session that ended without SessionEnd (killed) or any
        // other program that finished.
        if !matches!(self.status, Status::Shell) {
            self.tool = None;
            self.message = None;
            self.set(Status::Shell);
            self.seen = true;
        }
        true
    }

    /// The user typed into the pane.
    pub fn typed(&mut self, bytes: &[u8]) {
        if self.status == Status::NeedsYou {
            // Answering the prompt: Claude carries on.
            self.message = None;
            self.set(Status::Working);
        }
        if self.at_prompt && bytes.contains(&b'\r') {
            self.at_prompt = false;
            if self.status == Status::Shell {
                self.set(Status::Running);
            }
        }
        self.seen = true;
    }

    pub fn wants_attention(&self) -> bool {
        matches!(self.status, Status::NeedsYou | Status::Done) && !self.seen
    }

    pub fn display_title(&self) -> String {
        if self.at_prompt || self.title.is_empty() {
            format!("PowerShell  {}", self.cwd)
        } else {
            self.title.clone()
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PaneRef {
    pub id: u64,
}

pub struct Workspace {
    pub id: u64,
    pub name: String,
    pub folder: PathBuf,
    /// Preset name launched in new panes, "" = plain shell.
    pub auto_launch: String,
    /// Panes to open the first time it is shown.
    pub initial_panes: usize,
    pub grid: Option<pane_grid::State<PaneRef>>,
    pub focus: Option<pane_grid::Pane>,
    pub started: bool,
}

impl Workspace {
    pub fn pane_ids(&self) -> Vec<u64> {
        self.grid
            .as_ref()
            .map(|g| g.iter().map(|(_, r)| r.id).collect())
            .unwrap_or_default()
    }

    pub fn handle_of(&self, pane_id: u64) -> Option<pane_grid::Pane> {
        self.grid.as_ref()?.iter().find(|(_, r)| r.id == pane_id).map(|(h, _)| *h)
    }

    pub fn focused_id(&self) -> Option<u64> {
        let g = self.grid.as_ref()?;
        self.focus.and_then(|h| g.get(h)).map(|r| r.id)
    }

    /// Lays `ids` out as an even grid: columns = ceil(sqrt(n)).
    pub fn tidy(&mut self, ids: &[u64]) {
        self.grid = balanced(ids).map(pane_grid::State::with_configuration);
        self.focus = self.grid.as_ref().and_then(|g| g.iter().next().map(|(h, _)| *h));
    }
}

/// Even grid of panes: rows of `cols` panes, stacked.
pub fn balanced(ids: &[u64]) -> Option<Configuration<PaneRef>> {
    if ids.is_empty() {
        return None;
    }
    let n = ids.len();
    let cols = (n as f32).sqrt().ceil() as usize;
    let rows: Vec<Configuration<PaneRef>> = ids
        .chunks(cols)
        .map(|row| chain(row.iter().map(|&id| Configuration::Pane(PaneRef { id })).collect(), Axis::Vertical))
        .collect();
    Some(chain(rows, Axis::Horizontal))
}

/// Splits `items` into equal parts along `axis` (Vertical = side by side).
fn chain(mut items: Vec<Configuration<PaneRef>>, axis: Axis) -> Configuration<PaneRef> {
    if items.len() == 1 {
        return items.pop().unwrap();
    }
    let ratio = 1.0 / items.len() as f32;
    let first = items.remove(0);
    Configuration::Split { axis, ratio, a: Box::new(first), b: Box::new(chain(items, axis)) }
}

/// Lowest pane number not in use.
pub fn free_number(used: &[usize]) -> usize {
    (1..).find(|n| !used.contains(n)).unwrap()
}

/// A prompt Claude Code wrote, not the user: a finished background task (a
/// command or agent) is handed to Claude as `<task-notification>…`.
fn is_task_report(prompt: &str) -> bool {
    prompt.trim_start().starts_with("<task-notification")
}

/// What the user asked, as one line for toasts and the inbox: Claude Code's
/// markers dropped (`[Image #1]`, `[Pasted text #1 +20 lines]`,
/// `<pasted_content>` tags, `<system-reminder>` blocks) and whitespace
/// collapsed. "(image)" for a prompt that was only images; None for a task
/// report or an empty prompt.
pub fn prompt_line(raw: &str) -> Option<String> {
    const REMINDER_END: &str = "</system-reminder>";
    if is_task_report(raw) {
        return None;
    }
    let mut text = String::with_capacity(raw.len());
    let mut image = false;
    let mut rest = raw;
    while let Some(ch) = rest.chars().next() {
        if ch == '[' {
            if let Some(end) = rest.find(']') {
                let inner = &rest[1..end];
                let is_image = inner.starts_with("Image #") || inner.starts_with("Image:");
                if is_image || inner.starts_with("Pasted text #") {
                    image |= is_image;
                    text.push(' ');
                    rest = &rest[end + 1..];
                    continue;
                }
            }
        } else if let Some(after) = rest.strip_prefix("<system-reminder>") {
            // The hook cuts prompts at 200 characters: an unclosed block runs to the end.
            rest = after.find(REMINDER_END).map_or("", |i| &after[i + REMINDER_END.len()..]);
            text.push(' ');
            continue;
        } else if rest.starts_with("<pasted_content") || rest.starts_with("</pasted_content>") {
            if let Some(end) = rest.find('>') {
                text.push(' ');
                rest = &rest[end + 1..];
                continue;
            }
        }
        text.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match (line.is_empty(), image) {
        (false, _) => Some(line),
        (true, true) => Some("(image)".into()),
        (true, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(c: &Configuration<PaneRef>) -> usize {
        match c {
            Configuration::Pane(_) => 1,
            Configuration::Split { a, b, .. } => count(a) + count(b),
        }
    }

    #[test]
    fn balanced_grid_holds_every_pane() {
        for n in 1..=16u64 {
            let ids: Vec<u64> = (0..n).collect();
            assert_eq!(count(&balanced(&ids).unwrap()), n as usize);
        }
        assert!(balanced(&[]).is_none());
    }

    fn event(json: &str) -> HookEvent {
        serde_json::from_str(json).unwrap()
    }

    /// A pane over a real (short-lived) console program.
    fn test_pane() -> Pane {
        let settings = iced_term::settings::Settings {
            backend: iced_term::settings::BackendSettings {
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "exit".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        Pane::new(1, 1, 1, iced_term::Terminal::new(1, settings).unwrap(), r"C:\".into())
    }

    #[test]
    fn status_events_only_store_counters() {
        let mut p = test_pane();
        let status = r#"{"pane":1,"event":"Status","session_id":"a","cost_usd":0.5,"input_tokens":1200,"output_tokens":30,"context_pct":3.4}"#;
        for start in [Status::Shell, Status::Working, Status::NeedsYou, Status::Done] {
            p.status = start;
            p.seen = false;
            assert!(!p.apply_hook(&event(status)), "{start:?}");
            assert_eq!((p.status, p.seen), (start, false), "a status line update changed {start:?}");
        }
        assert_eq!(p.usage.as_ref().unwrap().label(), "$0.50 · 1.2k in / 30 out · ctx 3%");
        // No counters (an old Claude without these fields): nothing stored.
        assert!(!p.apply_hook(&event(r#"{"pane":1,"event":"Status","session_id":"a"}"#)));
        assert_eq!(p.usage.as_ref().unwrap().cost_usd, 0.5);
        // The same session starting (status line came first) keeps them, a new one drops them.
        p.apply_hook(&event(r#"{"pane":1,"event":"SessionStart","session_id":"a"}"#));
        assert!(p.usage.is_some());
        p.apply_hook(&event(r#"{"pane":1,"event":"SessionStart","session_id":"b"}"#));
        assert!(p.usage.is_none());
    }

    #[test]
    fn plan_keeps_the_latest_limits() {
        let mut plan = Plan::default();
        assert_eq!((plan.label(), plan.hot()), (None, false));
        plan.update(&event(r#"{"pane":1,"event":"Status","cost_usd":1.0}"#));
        assert_eq!(plan.label(), None);
        plan.update(&event(
            r#"{"pane":1,"event":"Status","five_hour_pct":34.4,"five_hour_resets_at":1000,"seven_day_pct":12.0,"seven_day_resets_at":100000}"#,
        ));
        assert_eq!(plan.label().as_deref(), Some("5h 34% · week 12%"));
        assert!(!plan.hot());
        assert_eq!(plan.tooltip(1000 - 7800), "5-hour limit resets in 2 h 10 min · weekly resets in 1 d 5 h");
        // A pane without limits leaves them; a later one replaces them.
        plan.update(&event(r#"{"pane":2,"event":"Status","cost_usd":1.0}"#));
        plan.update(&event(r#"{"pane":2,"event":"Status","five_hour_pct":80.0}"#));
        assert_eq!(plan.label().as_deref(), Some("5h 80% · week 12%"));
        assert!(plan.hot());
        assert_eq!(plan.tooltip(100000 - 300), "weekly resets in 5 min");
    }

    #[test]
    fn counter_formats() {
        assert_eq!(money(0.0), "$0.00");
        assert_eq!(money(0.003), "<$0.01");
        assert_eq!(money(1.234), "$1.23");
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(1234), "1.2k");
        assert_eq!(tokens(18_400), "18k");
        assert_eq!(tokens(999_999), "1.0M");
        assert_eq!(tokens(1_260_000), "1.3M");
        assert_eq!(until(-5), "now");
        assert_eq!(until(20), "in 1 min");
        assert_eq!(until(3600), "in 1 h 0 min");
        assert_eq!(until(3 * 86_400 + 4 * 3600 + 120), "in 3 d 4 h");
    }

    #[test]
    fn prompt_line_is_what_the_user_typed() {
        let line = |s: &str| prompt_line(s);
        assert_eq!(line("[Image #4] can we make this look cleaner?").as_deref(), Some("can we make this look cleaner?"));
        assert_eq!(line("fix the\n\n  build\tplease").as_deref(), Some("fix the build please"));
        assert_eq!(
            line(r"see [Pasted text #1 +20 lines] and [Image: source: C:\a.png] too").as_deref(),
            Some("see and too")
        );
        assert_eq!(line(r#"<pasted_content id="x">log line</pasted_content> why?"#).as_deref(), Some("log line why?"));
        assert_eq!(line("hi <system-reminder>noise</system-reminder> there").as_deref(), Some("hi there"));
        // The hook cuts prompts at 200 characters, maybe inside a block.
        assert_eq!(line("hi <system-reminder>cut off").as_deref(), Some("hi"));
        assert_eq!(line("[Image #1] [Image #2]").as_deref(), Some("(image)"));
        assert_eq!(line(" \n "), None);
        assert_eq!(line("<task-notification>\n<task-id>af171c4aa9f68432b</task-id>\n<tool-use-id>toolu_01C</tool-use-id>"), None);
        // Brackets and tags the user typed stay.
        assert_eq!(line("rename [x] to <div> [Image]").as_deref(), Some("rename [x] to <div> [Image]"));
    }

    #[test]
    fn a_background_task_reporting_back_keeps_the_last_request() {
        let mut p = test_pane();
        p.apply_hook(&event(r#"{"pane":1,"event":"UserPromptSubmit","prompt":"[Image #4] can we\nmake this look cleaner?"}"#));
        // Stored as typed (the Shift+Enter check reads the line break), shown as one line.
        assert_eq!(p.last_prompt.as_deref(), Some("[Image #4] can we\nmake this look cleaner?"));
        // Claude Code hands a finished background task to Claude as a prompt.
        p.apply_hook(&event(
            r#"{"pane":1,"event":"UserPromptSubmit","prompt":"<task-notification>\n<task-id>af171c4aa9f68432b</task-id>"}"#,
        ));
        assert_eq!(p.status, Status::Working);
        assert_eq!(p.last_prompt.as_deref().and_then(prompt_line).as_deref(), Some("can we make this look cleaner?"));
        // The next real prompt replaces it.
        p.apply_hook(&event(r#"{"pane":1,"event":"UserPromptSubmit","prompt":"thanks"}"#));
        assert_eq!(p.last_prompt.as_deref(), Some("thanks"));
    }

    #[test]
    fn free_number_fills_gaps() {
        assert_eq!(free_number(&[]), 1);
        assert_eq!(free_number(&[1, 2, 4]), 3);
    }

    #[test]
    fn codex_events_drive_the_same_statuses() {
        let mut p = test_pane();
        let codex = |rest: &str| event(&format!(r#"{{"pane":1,"agent":"codex","session_id":"th-1",{rest}}}"#));
        assert!(!p.apply_hook(&codex(r#""event":"SessionStart","source":"startup""#)));
        assert!(p.codex && p.status == Status::Ready);
        assert!(!p.apply_hook(&codex(r#""event":"UserPromptSubmit","prompt":"fix the build""#)));
        assert_eq!(p.status, Status::Working);
        let ask = r#""event":"Notification","notification_type":"permission_prompt","message":"Codex needs your permission to use Bash: cargo build","tool":"Bash""#;
        assert!(p.apply_hook(&codex(ask)));
        assert_eq!(p.status, Status::NeedsYou);
        assert_eq!(p.message.as_deref(), Some("Codex needs your permission to use Bash: cargo build"));
        assert!(p.apply_hook(&codex(r#""event":"Stop""#)));
        assert_eq!(p.status, Status::Done);
        assert_eq!(p.session.as_deref(), Some("th-1"));
        assert_eq!(p.agent_name(), "Codex");
        assert_eq!(p.trail_line(), "agent: Codex | ready > working > needs you > done");

        // Claude in the same pane afterwards: back to Claude.
        p.apply_hook(&event(r#"{"pane":1,"event":"SessionStart","session_id":"c-1"}"#));
        assert!(!p.codex);
        assert_eq!(p.agent_name(), "Claude");
        // Status line events never change who the agent is.
        p.codex = true;
        p.apply_hook(&event(r#"{"pane":1,"event":"Status","cost_usd":0.1}"#));
        assert!(p.codex);
    }

    #[test]
    fn codex_inside_a_claude_chat_is_ignored() {
        let codex = |rest: &str| event(&format!(r#"{{"pane":1,"agent":"codex","session_id":"th-9",{rest}}}"#));
        // Claude's own states: Codex run from inside the chat changes nothing.
        let claude_states = [
            r#"{"pane":1,"event":"SessionStart","session_id":"c-1"}"#,
            r#"{"pane":1,"event":"UserPromptSubmit","session_id":"c-1","prompt":"port it"}"#,
            r#"{"pane":1,"event":"Notification","session_id":"c-1","notification_type":"permission_prompt"}"#,
            r#"{"pane":1,"event":"Stop","session_id":"c-1"}"#,
        ];
        for start in claude_states {
            let mut p = test_pane();
            p.apply_hook(&event(start));
            let (status, trail) = (p.status, p.trail.clone());
            for ev in [r#""event":"SessionStart""#, r#""event":"Stop""#, r#""event":"SessionEnd""#, r#""event":"Notification""#] {
                assert!(p.ignores(&codex(ev)), "{start} / {ev}");
                assert!(!p.apply_hook(&codex(ev)), "{start} / {ev}");
            }
            assert!(!p.codex, "{start}");
            assert_eq!(p.session.as_deref(), Some("c-1"), "{start}");
            assert_eq!((p.status, &p.trail), (status, &trail), "{start}");
        }

        // Claude ended (back at the shell, session kept): Codex from there counts.
        let mut p = test_pane();
        p.apply_hook(&event(r#"{"pane":1,"event":"SessionStart","session_id":"c-1"}"#));
        p.apply_hook(&event(r#"{"pane":1,"event":"SessionEnd","session_id":"c-1"}"#));
        assert!(matches!(p.status, Status::Shell | Status::Running));
        assert!(!p.ignores(&codex(r#""event":"SessionStart""#)));
        p.apply_hook(&codex(r#""event":"SessionStart""#));
        assert!(p.codex && p.status == Status::Ready);
        assert_eq!(p.session.as_deref(), Some("th-9"));
        // A pane already on Codex keeps updating.
        assert!(p.apply_hook(&codex(r#""event":"Stop""#)));
        assert_eq!(p.status, Status::Done);

        // A fresh shell pane (no session yet) takes Codex too.
        let mut p = test_pane();
        assert!(!p.ignores(&codex(r#""event":"SessionStart""#)));
        p.apply_hook(&codex(r#""event":"SessionStart""#));
        assert!(p.codex);
    }

    #[test]
    fn an_ignored_codex_event_leaves_the_claude_card_alone() {
        use crate::board::{Board, Lane};
        let mut b = Board::default();
        let id = b.add(std::path::Path::new(r"C:\work"), "Port it");
        let mut p = test_pane();
        b.get_mut(id).unwrap().pane = Some(p.id);
        assert_eq!(b.apply_hook(&mut p, &event(r#"{"pane":1,"event":"SessionStart","session_id":"c-1"}"#)), Some((false, true)));
        b.apply_hook(&mut p, &event(r#"{"pane":1,"event":"UserPromptSubmit","session_id":"c-1","prompt":"x"}"#));
        let before = serde_json::to_string(b.get(id).unwrap()).unwrap();
        assert_eq!(b.get(id).unwrap().lane, Lane::InProgress);

        // Codex inside the chat: its Stop and SessionEnd neither move,
        // relabel nor unlink the card.
        for ev in ["SessionStart", "Stop", "SessionEnd"] {
            let codex = event(&format!(r#"{{"pane":1,"agent":"codex","session_id":"th-9","event":"{ev}"}}"#));
            assert_eq!(b.apply_hook(&mut p, &codex), None, "{ev}");
        }
        let card = b.get(id).unwrap();
        assert_eq!(serde_json::to_string(card).unwrap(), before);
        assert_eq!(card.pane, Some(p.id));
        assert!(!card.codex);
        assert_eq!(card.session.as_deref(), Some("c-1"));
    }

    #[test]
    fn a_repeated_prompt_marker_is_not_a_new_prompt() {
        let mut p = test_pane();
        assert!(p.back_at_prompt(1, r"C:\work"));
        p.typed(b"a.exe; b.exe\r");
        p.apply_hook(&event(r#"{"pane":1,"event":"UserPromptSubmit","prompt":"x"}"#));
        // a.exe ended: PowerShell puts prompt 1's title back while b.exe still has to run.
        assert!(!p.back_at_prompt(1, r"C:\work"));
        assert_eq!((p.status, p.at_prompt), (Status::Working, false));
        // The whole line is done.
        assert!(p.back_at_prompt(2, r"C:\other"));
        assert_eq!((p.status, p.at_prompt, p.cwd.as_str()), (Status::Shell, true, r"C:\other"));
    }

    #[test]
    fn trail_keeps_the_last_few() {
        let mut p = test_pane();
        for _ in 0..10 {
            p.apply_hook(&event(r#"{"pane":1,"event":"UserPromptSubmit","prompt":"x"}"#));
            p.apply_hook(&event(r#"{"pane":1,"event":"Stop"}"#));
        }
        assert_eq!(p.trail.len(), TRAIL_LEN);
        assert_eq!(p.trail.last(), Some(&Status::Done));
    }
}
