// A release build is a normal windowed program: no console window opens with
// it. (Debug builds keep the console for eprintln output.)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! gridspace: a lightweight Windows workspace for running Claude Code / Codex
//! agents side by side. Workspaces (one folder each) hold a grid of PowerShell
//! panes; launch buttons start agents; Claude's hooks drive a status dot per
//! pane and a "Needs you" inbox.
//!
//! Test-only flags (so it can be checked with nobody at the keyboard):
//!   --team-dir PATH     read the Team tab from this folder (docs/team-tab.md)
//!   --team, --team-job ID, --team-project ID
//!                       show the Team tab, a Codex job or a project at start
//!   --config PATH       use this config file instead of %APPDATA%\gridspace; the
//!                       hook files go in a `hooks` folder next to it
//!   --cwd PATH          one temporary workspace in PATH (config not saved)
//!   --panes N           panes in the first workspace (config not saved)
//!   --auto NAME|none    preset auto-started in new panes (config not saved)
//!   --exec N=TEXT       type TEXT, then Enter, into pane N (0-based);
//!                       `{shift-enter}` in TEXT = the keys Shift+Enter sends
//!   --exec-delay MS     when to type (default 2500)
//!   --shot PATH         save a PNG of the window, then exit
//!   --shot-after MS     when to take it (default 8000)
//!   --dump PATH         with --shot: write each pane's status and text
//!   --inbox             open the "Needs you" panel at start
//!   --board             show the Kanban board at start
//!   --settings          show the Settings page at start
//!   --settings-test     edit on the Settings page through its own messages
//!                       (rename workspace 1 and preset 1, add a preset and a
//!                       workspace in %TEMP%) and Save; the dump lists the result
//!   --add-card TEXT     add a card to the first workspace (`\n` = new line)
//!   --run-card TEXT     add a card and run it at start (`\n` = new line)
//!   --quiet-toasts      toast every needs-you/done, even in front, with no
//!                       banner (straight to the notification list); the dump
//!                       counts them and they are removed at exit
//!   --find TEXT         --exec-delay + 4000 ms after start, open find on pane
//!                       1 of the first workspace with TEXT (newest match),
//!                       then step to the next older match once; the dump
//!                       shows `find: <n> / <total> | selected: <text>`
//!   --wheel N=LINES     --shot-after - 4000 ms after start, turn the mouse
//!                       wheel LINES lines (positive = up) over pane N
//!                       (0-based), as the widget does for a real wheel
//!   --theme NAME        start with this colour theme (config not saved)
//!   --sidebar-folded    start with the workspaces sidebar folded
//!   --drop X,Y=PATH     --exec-delay + 2000 ms after start, drop file PATH at
//!                       window point X,Y (logical pixels), as a real drop
//!                       does once it knows where the pointer is

mod board;
mod codex_host;
mod config;
mod hooks;
mod notify;
mod settings;
mod statusline;
mod team;
mod team_view;
mod theme;
mod workspace;

/// What the main area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainView {
    Panes,
    Board,
    Team,
    Settings,
}

const ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");

use board::{Board, Card, Lane};
use config::{is_claude_command, Config, WorkspaceConf};
use hooks::{HookEvent, HookFiles};
use iced::font::Family;
use iced::keyboard::{self, key::Named, Key, Modifiers};
use iced::widget::pane_grid::{self, Axis, PaneGrid};
use iced::widget::{
    button, column, container, pick_list, row, scrollable, space, text, text_editor, text_input, tooltip, Column, Row,
};
use iced::{
    window, Alignment, Color, Element, Font, Length, Size, Subscription, Task, Theme,
};
use iced_term::{BindingAction, FindStep, InputKind, TermMode, TerminalView};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use workspace::{free_number, prompt_line, Pane, PaneRef, Plan, Status, Workspace};

const CLAUDE_SESSION_MARKERS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];

/// The workspaces sidebar, open and folded (Ctrl+Shift+E).
const SIDEBAR_W: f32 = 160.0;
const SIDEBAR_FOLDED_W: f32 = 44.0;
const INBOX_W: f32 = 300.0;
/// Gap between panes in the grid.
const PANE_SPACING: f32 = 4.0;
const TOPBAR_H: f32 = 44.0;
/// Wait after Claude's SessionStart before typing a card's prompt, so its
/// input box is up and has switched on bracketed paste.
const PROMPT_DELAY_MS: u64 = 1500;
/// Between the pasted prompt and Enter: a TUI can take one burst as a paste.
const ENTER_DELAY_MS: u64 = 500;

fn main() -> iced::Result {
    // Measured with 4 idle panes: DX12 only ~85-120 MB, wgpu's default
    // (initialises Vulkan as well) ~165-205 MB, software rendering ~60 MB but a
    // full CPU core once panes animate. So: DX12 unless the user overrides it.
    if std::env::var_os("WGPU_BACKEND").is_none() {
        std::env::set_var("WGPU_BACKEND", "dx12");
    }
    // If gridspace was started from inside a Claude Code session, these would
    // leak into every pane and make each `claude` think it is a child session.
    for var in CLAUDE_SESSION_MARKERS {
        std::env::remove_var(var);
    }
    log_panics();
    let opts = Options::from_args();
    let icon = window::icon::from_file_data(ICON_PNG, None).ok();
    iced::application(move || App::new(opts.clone()), App::update, App::view)
        .title(App::title)
        .theme(|_: &App| -> Theme { theme::current().iced.clone() })
        .window(window::Settings {
            size: Size::new(1600.0, 960.0),
            min_size: Some(Size::new(700.0, 400.0)),
            icon,
            ..Default::default()
        })
        .subscription(App::subscription)
        .run()
}

// ---------------------------------------------------------------- options

#[derive(Clone, Debug, Default)]
struct Options {
    config: Option<PathBuf>,
    cwd: Option<PathBuf>,
    panes: Option<usize>,
    auto: Option<String>,
    exec: Vec<(usize, String)>,
    exec_delay_ms: u64,
    shot: Option<PathBuf>,
    shot_after_ms: u64,
    dump: Option<PathBuf>,
    inbox: bool,
    board: bool,
    /// `--team-dir`: the team bus folder (default: `team_dir` in the config).
    team_dir: Option<PathBuf>,
    /// `--team`: start on the Team view.
    team: bool,
    /// `--team-job ID`: start on that Codex job's page.
    team_job: Option<String>,
    /// `--team-project ID`: start on that project's page.
    team_project: Option<String>,
    add_cards: Vec<String>,
    run_cards: Vec<String>,
    quiet_toasts: bool,
    settings: bool,
    settings_test: bool,
    find: Option<String>,
    wheel: Vec<(usize, i32)>,
    theme: Option<String>,
    sidebar_folded: bool,
    /// `--drop X,Y=PATH`: a file dropped at window point X,Y.
    drops: Vec<(f32, f32, PathBuf)>,
    /// `--churn N`: open a pane and close the oldest, N times (the close
    /// button's path), to catch a crash on close.
    churn: usize,
    /// `--click N=TEXT`: click the visible TEXT in pane N (0-based), as a
    /// person would a link; `--no-open` records what it would open instead.
    clicks: Vec<(usize, String)>,
    no_open: bool,
    /// `--close-at MS`: close the oldest pane after MS (the close button's path).
    close_at: Option<u64>,
    /// `--close-stall MS`: after each test close, hold the UI thread MS (a
    /// busy PC), so the closed terminal's stream sees its end before iced
    /// drops it.
    close_stall_ms: u64,
}

impl Options {
    fn from_args() -> Self {
        let mut o = Options { exec_delay_ms: 2500, shot_after_ms: 8000, ..Default::default() };
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let mut val = || args.next().unwrap_or_else(|| die(&format!("{a} needs a value")));
            match a.as_str() {
                "--config" => o.config = Some(PathBuf::from(val())),
                "--cwd" => o.cwd = Some(PathBuf::from(val())),
                "--panes" => o.panes = Some(val().parse().unwrap_or_else(|_| die("bad --panes"))),
                "--auto" => o.auto = Some(val()),
                "--exec" => {
                    let v = val();
                    let (n, cmd) = v.split_once('=').unwrap_or_else(|| die("--exec wants N=TEXT"));
                    let n = n.parse().unwrap_or_else(|_| die("--exec pane must be a number"));
                    o.exec.push((n, cmd.to_string()));
                }
                "--exec-delay" => o.exec_delay_ms = val().parse().unwrap_or_else(|_| die("bad --exec-delay")),
                "--shot" => o.shot = Some(PathBuf::from(val())),
                "--shot-after" => o.shot_after_ms = val().parse().unwrap_or_else(|_| die("bad --shot-after")),
                "--dump" => o.dump = Some(PathBuf::from(val())),
                "--inbox" => o.inbox = true,
                "--board" => o.board = true,
                "--team-dir" => o.team_dir = Some(PathBuf::from(val())),
                "--team" => o.team = true,
                "--team-job" => o.team_job = Some(val()),
                "--team-project" => o.team_project = Some(val()),
                "--add-card" => o.add_cards.push(val().replace("\\n", "\n")),
                "--run-card" => o.run_cards.push(val().replace("\\n", "\n")),
                "--quiet-toasts" => o.quiet_toasts = true,
                "--settings" => o.settings = true,
                "--settings-test" => o.settings_test = true,
                "--find" => o.find = Some(val()),
                "--wheel" => {
                    let v = val();
                    let (n, lines) = v.split_once('=').unwrap_or_else(|| die("--wheel wants N=LINES"));
                    let n = n.parse().unwrap_or_else(|_| die("--wheel pane must be a number"));
                    let lines = lines.parse().unwrap_or_else(|_| die("--wheel lines must be a number"));
                    o.wheel.push((n, lines));
                }
                "--theme" => o.theme = Some(val()),
                "--sidebar-folded" => o.sidebar_folded = true,
                "--drop" => {
                    let v = val();
                    fn bad() -> ! {
                        die("--drop wants X,Y=PATH")
                    }
                    let (at, path) = v.split_once('=').unwrap_or_else(|| bad());
                    let (x, y) = at.split_once(',').unwrap_or_else(|| bad());
                    let n = |s: &str| s.trim().parse::<f32>().unwrap_or_else(|_| bad());
                    o.drops.push((n(x), n(y), PathBuf::from(path)));
                }
                "--churn" => o.churn = val().parse().unwrap_or_else(|_| die("bad --churn")),
                "--click" => {
                    let v = val();
                    let (n, text) = v.split_once('=').unwrap_or_else(|| die("--click wants N=TEXT"));
                    o.clicks.push((n.parse().unwrap_or_else(|_| die("--click pane must be a number")), text.to_string()));
                }
                "--no-open" => o.no_open = true,
                "--close-at" => o.close_at = Some(val().parse().unwrap_or_else(|_| die("bad --close-at"))),
                "--close-stall" => o.close_stall_ms = val().parse().unwrap_or_else(|_| die("bad --close-stall")),
                other => die(&format!("unknown argument {other}")),
            }
        }
        o
    }

    /// Test runs must not rewrite the user's config.
    fn ephemeral(&self) -> bool {
        self.cwd.is_some()
            || self.panes.is_some()
            || self.auto.is_some()
            || self.shot.is_some()
            || self.theme.is_some()
            || self.sidebar_folded
    }
}

/// A release build has no console and aborts on a panic, so the window just
/// vanishes: write what happened to %LOCALAPPDATA%\gridspace\crash.log first.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let line = format!(
            "{} gridspace {} pid {} thread {thread}: {info}\n{}\n",
            unix_now(),
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            std::backtrace::Backtrace::force_capture()
        );
        let path = hooks::data_dir().join("crash.log");
        let _ = std::fs::create_dir_all(hooks::data_dir());
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
        default(info);
    }));
}

fn die(msg: &str) -> ! {
    eprintln!("gridspace: {msg}");
    std::process::exit(2)
}

// ---------------------------------------------------------------- app

struct App {
    opts: Options,
    config: Config,
    config_path: PathBuf,
    hooks: Option<HookFiles>,
    pipe: String,
    codex: codex_host::CodexHost,
    workspaces: Vec<Workspace>,
    active: u64,
    panes: HashMap<u64, Pane>,
    next_id: u64,
    inbox_open: bool,
    window_focused: bool,
    window_size: Size,
    notice: Option<String>,
    hook_events: u64,
    board: Board,
    board_path: PathBuf,
    view: MainView,
    /// Unsaved Settings page edits (kept while you look at another view).
    settings: Option<settings::Draft>,
    /// The "new card" box.
    draft: text_editor::Content,
    /// Card being edited, with its editor.
    editing: Option<(u64, text_editor::Content)>,
    /// Made at the first toast: loading Windows' notification runtime costs
    /// ~5 MB, so a session that never needs one does not pay for it.
    toaster: Option<notify::Toaster>,
    /// Windows refused the toast registration this session (notice shown once).
    toasts_failed: bool,
    /// The find box (Ctrl+F), open in one pane's title bar.
    find: Option<Find>,
    /// The query of the last find, offered again by the next Ctrl+F.
    last_find: String,
    /// `--find`: whether the find box had the keys afterwards (for the dump).
    find_box_focused: Option<bool>,
    /// Plan limits (5-hour / weekly), latest from any pane's status line.
    plan: Plan,
    /// Files dropped this session: (pane number, text pasted), for the dump.
    dropped: Vec<(usize, String)>,
    /// `--churn`: panes closed so far.
    churned: usize,
    /// Links and paths clicked this session (for the dump).
    opened: Vec<String>,
    /// Panes opened for a chat handover ("OpenPane" on the pipe).
    handovers: usize,
    /// The Team tab (team_view.rs).
    team: team_view::TeamState,
}

/// Find-in-pane: the match is the pane's terminal selection.
struct Find {
    pane: u64,
    query: String,
    /// `(position, total)` of the selected match, counted from the oldest.
    result: Option<(usize, usize)>,
}

fn find_input_id() -> iced::widget::Id {
    iced::widget::Id::new("gridspace-find")
}

#[derive(Debug, Clone)]
enum Msg {
    ShowView(MainView),
    /// Team tab clicks (team_view.rs).
    Team(team_view::TeamMsg),
    /// Time to re-read the team bus (skipped while a read is running).
    TeamTick,
    /// A background team bus read finished.
    TeamLoaded(std::sync::Arc<team_view::TeamPoll>),
    Settings(settings::SettingsMsg),
    ToastClicked(u64),
    Draft(text_editor::Action),
    AddCard { run: bool },
    RunCard(u64),
    OpenCard(u64),
    ResumeCard(u64),
    MoveCard(u64, Lane),
    DeleteCard(u64),
    ClearDone,
    EditCard(u64),
    Edit(text_editor::Action),
    SaveEdit,
    CancelEdit,
    /// Paste the pane's pending card prompt, then Enter.
    TypePrompt(u64),
    SubmitPrompt(u64),
    Terminal(iced_term::Event),
    Hook(HookEvent),
    PaneClicked(pane_grid::Pane),
    PaneResized(pane_grid::ResizeEvent),
    PaneDragged(pane_grid::DragEvent),
    NewPane,
    ClosePane(u64),
    SplitPane(u64, Axis),
    ToggleMaximize(u64),
    Tidy,
    Launch(String),
    SetAutoLaunch(AutoChoice),
    SelectWorkspace(u64),
    AddWorkspace,
    FolderPicked(Option<PathBuf>),
    CloseWorkspace(u64),
    ToggleInbox,
    OpenFromInbox(u64),
    Shortcut(Shortcut),
    WindowFocus(bool),
    WindowResized(Size),
    OpenConfig,
    ReloadConfig,
    DismissNotice,
    Tick,
    RunExec,
    ExecEnter,
    TakeShot,
    Shot(window::Screenshot),
    /// Typed in the find box: search from the newest match.
    FindInput(String),
    /// Enter in the find box, or F3 / Shift+F3.
    FindStep(FindStep),
    /// The ↑ / ↓ buttons: step, then the find box gets the keys again.
    FindButton(FindStep),
    FindClose,
    /// `--find`.
    FindTest,
    WheelTest,
    FindFocused(bool),
    /// A file was dropped on the window; where is asked of Windows next.
    FileDropped(PathBuf),
    /// The dropped file and the pointer in window coordinates (logical), if known.
    Dropped(PathBuf, Option<iced::Point>),
    /// `--drop`.
    DropTest,
    SetFontSize(FontChoice),
    /// `--churn`: steps left.
    ChurnTest(usize),
    /// `--click`.
    ClickTest,
}

