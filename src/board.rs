//! Kanban board: task cards per workspace folder, saved to board.json next to
//! config.json. "Run" gives a card's text to Claude as its first prompt; from
//! then on the card follows that pane's hook status (in progress / needs you /
//! done). The pane link lives only while gridspace runs; the Claude session id
//! is kept so a card can be resumed after a restart.

use crate::hooks::HookEvent;
use crate::workspace::{Pane, Status};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Todo,
    InProgress,
    NeedsYou,
    Done,
}

impl Lane {
    pub const ALL: [Lane; 4] = [Lane::Todo, Lane::InProgress, Lane::NeedsYou, Lane::Done];

    pub fn label(self) -> &'static str {
        match self {
            Lane::Todo => "To do",
            Lane::InProgress => "In progress",
            Lane::NeedsYou => "Needs you",
            Lane::Done => "Done",
        }
    }

    pub fn left(self) -> Option<Lane> {
        let i = Lane::ALL.iter().position(|l| *l == self)?;
        i.checked_sub(1).map(|j| Lane::ALL[j])
    }

    pub fn right(self) -> Option<Lane> {
        let i = Lane::ALL.iter().position(|l| *l == self)?;
        Lane::ALL.get(i + 1).copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Card {
    pub id: u64,
    /// Folder of the workspace the card belongs to.
    pub folder: PathBuf,
    /// The prompt. Its first line is the card's title.
    pub text: String,
    pub lane: Lane,
    /// Claude session that ran the card, from the hooks (for Resume).
    #[serde(default)]
    pub session: Option<String>,
    /// Command the card was run with (Resume adds `--resume <session>`).
    #[serde(default)]
    pub command: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub created: u64,
    /// The session belongs to Codex CLI.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex: bool,
    /// Pane running the card right now (not saved).
    #[serde(skip)]
    pub pane: Option<u64>,
}

impl Card {
    /// Resume with the original agent, keeping Codex hooks in this pane.
    pub fn resume_command(&self, claude: &str, session: &str, remote_control: bool) -> String {
        if self.codex {
            format!("codex resume --no-daemon {session}")
        } else {
            // A card stores the exact command it ran with, maybe from before
            // Remote Control was switched on.
            crate::config::with_launch_flags(format!("{claude} --resume {session}"), remote_control)
        }
    }

    pub fn title(&self) -> &str {
        self.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
    }

    /// Lines after the title, for the card body.
    pub fn details(&self, max_chars: usize) -> String {
        let mut lines = self.text.lines().skip_while(|l| l.trim().is_empty());
        lines.next();
        let rest = lines.collect::<Vec<_>>().join("\n");
        let rest = rest.trim();
        if rest.chars().count() > max_chars {
            let cut: String = rest.chars().take(max_chars).collect();
            format!("{}…", cut.trim_end())
        } else {
            rest.to_string()
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Board {
    #[serde(default)]
    pub cards: Vec<Card>,
}

/// Where a pane's status moves its card. None = stay put.
pub fn lane_for(status: Status) -> Option<Lane> {
    match status {
        Status::Working => Some(Lane::InProgress),
        Status::NeedsYou => Some(Lane::NeedsYou),
        Status::Done => Some(Lane::Done),
        Status::Shell | Status::Running | Status::Ready => None,
    }
}

impl Board {
    /// Loads `path`; a missing file is an empty board. A file that does not
    /// parse is kept aside as board.broken-<time>.json.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let Ok(text) = std::fs::read_to_string(path) else { return (Board::default(), None) };
        match serde_json::from_str::<Board>(&text) {
            Ok(b) => (b, None),
            Err(e) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let aside = path.with_file_name(format!("board.broken-{stamp}.json"));
                let _ = std::fs::rename(path, &aside);
                (Board::default(), Some(format!("board.json had an error ({e}); saved it as {} and started an empty board", aside.display())))
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("board serialises"))?;
        std::fs::rename(&tmp, path)
    }

    pub fn add(&mut self, folder: &Path, text: &str) -> u64 {
        let id = self.cards.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        self.cards.push(Card {
            id,
            folder: folder.to_path_buf(),
            text: text.trim().to_string(),
            lane: Lane::Todo,
            session: None,
            command: None,
            created: now(),
            codex: false,
            pane: None,
        });
        id
    }

    pub fn get(&self, id: u64) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    pub fn remove(&mut self, id: u64) {
        self.cards.retain(|c| c.id != id);
    }

    /// Cards of one workspace in one lane, newest first (To do: oldest first,
    /// so the queue reads top to bottom).
    pub fn lane(&self, folder: &Path, lane: Lane) -> Vec<&Card> {
        let mut v: Vec<&Card> = self.cards.iter().filter(|c| c.folder == folder && c.lane == lane).collect();
        if lane == Lane::Todo {
            v.sort_by_key(|c| c.id);
        } else {
            v.sort_by_key(|c| std::cmp::Reverse(c.id));
        }
        v
    }

    /// A linked pane's agent event came from Codex (`codex`) or Claude.
    /// Returns true when the card changed. Call before `follow_pane`, which
    /// may unlink the card.
    pub fn follow_agent(&mut self, pane: u64, codex: bool) -> bool {
        let Some(card) = self.cards.iter_mut().find(|c| c.pane == Some(pane)) else { return false };
        let changed = card.codex != codex;
        card.codex = codex;
        changed
    }

    /// A linked pane's status or session changed. `claude_open` is false once
    /// Claude has exited (the pane is back at its shell), which ends the link.
    /// Returns true when the card changed (so it should be saved).
    pub fn follow_pane(&mut self, pane: u64, status: Status, session: Option<&str>, claude_open: bool) -> bool {
        let Some(card) = self.cards.iter_mut().find(|c| c.pane == Some(pane)) else { return false };
        let mut changed = false;
        if let Some(s) = session {
            if card.session.as_deref() != Some(s) {
                card.session = Some(s.to_string());
                changed = true;
            }
        }
        if let Some(lane) = lane_for(status) {
            if card.lane != lane {
                card.lane = lane;
                changed = true;
            }
        }
        if !claude_open {
            card.pane = None;
        }
        changed
    }

    /// Applies a hook event to pane `p`, then follows the pane on its card.
    /// Returns (the pane wants attention, the card changed); None when the
    /// pane ignored the event (`Pane::ignores`): neither changed.
    pub fn apply_hook(&mut self, p: &mut Pane, ev: &HookEvent) -> Option<(bool, bool)> {
        if p.ignores(ev) {
            return None;
        }
        let attention = p.apply_hook(ev);
        let agent = self.follow_agent(p.id, p.codex);
        let card = self.follow_pane(p.id, p.status, p.session.as_deref(), ev.event != "SessionEnd");
        Some((attention, card | agent))
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_cards_resume_with_codex() {
        let mut b = Board::default();
        let id = b.add(Path::new(r"C:\work"), "Port it");
        let card = b.get(id).unwrap();
        assert_eq!(card.resume_command("claude --model x", "s1", true), "claude --model x --resume s1 --remote-control");
        assert_eq!(card.resume_command("claude --model x", "s1", false), "claude --model x --resume s1");
        assert_eq!(card.resume_command("claude --remote-control 'Chat'", "s1", true), "claude --remote-control 'Chat' --resume s1");
        b.get_mut(id).unwrap().pane = Some(3);
        assert!(!b.follow_agent(3, false));
        assert!(b.follow_agent(3, true));
        assert!(!b.follow_agent(3, true));
        assert!(!b.follow_agent(9, true), "unlinked pane");
        let card = b.get(id).unwrap();
        assert_eq!(card.resume_command("claude", "019b-thread", true), "codex resume --no-daemon 019b-thread");
        // Saved and loaded with the flag; Claude cards save without it.
        let text = serde_json::to_string(card).unwrap();
        assert!(text.contains(r#""codex":true"#));
        assert!(serde_json::from_str::<Card>(&text).unwrap().codex);
        let claude = serde_json::to_string(&Card { codex: false, ..card.clone() }).unwrap();
        assert!(!claude.contains("codex"));
        assert!(!serde_json::from_str::<Card>(&claude).unwrap().codex);
    }

    #[test]
    fn card_follows_its_pane_until_claude_exits() {
        let mut b = Board::default();
        let id = b.add(Path::new(r"C:\work"), "Fix the thing\nmore detail");
        b.get_mut(id).unwrap().pane = Some(7);
        b.get_mut(id).unwrap().lane = Lane::InProgress;

        assert!(!b.follow_pane(7, Status::Ready, None, true));
        assert!(b.follow_pane(7, Status::NeedsYou, Some("s1"), true));
        assert_eq!(b.get(id).unwrap().lane, Lane::NeedsYou);
        assert_eq!(b.get(id).unwrap().session.as_deref(), Some("s1"));
        assert!(b.follow_pane(7, Status::Working, Some("s1"), true));
        assert!(b.follow_pane(7, Status::Done, Some("s1"), true));
        assert_eq!(b.get(id).unwrap().lane, Lane::Done);

        // Claude exits: the card stays in Done and lets go of the pane.
        b.follow_pane(7, Status::Shell, None, false);
        assert_eq!(b.get(id).unwrap().lane, Lane::Done);
        assert_eq!(b.get(id).unwrap().pane, None);
        // Later activity in that pane no longer moves it.
        assert!(!b.follow_pane(7, Status::Working, None, true));
        assert_eq!(b.get(id).unwrap().lane, Lane::Done);
    }

    #[test]
    fn lanes_are_per_folder_and_ordered() {
        let mut b = Board::default();
        let a1 = b.add(Path::new(r"C:\A"), "first");
        let a2 = b.add(Path::new(r"C:\A"), "second");
        b.add(Path::new(r"C:\B"), "other workspace");
        let todo: Vec<u64> = b.lane(Path::new(r"C:\A"), Lane::Todo).iter().map(|c| c.id).collect();
        assert_eq!(todo, vec![a1, a2]);
        b.get_mut(a1).unwrap().lane = Lane::Done;
        b.get_mut(a2).unwrap().lane = Lane::Done;
        let done: Vec<u64> = b.lane(Path::new(r"C:\A"), Lane::Done).iter().map(|c| c.id).collect();
        assert_eq!(done, vec![a2, a1]);
    }

    #[test]
    fn title_and_details() {
        let mut b = Board::default();
        let id = b.add(Path::new(r"C:\A"), "\n  Title line  \nline two\nline three");
        let c = b.get(id).unwrap();
        assert_eq!(c.title(), "Title line");
        assert_eq!(c.details(100), "line two\nline three");
        assert_eq!(c.details(4), "line…");
    }

    #[test]
    fn saved_board_round_trips_without_pane_links() {
        let dir = std::env::temp_dir().join(format!("gridspace-board-{}", std::process::id()));
        let path = dir.join("board.json");
        let mut b = Board::default();
        let id = b.add(Path::new(r"C:\work"), "task");
        b.get_mut(id).unwrap().pane = Some(3);
        b.get_mut(id).unwrap().session = Some("abc".into());
        b.save(&path).unwrap();
        let (loaded, warning) = Board::load(&path);
        assert!(warning.is_none());
        let c = loaded.get(id).unwrap();
        assert_eq!(c.session.as_deref(), Some("abc"));
        assert_eq!(c.pane, None);
        assert_eq!(c.lane, Lane::Todo);
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"lane\": \"todo\""));

        std::fs::write(&path, "{ nope").unwrap();
        let (empty, warning) = Board::load(&path);
        assert!(empty.cards.is_empty() && warning.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lane_neighbours() {
        assert_eq!(Lane::Todo.left(), None);
        assert_eq!(Lane::Todo.right(), Some(Lane::InProgress));
        assert_eq!(Lane::Done.right(), None);
    }
}
