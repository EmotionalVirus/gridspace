//! The Settings page: edit workspaces, launch presets and general options in
//! the app. Edits go into a draft; Save checks it and applies it (main.rs),
//! Cancel drops it. config.json stays the file on disk, editable by hand.

use crate::config::{with_launch_flags, without_remote_control, Config, Preset};
use crate::{small_button, small_icon, style, AutoChoice, Msg};
use iced::widget::{checkbox, column, container, pick_list, row, scrollable, space, text, text_input, Column};
use iced::{Alignment, Element, Length};
use std::path::{Path, PathBuf};

pub struct WsDraft {
    /// Existing workspace, None for one added here.
    pub id: Option<u64>,
    pub name: String,
    pub folder: String,
    pub auto_launch: String,
    pub panes: usize,
    /// Panes open now (closing the workspace closes them).
    pub running: usize,
}

pub struct PresetDraft {
    pub name: String,
    pub command: String,
}

pub struct Draft {
    pub workspaces: Vec<WsDraft>,
    pub presets: Vec<PresetDraft>,
    pub font_size: f32,
    pub flash_taskbar: bool,
    pub toasts: bool,
    /// 0 = the Windows setting.
    pub scroll_lines: u32,
    pub remote_control: bool,
    /// Folder of the Team tab; "" = no Team tab.
    pub team_dir: String,
    /// Shown at once while picked (main.rs previews it); kept on Save.
    pub theme: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SettingsMsg {
    WsName(usize, String),
    WsFolder(usize, String),
    WsBrowse(usize),
    WsFolderPicked(usize, Option<PathBuf>),
    WsAuto(usize, AutoChoice),
    WsPanes(usize, i32),
    WsMove(usize, i32),
    WsRemove(usize),
    WsAdd,
    PresetName(usize, String),
    PresetCommand(usize, String),
    PresetMove(usize, i32),
    PresetRemove(usize),
    PresetAdd,
    Font(f32),
    Flash(bool),
    Toasts(bool),
    Scroll(i32),
    RemoteControl(bool),
    TeamDir(String),
    Theme(&'static str),
    Save,
    Cancel,
}

impl Draft {
    pub fn new(config: &Config, workspaces: Vec<WsDraft>) -> Self {
        Self {
            workspaces,
            presets: config.presets.iter().map(|p| PresetDraft { name: p.name.clone(), command: p.command.clone() }).collect(),
            font_size: config.font_size,
            flash_taskbar: config.flash_taskbar,
            toasts: config.toasts,
            scroll_lines: config.scroll_lines,
            remote_control: config.remote_control,
            team_dir: config.team_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
            theme: crate::theme::find(&config.theme).name.to_string(),
            error: None,
        }
    }

    /// Applies one edit to the draft. Preset renames and removals carry over
    /// to the workspaces that start that preset.
    pub fn edit(&mut self, msg: &SettingsMsg) {
        use SettingsMsg::*;
        self.error = None;
        match msg {
            WsName(i, v) => with(&mut self.workspaces, *i, |w| w.name = v.clone()),
            WsFolder(i, v) => with(&mut self.workspaces, *i, |w| w.folder = v.clone()),
            WsFolderPicked(i, Some(p)) => with(&mut self.workspaces, *i, |w| {
                w.folder = p.display().to_string();
                if w.name.trim().is_empty() {
                    w.name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                }
            }),
            WsAuto(i, c) => with(&mut self.workspaces, *i, |w| w.auto_launch = c.0.clone()),
            WsPanes(i, d) => with(&mut self.workspaces, *i, |w| w.panes = (w.panes as i32 + d).clamp(1, 16) as usize),
            WsMove(i, d) => shift(&mut self.workspaces, *i, *d),
            WsRemove(i) => {
                if *i < self.workspaces.len() {
                    self.workspaces.remove(*i);
                }
            }
            WsAdd => self.workspaces.push(WsDraft {
                id: None,
                name: String::new(),
                folder: String::new(),
                auto_launch: self.presets.first().map(|p| p.name.clone()).unwrap_or_default(),
                panes: 1,
                running: 0,
            }),
            PresetName(i, v) => {
                if let Some(p) = self.presets.get_mut(*i) {
                    let old = std::mem::replace(&mut p.name, v.clone());
                    // "" means plain shell, not a preset that has no name yet.
                    if !old.is_empty() {
                        for w in self.workspaces.iter_mut().filter(|w| w.auto_launch == old) {
                            w.auto_launch = v.clone();
                        }
                    }
                }
            }
            PresetCommand(i, v) => with(&mut self.presets, *i, |p| p.command = v.clone()),
            PresetMove(i, d) => shift(&mut self.presets, *i, *d),
            PresetRemove(i) => {
                if *i < self.presets.len() {
                    let gone = self.presets.remove(*i).name;
                    if !self.presets.iter().any(|p| p.name == gone) {
                        for w in self.workspaces.iter_mut().filter(|w| w.auto_launch == gone) {
                            w.auto_launch.clear();
                        }
                    }
                }
            }
            PresetAdd => self.presets.push(PresetDraft { name: String::new(), command: String::new() }),
            Font(d) => self.font_size = (self.font_size + d).clamp(8.0, 32.0),
            Flash(v) => self.flash_taskbar = *v,
            Toasts(v) => self.toasts = *v,
            Scroll(d) => self.scroll_lines = (self.scroll_lines as i32 + d).clamp(0, 30) as u32,
            RemoteControl(on) => {
                self.remote_control = *on;
                // The flag shows in (or leaves) the preset commands at once.
                for p in &mut self.presets {
                    p.command = if *on { with_launch_flags(p.command.clone(), true) } else { without_remote_control(&p.command) };
                }
            }
            TeamDir(v) => self.team_dir = v.clone(),
            Theme(name) => self.theme = name.to_string(),
            WsBrowse(_) | WsFolderPicked(_, None) | Save | Cancel => {}
        }
    }

    /// What Save would refuse, in words.
    pub fn problem(&self) -> Option<String> {
        if self.workspaces.is_empty() {
            return Some("Keep at least one workspace.".into());
        }
        if self.presets.is_empty() {
            return Some("Keep at least one launch preset.".into());
        }
        for (n, w) in self.workspaces.iter().enumerate() {
            let label = if w.name.trim().is_empty() { format!("Workspace {}", n + 1) } else { format!("Workspace \"{}\"", w.name.trim()) };
            if w.name.trim().is_empty() {
                return Some(format!("{label} needs a name."));
            }
            if !Path::new(w.folder.trim()).is_dir() {
                return Some(format!("{label}: folder \"{}\" does not exist.", w.folder.trim()));
            }
        }
        let team = self.team_dir.trim();
        if !team.is_empty() && !Path::new(team).is_dir() {
            return Some(format!("Team folder \"{team}\" does not exist."));
        }
        for (n, p) in self.presets.iter().enumerate() {
            if p.name.trim().is_empty() {
                return Some(format!("Preset {} needs a name.", n + 1));
            }
            if p.command.trim().is_empty() {
                return Some(format!("Preset \"{}\" needs a command.", p.name.trim()));
            }
            if self.presets[..n].iter().any(|q| q.name.trim() == p.name.trim()) {
                return Some(format!("Two presets are called \"{}\".", p.name.trim()));
            }
        }
        None
    }

    pub fn presets(&self) -> Vec<Preset> {
        self.presets.iter().map(|p| Preset {
            name: p.name.trim().into(),
            command: with_launch_flags(p.command.trim().into(), self.remote_control),
        }).collect()
    }

    pub fn view(&self) -> Element<'_, Msg> {
        let s = |m: SettingsMsg| Msg::Settings(m);
        let mut choices = vec![AutoChoice(String::new())];
        choices.extend(self.presets.iter().filter(|p| !p.name.trim().is_empty()).map(|p| AutoChoice(p.name.clone())));

        let mut page = column![row![
            text("Settings").size(18),
            space().width(Length::Fill),
            small_button("Open config.json", Msg::OpenConfig),
            small_button("Reload from file", Msg::ReloadConfig),
            small_button("Cancel", s(SettingsMsg::Cancel)),
            button_primary("Save", s(SettingsMsg::Save)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)]
        .spacing(10)
        .max_width(900);
        if let Some(e) = &self.error {
            page = page.push(text(e.clone()).size(13).color(style::attention()));
        }

        page = page.push(heading("WORKSPACES"));
        let n = self.workspaces.len();
        for (i, w) in self.workspaces.iter().enumerate() {
            let mut tools = row![].spacing(2);
            if i > 0 {
                tools = tools.push(small_icon("↑", s(SettingsMsg::WsMove(i, -1))));
            }
            if i + 1 < n {
                tools = tools.push(small_icon("↓", s(SettingsMsg::WsMove(i, 1))));
            }
            tools = tools.push(small_icon(if w.running > 0 { "Close ×" } else { "×" }, s(SettingsMsg::WsRemove(i))));
            let mut card = column![
                row![
                    label("Name"),
                    text_input("Workspace name", &w.name).on_input(move |v| s(SettingsMsg::WsName(i, v))).size(13).padding(5),
                    tools,
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    label("Folder"),
                    text_input(r"C:\path\to\project", &w.folder).on_input(move |v| s(SettingsMsg::WsFolder(i, v))).size(13).padding(5),
                    small_button("Browse…", s(SettingsMsg::WsBrowse(i))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    label("New panes"),
                    pick_list(choices.clone(), Some(AutoChoice(w.auto_launch.clone())), move |c| s(SettingsMsg::WsAuto(i, c)))
                        .text_size(13)
                        .padding([4, 8]),
                    space().width(16),
                    text("Panes at start").size(12).color(style::muted()),
                    small_icon("−", s(SettingsMsg::WsPanes(i, -1))),
                    text(w.panes).size(13),
                    small_icon("+", s(SettingsMsg::WsPanes(i, 1))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(6);
            if w.running > 0 {
                card = card.push(
                    text(format!("{} panes open: a new folder or start preset applies to new panes; Close × closes them.", w.running))
                        .size(11)
                        .color(style::muted()),
                );
            }
            page = page.push(container(card).padding(10).width(Length::Fill).style(style::card));
        }
        page = page.push(small_button("+ Workspace", s(SettingsMsg::WsAdd)));

        page = page.push(heading("LAUNCH PRESETS"));
        let n = self.presets.len();
        for (i, p) in self.presets.iter().enumerate() {
            let mut tools = row![].spacing(2);
            if i > 0 {
                tools = tools.push(small_icon("↑", s(SettingsMsg::PresetMove(i, -1))));
            }
            if i + 1 < n {
                tools = tools.push(small_icon("↓", s(SettingsMsg::PresetMove(i, 1))));
            }
            tools = tools.push(small_icon("×", s(SettingsMsg::PresetRemove(i))));
            page = page.push(
                container(
                    row![
                        text_input("Button name", &p.name).on_input(move |v| s(SettingsMsg::PresetName(i, v))).size(13).padding(5).width(170),
                        text_input("Command typed into the pane, e.g. claude --continue", &p.command)
                            .on_input(move |v| s(SettingsMsg::PresetCommand(i, v)))
                            .size(13)
                            .padding(5)
                            .font(iced::Font::MONOSPACE),
                        tools,
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding(8)
                .width(Length::Fill)
                .style(style::card),
            );
        }
        page = page.push(small_button("+ Preset", s(SettingsMsg::PresetAdd)));

        page = page.push(heading("GENERAL"));
        page = page.push(
            row![
                label("Theme"),
                pick_list(crate::theme::names(), Some(crate::theme::find(&self.theme).name), move |t| s(SettingsMsg::Theme(t)))
                    .text_size(13)
                    .padding([4, 8]),
                text("Colours the app and the terminals. Claude's own colours follow its /theme.").size(11).color(style::muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        page = page.push(
            row![
                label("Text size"),
                small_icon("−", s(SettingsMsg::Font(-1.0))),
                text(format!("{}", self.font_size)).size(13),
                small_icon("+", s(SettingsMsg::Font(1.0))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        let scroll = match self.scroll_lines {
            0 => format!("Windows ({})", crate::system_wheel_lines()),
            n => n.to_string(),
        };
        page = page.push(
            row![
                label("Scroll speed"),
                small_icon("−", s(SettingsMsg::Scroll(-1))),
                text(scroll).size(13),
                small_icon("+", s(SettingsMsg::Scroll(1))),
                text("Lines one mouse-wheel notch moves.").size(11).color(style::muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        page = page.push(checkbox(self.flash_taskbar).label("Flash the taskbar when a pane needs you in the background").on_toggle(move |v| s(SettingsMsg::Flash(v))).text_size(13));
        page = page.push(checkbox(self.toasts).label("Windows notifications when a pane needs you or finishes in the background").on_toggle(move |v| s(SettingsMsg::Toasts(v))).text_size(13));
        page = page.push(checkbox(self.remote_control).label("Remote Control: reach Claude and Codex sessions from your phone or browser").on_toggle(move |v| s(SettingsMsg::RemoteControl(v))).text_size(13));
        page = page.push(
            row![
                label("Team folder"),
                text_input("Empty = no Team tab", &self.team_dir).on_input(move |v| s(SettingsMsg::TeamDir(v))).size(13).padding(5),
                text("Experimental, see docs/team-tab.md.").size(11).color(style::muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        page = page.push(space().height(20));

        container(scrollable(container(page).padding([16, 24]).center_x(Length::Fill)).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn with<T>(v: &mut [T], i: usize, f: impl FnOnce(&mut T)) {
    if let Some(x) = v.get_mut(i) {
        f(x);
    }
}

fn shift<T>(v: &mut [T], i: usize, d: i32) {
    let j = i as i32 + d;
    if i < v.len() && j >= 0 && (j as usize) < v.len() {
        v.swap(i, j as usize);
    }
}

fn heading(t: &str) -> Column<'_, Msg> {
    column![space().height(6), text(t.to_string()).size(11).color(style::muted())]
}

fn label(t: &str) -> Element<'_, Msg> {
    text(t.to_string()).size(12).color(style::muted()).width(80).into()
}

fn button_primary(label: &str, msg: Msg) -> Element<'_, Msg> {
    iced::widget::button(text(label.to_string()).size(13)).padding([5, 14]).style(style::ws_selected).on_press(msg).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        let ws = |name: &str, auto: &str| WsDraft {
            id: Some(1),
            name: name.into(),
            folder: std::env::temp_dir().display().to_string(),
            auto_launch: auto.into(),
            panes: 4,
            running: 0,
        };
        Draft::new(&Config::default(), vec![ws("A", "Claude"), ws("B", "Codex")])
    }

    #[test]
    fn preset_rename_and_removal_follow_into_workspaces() {
        let mut d = draft();
        d.edit(&SettingsMsg::PresetName(0, "Claude!".into()));
        assert_eq!(d.workspaces[0].auto_launch, "Claude!");
        let codex = d.presets.iter().position(|p| p.name == "Codex").unwrap();
        d.edit(&SettingsMsg::PresetRemove(codex));
        assert_eq!(d.workspaces[1].auto_launch, "");
        assert!(d.problem().is_none());
    }

    #[test]
    fn naming_a_new_preset_leaves_plain_shell_workspaces_alone() {
        let mut d = draft();
        d.edit(&SettingsMsg::WsAuto(0, AutoChoice(String::new())));
        d.edit(&SettingsMsg::PresetAdd);
        let n = d.presets.len() - 1;
        d.edit(&SettingsMsg::PresetName(n, "Echo".into()));
        assert_eq!(d.workspaces[0].auto_launch, "");
        assert_eq!(d.workspaces[1].auto_launch, "Codex");
    }

    #[test]
    fn new_claude_preset_has_remote_control_on_save() {
        let mut d = draft();
        d.edit(&SettingsMsg::RemoteControl(true));
        assert_eq!(d.presets[0].command, "claude --remote-control");
        d.presets.push(PresetDraft { name: "Local".into(), command: "claude --model haiku".into() });
        assert_eq!(d.presets().last().unwrap().command, "claude --model haiku --remote-control");
        d.edit(&SettingsMsg::RemoteControl(false));
        assert_eq!(d.presets()[0].command, "claude");
        assert_eq!(d.presets().last().unwrap().command, "claude --model haiku");
    }

    #[test]
    fn save_refuses_bad_drafts() {
        let mut d = draft();
        d.edit(&SettingsMsg::WsFolder(1, r"C:\no\such\folder\here".into()));
        assert!(d.problem().unwrap().contains("does not exist"));
        let mut d = draft();
        d.edit(&SettingsMsg::PresetName(1, "Claude".into()));
        assert!(d.problem().unwrap().contains("Two presets"));
        let mut d = draft();
        d.edit(&SettingsMsg::WsName(0, "  ".into()));
        assert!(d.problem().unwrap().contains("needs a name"));
        let mut d = draft();
        d.edit(&SettingsMsg::TeamDir(r"C:\no\such\folder\here".into()));
        assert!(d.problem().unwrap().contains("Team folder"));
        let mut d = draft();
        d.edit(&SettingsMsg::WsRemove(0));
        d.edit(&SettingsMsg::WsRemove(0));
        assert!(d.problem().unwrap().contains("at least one workspace"));
    }

    #[test]
    fn moves_and_pane_counts_stay_in_range() {
        let mut d = draft();
        d.edit(&SettingsMsg::WsMove(0, -1));
        assert_eq!(d.workspaces[0].name, "A");
        d.edit(&SettingsMsg::WsMove(0, 1));
        assert_eq!(d.workspaces[0].name, "B");
        for _ in 0..20 {
            d.edit(&SettingsMsg::WsPanes(0, 1));
        }
        assert_eq!(d.workspaces[0].panes, 16);
        d.edit(&SettingsMsg::Font(100.0));
        assert_eq!(d.font_size, 32.0);
    }

    #[test]
    fn theme_is_part_of_the_draft() {
        let mut d = draft();
        assert_eq!(d.theme, "Dark");
        d.edit(&SettingsMsg::Theme("Nord"));
        assert_eq!(d.theme, "Nord");
        let odd = Draft::new(&Config { theme: "no such theme".into(), ..Config::default() }, vec![]);
        assert_eq!(odd.theme, "Dark");
    }
}