/// pick_list entry for the terminal text size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FontChoice(u16);

impl std::fmt::Display for FontChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

const FONT_SIZES: &[u16] = &[9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 22, 24, 26, 28, 32];

#[derive(Debug, Clone, Copy)]
enum Shortcut {
    NewPane,
    ClosePane,
    Maximize,
    Focus(pane_grid::Direction),
    NextWorkspace,
    PrevWorkspace,
    FontBigger,
    FontSmaller,
    FontReset,
    ToggleInbox,
    ToggleBoard,
    /// Ctrl+F / Ctrl+Shift+F.
    Find,
    /// F3 / Shift+F3.
    FindOlder,
    FindNewer,
    /// Escape: closes find when it is open (the terminal still gets the key).
    Escape,
    /// Shift+Enter: a new line in Claude's input box (see `shift_enter_keys`).
    NewLine,
    /// Ctrl+Shift+E: fold / unfold the workspaces sidebar.
    ToggleSidebar,
}

/// pick_list entry for "what starts in new panes".
#[derive(Debug, Clone, PartialEq, Eq)]
struct AutoChoice(String);

impl std::fmt::Display for AutoChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            f.write_str("Plain shell")
        } else {
            f.write_str(&self.0)
        }
    }
}

impl App {
    fn new(opts: Options) -> (Self, Task<Msg>) {
        let config_path = opts.config.clone().unwrap_or_else(Config::default_path);
        let (mut config, mut notice) = match &opts.config {
            Some(path) => (Config::load_strict(path).unwrap_or_else(|e| die(&e)), None),
            None => Config::load_or_create(&config_path),
        };
        if let Some(cwd) = &opts.cwd {
            let name = cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "test".into());
            config.workspaces = vec![WorkspaceConf { name, folder: cwd.clone(), auto_launch: String::new(), panes: 4 }];
        }
        if config.workspaces.is_empty() {
            config.workspaces = Config::default().workspaces;
        }
        if let Some(t) = &opts.theme {
            config.theme = t.clone();
        }
        if opts.sidebar_folded {
            config.sidebar_folded = true;
        }
        theme::set(&config.theme);
        apply_wheel_lines(config.scroll_lines);
        if let Some(first) = config.workspaces.first_mut() {
            if let Some(n) = opts.panes {
                first.panes = n.clamp(1, 16);
            }
            if let Some(a) = &opts.auto {
                first.auto_launch = if a == "none" { String::new() } else { a.clone() };
            }
        }

        // A run with its own config keeps its hook files next to it: a test of
        // this build must not change what an installed gridspace's panes read.
        let hook_dir = match &opts.config {
            Some(_) => config_path.with_file_name("hooks"),
            None => hooks::data_dir(),
        };
        let hooks = match hooks::prepare(&hook_dir) {
            Ok(h) => {
                if h.hook_exe.is_none() {
                    notice.get_or_insert_with(|| {
                        "gridspace-hook.exe is missing next to gridspace.exe: agent status is off".into()
                    });
                }
                Some(h)
            }
            Err(e) => {
                notice.get_or_insert_with(|| format!("could not write gridspace's hook files ({e}): agent status is off"));
                None
            }
        };

        let inbox_open = opts.inbox;
        let view = if opts.settings {
            MainView::Settings
        } else if opts.board {
            MainView::Board
        } else if opts.team || opts.team_job.is_some() || opts.team_project.is_some() {
            MainView::Team
        } else {
            MainView::Panes
        };
        let mut team = team_view::TeamState::new(
            opts.team_dir.clone().or_else(|| config.team_dir.clone()),
            opts.team_job.clone(),
        );
        team.project = opts.team_project.clone();
        let board_path = config_path.with_file_name("board.json");
        let (board, board_warning) = Board::load(&board_path);
        if let Some(w) = board_warning {
            notice.get_or_insert(w);
        }
        let remote_control = config.remote_control;
        let mut app = App {
            toaster: None,
            toasts_failed: false,
            find: None,
            last_find: String::new(),
            find_box_focused: None,
            plan: Plan::default(),
            dropped: Vec::new(),
            churned: 0,
            opened: Vec::new(),
            handovers: 0,
            team,
            board,
            board_path,
            view,
            settings: None,
            draft: text_editor::Content::new(),
            editing: None,
            opts,
            config,
            config_path,
            hooks,
            pipe: hooks::pipe_name(),
            codex: codex_host::CodexHost::new(remote_control),
            workspaces: Vec::new(),
            active: 0,
            panes: HashMap::new(),
            next_id: 1,
            inbox_open,
            window_focused: true,
            window_size: Size::new(1600.0, 960.0),
            notice,
            hook_events: 0,
        };
        for wc in app.config.workspaces.clone() {
            let id = app.alloc_id();
            app.workspaces.push(Workspace {
                id,
                name: wc.name,
                folder: wc.folder,
                auto_launch: wc.auto_launch,
                initial_panes: wc.panes.clamp(1, 16),
                grid: None,
                focus: None,
                started: false,
            });
        }
        app.active = app.workspaces[0].id;
        let mut tasks = vec![app.start_workspace(app.active), app.team_poll()];
        if app.view == MainView::Settings {
            app.settings = Some(app.settings_draft());
        }
        if app.opts.settings_test {
            tasks.extend(app.settings_test());
        }
        let first_folder = app.workspaces[0].folder.clone();
        for t in app.opts.add_cards.clone() {
            app.board.add(&first_folder, &t);
        }
        for t in app.opts.run_cards.clone() {
            let id = app.board.add(&first_folder, &t);
            tasks.push(app.run_card(id));
        }
        if !app.opts.add_cards.is_empty() {
            app.save_board();
        }
        if !app.opts.exec.is_empty() {
            tasks.push(after(app.opts.exec_delay_ms, Msg::RunExec));
        }
        if app.opts.find.is_some() {
            tasks.push(after(app.opts.exec_delay_ms + 4000, Msg::FindTest));
        }
        if !app.opts.wheel.is_empty() {
            tasks.push(after(app.opts.shot_after_ms.saturating_sub(4000), Msg::WheelTest));
        }
        if !app.opts.drops.is_empty() {
            tasks.push(after(app.opts.exec_delay_ms + 2000, Msg::DropTest));
        }
        if app.opts.churn > 0 {
            tasks.push(after(3000, Msg::ChurnTest(app.opts.churn)));
        }
        if !app.opts.clicks.is_empty() {
            tasks.push(after(app.opts.exec_delay_ms + 3000, Msg::ClickTest));
        }
        if let Some(ms) = app.opts.close_at {
            // One close step of the churn test (odd = close the oldest pane).
            tasks.push(after(ms, Msg::ChurnTest(1)));
        }
        if app.opts.shot.is_some() {
            tasks.push(after(app.opts.shot_after_ms, Msg::TakeShot));
        }
        (app, Task::batch(tasks))
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn title(&self) -> String {
        let waiting = self.waiting();
        let ws = self.ws(self.active).map(|w| w.name.as_str()).unwrap_or("");
        if waiting > 0 {
            format!("({waiting}) gridspace — {ws}")
        } else {
            format!("gridspace — {ws}")
        }
    }

    fn ws(&self, id: u64) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    fn ws_mut(&mut self, id: u64) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    fn font(&self) -> iced_term::settings::FontSettings {
        iced_term::settings::FontSettings {
            size: self.config.font_size,
            scale_factor: 1.2,
            font_type: Font { family: Family::Name("Consolas"), ..Font::MONOSPACE },
        }
    }

    // ------------------------------------------------------------ panes

    /// Starts a PowerShell pane in the workspace's folder. `launch` is typed at its first prompt.
    fn spawn_pane(&mut self, ws_id: u64, launch: Option<String>) -> Option<u64> {
        self.spawn_pane_in(ws_id, None, launch)
    }

    /// `spawn_pane` in `folder` instead of the workspace's own.
    fn spawn_pane_in(&mut self, ws_id: u64, folder: Option<PathBuf>, launch: Option<String>) -> Option<u64> {
        let folder = match folder {
            Some(f) => f,
            None => self.ws(ws_id)?.folder.clone(),
        };
        let id = self.alloc_id();
        let used: Vec<usize> = self.panes.values().filter(|p| p.workspace == ws_id).map(|p| p.number).collect();
        let number = free_number(&used);
        let mut env = HashMap::from([
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("COLORTERM".to_string(), "truecolor".to_string()),
            ("TERM_PROGRAM".to_string(), "gridspace".to_string()),
            ("GRIDSPACE_PIPE".to_string(), self.pipe.clone()),
            ("GRIDSPACE_PANE".to_string(), id.to_string()),
            ("GRIDSPACE_PANE_NAME".to_string(), format!("{} {number}", self.ws(ws_id)?.name)),
            ("GRIDSPACE_FEATURES".to_string(), hooks::FEATURES.to_string()),
        ]);
        self.codex.pane_env(&mut env);
        // -ExecutionPolicy Bypass is process-scope only: without it a plain
        // PowerShell refuses npm's claude.ps1 shim.
        let mut args: Vec<String> = ["-NoLogo", "-ExecutionPolicy", "Bypass"].map(String::from).to_vec();
        if let Some(h) = &self.hooks {
            env.insert("GRIDSPACE_CLAUDE_SETTINGS".into(), h.settings.display().to_string());
            // gridspace's status line replaces the user's; the hook runs this after it.
            if let Some(cmd) = statusline::user_statusline(&folder, statusline::home_dir().as_deref()) {
                env.insert(statusline::USER_STATUSLINE_ENV.into(), cmd);
            }
            // The path itself would lose a double space on the command line.
            env.insert("GRIDSPACE_PROFILE".into(), h.profile.display().to_string());
            args.extend(["-NoExit", "-Command", ". $env:GRIDSPACE_PROFILE"].map(String::from));
        }
        let settings = iced_term::settings::Settings {
            font: self.font(),
            theme: iced_term::settings::ThemeSettings::new(Box::new(theme::current().term.clone())),
            backend: iced_term::settings::BackendSettings {
                program: "powershell.exe".into(),
                args,
                env,
                working_directory: Some(folder.clone()),
            },
        };
        let mut term = match iced_term::Terminal::new(id, settings) {
            Ok(t) => t,
            Err(e) => {
                self.notice = Some(format!("could not start a shell in {}: {e}", folder.display()));
                return None;
            }
        };
        term.handle(iced_term::Command::AddBindings(app_key_bindings()));
        let mut pane = Pane::new(id, ws_id, number, term, folder.display().to_string());
        pane.pending_launch = launch;
        if self.hooks.is_none() {
            // No prompt marker without the profile: launch straight away.
            if let Some(cmd) = pane.pending_launch.take() {
                write_line(&mut pane, &cmd, &mut self.codex);
            }
        }
        self.panes.insert(id, pane);
        Some(id)
    }

    fn auto_command(&self, ws_id: u64) -> Option<String> {
        let ws = self.ws(ws_id)?;
        self.config.preset(&ws.auto_launch).map(|p| p.command.clone())
    }

    /// First time a workspace is shown: open its panes.
    fn start_workspace(&mut self, ws_id: u64) -> Task<Msg> {
        let Some(ws) = self.ws(ws_id) else { return Task::none() };
        if ws.started {
            return self.focus_task(ws_id);
        }
        let n = ws.initial_panes;
        let launch = self.auto_command(ws_id);
        let ids: Vec<u64> = (0..n).filter_map(|_| self.spawn_pane(ws_id, launch.clone())).collect();
        if let Some(ws) = self.ws_mut(ws_id) {
            ws.started = true;
            ws.tidy(&ids);
        }
        self.focus_task(ws_id)
    }

    /// Keyboard focus to the workspace's focused pane.
    fn focus_task(&mut self, ws_id: u64) -> Task<Msg> {
        let Some(id) = self.ws(ws_id).and_then(|w| w.focused_id()) else { return Task::none() };
        if let Some(p) = self.panes.get_mut(&id) {
            p.seen = true;
            return TerminalView::focus(p.term.widget_id().clone());
        }
        Task::none()
    }

    /// New pane in the active workspace, split from the focused pane along
    /// its longer side.
    fn add_pane(&mut self, launch: Option<String>) -> Task<Msg> {
        let ws_id = self.active;
        if !self.ws(ws_id).map(|w| w.started).unwrap_or(false) {
            return self.start_workspace(ws_id);
        }
        self.add_pane_to(ws_id, launch).1
    }

    /// New pane in a started workspace; returns its id.
    fn add_pane_to(&mut self, ws_id: u64, launch: Option<String>) -> (Option<u64>, Task<Msg>) {
        let Some(id) = self.spawn_pane(ws_id, launch) else { return (None, Task::none()) };
        let grid_size = self.grid_size();
        let ws = self.ws_mut(ws_id).unwrap();
        match &mut ws.grid {
            None => {
                let (state, handle) = pane_grid::State::new(PaneRef { id });
                ws.grid = Some(state);
                ws.focus = Some(handle);
            }
            Some(grid) => {
                let regions = grid.layout().pane_regions(PANE_SPACING, 0.0, grid_size);
                let target = ws
                    .focus
                    .filter(|h| regions.contains_key(h))
                    .or_else(|| {
                        regions
                            .iter()
                            .max_by(|a, b| (a.1.width * a.1.height).total_cmp(&(b.1.width * b.1.height)))
                            .map(|(h, _)| *h)
                    });
                if let Some(target) = target {
                    let axis = match regions.get(&target) {
                        Some(r) if r.height > r.width => Axis::Horizontal,
                        _ => Axis::Vertical,
                    };
                    if grid.maximized().is_some() {
                        grid.restore();
                    }
                    if let Some((handle, _)) = grid.split(axis, target, PaneRef { id }) {
                        ws.focus = Some(handle);
                    }
                }
            }
        }
        (Some(id), self.focus_task(ws_id))
    }

    fn sidebar_w(&self) -> f32 {
        if self.config.sidebar_folded {
            SIDEBAR_FOLDED_W
        } else {
            SIDEBAR_W
        }
    }

    fn grid_size(&self) -> Size {
        let inbox = if self.inbox_open { INBOX_W } else { 0.0 };
        Size::new(
            (self.window_size.width - self.sidebar_w() - inbox).max(100.0),
            (self.window_size.height - TOPBAR_H).max(100.0),
        )
    }

    /// The pane under window point `at` (logical pixels) in the shown
    /// workspace: the grid sits right of the sidebar, under the top bar.
    fn pane_at(&self, at: iced::Point) -> Option<u64> {
        let ws = self.ws(self.active)?;
        let grid = ws.grid.as_ref()?;
        if let Some(max) = grid.maximized() {
            return grid.get(max).map(|r| r.id);
        }
        let local = iced::Point::new(at.x - self.sidebar_w(), at.y - TOPBAR_H);
        let regions = grid.layout().pane_regions(PANE_SPACING, 0.0, self.grid_size());
        let hit = regions.iter().find(|(_, r)| r.contains(local)).map(|(h, _)| *h)?;
        grid.get(hit).map(|r| r.id)
    }

    /// A chat handover asked for a new pane ("OpenPane" on the pipe): split
    /// the old chat's pane and start `claude <args>` in the new half, which
    /// takes the whole tile when the old pane closes ("ClosePane").
    fn open_pane_for(&mut self, ev: &HookEvent) -> Task<Msg> {
        let origin = self.panes.get(&ev.pane).map(|p| p.workspace);
        let ws_id = origin.unwrap_or(self.active);
        let start = match self.ws(ws_id).map(|w| w.started) {
            Some(false) => self.start_workspace(ws_id),
            _ => Task::none(),
        };
        let folder = ev.cwd.as_ref().map(PathBuf::from).filter(|f| f.is_dir());
        let launch = claude_command(ev.args.as_deref().unwrap_or_default(), self.config.remote_control);
        let Some(new_id) = self.spawn_pane_in(ws_id, folder, Some(launch)) else { return Task::none() };
        let grid_size = self.grid_size();
        let origin_focused = self.ws(ws_id).and_then(|w| w.focused_id()) == Some(ev.pane);
        let ws = self.ws_mut(ws_id).unwrap();
        let target = ws.handle_of(ev.pane).or(ws.focus);
        match (&mut ws.grid, target) {
            (Some(grid), Some(target)) => {
                let regions = grid.layout().pane_regions(PANE_SPACING, 0.0, grid_size);
                let axis = match regions.get(&target) {
                    Some(r) if r.height > r.width => Axis::Horizontal,
                    _ => Axis::Vertical,
                };
                if grid.maximized().is_some() {
                    grid.restore();
                }
                if let Some((handle, _)) = grid.split(axis, target, PaneRef { id: new_id }) {
                    if origin_focused || ws.focus.is_none() {
                        ws.focus = Some(handle);
                    }
                }
            }
            _ => {
                let (state, handle) = pane_grid::State::new(PaneRef { id: new_id });
                ws.grid = Some(state);
                ws.focus = Some(handle);
            }
        }
        self.handovers += 1;
        if ws_id == self.active {
            Task::batch([start, self.focus_task(ws_id)])
        } else {
            start
        }
    }

    fn close_pane(&mut self, id: u64) -> Task<Msg> {
        let Some(ws_id) = self.panes.get(&id).map(|p| p.workspace) else { return Task::none() };
        if let Some(ws) = self.ws_mut(ws_id) {
            if let Some(handle) = ws.handle_of(id) {
                let grid = ws.grid.as_mut().unwrap();
                if grid.len() == 1 {
                    ws.grid = None;
                    ws.focus = None;
                } else if let Some((_, sibling)) = grid.close(handle) {
                    ws.focus = Some(sibling);
                }
            }
        }
        if self.find.as_ref().is_some_and(|f| f.pane == id) {
            self.drop_find();
        }
        // Dropping the terminal closes its pseudo console, which ends the
        // shell and everything started in it.
        if let Some(p) = self.panes.remove(&id) {
            self.codex.forget(id);
            self.release_card(id, p.pending_prompt.is_some());
        }
        if ws_id == self.active {
            self.focus_task(ws_id)
        } else {
            Task::none()
        }
    }

    fn focus_pane(&mut self, pane_id: u64) -> Task<Msg> {
        let Some(ws_id) = self.panes.get(&pane_id).map(|p| p.workspace) else { return Task::none() };
        self.active = ws_id;
        self.find_follow();
        self.view = MainView::Panes;
        let start = self.start_workspace(ws_id);
        if let Some(ws) = self.ws_mut(ws_id) {
            if let Some(h) = ws.handle_of(pane_id) {
                ws.focus = Some(h);
                if let Some(g) = ws.grid.as_mut() {
                    if g.maximized().is_some_and(|m| m != h) {
                        g.restore();
                    }
                }
            }
        }
        Task::batch([start, self.focus_task(ws_id)])
    }

    // ------------------------------------------------------------ find

    /// Ctrl+F: the find box in the focused pane's title bar, with the last
    /// query selected (typing replaces it, Enter steps to an older match).
    fn open_find(&mut self) -> Task<Msg> {
        if self.view != MainView::Panes {
            return Task::none();
        }
        let Some(pane) = self.ws(self.active).and_then(|w| w.focused_id()) else { return Task::none() };
        if self.find.as_ref().is_some_and(|f| f.pane != pane) {
            self.drop_find();
        }
        if self.find.is_none() {
            let query = self.last_find.clone();
            let result = match self.panes.get_mut(&pane) {
                Some(p) if !query.is_empty() => p.term.find(&query, FindStep::First),
                _ => None,
            };
            self.find = Some(Find { pane, query, result });
        }
        iced::widget::operation::focus(find_input_id()).chain(iced::widget::operation::select_all(find_input_id()))
    }

    fn find_input(&mut self, query: String) {
        let Some(f) = self.find.as_mut() else { return };
        f.query = query;
        f.result = match self.panes.get_mut(&f.pane) {
            Some(p) if !f.query.is_empty() => p.term.find(&f.query, FindStep::First),
            Some(p) => {
                p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::ClearSelection));
                None
            }
            None => None,
        };
    }

    fn find_step(&mut self, step: FindStep) {
        let Some(f) = self.find.as_mut() else { return };
        if f.query.is_empty() || self.view != MainView::Panes {
            return;
        }
        if let Some(p) = self.panes.get_mut(&f.pane) {
            f.result = p.term.find(&f.query, step);
        }
    }

    /// Closes find without moving keyboard focus. The match selection goes
    /// too, so a later Ctrl+C in that pane interrupts instead of copying it.
    fn drop_find(&mut self) {
        let Some(f) = self.find.take() else { return };
        if let Some(p) = self.panes.get_mut(&f.pane) {
            p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::ClearSelection));
        }
        self.last_find = f.query;
    }

    /// Escape / ×: close find, keys back to the terminal.
    fn close_find(&mut self) -> Task<Msg> {
        if self.find.is_none() {
            return Task::none();
        }
        self.drop_find();
        self.focus_task(self.active)
    }

    /// Find closes when its pane is gone or not in the shown workspace.
    fn find_follow(&mut self) {
        let active = self.active;
        let shown = self.find.as_ref().is_some_and(|f| self.panes.get(&f.pane).is_some_and(|p| p.workspace == active));
        if !shown {
            self.drop_find();
        }
    }

    /// Runs a preset: in the focused pane when it sits at an idle prompt,
    /// otherwise in a new pane.
    fn launch(&mut self, preset: &str) -> Task<Msg> {
        let Some(cmd) = self.config.preset(preset).map(|p| p.command.clone()) else { return Task::none() };
        let ws_id = self.active;
        let target = self
            .ws(ws_id)
            .and_then(|w| w.focused_id())
            .filter(|id| self.panes.get(id).is_some_and(|p| p.at_prompt && p.status == Status::Shell));
        match target {
            Some(id) => {
                let p = self.panes.get_mut(&id).unwrap();
                write_line(p, &cmd, &mut self.codex);
                self.focus_task(ws_id)
            }
            None => self.add_pane(Some(cmd)),
        }
    }

    // ------------------------------------------------------------ board

    /// Gives a card's text to Claude as its first prompt. Uses a Claude that
    /// is open and still waiting for its first prompt, else one that is
    /// starting up (the workspace's auto-launched panes), else a new pane.
    fn run_card(&mut self, card_id: u64) -> Task<Msg> {
        let Some(card) = self.board.get(card_id) else { return Task::none() };
        if card.pane.is_some() || card.text.trim().is_empty() {
            return Task::none();
        }
        let text = card.text.clone();
        let Some(ws_id) = self.workspaces.iter().find(|w| w.folder == card.folder).map(|w| w.id) else {
            self.notice = Some(format!("no workspace has the folder {} any more", card.folder.display()));
            return Task::none();
        };
        let auto = self.ws(ws_id).map(|w| w.auto_launch.clone()).unwrap_or_default();
        let cmd = self.config.claude_command(&auto);
        let mut tasks = Vec::new();
        if !self.ws(ws_id).is_some_and(|w| w.started) {
            tasks.push(self.start_workspace(ws_id));
        }

        let linked: Vec<u64> = self.board.cards.iter().filter_map(|c| c.pane).collect();
        let free = |p: &&Pane| p.workspace == ws_id && p.pending_prompt.is_none() && !linked.contains(&p.id);
        let waiting = self
            .panes
            .values()
            .filter(free)
            // An idle Codex pane is also Ready, but a card is a Claude prompt.
            .filter(|p| p.status == Status::Ready && p.last_prompt.is_none() && !p.codex)
            .min_by_key(|p| p.number)
            .map(|p| p.id);
        let starting = self
            .panes
            .values()
            .filter(free)
            .filter(|p| p.awaiting_claude || p.pending_launch.as_deref().is_some_and(is_claude_command))
            .min_by_key(|p| p.number)
            .map(|p| p.id);
        let (pane_id, type_now) = match (waiting, starting) {
            (Some(id), _) => (id, true),
            (None, Some(id)) => (id, false),
            (None, None) => {
                let (id, t) = self.add_pane_to(ws_id, Some(cmd.clone()));
                tasks.push(t);
                match id {
                    Some(id) => (id, false),
                    None => return Task::batch(tasks),
                }
            }
        };
        let p = self.panes.get_mut(&pane_id).expect("pane just chosen");
        p.pending_prompt = Some(text);
        let command = p.launched.clone().or_else(|| p.pending_launch.clone()).unwrap_or(cmd);
        if type_now {
            tasks.push(after(150, Msg::TypePrompt(pane_id)));
        }
        if let Some(c) = self.board.get_mut(card_id) {
            c.pane = Some(pane_id);
            c.lane = Lane::InProgress;
            c.command = Some(command);
        }
        self.save_board();
        Task::batch(tasks)
    }

    /// Opens a new pane that resumes the card's Claude session.
    fn resume_card(&mut self, card_id: u64) -> Task<Msg> {
        let Some(card) = self.board.get(card_id) else { return Task::none() };
        let (Some(session), None) = (card.session.clone(), card.pane) else { return Task::none() };
        let Some(ws_id) = self.workspaces.iter().find(|w| w.folder == card.folder).map(|w| w.id) else {
            self.notice = Some(format!("no workspace has the folder {} any more", card.folder.display()));
            return Task::none();
        };
        let auto = self.ws(ws_id).map(|w| w.auto_launch.clone()).unwrap_or_default();
        let cmd = card.command.clone().unwrap_or_else(|| self.config.claude_command(&auto));
        let launch = card.resume_command(&cmd, &session, self.config.remote_control);
        self.active = ws_id;
        self.view = MainView::Panes;
        let start = if self.ws(ws_id).is_some_and(|w| w.started) { Task::none() } else { self.start_workspace(ws_id) };
        let (id, t) = self.add_pane_to(ws_id, Some(launch));
        if let (Some(id), Some(c)) = (id, self.board.get_mut(card_id)) {
            c.pane = Some(id);
        }
        Task::batch([start, t])
    }

    /// The card's pane closed or its Claude exited: let go of the pane. A
    /// prompt that was never typed sends the card back to To do.
    fn release_card(&mut self, pane: u64, unsent: bool) {
        let Some(card) = self.board.cards.iter_mut().find(|c| c.pane == Some(pane)) else { return };
        card.pane = None;
        if unsent {
            card.lane = Lane::Todo;
            self.notice = Some(format!("Claude did not start for \"{}\": the card is back in To do", card.title()));
        }
        self.save_board();
    }

    /// Stops a card that is waiting to be typed into a pane.
    fn cancel_pending(&mut self, card_id: u64) {
        if let Some(pane) = self.board.get(card_id).and_then(|c| c.pane) {
            if let Some(p) = self.panes.get_mut(&pane) {
                p.pending_prompt = None;
            }
        }
    }

    // ------------------------------------------------------------ settings

    fn settings_draft(&self) -> settings::Draft {
        let ws = self
            .workspaces
            .iter()
            .map(|w| settings::WsDraft {
                id: Some(w.id),
                name: w.name.clone(),
                folder: w.folder.display().to_string(),
                auto_launch: w.auto_launch.clone(),
                panes: w.initial_panes,
                running: self.panes.values().filter(|p| p.workspace == w.id).count(),
            })
            .collect();
        settings::Draft::new(&self.config, ws)
    }

    /// `--settings-test`: the edits a person would click, sent as messages.
    fn settings_test(&mut self) -> Vec<Task<Msg>> {
        use settings::SettingsMsg as S;
        let n = self.config.presets.len();
        let temp = std::env::temp_dir().display().to_string();
        let msgs = vec![
            Msg::ShowView(MainView::Settings),
            Msg::Settings(S::WsName(0, "Renamed".into())),
            Msg::Settings(S::PresetName(0, "Renamed preset".into())),
            Msg::Settings(S::PresetAdd),
            Msg::Settings(S::PresetName(n, "Echo".into())),
            Msg::Settings(S::PresetCommand(n, "echo hi".into())),
            Msg::Settings(S::WsAdd),
            Msg::Settings(S::WsName(1, "Second".into())),
            Msg::Settings(S::WsFolder(1, temp)),
            Msg::Settings(S::WsPanes(1, 1)),
            // Recolours the running pane too.
            Msg::Settings(S::Theme("Nord")),
            Msg::Settings(S::Save),
        ];
        msgs.into_iter().map(|m| self.update(m)).collect()
    }

    fn settings_msg(&mut self, m: settings::SettingsMsg) -> Task<Msg> {
        use settings::SettingsMsg as S;
        match m {
            S::Save => return self.apply_settings(),
            S::Cancel => {
                self.settings = None;
                // Drop a previewed theme.
                let saved = self.config.theme.clone();
                self.apply_theme(&saved);
                return self.update(Msg::ShowView(MainView::Panes));
            }
            S::Theme(name) => {
                if let Some(d) = self.settings.as_mut() {
                    d.edit(&S::Theme(name));
                }
                // Preview: the whole app changes at once; Save keeps it.
                self.apply_theme(name);
            }
            S::WsBrowse(i) => {
                let start = self.settings.as_ref().and_then(|d| d.workspaces.get(i)).map(|w| PathBuf::from(w.folder.trim()));
                return Task::perform(
                    async move {
                        let mut dialog = rfd::AsyncFileDialog::new().set_title("Workspace folder");
                        if let Some(dir) = start.filter(|d| d.is_dir()) {
                            dialog = dialog.set_directory(dir);
                        }
                        dialog.pick_folder().await.map(|h| h.path().to_path_buf())
                    },
                    move |picked| Msg::Settings(settings::SettingsMsg::WsFolderPicked(i, picked)),
                );
            }
            other => {
                if let Some(d) = self.settings.as_mut() {
                    d.edit(&other);
                }
            }
        }
        Task::none()
    }

    /// Remote Control applies to agents started from now on; the Team tab
    /// changes at once.
    fn apply_agent_settings(&mut self, remote_control: bool, team_dir: Option<PathBuf>) {
        self.config.remote_control = remote_control;
        self.codex.enabled = remote_control;
        if self.config.team_dir != team_dir {
            // `--team-dir` wins for the whole run.
            if self.opts.team_dir.is_none() {
                self.team = team_view::TeamState::new(team_dir.clone(), None);
                if self.view == MainView::Team {
                    self.view = MainView::Panes;
                }
            }
            self.config.team_dir = team_dir;
        }
    }

    /// Save on the Settings page: refuse a draft with a problem, else apply it
    /// to the running app and config.json.
    fn apply_settings(&mut self) -> Task<Msg> {
        let Some(d) = self.settings.as_mut() else { return Task::none() };
        if let Some(problem) = d.problem() {
            d.error = Some(problem);
            return Task::none();
        }
        let d = self.settings.take().expect("checked above");
        self.config.presets = d.presets();
        self.config.flash_taskbar = d.flash_taskbar;
        self.config.toasts = d.toasts;
        self.config.scroll_lines = d.scroll_lines;
        apply_wheel_lines(d.scroll_lines);
        let team_dir = Some(d.team_dir.trim()).filter(|t| !t.is_empty()).map(PathBuf::from);
        self.apply_agent_settings(d.remote_control, team_dir);
        self.config.theme = d.theme.clone();
        self.apply_theme(&d.theme);
        let mut old = std::mem::take(&mut self.workspaces);
        for wd in d.workspaces {
            let folder = PathBuf::from(wd.folder.trim());
            let name = wd.name.trim().to_string();
            let ws = match wd.id.and_then(|id| old.iter().position(|w| w.id == id)) {
                Some(i) => {
                    let mut w = old.remove(i);
                    if w.folder != folder {
                        // The board is kept per folder: its cards move along.
                        for c in self.board.cards.iter_mut().filter(|c| c.folder == w.folder) {
                            c.folder = folder.clone();
                        }
                    }
                    w.name = name;
                    w.folder = folder;
                    w.auto_launch = wd.auto_launch;
                    w.initial_panes = wd.panes;
                    w
                }
                None => Workspace {
                    id: self.alloc_id(),
                    name,
                    folder,
                    auto_launch: wd.auto_launch,
                    initial_panes: wd.panes,
                    grid: None,
                    focus: None,
                    started: false,
                },
            };
            self.workspaces.push(ws);
        }
        // Workspaces removed on the page: close their panes.
        for gone in old {
            let doomed: Vec<u64> = self.panes.values().filter(|p| p.workspace == gone.id).map(|p| p.id).collect();
            for id in doomed {
                if let Some(p) = self.panes.remove(&id) {
                    self.codex.forget(id);
                    self.release_card(id, p.pending_prompt.is_some());
                }
            }
        }
        if !self.workspaces.iter().any(|w| w.id == self.active) {
            self.active = self.workspaces[0].id;
        }
        self.find_follow();
        self.save_board();
        self.set_font_size(d.font_size); // also saves config.json
        self.view = MainView::Panes;
        self.start_workspace(self.active)
    }

    /// Title and body of a pane's Windows notification.
    fn toast_text(&self, p: &Pane) -> (String, String) {
        let ws = self.ws(p.workspace).map(|w| w.name.as_str()).unwrap_or("");
        let agent = p.agent_name();
        let (what, fallback) = match (p.status, p.codex) {
            (Status::NeedsYou, true) => ("Codex needs you", p.message.clone().unwrap_or_else(|| "Codex is waiting for you".into())),
            (Status::NeedsYou, false) => ("Needs you", p.message.clone().unwrap_or_else(|| "Claude is waiting for you".into())),
            (_, codex) => (
                if codex { "Codex finished" } else { "Done" },
                p.last_prompt.as_deref().and_then(prompt_line).unwrap_or_else(|| format!("{agent} finished")),
            ),
        };
        let title = format!("{what} · {ws} pane {}", p.number);
        let body = match self.board.cards.iter().find(|c| c.pane == Some(p.id)) {
            Some(card) if p.status == Status::NeedsYou => format!("{}\n{fallback}", card.title()),
            Some(card) => card.title().to_string(),
            None => fallback,
        };
        (title, body.chars().take(300).collect())
    }

    /// Windows notification for a pane that needs you or has finished.
    fn toast(&mut self, pane_id: u64) {
        let Some(p) = self.panes.get(&pane_id) else { return };
        let (title, body) = self.toast_text(p);
        if self.toasts_failed {
            return;
        }
        if self.toaster.is_none() {
            match notify::Toaster::new(ICON_PNG, self.opts.quiet_toasts) {
                Ok(t) => self.toaster = Some(t),
                Err(e) => {
                    self.notice = Some(format!("Windows notifications are off: {e}"));
                    self.toasts_failed = true;
                    return;
                }
            }
        }
        if let Some(t) = self.toaster.as_mut() {
            if let Err(e) = t.show(pane_id, &title, &body) {
                self.notice = Some(format!("Windows notification failed: {e}"));
            }
        }
    }

    fn save_board(&mut self) {
        // Test runs with their own --config keep their board next to it.
        if self.opts.ephemeral() && self.opts.config.is_none() {
            return;
        }
        if let Err(e) = self.board.save(&self.board_path) {
            self.notice = Some(format!("could not save {}: {e}", self.board_path.display()));
        }
    }

    fn inbox(&self) -> Vec<&Pane> {
        let mut v: Vec<&Pane> = self
            .panes
            .values()
            .filter(|p| p.status == Status::NeedsYou || p.wants_attention())
            .collect();
        v.sort_by(|a, b| b.changed.cmp(&a.changed));
        v
    }

    fn save_config(&mut self) {
        if self.opts.ephemeral() {
            return;
        }
        self.config.workspaces = self
            .workspaces
            .iter()
            .map(|w| WorkspaceConf {
                name: w.name.clone(),
                folder: w.folder.clone(),
                auto_launch: w.auto_launch.clone(),
                panes: w.initial_panes,
            })
            .collect();
        if let Err(e) = self.config.save(&self.config_path) {
            self.notice = Some(format!("could not save {}: {e}", self.config_path.display()));
        }
    }

    /// A dropped file: its path goes into the pane under the pointer (else the
    /// focused pane) as a paste, like Windows Terminal, and that pane gets the
    /// focus. A screenshot dropped on Claude is attached as an image.
    fn drop_file(&mut self, path: &std::path::Path, at: Option<iced::Point>) -> Task<Msg> {
        if self.view != MainView::Panes {
            self.notice = Some("Drop files on a pane (in the Panes view) to type their path there.".into());
            return Task::none();
        }
        let focused = self.ws(self.active).and_then(|w| w.focused_id());
        let Some(id) = at.and_then(|p| self.pane_at(p)).or(focused) else { return Task::none() };
        let Some(p) = self.panes.get_mut(&id) else { return Task::none() };
        let text = quote_path(path);
        p.typed(text.as_bytes());
        p.term.paste(&text);
        // A space after the path (outside the paste), so the next one or a
        // word typed after it stays separate.
        p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(b" ".to_vec())));
        self.dropped.push((p.number, text));
        self.focus_pane(id)
    }

    /// Makes `name` the current theme: the app redraws in it and every
    /// terminal gets its palette.
    fn apply_theme(&mut self, name: &str) {
        let t = theme::set(name);
        for p in self.panes.values_mut() {
            p.term.handle(iced_term::Command::ChangeTheme(Box::new(t.term.clone())));
        }
    }

    fn set_font_size(&mut self, size: f32) {
        self.config.font_size = size.clamp(8.0, 32.0);
        // An open Settings draft follows, so its Save does not undo this.
        if let Some(d) = self.settings.as_mut() {
            d.font_size = self.config.font_size;
        }
        let font = self.font();
        for p in self.panes.values_mut() {
            p.term.handle(iced_term::Command::ChangeFont(font.clone()));
        }
        self.save_config();
    }

    // ------------------------------------------------------------ update

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Terminal(iced_term::Event::BackendCall(id, cmd)) => {
                let Some(p) = self.panes.get_mut(&id) else { return Task::none() };
                if let iced_term::BackendCommand::Write(bytes) = &cmd {
                    // Only the widget sends Write: this is the user typing or pasting.
                    p.typed(bytes);
                }
                match p.term.handle(iced_term::Command::ProxyToBackend(cmd)) {
                    iced_term::actions::Action::ChangeTitle(t) => {
                        if let Some((number, cwd)) = hooks::prompt_marker(&t) {
                            if !p.back_at_prompt(number, cwd) {
                                return Task::none();
                            }
                            self.codex.forget(id);
                            // Relative paths in the text resolve from here.
                            p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::SetCwd(cwd.into())));
                            if let Some(cmd) = p.pending_launch.take() {
                                write_line(p, &cmd, &mut self.codex);
                            } else {
                                // Whatever ran in the pane (Claude) has exited.
                                let unsent = p.pending_prompt.take().is_some();
                                self.release_card(id, unsent);
                            }
                        } else {
                            p.title = t;
                        }
                    }
                    iced_term::actions::Action::Shutdown => return self.close_pane(id),
                    iced_term::actions::Action::CopyToClipboard(text) => return iced::clipboard::write(text),
                    iced_term::actions::Action::OpenLink(target) => {
                        self.opened.push(format!("{target:?}"));
                        if self.opts.no_open {
                            return Task::none();
                        }
                        if let Err(e) = open_link(&target) {
                            self.notice = Some(e);
                        }
                    }
                    iced_term::actions::Action::Ignore => {}
                }
            }
            Msg::Hook(ev) => {
                // Pane 0 is Codex's shared server, except for "OpenPane": a chat
                // that runs outside gridspace has no pane to open one next to.
                let ev = if (ev.pane == 0 && ev.event != "OpenPane") || ev.event.starts_with("Codex") {
                    let Some(routed) = self.codex.route(ev) else { return Task::none() };
                    // The server may report the same approval through both
                    // the permission hook and the TUI. Alert the user once.
                    if routed.event == "Notification" && self.panes.get(&routed.pane).is_some_and(|p| p.status == Status::NeedsYou) {
                        return Task::none();
                    }
                    routed
                } else {
                    ev
                };
                self.hook_events += 1;
                match ev.event.as_str() {
                    "OpenPane" => return self.open_pane_for(&ev),
                    "ClosePane" => return self.close_pane(ev.pane),
                    _ => {}
                }
                if ev.event == "Status" {
                    // Status line: counters only (no status, board or toast change).
                    self.plan.update(&ev);
                    if let Some(p) = self.panes.get_mut(&ev.pane) {
                        p.apply_hook(&ev);
                    }
                    return Task::none();
                }
                let looking = self.window_focused;
                let active = self.active;
                let focused = self.ws(active).and_then(|w| w.focused_id());
                let Some(p) = self.panes.get_mut(&ev.pane) else { return Task::none() };
                // A Codex event on a Claude chat changes neither pane nor card.
                let Some((attention, card_changed)) = self.board.apply_hook(p, &ev) else { return Task::none() };
                let mut tasks = Vec::new();
                let mut toast = false;
                if attention {
                    if looking && p.workspace == active && focused == Some(p.id) {
                        p.seen = true;
                    } else if !looking {
                        toast = self.config.toasts;
                        if self.config.flash_taskbar {
                            tasks.push(window::latest().and_then(|w| {
                                window::request_user_attention(w, Some(window::UserAttention::Informational))
                            }));
                        }
                    }
                    toast |= self.opts.quiet_toasts;
                }
                if ev.event == "SessionStart" && p.pending_prompt.is_some() {
                    tasks.push(after(PROMPT_DELAY_MS, Msg::TypePrompt(p.id)));
                }
                let pane = p.id;
                if card_changed {
                    self.save_board();
                }
                if toast {
                    self.toast(pane);
                }
                return Task::batch(tasks);
            }
            Msg::ToastClicked(pane) => {
                let front = window::latest().and_then(|w| Task::batch([window::minimize(w, false), window::gain_focus(w)]));
                // Keys from team_view::QUESTION_KEY up are question toasts.
                let go = match team_view::question_index(pane) {
                    Some(i) => self.open_question_toast(i),
                    None => self.focus_pane(pane),
                };
                return Task::batch([front, go]);
            }
            Msg::TypePrompt(pane) => {
                let Some(p) = self.panes.get_mut(&pane) else { return Task::none() };
                let Some(prompt) = p.pending_prompt.take() else { return Task::none() };
                p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(prompt_keys(&prompt))));
                return after(ENTER_DELAY_MS, Msg::SubmitPrompt(pane));
            }
            Msg::SubmitPrompt(pane) => {
                if let Some(p) = self.panes.get_mut(&pane) {
                    p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(b"\r".to_vec())));
                }
            }
            Msg::Draft(action) => self.draft.perform(action),
            Msg::AddCard { run } => {
                let text = self.draft.text();
                let Some(folder) = self.ws(self.active).map(|w| w.folder.clone()) else { return Task::none() };
                if text.trim().is_empty() {
                    return Task::none();
                }
                let id = self.board.add(&folder, &text);
                self.draft = text_editor::Content::new();
                self.save_board();
                if run {
                    return self.run_card(id);
                }
            }
            Msg::RunCard(id) => return self.run_card(id),
            Msg::OpenCard(id) => {
                if let Some(pane) = self.board.get(id).and_then(|c| c.pane) {
                    return self.focus_pane(pane);
                }
            }
            Msg::ResumeCard(id) => return self.resume_card(id),
            Msg::MoveCard(id, lane) => {
                if lane == Lane::Todo {
                    self.cancel_pending(id);
                }
                if let Some(c) = self.board.get_mut(id) {
                    c.lane = lane;
                    if lane == Lane::Todo {
                        // Back in the queue: its old pane no longer moves it.
                        c.pane = None;
                    }
                }
                self.save_board();
            }
            Msg::DeleteCard(id) => {
                self.cancel_pending(id);
                self.board.remove(id);
                if self.editing.as_ref().is_some_and(|(e, _)| *e == id) {
                    self.editing = None;
                }
                self.save_board();
            }
            Msg::ClearDone => {
                if let Some(folder) = self.ws(self.active).map(|w| w.folder.clone()) {
                    self.board.cards.retain(|c| !(c.folder == folder && c.lane == Lane::Done));
                    self.save_board();
                }
            }
            Msg::EditCard(id) => {
                if let Some(c) = self.board.get(id) {
                    self.editing = Some((id, text_editor::Content::with_text(&c.text)));
                }
            }
            Msg::Edit(action) => {
                if let Some((_, content)) = self.editing.as_mut() {
                    content.perform(action);
                }
            }
            Msg::SaveEdit => {
                if let Some((id, content)) = self.editing.take() {
                    let text = content.text();
                    if let (false, Some(c)) = (text.trim().is_empty(), self.board.get_mut(id)) {
                        c.text = text.trim().to_string();
                        self.save_board();
                    }
                }
            }
            Msg::CancelEdit => self.editing = None,
            Msg::PaneClicked(handle) => {
                let ws_id = self.active;
                let mut clicked = None;
                if let Some(ws) = self.ws_mut(ws_id) {
                    ws.focus = Some(handle);
                    clicked = ws.focused_id();
                }
                // The pane grid reports every click in a pane, the find box in
                // its title bar included: pulling the keys back to the terminal
                // here would take them from the box. The terminal takes focus
                // by itself when its own area is clicked.
                if clicked.is_some() && self.find.as_ref().map(|f| f.pane) == clicked {
                    if let Some(p) = clicked.and_then(|id| self.panes.get_mut(&id)) {
                        p.seen = true;
                    }
                    return Task::none();
                }
                return self.focus_task(ws_id);
            }
            Msg::PaneResized(pane_grid::ResizeEvent { split, ratio }) => {
                if let Some(g) = self.ws_mut(self.active).and_then(|w| w.grid.as_mut()) {
                    g.resize(split, ratio);
                }
            }
            Msg::PaneDragged(pane_grid::DragEvent::Dropped { pane, target }) => {
                if let Some(g) = self.ws_mut(self.active).and_then(|w| w.grid.as_mut()) {
                    g.drop(pane, target);
                }
            }
            Msg::PaneDragged(_) => {}
            Msg::NewPane => {
                let launch = self.auto_command(self.active);
                return self.add_pane(launch);
            }
            Msg::ClosePane(id) => return self.close_pane(id),
            Msg::SplitPane(id, axis) => {
                let launch = self.auto_command(self.active);
                let Some(new_id) = self.spawn_pane(self.active, launch) else { return Task::none() };
                if let Some(ws) = self.ws_mut(self.active) {
                    if let (Some(h), Some(g)) = (ws.handle_of(id), ws.grid.as_mut()) {
                        if g.maximized().is_some() {
                            g.restore();
                        }
                        if let Some((nh, _)) = g.split(axis, h, PaneRef { id: new_id }) {
                            ws.focus = Some(nh);
                        }
                    }
                }
                return self.focus_task(self.active);
            }
            Msg::ToggleMaximize(id) => {
                if let Some(ws) = self.ws_mut(self.active) {
                    if let (Some(h), Some(g)) = (ws.handle_of(id), ws.grid.as_mut()) {
                        if g.maximized().is_some() {
                            g.restore();
                        } else {
                            g.maximize(h);
                        }
                        ws.focus = Some(h);
                    }
                }
                return self.focus_task(self.active);
            }
            Msg::Tidy => {
                let ws_id = self.active;
                let mut ids = self.ws(ws_id).map(|w| w.pane_ids()).unwrap_or_default();
                ids.sort_by_key(|id| self.panes.get(id).map(|p| p.number).unwrap_or(usize::MAX));
                if let Some(ws) = self.ws_mut(ws_id) {
                    ws.tidy(&ids);
                }
                return self.focus_task(ws_id);
            }
            Msg::Launch(name) => return self.launch(&name),
            Msg::SetAutoLaunch(choice) => {
                if let Some(ws) = self.ws_mut(self.active) {
                    ws.auto_launch = choice.0;
                }
                self.save_config();
            }
            Msg::SelectWorkspace(id) => {
                self.active = id;
                self.find_follow();
                return self.start_workspace(id);
            }
            Msg::AddWorkspace => {
                let start = self.ws(self.active).map(|w| w.folder.clone());
                return Task::perform(
                    async move {
                        let mut dialog = rfd::AsyncFileDialog::new().set_title("Folder for the new workspace");
                        if let Some(dir) = start {
                            dialog = dialog.set_directory(dir);
                        }
                        dialog.pick_folder().await.map(|h| h.path().to_path_buf())
                    },
                    Msg::FolderPicked,
                );
            }
            Msg::FolderPicked(Some(folder)) => {
                let name = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| folder.display().to_string());
                let id = self.alloc_id();
                let auto_launch = self.ws(self.active).map(|w| w.auto_launch.clone()).unwrap_or_default();
                self.workspaces.push(Workspace {
                    id,
                    name,
                    folder,
                    auto_launch,
                    initial_panes: 1,
                    grid: None,
                    focus: None,
                    started: false,
                });
                self.active = id;
                self.find_follow();
                self.save_config();
                return self.start_workspace(id);
            }
            Msg::FolderPicked(None) => {}
            Msg::CloseWorkspace(id) => {
                if self.workspaces.len() <= 1 {
                    return Task::none();
                }
                let doomed: Vec<u64> = self.panes.values().filter(|p| p.workspace == id).map(|p| p.id).collect();
                for p in doomed {
                    if let Some(pane) = self.panes.remove(&p) {
                        self.codex.forget(p);
                        self.release_card(p, pane.pending_prompt.is_some());
                    }
                }
                self.workspaces.retain(|w| w.id != id);
                if self.active == id {
                    self.active = self.workspaces[0].id;
                }
                self.find_follow();
                self.save_config();
                return self.start_workspace(self.active);
            }
            Msg::ToggleInbox => self.inbox_open = !self.inbox_open,
            Msg::OpenFromInbox(pane_id) => return self.focus_pane(pane_id),
            Msg::Shortcut(s) => return self.shortcut(s),
            Msg::WindowFocus(f) => {
                self.window_focused = f;
                if f && !self.opts.quiet_toasts {
                    if let Some(t) = self.toaster.as_mut() {
                        t.clear();
                    }
                }
                if f {
                    let ws = self.active;
                    if let Some(id) = self.ws(ws).and_then(|w| w.focused_id()) {
                        if let Some(p) = self.panes.get_mut(&id) {
                            p.seen = true;
                        }
                    }
                }
            }
            Msg::WindowResized(size) => self.window_size = size,
            Msg::OpenConfig => {
                if let Err(e) = open::that(&self.config_path) {
                    self.notice = Some(format!("could not open {}: {e}", self.config_path.display()));
                }
            }
            Msg::ReloadConfig => {
                let (c, warning) = Config::load_or_create(&self.config_path);
                self.config.presets = c.presets;
                self.config.flash_taskbar = c.flash_taskbar;
                self.config.toasts = c.toasts;
                self.config.sidebar_folded = c.sidebar_folded;
                self.apply_agent_settings(c.remote_control, c.team_dir.clone());
                self.config.theme = c.theme.clone();
                self.apply_theme(&c.theme);
                self.notice = warning;
                self.set_font_size(c.font_size);
                if self.settings.is_some() {
                    self.settings = Some(self.settings_draft());
                }
            }
            Msg::ShowView(v) => {
                if v == MainView::Settings && self.settings.is_none() {
                    self.settings = Some(self.settings_draft());
                }
                self.view = v;
                if v == MainView::Panes {
                    return self.focus_task(self.active);
                }
                if v == MainView::Team {
                    return self.team_poll();
                }
            }
            Msg::Team(m) => return self.team_msg(m),
            Msg::TeamTick => return self.team_poll(),
            Msg::TeamLoaded(p) => return self.team_loaded(p),
            Msg::Settings(m) => return self.settings_msg(m),
            Msg::DismissNotice => self.notice = None,
            Msg::Tick => {}
            Msg::RunExec => {
                for (n, text) in self.opts.exec.clone() {
                    if let Some(id) = self.nth_pane(n) {
                        let p = self.panes.get_mut(&id).unwrap();
                        let text = text.replace("{shift-enter}", shift_enter_keys(p.status));
                        p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(
                            text.into_bytes(),
                        )));
                    }
                }
                // Enter separately: a TUI can take one burst as a paste.
                return after(500, Msg::ExecEnter);
            }
            Msg::ExecEnter => {
                for (n, _) in self.opts.exec.clone() {
                    if let Some(id) = self.nth_pane(n) {
                        let p = self.panes.get_mut(&id).unwrap();
                        p.typed(b"\r");
                        p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(
                            b"\r".to_vec(),
                        )));
                    }
                }
            }
            Msg::FindInput(q) => self.find_input(q),
            Msg::FindStep(step) => self.find_step(step),
            Msg::FindButton(step) => {
                self.find_step(step);
                return iced::widget::operation::focus(find_input_id());
            }
            Msg::FindClose => return self.close_find(),
            Msg::FindTest => {
                let Some(q) = self.opts.find.clone() else { return Task::none() };
                let Some(pane) = self.nth_pane(0) else { return Task::none() };
                let open = self.focus_pane(pane);
                let find = self.open_find();
                self.find_input(q);
                self.find_step(FindStep::Older);
                // Then ask whether the keys went to the find box.
                let check = iced::widget::operation::is_focused(find_input_id()).map(Msg::FindFocused);
                return open.chain(find).chain(check);
            }
            Msg::FindFocused(f) => self.find_box_focused = Some(f),
            Msg::FileDropped(path) => {
                // iced does not say where a file was dropped: ask Windows where
                // the pointer is, in the window's client area.
                let width = self.window_size.width;
                return window::latest()
                    .and_then(|id| window::run(id, pointer_in_client))
                    .map(move |px| {
                        let at = px.map(|(x, y, client_w)| {
                            let k = if client_w > 0.0 { width / client_w } else { 1.0 };
                            iced::Point::new(x * k, y * k)
                        });
                        Msg::Dropped(path.clone(), at)
                    });
            }
            Msg::Dropped(path, at) => return self.drop_file(&path, at),
            Msg::DropTest => {
                let tasks: Vec<Task<Msg>> = self
                    .opts
                    .drops
                    .clone()
                    .into_iter()
                    .map(|(x, y, path)| self.drop_file(&path, Some(iced::Point::new(x, y))))
                    .collect();
                return Task::batch(tasks);
            }
            Msg::SetFontSize(FontChoice(size)) => self.set_font_size(size as f32),
            Msg::WheelTest => {
                for (n, lines) in self.opts.wheel.clone() {
                    if let Some(id) = self.nth_pane(n) {
                        let p = self.panes.get_mut(&id).unwrap();
                        // Top-left cell: in Claude's fullscreen mode that is the chat.
                        p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Wheel(
                            lines,
                            iced_term::AlacrittyPoint::default(),
                            iced::keyboard::Modifiers::empty(),
                        )));
                    }
                }
            }
            Msg::ClickTest => {
                for (n, text) in self.opts.clicks.clone() {
                    let Some(id) = self.nth_pane(n) else { continue };
                    let action = self.panes.get_mut(&id).and_then(|p| p.term.click_text(&text));
                    match action {
                        Some(iced_term::actions::Action::OpenLink(target)) => {
                            self.opened.push(format!("{target:?}"));
                            if !self.opts.no_open {
                                if let Err(e) = open_link(&target) {
                                    self.notice = Some(e);
                                }
                            }
                        }
                        other => self.opened.push(format!("click {text:?}: {other:?}")),
                    }
                }
            }
            Msg::ChurnTest(left) => {
                if left == 0 {
                    return Task::none();
                }
                // Odd steps close the oldest pane, even steps open one: with one
                // pane at the start the workspace is left empty every other step.
                let ws = self.active;
                let step = if left % 2 == 1 {
                    match self.panes.values().filter(|p| p.workspace == ws).map(|p| p.id).min() {
                        Some(id) => {
                            self.churned += 1;
                            let t = self.close_pane(id);
                            std::thread::sleep(Duration::from_millis(self.opts.close_stall_ms));
                            t
                        }
                        None => Task::none(),
                    }
                } else {
                    self.add_pane_to(ws, None).1
                };
                return Task::batch([step, after(700, Msg::ChurnTest(left - 1))]);
            }
            Msg::TakeShot => return window::latest().and_then(window::screenshot).map(Msg::Shot),
            Msg::Shot(shot) => {
                if let Some(path) = &self.opts.shot {
                    if let Err(e) = save_png(path, &shot) {
                        eprintln!("gridspace: screenshot failed: {e}");
                    }
                }
                if let Some(path) = &self.opts.dump {
                    let _ = std::fs::write(path, self.dump());
                }
                if self.opts.quiet_toasts {
                    if let Some(t) = self.toaster.as_mut() {
                        t.clear();
                    }
                }
                return iced::exit();
            }
        }
        Task::none()
    }

    /// Summed cost of the open panes' Claude sessions; None before any.
    fn total_cost(&self) -> Option<f64> {
        let costs: Vec<f64> = self.panes.values().filter_map(|p| p.usage.as_ref().map(|u| u.cost_usd)).collect();
        (!costs.is_empty()).then(|| costs.iter().sum())
    }

    /// Pane `n` (0-based, by pane number) of the first workspace.
    fn nth_pane(&self, n: usize) -> Option<u64> {
        let ws = self.workspaces.first()?.id;
        let mut v: Vec<&Pane> = self.panes.values().filter(|p| p.workspace == ws).collect();
        v.sort_by_key(|p| p.number);
        v.get(n).map(|p| p.id)
    }

    fn dump(&self) -> String {
        // The title and badge count both; the dump shows them apart.
        let mut out = format!(
            "hook events received: {}\ninbox: {} questions: {}\nwindow title: {}\n",
            self.hook_events,
            self.inbox().len(),
            self.team.snap.questions.len(),
            self.title()
        );
        if let Some(t) = &self.toaster {
            out.push_str(&format!("toasts sent: {} | in notification list: {}\n", t.sent, t.in_history()));
        }
        out.push_str(&format!("view: {:?} | unsaved settings: {}\n", self.view, self.settings.is_some()));
        out.push_str(&format!(
            "look: theme {} | terminal background {} | sidebar {} {}px | text size {}\n",
            theme::current().name,
            theme::current().term.background,
            if self.config.sidebar_folded { "folded" } else { "open" },
            self.sidebar_w(),
            self.config.font_size
        ));
        out.push_str(&format!("handover panes opened: {} | panes open: {}\n", self.handovers, self.panes.len()));
        out.push_str(&format!(
            "wheel: {} lines per notch | setting {} | Windows {}\n",
            iced_term::wheel_lines(),
            self.config.scroll_lines,
            system_wheel_lines()
        ));
        for o in &self.opened {
            out.push_str(&format!("opened: {o}\n"));
        }
        if self.opts.churn > 0 || self.opts.close_at.is_some() {
            out.push_str(&format!("churn: {} panes closed\n", self.churned));
        }
        for (n, text) in &self.dropped {
            out.push_str(&format!("dropped: pane {n} <- {text}\n"));
        }
        if self.plan.label().is_some() {
            let pct = |l: Option<workspace::Limit>| l.map(|l| format!("{:.0}%", l.pct)).unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "plan: 5h {} | week {} | top bar: {} | tooltip: {}\n",
                pct(self.plan.five_hour),
                pct(self.plan.seven_day),
                self.plan.label().unwrap_or_default(),
                self.plan.tooltip(unix_now())
            ));
        }
        let mut used: Vec<&Pane> = self.panes.values().filter(|p| p.usage.is_some()).collect();
        used.sort_by_key(|p| (p.workspace, p.number));
        for p in used {
            let u = p.usage.as_ref().unwrap();
            let ctx = u.context_pct.map(|c| format!("{c:.0}%")).unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "usage: pane {} | cost ${:.4} | in {} | out {} | ctx {ctx} | title bar: {}\n",
                p.number,
                u.cost_usd,
                u.input_tokens,
                u.output_tokens,
                u.label()
            ));
        }
        if let Some(total) = self.total_cost() {
            out.push_str(&format!("total cost: {}\n", workspace::money(total)));
        }
        match &self.find {
            None => out.push_str("find: closed\n"),
            Some(f) => {
                let result = f.result.map(|(i, n)| format!("{i} / {n}")).unwrap_or_else(|| "no match".into());
                let pane = self.panes.get(&f.pane);
                let selected = pane.and_then(|p| p.term.selection_text()).unwrap_or_default();
                let number = pane.map(|p| p.number.to_string()).unwrap_or_else(|| "-".into());
                out.push_str(&format!(
                    "find: {result} | selected: {selected} | query: {:?} | pane: {number} | box focused: {:?}\n",
                    f.query, self.find_box_focused
                ));
            }
        }
        for w in &self.workspaces {
            out.push_str(&format!(
                "workspace: {} | {} | new panes: {:?} | panes at start: {}\n",
                w.name,
                w.folder.display(),
                w.auto_launch,
                w.initial_panes
            ));
        }
        for p in &self.config.presets {
            out.push_str(&format!("preset: {} = {}\n", p.name, p.command));
        }
        for c in &self.board.cards {
            let pane = c.pane.and_then(|id| self.panes.get(&id)).map(|p| p.number.to_string()).unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "card {} | lane: {} | pane: {} | session: {} | command: {:?} | text: {:?}\n",
                c.id,
                c.lane.label(),
                pane,
                if c.session.is_some() { "yes" } else { "no" },
                c.command,
                c.text
            ));
        }
        let mut v: Vec<&Pane> = self.panes.values().collect();
        v.sort_by_key(|p| (p.workspace, p.number));
        for p in v {
            out.push_str(&format!(
                "===== pane {} | status: {} | title: {} | tool: {:?} | prompt: {:?} | message: {:?}\n",
                p.number,
                p.status.label(),
                p.display_title(),
                p.tool,
                p.last_prompt,
                p.message
            ));
            let (title, body) = self.toast_text(p);
            out.push_str(&format!("toast: pane {} | {title} | {body:?}\n", p.number));
            out.push_str(&format!("trail: pane {} | {}\n", p.number, p.trail_line()));
            let m = p.term.mode();
            out.push_str(&format!(
                "mode: pane {} | alt screen: {} | mouse: {} | sgr: {}\n",
                p.number,
                m.contains(iced_term::TermMode::ALT_SCREEN),
                m.intersects(iced_term::TermMode::MOUSE_MODE),
                m.contains(iced_term::TermMode::SGR_MOUSE)
            ));
            for line in p.term.text() {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out.push_str(&self.team_dump());
        out
    }

    fn shortcut(&mut self, s: Shortcut) -> Task<Msg> {
        let focused = self.ws(self.active).and_then(|w| w.focused_id());
        match s {
            Shortcut::NewPane => self.update(Msg::NewPane),
            Shortcut::ClosePane => focused.map(|id| self.close_pane(id)).unwrap_or_else(Task::none),
            Shortcut::Maximize => focused.map(|id| self.update(Msg::ToggleMaximize(id))).unwrap_or_else(Task::none),
            Shortcut::Focus(dir) => {
                let ws_id = self.active;
                if let Some(ws) = self.ws_mut(ws_id) {
                    if let (Some(h), Some(g)) = (ws.focus, ws.grid.as_ref()) {
                        if let Some(next) = g.adjacent(h, dir) {
                            ws.focus = Some(next);
                        }
                    }
                }
                self.focus_task(ws_id)
            }
            Shortcut::NextWorkspace | Shortcut::PrevWorkspace => {
                let n = self.workspaces.len();
                let i = self.workspaces.iter().position(|w| w.id == self.active).unwrap_or(0);
                let j = if matches!(s, Shortcut::NextWorkspace) { (i + 1) % n } else { (i + n - 1) % n };
                let id = self.workspaces[j].id;
                self.update(Msg::SelectWorkspace(id))
            }
            Shortcut::FontBigger => {
                self.set_font_size(self.config.font_size + 1.0);
                Task::none()
            }
            Shortcut::FontSmaller => {
                self.set_font_size(self.config.font_size - 1.0);
                Task::none()
            }
            Shortcut::FontReset => {
                self.set_font_size(14.0);
                Task::none()
            }
            Shortcut::ToggleInbox => {
                self.inbox_open = !self.inbox_open;
                Task::none()
            }
            Shortcut::ToggleBoard => {
                let v = if self.view == MainView::Board { MainView::Panes } else { MainView::Board };
                self.update(Msg::ShowView(v))
            }
            Shortcut::ToggleSidebar => {
                self.config.sidebar_folded = !self.config.sidebar_folded;
                self.save_config();
                Task::none()
            }
            Shortcut::Find => self.open_find(),
            Shortcut::FindOlder => {
                self.find_step(FindStep::Older);
                Task::none()
            }
            Shortcut::FindNewer => {
                self.find_step(FindStep::Newer);
                Task::none()
            }
            Shortcut::Escape if self.view == MainView::Panes => self.close_find(),
            Shortcut::Escape => Task::none(),
            Shortcut::NewLine if self.view == MainView::Panes => {
                if let Some(p) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    let keys = shift_enter_keys(p.status).as_bytes();
                    p.typed(keys);
                    p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(keys.to_vec())));
                }
                Task::none()
            }
            Shortcut::NewLine => Task::none(),
        }
    }

    // ------------------------------------------------------------ view

    fn view(&self) -> Element<'_, Msg> {
        let main = match (self.view, &self.settings) {
            (MainView::Board, _) => self.view_board(),
            (MainView::Team, _) => self.view_team(),
            (MainView::Settings, Some(d)) => d.view(),
            _ => self.view_grid(),
        };
        let mut body = row![self.view_sidebar(), main].height(Length::Fill);
        if self.inbox_open {
            body = body.push(self.view_inbox());
        }
        let mut page = Column::new().push(self.view_topbar());
        if let Some(n) = &self.notice {
            page = page.push(
                container(
                    row![
                        text(n.clone()).size(13).color(style::attention()).width(Length::Fill),
                        small_button("Dismiss", Msg::DismissNotice),
                    ]
                    .align_y(Alignment::Center),
                )
                .padding([4, 10])
                .style(style::notice),
            );
        }
        page.push(body).into()
    }

    fn view_topbar(&self) -> Element<'_, Msg> {
        let ws = self.ws(self.active);
        let mut presets = row![].spacing(6).align_y(Alignment::Center);
        for p in &self.config.presets {
            presets = presets.push(
                button(text(p.name.clone()).size(13))
                    .padding([5, 12])
                    .style(style::preset_button)
                    .on_press(Msg::Launch(p.name.clone())),
            );
        }
        let mut choices = vec![AutoChoice(String::new())];
        choices.extend(self.config.presets.iter().map(|p| AutoChoice(p.name.clone())));
        let current = ws.map(|w| AutoChoice(w.auto_launch.clone()));
        let waiting = self.waiting();
        let inbox_label = if waiting > 0 { format!("Needs you  {waiting}") } else { "Needs you".into() };
        let todo = ws.map(|w| self.board.lane(&w.folder, Lane::Todo).len()).unwrap_or(0);
        let board_label = if todo > 0 { format!("Board  {todo}") } else { "Board".into() };
        let tab = |label: String, v: MainView| {
            let on = self.view == v;
            button(text(label).size(13))
                .padding([5, 12])
                .style(if on { style::ws_selected } else { style::preset_button })
                .on_press_maybe((!on).then_some(Msg::ShowView(v)))
        };
        let asks = self.team.snap.questions.len();
        let team_label = if asks > 0 { format!("Team  {asks}") } else { "Team".into() };
        let mut view_switch = row![tab("Panes".into(), MainView::Panes), tab(board_label, MainView::Board)].spacing(2);
        if self.team.enabled() {
            view_switch = view_switch.push(tab(team_label, MainView::Team));
        }
        // A dot marks unsaved Settings edits while another view is shown.
        let settings_label = if self.settings.is_some() && self.view != MainView::Settings { "Settings •" } else { "Settings" };
        // Plan limits (with reset times on hover) and the open panes' cost;
        // nothing until a status line has reported.
        let mut usage = row![].spacing(10).align_y(Alignment::Center);
        if let Some(label) = self.plan.label() {
            let color = if self.plan.hot() { style::attention() } else { style::muted() };
            usage = usage.push(
                tooltip(
                    text(label).size(12).color(color),
                    container(text(self.plan.tooltip(unix_now())).size(12)).padding([4, 8]).style(style::tooltip),
                    tooltip::Position::Bottom,
                )
                .gap(6),
            );
        }
        if let Some(total) = self.total_cost() {
            usage = usage.push(text(workspace::money(total)).size(12).color(style::muted()));
        }
        // Terminal text size: − / a size list / +.
        let size = FontChoice(self.config.font_size.round() as u16);
        let mut sizes: Vec<FontChoice> = FONT_SIZES.iter().map(|&s| FontChoice(s)).collect();
        if !sizes.contains(&size) {
            sizes.push(size);
            sizes.sort_by_key(|c| c.0);
        }
        let text_size = tooltip(
            row![
                text("Text").size(12).color(style::muted()),
                small_icon("−", Msg::Shortcut(Shortcut::FontSmaller)),
                pick_list(sizes, Some(size), Msg::SetFontSize).text_size(13).padding([4, 6]),
                small_icon("+", Msg::Shortcut(Shortcut::FontBigger)),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            container(text("Terminal text size (Ctrl+= / Ctrl+- / Ctrl+0)").size(12)).padding([4, 8]).style(style::tooltip),
            tooltip::Position::Bottom,
        )
        .gap(6);

        container(
            row![
                view_switch,
                space().width(8),
                text("Launch").size(12).color(style::muted()),
                presets,
                space().width(Length::Fill),
                small_button("+ Pane", Msg::NewPane),
                small_button("Tidy", Msg::Tidy),
                text_size,
                text("New panes start").size(12).color(style::muted()),
                pick_list(choices, current, Msg::SetAutoLaunch).text_size(13).padding([4, 8]),
                usage,
                button(text(inbox_label).size(13))
                    .padding([5, 12])
                    .style(if waiting > 0 { style::attention_button } else { style::preset_button })
                    .on_press(Msg::ToggleInbox),
                tab(settings_label.into(), MainView::Settings),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .height(TOPBAR_H)
        .padding([6, 10])
        .align_y(Alignment::Center)
        .style(style::topbar)
        .into()
    }

    /// The most urgent status among a workspace's panes, and how many panes
    /// have each of needs you / done / working.
    fn ws_counts(&self, ws: u64) -> Vec<(Status, usize)> {
        [Status::NeedsYou, Status::Done, Status::Working]
            .into_iter()
            .map(|s| (s, self.panes.values().filter(|p| p.workspace == ws && p.status == s).count()))
            .filter(|(_, n)| *n > 0)
            .collect()
    }

    fn view_sidebar(&self) -> Element<'_, Msg> {
        if self.config.sidebar_folded {
            return self.view_sidebar_folded();
        }
        let fold = tip(small_icon("«", Msg::Shortcut(Shortcut::ToggleSidebar)), "Fold the sidebar (Ctrl+Shift+E)");
        let mut list = column![row![text("WORKSPACES").size(11).color(style::muted()), space().width(Length::Fill), fold]
            .align_y(Alignment::Center)]
        .spacing(4);
        for w in &self.workspaces {
            let selected = w.id == self.active;
            let mut counts = row![].spacing(5).align_y(Alignment::Center);
            for (status, n) in self.ws_counts(w.id) {
                counts = counts.push(dot(style::status_color(status))).push(text(n).size(11));
            }
            let panes = self.panes.values().filter(|p| p.workspace == w.id).count();
            let entry = column![
                row![
                    text(w.name.clone()).size(13).width(Length::Fill).wrapping(text::Wrapping::None),
                    if self.workspaces.len() > 1 {
                        Element::from(
                            button(text("×").size(12)).padding([0, 5]).style(style::ghost_button).on_press(Msg::CloseWorkspace(w.id)),
                        )
                    } else {
                        space().into()
                    },
                ]
                .align_y(Alignment::Center),
                row![
                    text(if w.started { format!("{panes} panes") } else { "not opened".into() }).size(11).color(style::muted()),
                    space().width(Length::Fill),
                    counts,
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(1);
            let entry = button(entry)
                .width(Length::Fill)
                .padding([5, 7])
                .style(if selected { style::ws_selected } else { style::ws_button })
                .on_press(Msg::SelectWorkspace(w.id));
            // The folder is on hover: the sidebar is narrow.
            list = list.push(tip(entry, &w.folder.display().to_string()));
        }
        list = list.push(small_button("+ Workspace", Msg::AddWorkspace));
        container(scrollable(list).height(Length::Fill))
            .width(SIDEBAR_W)
            .height(Length::Fill)
            .padding(8)
            .style(style::sidebar)
            .into()
    }

    /// Folded: one square per workspace with its initial and its most urgent
    /// status; the name, folder and counts on hover.
    fn view_sidebar_folded(&self) -> Element<'_, Msg> {
        let unfold = tip(small_icon("»", Msg::Shortcut(Shortcut::ToggleSidebar)), "Show the workspaces (Ctrl+Shift+E)");
        let mut list = column![unfold].spacing(4).align_x(Alignment::Center);
        for w in &self.workspaces {
            let selected = w.id == self.active;
            let initial: String = w.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
            let counts = self.ws_counts(w.id);
            let mark: Element<'_, Msg> = match counts.first() {
                Some((status, _)) => dot(style::status_color(*status)),
                None => space().height(9).into(),
            };
            let entry = button(column![text(initial).size(14), mark].spacing(2).width(Length::Fill).align_x(Alignment::Center))
                .width(34)
                .padding([4, 0])
                .style(if selected { style::ws_selected } else { style::ws_button })
                .on_press(Msg::SelectWorkspace(w.id));
            let mut hover = format!("{}\n{}", w.name, w.folder.display());
            for (status, n) in &counts {
                hover.push_str(&format!("\n{n} {}", status.label()));
            }
            list = list.push(tip(entry, &hover));
        }
        list = list.push(tip(small_icon("+", Msg::AddWorkspace), "Add a workspace"));
        container(scrollable(list).height(Length::Fill))
            .width(SIDEBAR_FOLDED_W)
            .height(Length::Fill)
            .padding([8, 4])
            .style(style::sidebar)
            .into()
    }

    fn view_grid(&self) -> Element<'_, Msg> {
        let Some(ws) = self.ws(self.active) else { return space().into() };
        let Some(grid) = &ws.grid else {
            return container(
                column![
                    text("No panes in this workspace").size(16).color(style::muted()),
                    small_button("+ Pane", Msg::NewPane),
                ]
                .spacing(10)
                .align_x(Alignment::Center),
            )
            .center(Length::Fill)
            .into();
        };
        let focus = ws.focus;
        let total = grid.len();
        PaneGrid::new(grid, move |handle, r, maximized| {
            let focused = focus == Some(handle);
            let p = &self.panes[&r.id];
            let status_text = match (p.status, &p.tool) {
                (Status::Working, Some(tool)) => format!("working · {tool}"),
                (s, _) => s.label().to_string(),
            };
            let mut title = row![
                dot(style::status_color(p.status)),
                text(p.number).size(13).color(if focused { style::text_strong() } else { style::muted() }),
                text(status_text).size(12).color(style::status_color(p.status)),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if let Some(u) = &p.usage {
                // Shrink-sized, so the bar keeps its find-box layout (below).
                title = title.push(text(u.label()).size(11).color(style::muted()).wrapping(text::Wrapping::None));
            }
            let finding = self.find.as_ref().filter(|f| f.pane == r.id);
            if let Some(f) = finding {
                let result = match f.result {
                    Some((i, n)) => format!("{i} / {n}"),
                    None if f.query.is_empty() => String::new(),
                    None => "no match".into(),
                };
                title = title
                    .push(
                        text_input("Find", &f.query)
                            .id(find_input_id())
                            .on_input(Msg::FindInput)
                            .on_submit(Msg::FindStep(FindStep::Older))
                            .width(220)
                            .size(12)
                            // No taller than the bar's buttons: a taller bar
                            // would resize the terminal under the match.
                            .padding([1, 6]),
                    )
                    .push(text(result).size(12).color(style::muted()))
                    .push(
                        row![
                            small_icon("↑", Msg::FindButton(FindStep::Older)),
                            small_icon("↓", Msg::FindButton(FindStep::Newer)),
                            small_icon("×", Msg::FindClose),
                        ]
                        .spacing(2),
                    );
            }
            let display_title =
                container(text(p.display_title()).size(12).color(style::muted()).wrapping(text::Wrapping::None)).clip(true);
            // The pane grid gives a title bar's title events and focus only
            // while it fits beside the controls, or when the controls have a
            // compact form. The find box must get both, so that title does not
            // fill the bar and the compact form is empty (in a narrow pane the
            // hover controls give way to the find box).
            let title = title.push(if finding.is_some() { display_title } else { display_title.width(Length::Fill) });
            let mut controls = row![
                small_icon("Split →", Msg::SplitPane(r.id, Axis::Vertical)),
                small_icon("Split ↓", Msg::SplitPane(r.id, Axis::Horizontal)),
            ]
            .spacing(2);
            if total > 1 {
                controls = controls.push(small_icon(if maximized { "Restore" } else { "Max" }, Msg::ToggleMaximize(r.id)));
            }
            controls = controls.push(small_icon("×", Msg::ClosePane(r.id)));
            let controls = if finding.is_some() {
                pane_grid::Controls::dynamic(controls, space())
            } else {
                pane_grid::Controls::new(controls)
            };
            let title_bar = pane_grid::TitleBar::new(title)
                .controls(controls)
                .padding([3, 8])
                .style(if focused { style::title_focused } else { style::title });
            let id = r.id;
            pane_grid::Content::new(
                container(TerminalView::show(&self.panes[&id].term).map(Msg::Terminal))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(4),
            )
            .title_bar(title_bar)
            .style(match (focused, p.status) {
                (_, Status::NeedsYou) => style::pane_attention,
                (true, _) => style::pane_focused,
                _ => style::pane,
            })
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .spacing(PANE_SPACING)
        .on_click(Msg::PaneClicked)
        .on_drag(Msg::PaneDragged)
        .on_resize(8, Msg::PaneResized)
        .into()
    }

    fn view_inbox(&self) -> Element<'_, Msg> {
        let items = self.inbox();
        let mut list = column![row![
            text("Needs you").size(15),
            space().width(Length::Fill),
            small_button("Close", Msg::ToggleInbox)
        ]
        .align_y(Alignment::Center)]
        .spacing(8);
        let questions = self.team_inbox_rows();
        if items.is_empty() && questions.is_empty() {
            list = list.push(text("Nothing waiting. Panes show up here when Claude needs an answer or finishes.").size(12).color(style::muted()));
        }
        for q in questions {
            list = list.push(q);
        }
        for p in items {
            let ws = self.ws(p.workspace).map(|w| w.name.as_str()).unwrap_or("?");
            let detail = match p.status {
                Status::NeedsYou => p.message.clone().unwrap_or_else(|| "Waiting for you".into()),
                _ => p.last_prompt.as_deref().and_then(prompt_line).map(|t| format!("Finished: {t}")).unwrap_or_else(|| "Finished".into()),
            };
            list = list.push(
                button(
                    column![
                        row![
                            dot(style::status_color(p.status)),
                            text(format!("{ws} · pane {}", p.number)).size(13),
                            space().width(Length::Fill),
                            text(ago(p.changed)).size(11).color(style::muted()),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        text(detail).size(12).color(style::muted()),
                    ]
                    .spacing(3),
                )
                .width(Length::Fill)
                .padding(8)
                .style(style::ws_button)
                .on_press(Msg::OpenFromInbox(p.id)),
            );
        }
        container(scrollable(list).height(Length::Fill))
            .width(INBOX_W)
            .height(Length::Fill)
            .padding(10)
            .style(style::sidebar)
            .into()
    }

    /// Kanban board of the active workspace: To do / In progress / Needs you / Done.
    fn view_board(&self) -> Element<'_, Msg> {
        let Some(ws) = self.ws(self.active) else { return space().into() };
        let mut lanes: Vec<Element<'_, Msg>> = Vec::new();
        for lane in Lane::ALL {
            let cards = self.board.lane(&ws.folder, lane);
            let mut header = row![
                dot(style::lane_color(lane)),
                text(lane.label()).size(14),
                text(cards.len()).size(12).color(style::muted()),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if lane == Lane::Done && !cards.is_empty() {
                header = header.push(space().width(Length::Fill)).push(small_icon("Clear", Msg::ClearDone));
            }
            let mut list = column![header].spacing(8);
            if lane == Lane::Todo {
                list = list.push(
                    text_editor(&self.draft)
                        .placeholder("New task: what should Claude do?")
                        .on_action(Msg::Draft)
                        .key_binding(|kp| {
                            if kp.modifiers.control() && matches!(kp.key, Key::Named(Named::Enter)) {
                                Some(text_editor::Binding::Custom(Msg::AddCard { run: kp.modifiers.shift() }))
                            } else {
                                text_editor::Binding::from_key_press(kp)
                            }
                        })
                        .size(13)
                        .height(90),
                );
                list = list.push(
                    row![
                        small_button("Add", Msg::AddCard { run: false }),
                        small_button("Add + Run", Msg::AddCard { run: true }),
                        text("Ctrl+Enter adds, Ctrl+Shift+Enter runs").size(11).color(style::muted()),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            } else if cards.is_empty() {
                let hint = match lane {
                    Lane::InProgress => "Run a card: Claude gets its text as the first prompt.",
                    Lane::NeedsYou => "Cards wait here when Claude asks you something.",
                    _ => "Cards land here when Claude finishes.",
                };
                list = list.push(text(hint).size(12).color(style::muted()));
            }
            for c in cards {
                list = list.push(self.view_card(c));
            }
            lanes.push(
                container(scrollable(list).height(Length::Fill))
                    .width(Length::FillPortion(1))
                    .height(Length::Fill)
                    .padding(10)
                    .style(style::sidebar)
                    .into(),
            );
        }
        container(Row::with_children(lanes).spacing(6))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(6)
            .into()
    }

    fn view_card<'a>(&'a self, c: &'a Card) -> Element<'a, Msg> {
        if let Some((id, content)) = &self.editing {
            if *id == c.id {
                return container(
                    column![
                        text_editor(content).on_action(Msg::Edit).size(13).height(140),
                        row![small_button("Save", Msg::SaveEdit), small_button("Cancel", Msg::CancelEdit)].spacing(6),
                    ]
                    .spacing(6),
                )
                .padding(8)
                .width(Length::Fill)
                .style(style::card)
                .into();
            }
        }
        let mut body = column![text(c.title().to_string()).size(13)].spacing(4);
        let details = c.details(240);
        if !details.is_empty() {
            body = body.push(text(details).size(11).color(style::muted()));
        }
        let pane = c.pane.and_then(|id| self.panes.get(&id));
        if let Some(p) = pane {
            let state = if p.pending_prompt.is_some() {
                "starting Claude".to_string()
            } else {
                match (p.status, &p.tool) {
                    (Status::Working, Some(tool)) => format!("working · {tool}"),
                    (s, _) => s.label().to_string(),
                }
            };
            body = body.push(
                row![dot(style::status_color(p.status)), text(format!("pane {} · {state}", p.number)).size(11).color(style::muted())]
                    .spacing(6)
                    .align_y(Alignment::Center),
            );
        } else if c.lane != Lane::Todo && c.session.is_some() {
            body = body.push(text("pane closed · Resume reopens the session").size(11).color(style::muted()));
        }

        let mut buttons = row![].spacing(2).align_y(Alignment::Center);
        if let Some(l) = c.lane.left() {
            buttons = buttons.push(small_icon("←", Msg::MoveCard(c.id, l)));
        }
        if c.lane == Lane::Todo {
            buttons = buttons.push(small_icon("Run", Msg::RunCard(c.id))).push(small_icon("Edit", Msg::EditCard(c.id)));
        } else if c.pane.is_some() {
            buttons = buttons.push(small_icon("Open", Msg::OpenCard(c.id)));
        } else if c.session.is_some() {
            buttons = buttons.push(small_icon("Resume", Msg::ResumeCard(c.id)));
        }
        buttons = buttons.push(space().width(Length::Fill)).push(small_icon("×", Msg::DeleteCard(c.id)));
        if let Some(r) = c.lane.right() {
            buttons = buttons.push(small_icon("→", Msg::MoveCard(c.id, r)));
        }
        container(body.push(buttons))
            .padding(8)
            .width(Length::Fill)
            .style(match c.lane {
                Lane::NeedsYou => style::card_attention,
                _ => style::card,
            })
            .into()
    }

    // ------------------------------------------------------------ subscriptions

    fn subscription(&self) -> Subscription<Msg> {
        let mut subs: Vec<Subscription<Msg>> = self.panes.values().map(|p| p.term.subscription().map(Msg::Terminal)).collect();
        if self.hooks.as_ref().is_some_and(|h| h.hook_exe.is_some()) {
            subs.push(hooks::subscription(self.pipe.clone()).map(Msg::Hook));
        }
        subs.push(iced::event::listen_with(global_event));
        if self.toaster.is_some() {
            subs.push(Subscription::run(notify::clicks).map(Msg::ToastClicked));
        }
        if self.inbox_open {
            subs.push(iced::time::every(Duration::from_secs(30)).map(|_| Msg::Tick));
        }
        if self.team.enabled() {
            let team_every = if self.view == MainView::Team { 2 } else { 5 };
            subs.push(iced::time::every(Duration::from_secs(team_every)).map(|_| Msg::TeamTick));
        }
        Subscription::batch(subs)
    }
}

/// Window focus/size and the app's keyboard shortcuts. The terminal passes
/// these keys through (see `app_key_bindings`).
fn global_event(event: iced::Event, status: iced::event::Status, _window: window::Id) -> Option<Msg> {
    match event {
        iced::Event::Window(window::Event::Focused) => Some(Msg::WindowFocus(true)),
        iced::Event::Window(window::Event::Unfocused) => Some(Msg::WindowFocus(false)),
        iced::Event::Window(window::Event::Resized(size)) => Some(Msg::WindowResized(size)),
        iced::Event::Window(window::Event::FileDropped(path)) => Some(Msg::FileDropped(path)),
        iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match shortcut_for(&key, modifiers) {
            // A text box (the find box, a card editor) took Shift+Enter itself.
            Some(Shortcut::NewLine) if status == iced::event::Status::Captured => None,
            s => s.map(Msg::Shortcut),
        },
        _ => None,
    }
}

fn shortcut_for(key: &Key, m: Modifiers) -> Option<Shortcut> {
    use pane_grid::Direction;
    let ctrl_shift = m.control() && m.shift() && !m.alt();
    let ctrl_only = m.control() && !m.shift() && !m.alt();
    let alt_only = m.alt() && !m.control() && !m.shift();
    match key {
        Key::Character(c) => {
            let c = c.to_lowercase();
            match c.as_str() {
                "t" if ctrl_shift => Some(Shortcut::NewPane),
                "w" if ctrl_shift => Some(Shortcut::ClosePane),
                "m" if ctrl_shift => Some(Shortcut::Maximize),
                "i" if ctrl_shift => Some(Shortcut::ToggleInbox),
                "b" if ctrl_shift => Some(Shortcut::ToggleBoard),
                "e" if ctrl_shift => Some(Shortcut::ToggleSidebar),
                "=" if ctrl_only => Some(Shortcut::FontBigger),
                "+" if ctrl_shift => Some(Shortcut::FontBigger),
                "-" if ctrl_only => Some(Shortcut::FontSmaller),
                "0" if ctrl_only => Some(Shortcut::FontReset),
                "f" if ctrl_only || ctrl_shift => Some(Shortcut::Find),
                _ => None,
            }
        }
        Key::Named(Named::F3) if m.is_empty() => Some(Shortcut::FindOlder),
        Key::Named(Named::F3) if m == Modifiers::SHIFT => Some(Shortcut::FindNewer),
        Key::Named(Named::Escape) if m.is_empty() => Some(Shortcut::Escape),
        Key::Named(Named::Enter) if m == Modifiers::SHIFT => Some(Shortcut::NewLine),
        Key::Named(Named::ArrowLeft) if alt_only => Some(Shortcut::Focus(Direction::Left)),
        Key::Named(Named::ArrowRight) if alt_only => Some(Shortcut::Focus(Direction::Right)),
        Key::Named(Named::ArrowUp) if alt_only => Some(Shortcut::Focus(Direction::Up)),
        Key::Named(Named::ArrowDown) if alt_only => Some(Shortcut::Focus(Direction::Down)),
        Key::Named(Named::Tab) if ctrl_only => Some(Shortcut::NextWorkspace),
        Key::Named(Named::Tab) if ctrl_shift => Some(Shortcut::PrevWorkspace),
        _ => None,
    }
}

/// Keys the terminal must not swallow, so `shortcut_for` sees them.
fn app_key_bindings() -> Vec<(iced_term::Binding<InputKind>, BindingAction)> {
    let bind = |target: InputKind, modifiers: Modifiers| {
        (
            iced_term::Binding {
                target,
                modifiers,
                terminal_mode_include: TermMode::empty(),
                terminal_mode_exclude: TermMode::empty(),
            },
            BindingAction::Passthrough,
        )
    };
    let cs = Modifiers::CTRL | Modifiers::SHIFT;
    let ch = |s: &str| InputKind::Char(s.to_string());
    let mut v = vec![
        bind(ch("t"), cs),
        bind(ch("w"), cs),
        bind(ch("m"), cs),
        bind(ch("i"), cs),
        bind(ch("b"), cs),
        bind(ch("e"), cs),
        bind(ch("+"), cs),
        bind(ch("="), Modifiers::CTRL),
        bind(ch("-"), Modifiers::CTRL),
        bind(ch("0"), Modifiers::CTRL),
        // Find. Not F3 or Escape: those still reach the program in the pane.
        bind(ch("f"), Modifiers::CTRL),
        bind(ch("f"), cs),
        bind(InputKind::KeyCode(Named::Tab), Modifiers::CTRL),
        bind(InputKind::KeyCode(Named::Tab), cs),
        // Shift+Enter: the app writes a new line or Enter (`shift_enter_keys`).
        // Replaces iced_term's own Shift+Enter = CR (VENDORED.md patch 17).
        bind(InputKind::KeyCode(Named::Enter), Modifiers::SHIFT),
    ];
    for k in [Named::ArrowLeft, Named::ArrowRight, Named::ArrowUp, Named::ArrowDown] {
        v.push(bind(InputKind::KeyCode(k), Modifiers::ALT));
    }
    v
}

// Name an unnamed Remote Control session only when typing the launch line.
// A board card keeps the original command so it can resume in a different pane.
fn pane_launch_line(cmd: &str) -> String {
    if is_claude_command(cmd) {
        if let Some((before, after)) = config::split_unnamed_remote_control(cmd) {
            return format!(r#"{before} --remote-control "$env:GRIDSPACE_PANE_NAME"{after}"#);
        }
    }
    cmd.to_string()
}

fn write_line(p: &mut Pane, cmd: &str, codex: &mut codex_host::CodexHost) {
    p.typed(b"\r");
    if is_claude_command(cmd) {
        p.awaiting_claude = true;
        p.launched = Some(cmd.to_string());
    }
    let line = codex.launch(p.id, cmd).unwrap_or_else(|| pane_launch_line(cmd));
    p.term.handle(iced_term::Command::ProxyToBackend(iced_term::BackendCommand::Write(
        format!("{line}\r").into_bytes(),
    )));
}

/// A card's prompt as keystrokes for Claude Code's input box. Line breaks go
/// in as Ctrl+J (a new line; Enter would submit). Deliberately not a bracketed
/// paste: Claude Code wraps multi-line pastes in <pasted_content> tags and
/// treats them as text someone else wrote.
fn prompt_keys(text: &str) -> Vec<u8> {
    let mut out = String::with_capacity(text.len());
    for ch in text.replace("\r\n", "\n").chars() {
        match ch {
            '\n' | '\r' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.into_bytes()
}

/// What Shift+Enter sends to a pane. With Claude open: ESC + CR, Claude Code's
/// new line (what its /terminal-setup binds Shift+Enter to in VS Code). At a
/// shell or any other program: Enter, since ESC would wipe PowerShell's line.
fn shift_enter_keys(status: Status) -> &'static str {
    match status {
        Status::Ready | Status::Working | Status::NeedsYou | Status::Done => "\x1b\r",
        Status::Shell | Status::Running => "\r",
    }
}

/// `text` as a PowerShell single-quoted string. PowerShell takes the curly
/// single quotes for quotes too, so they are doubled like the straight one.
fn ps_quoted(text: &str) -> String {
    let mut quoted = String::from("'");
    for c in text.chars() {
        if "'\u{2018}\u{2019}\u{201A}\u{201B}".contains(c) {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// `arg` as Windows PowerShell 5.1 must hold it for a program to receive it
/// unchanged. PowerShell drops an empty argument and `--%`, and escapes nothing: it only
/// puts quotes around an argument with white space, and not when all of that
/// is behind an odd number of `"`. A space in front gets the quotes there too.
fn native_arg(arg: &str) -> String {
    if matches!(arg, "" | "--%") {
        return format!("\"{arg}\"");
    }
    let mut out = String::new();
    let (mut backslashes, mut odd_quotes, mut quoted) = (0, false, false);
    for c in arg.chars() {
        if c == '"' {
            // Backslashes in front of a `"` count double.
            out.push_str(&"\\".repeat(backslashes + 1));
            odd_quotes = !odd_quotes;
        }
        quoted |= c.is_whitespace() && !odd_quotes;
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    if !quoted && arg.contains(char::is_whitespace) {
        out.insert(0, ' ');
        quoted = true;
    }
    if quoted {
        // In front of PowerShell's closing `"`.
        out.push_str(&"\\".repeat(backslashes));
    }
    out
}

/// The line typed into a new pane for a handover: `claude` and its arguments.
fn claude_command(args: &[String], remote_control: bool) -> String {
    let mut line = String::from("claude");
    let mut add_remote_control = remote_control && !args.iter().any(|arg| config::is_remote_control_arg(arg));
    for a in args {
        // Behind `--` it would be text, not an option.
        if a == "--" && std::mem::take(&mut add_remote_control) {
            line.push_str(" --remote-control");
        }
        line.push(' ');
        // PowerShell splits a bare `a,b` and `-a.b`, and drops a bare `--`.
        if a.contains(|c: char| c.is_ascii_alphanumeric()) && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            line.push_str(a);
        } else {
            line.push_str(&ps_quoted(&native_arg(a)));
        }
    }
    // Append after the prompt so the optional RC name cannot consume it.
    if add_remote_control {
        line.push_str(" --remote-control");
    }
    line
}

/// A dropped file's path as pasted: in double quotes when it has a space or a
/// character PowerShell would read as syntax (Windows Terminal quotes too).
fn quote_path(path: &std::path::Path) -> String {
    let p = path.display().to_string();
    if p.chars().any(|c| c.is_whitespace() || "&()[]{};,'`$@#".contains(c)) {
        format!("\"{p}\"")
    } else {
        p
    }
}

/// The pointer in the window's client area, in physical pixels, and the
/// client area's width in physical pixels (to scale to logical ones).
fn pointer_in_client(w: &dyn window::Window) -> Option<(f32, f32, f32)> {
    use iced::window::raw_window_handle::RawWindowHandle;
    use std::ffi::c_void;
    #[repr(C)]
    struct Point32 {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[allow(dead_code)] // filled in by Windows
    struct Rect32 {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetCursorPos(p: *mut Point32) -> i32;
        fn ScreenToClient(hwnd: *mut c_void, p: *mut Point32) -> i32;
        fn GetClientRect(hwnd: *mut c_void, r: *mut Rect32) -> i32;
    }
    let RawWindowHandle::Win32(h) = w.window_handle().ok()?.as_raw() else { return None };
    let hwnd = h.hwnd.get() as *mut c_void;
    let mut p = Point32 { x: 0, y: 0 };
    let mut r = Rect32 { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: plain Win32 calls on our own window handle with valid out-pointers.
    let ok = unsafe { GetCursorPos(&mut p) != 0 && ScreenToClient(hwnd, &mut p) != 0 && GetClientRect(hwnd, &mut r) != 0 };
    ok.then(|| (p.x as f32, p.y as f32, (r.right - r.left) as f32))
}

/// Windows' "lines to scroll per wheel notch" (Mouse settings), 3 if unknown.
pub(crate) fn system_wheel_lines() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, pv: *mut std::ffi::c_void, winini: u32) -> i32;
    }
    const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
    let mut lines: u32 = 0;
    // SAFETY: SPI_GETWHEELSCROLLLINES writes one UINT to the pointer.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&mut lines as *mut u32).cast(), 0) != 0 };
    match (ok, lines) {
        (false, _) | (_, 0) => 3,
        // "One screen at a time": a big step instead.
        (_, u32::MAX) => 20,
        (_, n) => n.min(100),
    }
}

/// The wheel speed the terminals use: the setting, or Windows' when 0.
fn apply_wheel_lines(setting: u32) {
    iced_term::set_wheel_lines(if setting == 0 { system_wheel_lines() } else { setting });
}

/// A clicked link opens in the default browser; a clicked path opens
/// Explorer with the file selected (a folder opens itself; a file that does
/// not exist yet opens the folder it would be in). Detached, so a slow
/// browser or Explorer never holds up the window.
fn open_link(target: &iced_term::LinkTarget) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    match target {
        iced_term::LinkTarget::Url(url) => open::that_detached(url).map_err(|e| format!("could not open {url}: {e}")),
        iced_term::LinkTarget::Path(path) => {
            let mut cmd = std::process::Command::new("explorer.exe");
            if path.is_dir() {
                cmd.arg(path);
            } else if path.exists() {
                // Explorer reads `/select,"C:\a b\c.txt"`; Rust's own quoting
                // of the whole argument it does not.
                cmd.raw_arg(format!("/select,\"{}\"", path.display()));
            } else if let Some(dir) = path.parent().filter(|d| d.is_dir()) {
                cmd.arg(dir);
            } else {
                return Err(format!("{} does not exist", path.display()));
            }
            cmd.spawn().map(|_| ()).map_err(|e| format!("could not start Explorer: {e}"))
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn after(ms: u64, msg: Msg) -> Task<Msg> {
    Task::perform(tokio::time::sleep(Duration::from_millis(ms)), move |_| msg.clone())
}

fn ago(t: Instant) -> String {
    let s = t.elapsed().as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        _ => format!("{} h ago", s / 3600),
    }
}

fn save_png(path: &PathBuf, shot: &window::Screenshot) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, shot.size.width, shot.size.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&shot.rgba)?;
    Ok(())
}

fn dot<'a>(color: Color) -> Element<'a, Msg> {
    container(space())
        .width(9)
        .height(9)
        .style(move |_| container::Style {
            background: Some(color.into()),
            border: iced::Border { radius: 5.0.into(), ..Default::default() },
            ..Default::default()
        })
        .into()
}

fn small_button(label: &str, msg: Msg) -> Element<'_, Msg> {
    button(text(label.to_string()).size(13)).padding([5, 10]).style(style::preset_button).on_press(msg).into()
}

/// `content` with `hint` shown beside it on hover.
fn tip<'a>(content: impl Into<Element<'a, Msg>>, hint: &str) -> Element<'a, Msg> {
    tooltip(content, container(text(hint.to_string()).size(12)).padding([4, 8]).style(style::tooltip), tooltip::Position::Right)
        .gap(6)
        .into()
}

fn small_icon(label: &str, msg: Msg) -> Element<'_, Msg> {
    button(text(label.to_string()).size(11)).padding([2, 6]).style(style::ghost_button).on_press(msg).into()
}

mod style {
    //! Widget styles. Colours come from the current theme (theme.rs).
    use crate::board::Lane;
    use crate::theme::chrome;
    use crate::workspace::Status;
    use iced::widget::{button, container};
    use iced::{Background, Border, Color, Theme};

    pub fn muted() -> Color {
        chrome().muted
    }

    pub fn attention() -> Color {
        chrome().attention
    }

    pub fn text_strong() -> Color {
        chrome().text_strong
    }

    pub fn status_color(s: Status) -> Color {
        let c = chrome();
        match s {
            Status::Shell => c.grey,
            Status::Running => c.running,
            Status::Ready => c.teal,
            Status::Working => c.accent,
            Status::NeedsYou => c.attention,
            Status::Done => c.green,
        }
    }

    pub fn lane_color(l: Lane) -> Color {
        let c = chrome();
        match l {
            Lane::Todo => c.grey,
            Lane::InProgress => c.accent,
            Lane::NeedsYou => c.attention,
            Lane::Done => c.green,
        }
    }

    fn boxed(bg: Color, border: Color, radius: f32) -> container::Style {
        container::Style {
            background: Some(bg.into()),
            border: Border { width: 1.0, color: border, radius: radius.into() },
            ..Default::default()
        }
    }

    fn filled(bg: Color) -> container::Style {
        container::Style { background: Some(bg.into()), ..Default::default() }
    }

    pub fn card(_: &Theme) -> container::Style {
        boxed(chrome().card, chrome().border, 6.0)
    }

    pub fn card_attention(_: &Theme) -> container::Style {
        boxed(chrome().card, chrome().attention, 6.0)
    }

    pub fn topbar(_: &Theme) -> container::Style {
        filled(chrome().bar)
    }

    pub fn sidebar(_: &Theme) -> container::Style {
        filled(chrome().side)
    }

    pub fn tooltip(_: &Theme) -> container::Style {
        container::Style { text_color: Some(chrome().text), ..boxed(chrome().card, chrome().border, 4.0) }
    }

    pub fn notice(_: &Theme) -> container::Style {
        filled(chrome().notice)
    }

    pub fn title(_: &Theme) -> container::Style {
        filled(chrome().title)
    }

    pub fn title_focused(_: &Theme) -> container::Style {
        filled(chrome().title_focused)
    }

    fn pane_border(color: Color, width: f32) -> container::Style {
        container::Style { border: Border { width, color, radius: 4.0.into() }, ..Default::default() }
    }

    pub fn pane(_: &Theme) -> container::Style {
        pane_border(chrome().border, 1.0)
    }

    pub fn pane_focused(_: &Theme) -> container::Style {
        pane_border(chrome().accent, 1.0)
    }

    pub fn pane_attention(_: &Theme) -> container::Style {
        pane_border(chrome().attention, 2.0)
    }

    fn flat(bg: Color, hover: Color, text: Color, status: button::Status) -> button::Style {
        let background = match status {
            button::Status::Hovered | button::Status::Pressed => hover,
            _ => bg,
        };
        button::Style {
            background: Some(Background::Color(background)),
            text_color: text,
            border: Border { radius: 4.0.into(), ..Default::default() },
            ..Default::default()
        }
    }

    pub fn preset_button(_: &Theme, s: button::Status) -> button::Style {
        let c = chrome();
        flat(c.button, c.button_hover, c.text, s)
    }

    pub fn attention_button(_: &Theme, s: button::Status) -> button::Style {
        let c = chrome();
        flat(c.attention_button, c.attention_button_hover, c.text, s)
    }

    pub fn ghost_button(_: &Theme, s: button::Status) -> button::Style {
        let c = chrome();
        flat(Color::TRANSPARENT, c.ghost_hover, c.muted, s)
    }

    pub fn ws_button(_: &Theme, s: button::Status) -> button::Style {
        let c = chrome();
        flat(Color::TRANSPARENT, c.ws_hover, c.text, s)
    }

    pub fn ws_selected(_: &Theme, s: button::Status) -> button::Style {
        let c = chrome();
        flat(c.selected, c.selected_hover, c.text, s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_keys_never_submit_early() {
        let keys = prompt_keys("first\r\nsecond\rthird\n\tindented\u{1b}[31m");
        assert_eq!(String::from_utf8(keys).unwrap(), "first\nsecond\nthird\n    indented[31m");
        assert!(!prompt_keys("a\r\nb").contains(&b'\r'));
    }

    #[test]
    fn find_keys() {
        let f = Key::Character("f".into());
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        assert!(matches!(shortcut_for(&f, Modifiers::CTRL), Some(Shortcut::Find)));
        assert!(matches!(shortcut_for(&Key::Character("F".into()), cs), Some(Shortcut::Find)));
        assert!(shortcut_for(&f, Modifiers::empty()).is_none());
        let f3 = Key::Named(Named::F3);
        assert!(matches!(shortcut_for(&f3, Modifiers::empty()), Some(Shortcut::FindOlder)));
        assert!(matches!(shortcut_for(&f3, Modifiers::SHIFT), Some(Shortcut::FindNewer)));
        assert!(matches!(shortcut_for(&Key::Named(Named::Escape), Modifiers::empty()), Some(Shortcut::Escape)));
        // Ctrl+F is kept from the terminal; F3 and Escape still reach it.
        let passed: Vec<_> = app_key_bindings().into_iter().map(|(b, _)| (b.target, b.modifiers)).collect();
        assert!(passed.contains(&(InputKind::Char("f".into()), Modifiers::CTRL)));
        assert!(passed.contains(&(InputKind::Char("f".into()), cs)));
        assert!(!passed.iter().any(|(t, _)| matches!(t, InputKind::KeyCode(Named::F3 | Named::Escape))));
    }

    #[test]
    fn only_unnamed_claude_launches_take_the_pane_name() {
        assert_eq!(pane_launch_line("claude --remote-control"), r#"claude --remote-control "$env:GRIDSPACE_PANE_NAME""#);
        assert_eq!(
            pane_launch_line("claude --remote-control --resume s1"),
            r#"claude --remote-control "$env:GRIDSPACE_PANE_NAME" --resume s1"#
        );
        assert_eq!(
            pane_launch_line(&claude_command(&["--remote-control".into(), "--model=haiku".into()], true)),
            r#"claude --remote-control "$env:GRIDSPACE_PANE_NAME" '--model=haiku'"#
        );
        for cmd in ["claude --remote-control 'My chat'", "claude --remote-control=Mine", "echo --remote-control", "codex --no-daemon"] {
            assert_eq!(pane_launch_line(cmd), cmd);
        }
    }

    #[test]
    fn handover_command_quotes_for_powershell() {
        let args: Vec<String> = ["--session-id", "0d4c-11", "--remote-control", "gridspace run 2", "--dangerously-skip-permissions", r#"Read C:\work\notes\a.md and carry on from "Next". It's ok"#]
            .map(String::from)
            .to_vec();
        assert_eq!(
            claude_command(&args, true),
            r#"claude --session-id 0d4c-11 --remote-control 'gridspace run 2' --dangerously-skip-permissions 'Read C:\work\notes\a.md and carry on from \"Next\". It''s ok'"#
        );
        assert_eq!(claude_command(&[], true), "claude --remote-control");
        assert_eq!(claude_command(&["Read the note".into()], false), "claude 'Read the note'");
        assert_eq!(claude_command(&[String::new()], true), r#"claude '""' --remote-control"#);
        assert_eq!(claude_command(&["Read the note".into()], true), "claude 'Read the note' --remote-control");
        assert_eq!(claude_command(&["It’s ok".into()], false), "claude 'It’’s ok'");
        assert_eq!(claude_command(&["--".into(), "-draft".into()], true), "claude --remote-control '--' -draft");
    }

    /// Each typed form was run in Windows PowerShell 5.1: a program received
    /// the argument on the left (with the space in front where one was added).
    #[test]
    fn handover_arguments_survive_powershell() {
        for (arg, typed) in [
            (r"C:\work items\", r"'C:\work items\\'"),
            (r"C:\work\", r"'C:\work\'"),
            (r#"a\"b"#, r#"'a\\\"b'"#),
            (r#"a\\"b c"#, r#"' a\\\\\"b c'"#),
            (r#""two words""#, r#"' \"two words\"'"#),
            (r#"say "two words" now"#, r#"'say \"two words\" now'"#),
            (r#"a "b\" c\"#, r#"'a \"b\\\" c\\'"#),
            ("two\nlines", "'two\nlines'"),
            ("a,b", "'a,b'"),
            ("-x=1.5", "'-x=1.5'"),
            ("--", "'--'"),
            ("--%", "'\"--%\"'"),
        ] {
            assert_eq!(claude_command(&[arg.into()], false), format!("claude {typed}"));
        }
    }

    #[test]
    fn dropped_paths_are_quoted_when_needed() {
        use std::path::Path;
        assert_eq!(quote_path(Path::new(r"C:\work\shot.png")), r"C:\work\shot.png");
        assert_eq!(quote_path(Path::new(r"C:\My Files\a.png")), r#""C:\My Files\a.png""#);
        assert_eq!(quote_path(Path::new(r"C:\x\a&b (1).txt")), r#""C:\x\a&b (1).txt""#);
    }

    #[test]
    fn ctrl_shift_e_folds_the_sidebar() {
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        assert!(matches!(shortcut_for(&Key::Character("E".into()), cs), Some(Shortcut::ToggleSidebar)));
        assert!(shortcut_for(&Key::Character("e".into()), Modifiers::CTRL).is_none());
        let passed: Vec<_> = app_key_bindings().into_iter().map(|(b, _)| (b.target, b.modifiers)).collect();
        assert!(passed.contains(&(InputKind::Char("e".into()), cs)));
    }

    #[test]
    fn shift_enter_is_a_new_line_in_claude_and_enter_elsewhere() {
        let enter = Key::Named(Named::Enter);
        assert!(matches!(shortcut_for(&enter, Modifiers::SHIFT), Some(Shortcut::NewLine)));
        assert!(shortcut_for(&enter, Modifiers::empty()).is_none());
        assert!(shortcut_for(&enter, Modifiers::CTRL | Modifiers::SHIFT).is_none());
        // The terminal passes Shift+Enter to the app instead of writing CR.
        let passed: Vec<_> = app_key_bindings().into_iter().map(|(b, a)| (b.target, b.modifiers, a)).collect();
        assert!(passed.contains(&(InputKind::KeyCode(Named::Enter), Modifiers::SHIFT, BindingAction::Passthrough)));
        assert!(!passed.iter().any(|(t, m, _)| *t == InputKind::KeyCode(Named::Enter) && m.is_empty()));
        for s in [Status::Ready, Status::Working, Status::NeedsYou, Status::Done] {
            assert_eq!(shift_enter_keys(s), "\x1b\r", "{s:?}");
        }
        for s in [Status::Shell, Status::Running] {
            assert_eq!(shift_enter_keys(s), "\r", "{s:?}");
        }
    }
}
