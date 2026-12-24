use crate::actions::Action;
use crate::settings::BackendSettings;
use alacritty_terminal::event::{
    Event, EventListener, Notify, OnResize, WindowSize,
};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Indexed, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{
    self, cell::Cell, test::TermSize, viewport_to_point, Term, TermMode,
};
use alacritty_terminal::{tty, Grid};
use iced::keyboard::Modifiers;
use iced_core::Size;
use std::borrow::Cow;
use std::cmp::min;
use std::io::Result;
use std::ops::RangeInclusive;
use std::sync::Arc;
use tokio::sync::mpsc;
use crate::links::{find_link, LinkTarget, PathKind};
use alacritty_terminal::term::cell::Flags;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum Command {
    Write(Vec<u8>),
    /// gridspace patch 18: a wheel turn of n lines (positive = up) over a
    /// viewport point; see [`wheel_bytes`]. Upstream's `Scroll(i32)`.
    Wheel(i32, Point, Modifiers),
    Resize(Option<Size<f32>>, Option<Size<f32>>),
    SelectStart(SelectionType, (f32, f32)),
    SelectUpdate((f32, f32)),
    ProcessLink(LinkAction, Point),
    MouseReport(MouseButton, Modifiers, Point, bool),
    ProcessAlacrittyEvent(Event),
    /// gridspace patch: drop the selection (after it was copied).
    ClearSelection,
    /// gridspace patch: the mouse button was released after selecting;
    /// returns the text as `Action::CopyToClipboard` (copy on select).
    SelectionFinished,
    /// gridspace patch: the shell's folder, for relative paths in the text.
    SetCwd(std::path::PathBuf),
}

/// gridspace patch: which match [`Backend::find`] selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindStep {
    /// The newest match (a new query).
    First,
    /// The match before the selected one, towards the top of the scrollback.
    Older,
    /// The match after the selected one, towards the bottom.
    Newer,
}

/// gridspace patch: `query` as a regex that matches it literally. Only the
/// characters that are special outside a class get a `\`.
fn escape_literal(query: &str) -> String {
    let mut out = String::with_capacity(query.len() * 2);
    for c in query.chars() {
        if matches!(
            c,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// gridspace patch: [`Backend::find`] on a locked terminal (a plain `Term`
/// in the unit tests).
fn find_in<T: EventListener>(
    term: &mut Term<T>,
    query: &str,
    step: FindStep,
) -> Option<(usize, usize)> {
    let regex = if query.is_empty() {
        None
    } else {
        RegexSearch::new(&escape_literal(query)).ok()
    };
    let Some(mut regex) = regex else {
        term.selection = None;
        return None;
    };
    let start = Point::new(term.topmost_line(), Column(0));
    let end = Point::new(term.bottommost_line(), term.last_column());
    let matches: Vec<Match> =
        RegexIter::new(start, end, Direction::Right, term, &mut regex)
            .collect();
    if matches.is_empty() {
        term.selection = None;
        return None;
    }
    let total = matches.len();
    let current = term
        .selection
        .as_ref()
        .and_then(|s| s.to_range(term))
        .map(|r| r.start);
    let at =
        current.and_then(|c| matches.iter().position(|m| *m.start() == c));
    let index = match (step, at) {
        (FindStep::First, _) | (_, None) => total - 1,
        (FindStep::Older, Some(i)) => (i + total - 1) % total,
        (FindStep::Newer, Some(i)) => (i + 1) % total,
    };
    let m = &matches[index];
    let mut selection =
        Selection::new(SelectionType::Simple, *m.start(), Side::Left);
    selection.update(*m.end(), Side::Right);
    term.selection = Some(selection);
    term.scroll_to_point(*m.start());
    Some((index + 1, total))
}

#[derive(Debug, Clone)]
pub enum MouseMode {
    Sgr,
    Normal(bool),
}

impl From<TermMode> for MouseMode {
    fn from(term_mode: TermMode) -> Self {
        if term_mode.contains(TermMode::SGR_MOUSE) {
            MouseMode::Sgr
        } else if term_mode.contains(TermMode::UTF8_MOUSE) {
            MouseMode::Normal(true)
        } else {
            MouseMode::Normal(false)
        }
    }
}

#[derive(Debug, Clone)]
pub enum MouseButton {
    LeftButton = 0,
    MiddleButton = 1,
    RightButton = 2,
    LeftMove = 32,
    MiddleMove = 33,
    RightMove = 34,
    NoneMove = 35,
    ScrollUp = 64,
    ScrollDown = 65,
    Other = 99,
}

#[derive(Debug, Clone)]
pub enum LinkAction {
    Clear,
    Hover,
    Open,
}

/// gridspace patch: cell sizes are f32. Upstream truncated them to u16, while
/// the font's advance is fractional (Consolas 14 px: 7.7 px), so text drawn a
/// row at a time drifted off the cell grid. The width is now the real advance;
/// the height stays a whole pixel so rows and their backgrounds stay crisp.
#[derive(Clone, Copy, Debug)]
pub struct TerminalSize {
    pub cell_width: f32,
    pub cell_height: f32,
    num_cols: u16,
    num_lines: u16,
    layout_width: f32,
    layout_height: f32,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            cell_width: 1.0,
            cell_height: 1.0,
            num_cols: 80,
            num_lines: 50,
            // gridspace patch: 0 = layout not known yet. Upstream used 80x50
            // *pixels*, so the font-size resize at startup shrank the shell
            // to ~10x3 cells before the real layout arrived; PowerShell's
            // prompt wrapped and its first line came out garbled ("P& ...").
            // With 0 the resize is skipped (cols = 0) until the real size.
            layout_width: 0.0,
            layout_height: 0.0,
        }
    }
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn columns(&self) -> usize {
        self.num_cols as usize
    }

    fn last_column(&self) -> Column {
        Column(self.num_cols as usize - 1)
    }

    fn bottommost_line(&self) -> Line {
        Line(self.num_lines as i32 - 1)
    }

    fn screen_lines(&self) -> usize {
        self.num_lines as usize
    }
}

impl From<TerminalSize> for WindowSize {
    fn from(size: TerminalSize) -> Self {
        Self {
            num_lines: size.num_lines,
            num_cols: size.num_cols,
            cell_width: size.cell_width.round().max(1.0) as u16,
            cell_height: size.cell_height.round().max(1.0) as u16,
        }
    }
}

/// The modifier bits of a mouse report.
fn mouse_mods(modifiers: Modifiers) -> u8 {
    let mut mods = 0;
    if modifiers.contains(Modifiers::SHIFT) {
        mods += 4;
    }
    if modifiers.contains(Modifiers::ALT) {
        mods += 8;
    }
    if modifiers.contains(Modifiers::COMMAND) {
        mods += 16;
    }
    mods
}

/// One mouse report in the encoding `mode` asked for; `button` already holds
/// the modifier bits. None when the old encoding cannot express the point.
fn mouse_report_bytes(
    mode: TermMode,
    button: u8,
    point: Point,
    pressed: bool,
) -> Option<Vec<u8>> {
    match MouseMode::from(mode) {
        MouseMode::Sgr => Some(sgr_report(point, button, pressed)),
        MouseMode::Normal(is_utf8) => normal_report(point, button, is_utf8),
    }
}

fn sgr_report(point: Point, button: u8, pressed: bool) -> Vec<u8> {
    let c = if pressed { 'M' } else { 'm' };
    format!("\x1b[<{};{};{}{}", button, point.column + 1, point.line + 1, c)
        .into_bytes()
}

fn normal_report(point: Point, button: u8, is_utf8: bool) -> Option<Vec<u8>> {
    let Point { line, column } = point;
    let max_point = if is_utf8 { 2015 } else { 223 };

    if line >= max_point || column >= max_point {
        return None;
    }

    let mut msg = vec![b'\x1b', b'[', b'M', 32 + button];

    let mouse_pos_encode = |pos: usize| -> Vec<u8> {
        let pos = 32 + 1 + pos;
        let first = 0xC0 + pos / 64;
        let second = 0x80 + (pos & 63);
        vec![first as u8, second as u8]
    };

    if is_utf8 && column >= Column(95) {
        msg.append(&mut mouse_pos_encode(column.0));
    } else {
        msg.push(32 + 1 + column.0 as u8);
    }

    if is_utf8 && line >= 95 {
        msg.append(&mut mouse_pos_encode(line.0 as usize));
    } else {
        msg.push(32 + 1 + line.0 as u8);
    }

    Some(msg)
}

/// gridspace patch 18: what a wheel turn of `lines` (positive = up) over
/// `point` sends to the app, or None when the view scrolls back instead.
/// Alacritty's rules: an app that tracks the mouse (Claude Code's fullscreen
/// mode, vim, tmux) gets one button 64/65 report per line; an alt-screen app
/// without mouse tracking (less, man) gets arrow keys; a shell scrolls the
/// view. Upstream skipped the first rule, so in Claude's fullscreen mode the
/// wheel sent arrow keys (prompt history) and the chat never scrolled.
pub(crate) fn wheel_bytes(
    mode: TermMode,
    lines: i32,
    point: Point,
    modifiers: Modifiers,
) -> Option<Vec<u8>> {
    if lines == 0 {
        return None;
    }
    let count = lines.unsigned_abs() as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let button = if lines > 0 {
            MouseButton::ScrollUp
        } else {
            MouseButton::ScrollDown
        };
        let button = button as u8 + mouse_mods(modifiers);
        let one =
            mouse_report_bytes(mode, button, point, true).unwrap_or_default();
        return Some(one.repeat(count));
    }
    if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
        let arrow = if lines > 0 { b'A' } else { b'B' };
        return Some([0x1b, b'O', arrow].repeat(count));
    }
    None
}

/// gridspace patch: the link or path at `point` (see `links.rs`), searched
/// in its logical line (rows the terminal wrapped are joined). A cell with an
/// OSC 8 hyperlink wins over the text.
fn link_at(
    term: &Term<EventProxy>,
    point: Point,
    cwd: Option<&std::path::Path>,
) -> Option<(RangeInclusive<Point>, LinkTarget)> {
    let grid = term.grid();
    let cols = grid.columns();
    if cols == 0 || point.line < grid.topmost_line() || point.line > grid.bottommost_line() {
        return None;
    }
    let wraps = |l: Line| grid[l][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let (mut first, mut last) = (point.line, point.line);
    while first > grid.topmost_line() && wraps(first - 1) && point.line.0 - first.0 < 16 {
        first -= 1;
    }
    while last < grid.bottommost_line() && wraps(last) && last.0 - point.line.0 < 16 {
        last += 1;
    }
    let mut text = Vec::new();
    let mut points = Vec::new();
    let mut l = first;
    loop {
        for c in 0..cols {
            let cell = &grid[l][Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            points.push(Point::new(l, Column(c)));
        }
        if l == last {
            break;
        }
        l += 1;
    }
    let col = points.iter().position(|p| *p == point)?;

    if let Some(link) = grid[point].hyperlink() {
        let same = |i: usize| grid[points[i]].hyperlink().as_ref() == Some(&link);
        let mut s = col;
        while s > 0 && same(s - 1) {
            s -= 1;
        }
        let mut e = col;
        while e + 1 < points.len() && same(e + 1) {
            e += 1;
        }
        let uri = link.uri().to_string();
        let target = match uri.strip_prefix("file:///") {
            Some(p) => LinkTarget::Path(PathBuf::from(p.replace('/', "\\"))),
            None => LinkTarget::Url(uri),
        };
        return Some((points[s]..=points[e], target));
    }

    let mut kind = |p: &std::path::Path| match std::fs::metadata(p) {
        Ok(m) if m.is_dir() => PathKind::Dir,
        Ok(_) => PathKind::File,
        Err(_) => PathKind::Missing,
    };
    let (s, e, target) = find_link(&text, col, cwd, &mut kind)?;
    Some((points[s]..=points[e], target))
}

pub struct Backend {
    term: Arc<FairMutex<Term<EventProxy>>>,
    size: TerminalSize,
    notifier: Notifier,
    last_content: RenderableContent,
    /// gridspace patch: what the hovered link points to (see `links.rs`).
    hovered_target: Option<LinkTarget>,
    /// gridspace patch: the shell's folder, for relative paths.
    cwd: Option<PathBuf>,
}

impl Backend {
    pub fn new(
        id: u64,
        pty_event_proxy_sender: mpsc::UnboundedSender<Event>,
        settings: BackendSettings,
    ) -> Result<Self> {
        let cwd = settings.working_directory.clone();
        let pty_config = tty::Options {
            shell: Some(tty::Shell::new(settings.program, settings.args)),
            working_directory: settings.working_directory,
            env: settings.env,
            ..tty::Options::default()
        };

        let config = term::Config::default();
        let terminal_size = TerminalSize::default();
        let pty = tty::new(&pty_config, terminal_size.into(), id)?;

        let event_proxy = EventProxy(pty_event_proxy_sender);

        let mut term = Term::new(config, &terminal_size, event_proxy.clone());

        let cursor = term.grid_mut().cursor_cell().clone();

        let mut initial_grid = GridSnapshot::default();
        initial_grid.capture(term.grid());
        let initial_content = RenderableContent {
            grid: initial_grid,
            selectable_range: None,
            terminal_mode: *term.mode(),
            terminal_size,
            cursor: cursor.clone(),
            hovered_hyperlink: None,
        };

        let term = Arc::new(FairMutex::new(term));

        let pty_event_loop =
            EventLoop::new(term.clone(), event_proxy, pty, false, false)?;

        let notifier = Notifier(pty_event_loop.channel());

        let _ = pty_event_loop.spawn();

        Ok(Self {
            term: term.clone(),
            size: terminal_size,
            notifier,
            last_content: initial_content,
            hovered_target: None,
            cwd,
        })
    }

    pub fn handle(&mut self, cmd: Command) -> Action {
        let mut action = Action::default();
        let term = self.term.clone();
        let mut term = term.lock();
        match cmd {
            Command::ProcessAlacrittyEvent(event) => {
                match event {
                    Event::Exit => {
                        action = Action::Shutdown;
                    },
                    Event::Title(title) => {
                        action = Action::ChangeTitle(title);
                    },
                    Event::PtyWrite(pty) => {
                        self.notifier.notify(pty.into_bytes())
                    },
                    _ => {},
                };
            },
            Command::Write(input) => {
                self.write(input);
                term.scroll_display(Scroll::Bottom);
            },
            Command::Wheel(lines, point, modifiers) => {
                self.wheel(&mut term, lines, point, modifiers);
            },
            Command::Resize(layout_size, font_measure) => {
                self.resize(&mut term, layout_size, font_measure);
            },
            Command::SelectStart(selection_type, (x, y)) => {
                self.start_selection(&mut term, selection_type, x, y);
            },
            Command::SelectUpdate((x, y)) => {
                self.update_selection(&mut term, x, y);
            },
            Command::ProcessLink(link_action, point) => {
                if let Some(a) = self.process_link_action(&term, link_action, point) {
                    action = a;
                }
            },
            Command::SetCwd(dir) => self.cwd = Some(dir),
            Command::MouseReport(button, modifiers, point, pressed) => {
                self.process_mouse_report(button, modifiers, point, pressed);
            },
            Command::ClearSelection => {
                term.selection = None;
            },
            Command::SelectionFinished => {
                // Handled here, in order after every SelectUpdate, so the copy
                // holds the final selection rather than the one the widget saw.
                if let Some(text) = term.selection_to_string() {
                    if !text.is_empty() {
                        action = Action::CopyToClipboard(text);
                    }
                }
            },
        };

        action
    }

    fn process_link_action(
        &mut self,
        terminal: &Term<EventProxy>,
        link_action: LinkAction,
        point: Point,
    ) -> Option<Action> {
        match link_action {
            LinkAction::Hover => {
                let found = link_at(terminal, point, self.cwd.as_deref());
                self.last_content.hovered_hyperlink = found.as_ref().map(|(r, _)| r.clone());
                self.hovered_target = found.map(|(_, t)| t);
            },
            LinkAction::Clear => {
                self.last_content.hovered_hyperlink = None;
                self.hovered_target = None;
            },
            // gridspace patch: the app opens it (browser / Explorer). Upstream
            // called open::that here and panicked when that failed, and read
            // the text by locking the terminal a second time (a deadlock).
            LinkAction::Open => {
                let on_it = self.last_content.hovered_hyperlink.as_ref().is_some_and(|r| r.contains(&point));
                if on_it {
                    return self.hovered_target.clone().map(Action::OpenLink);
                }
            },
        };
        None
    }

    fn process_mouse_report(
        &self,
        button: MouseButton,
        modifiers: Modifiers,
        point: Point,
        pressed: bool,
    ) {
        let mods = mouse_mods(modifiers);
        let button = if pressed || matches!(
            MouseMode::from(self.last_content.terminal_mode),
            MouseMode::Sgr
        ) {
            button as u8 + mods
        } else {
            // The old encoding has no release per button: 3 = released.
            3 + mods
        };
        if let Some(msg) = mouse_report_bytes(
            self.last_content.terminal_mode,
            button,
            point,
            pressed,
        ) {
            self.notifier.notify(msg);
        }
    }

    fn start_selection(
        &mut self,
        terminal: &mut Term<EventProxy>,
        selection_type: SelectionType,
        x: f32,
        y: f32,
    ) {
        let location = Self::selection_point(
            x,
            y,
            &self.size,
            terminal.grid().display_offset(),
        );
        terminal.selection = Some(Selection::new(
            selection_type,
            location,
            self.selection_side(x),
        ));
    }

    fn update_selection(
        &mut self,
        terminal: &mut Term<EventProxy>,
        x: f32,
        y: f32,
    ) {
        let display_offset = terminal.grid().display_offset();
        if let Some(ref mut selection) = terminal.selection {
            let location =
                Self::selection_point(x, y, &self.size, display_offset);
            selection.update(location, self.selection_side(x));
        }
    }

    pub fn selection_point(
        x: f32,
        y: f32,
        terminal_size: &TerminalSize,
        display_offset: usize,
    ) -> Point {
        let col = (x.max(0.0) / terminal_size.cell_width) as usize;
        let col = min(Column(col), Column(terminal_size.num_cols as usize - 1));

        let line = (y.max(0.0) / terminal_size.cell_height) as usize;
        let line = min(line, terminal_size.num_lines as usize - 1);

        viewport_to_point(display_offset, Point::new(line, col))
    }

    fn selection_side(&self, x: f32) -> Side {
        let cell_x = x.max(0.0) % self.size.cell_width;

        if cell_x > self.size.cell_width / 2.0 {
            Side::Right
        } else {
            Side::Left
        }
    }

    fn resize(
        &mut self,
        terminal: &mut Term<EventProxy>,
        layout_size: Option<Size<f32>>,
        font_measure: Option<Size<f32>>,
    ) {
        let pty_size = |s: &TerminalSize| {
            let w = WindowSize::from(*s);
            (w.num_lines, w.num_cols, w.cell_width, w.cell_height)
        };
        let before = pty_size(&self.size);
        if let Some(size) = layout_size {
            self.size.layout_height = size.height;
            self.size.layout_width = size.width;
        };

        if let Some(size) = font_measure {
            self.size.cell_height = size.height.floor().max(1.0);
            self.size.cell_width = size.width.max(1.0);
        }

        let lines =
            (self.size.layout_height / self.size.cell_height).floor() as u16;
        let cols =
            (self.size.layout_width / self.size.cell_width).floor() as u16;
        if lines > 0 && cols > 0 {
            // gridspace patch: tell the PTY only about a real change. Every
            // sync resizes, and a sync follows every PTY wakeup; ConPTY answers
            // any resize, same size included, with a full-screen repaint, which
            // woke the terminal again: ~64 repaints a second per idle pane,
            // whose erase-line codes also wiped every selection on the screen.
            self.size.num_lines = lines;
            self.size.num_cols = cols;
            if pty_size(&self.size) != before {
                self.notifier.on_resize(self.size.into());
            }
            terminal.resize(TermSize::new(
                self.size.num_cols as usize,
                self.size.num_lines as usize,
            ));
        }
    }

    fn write<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.notifier.notify(input);
    }

    fn wheel(
        &mut self,
        terminal: &mut Term<EventProxy>,
        lines: i32,
        point: Point,
        modifiers: Modifiers,
    ) {
        match wheel_bytes(*terminal.mode(), lines, point, modifiers) {
            Some(bytes) => {
                if !bytes.is_empty() {
                    self.notifier.notify(bytes);
                }
            },
            None => {
                if lines != 0 {
                    terminal.grid_mut().scroll_display(Scroll::Delta(lines));
                }
            },
        }
    }

    pub fn selectable_content(&self) -> String {
        self.term.lock().selection_to_string().unwrap_or_default()
    }

    /// The whole buffer as text, scrollback first and the visible screen last.
    ///
    /// [`Term::bounds_to_string`] does the work: it already trims each line at
    /// its last written cell, skips wide-character spacers, collapses tab runs
    /// and joins a row flagged `WRAPLINE` to the next, so what comes back is
    /// logical lines rather than however the window happened to split them.
    ///
    /// Unlike [`Self::renderable_content`] this reads the terminal itself, not
    /// the last synced snapshot of it.
    /// gridspace patch (tests): the grid point of the first character of the
    /// newest visible row that contains `needle`.
    pub fn locate(&self, needle: &str) -> Option<Point> {
        let term = self.term.lock();
        let grid = term.grid();
        let cols = grid.columns();
        let mut line = term.bottommost_line();
        loop {
            let row: Vec<char> = (0..cols).map(|c| grid[line][Column(c)].c).collect();
            let text: String = row.iter().collect();
            if let Some(byte) = text.find(needle) {
                return Some(Point::new(line, Column(text[..byte].chars().count())));
            }
            if line <= term.topmost_line().max(Line(0)) {
                return None;
            }
            line -= 1;
        }
    }

    pub fn text(&self) -> Vec<String> {
        let term = self.term.lock();
        // The grid indexes scrollback with negative lines and the visible
        // screen from zero, so the oldest history row is the negated history
        // size and the newest is the bottommost line.
        let start = Point::new(Line(-(term.history_size() as i32)), Column(0));
        let end = Point::new(term.bottommost_line(), term.last_column());
        term.bounds_to_string(start, end)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// gridspace patch: find-in-pane. Finds `query` as plain text (not a
    /// regex) in the whole buffer, scrollback included, selects the match the
    /// step lands on and scrolls it into view. Smart case: case-insensitive
    /// unless the query has a capital letter (alacritty's `RegexSearch`).
    ///
    /// The selection is the cursor: `Older` / `Newer` step from the match
    /// that is selected now, `First` (or no match selected) takes the newest.
    /// Both ends wrap. Returns `(position, total)`, position counted from the
    /// oldest match as 1; `None` (and no selection) when nothing matches.
    pub fn find(
        &mut self,
        query: &str,
        step: FindStep,
    ) -> Option<(usize, usize)> {
        let term = self.term.clone();
        let mut term = term.lock();
        find_in(&mut term, query, step)
    }

    pub fn sync(&mut self) {
        let term = self.term.clone();
        let mut term = term.lock();
        self.internal_sync(&mut term);
    }

    fn internal_sync(&mut self, terminal: &mut Term<EventProxy>) {
        let selectable_range = match &terminal.selection {
            Some(s) => s.to_range(terminal),
            None => None,
        };

        let cursor = terminal.grid_mut().cursor_cell().clone();
        // gridspace patch: copy only the visible cells (see GridSnapshot).
        self.last_content.grid.capture(terminal.grid());
        self.last_content.selectable_range = selectable_range;
        self.last_content.cursor = cursor.clone();
        self.last_content.terminal_mode = *terminal.mode();
        self.last_content.terminal_size = self.size;
    }

    pub fn renderable_content(&self) -> &RenderableContent {
        &self.last_content
    }
}

/// gridspace patch: what the view needs to draw one frame, and nothing more.
///
/// Upstream stored `Term::grid().clone()` here, which copies the whole grid
/// *including scrollback* (up to 10,000 rows) on every sync, and a sync runs
/// on every PTY wakeup. With several busy agent panes that is a large memcpy
/// per output chunk per pane. The view only ever reads the visible cells, the
/// display offset and the cursor position, so that is all we keep. The
/// `cells` buffer is reused between syncs, so steady state allocates nothing.
#[derive(Default)]
pub struct GridSnapshot {
    cells: Vec<Indexed<Cell>>,
    display_offset: usize,
    pub cursor: SnapshotCursor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotCursor {
    pub point: Point,
}

impl GridSnapshot {
    fn capture(&mut self, grid: &Grid<Cell>) {
        self.cells.clear();
        self.cells.extend(grid.display_iter().map(|indexed| Indexed {
            point: indexed.point,
            cell: indexed.cell.clone(),
        }));
        self.display_offset = grid.display_offset();
        self.cursor = SnapshotCursor {
            point: grid.cursor.point,
        };
    }

    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    /// The visible cells, top-left to bottom-right, same order and points as
    /// `Grid::display_iter`.
    pub fn display_iter(&self) -> std::slice::Iter<'_, Indexed<Cell>> {
        self.cells.iter()
    }
}

pub struct RenderableContent {
    pub grid: GridSnapshot,
    pub hovered_hyperlink: Option<RangeInclusive<Point>>,
    pub selectable_range: Option<SelectionRange>,
    pub cursor: Cell,
    pub terminal_mode: TermMode,
    pub terminal_size: TerminalSize,
}

impl Default for RenderableContent {
    fn default() -> Self {
        Self {
            grid: GridSnapshot::default(),
            hovered_hyperlink: None,
            selectable_range: None,
            cursor: Cell::default(),
            terminal_mode: TermMode::empty(),
            terminal_size: TerminalSize::default(),
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.notifier.0.send(Msg::Shutdown);
    }
}

// The channel is unbounded on purpose: `send_event` is called from the GUI thread (e.g.
// `Term::scroll_display` emits `MouseCursorDirty` during `Backend::handle`), and the only consumer
// forwards events back to that same thread. A blocking send on a full bounded channel deadlocks
// the GUI, and `try_send` silently drops events such as `PtyWrite` or `Exit`.
#[derive(Clone)]
pub struct EventProxy(mpsc::UnboundedSender<Event>);

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        // The only possible error is a closed receiver (terminal dropped): nothing to deliver.
        let _ = self.0.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `scroll_display` emits one event per call. With no consumer, every call must return and no
    // event may be lost. The work runs on a separate thread with a timeout so that a blocking
    // send fails the test instead of hanging it.
    #[test]
    fn send_event_never_blocks_nor_drops_without_consumer() {
        const CALLS: usize = 1_000;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut term = Term::new(
                term::Config::default(),
                &TermSize::new(80, 24),
                EventProxy(tx),
            );
            for _ in 0..CALLS {
                term.scroll_display(Scroll::Bottom);
            }
            let _ = done_tx.send(());
        });

        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("send_event blocked without a consumer");

        let mut received = 0;
        while rx.try_recv().is_ok() {
            received += 1;
        }
        assert_eq!(received, CALLS, "events were dropped");
    }

    // gridspace patch 18: the wheel follows the app's mouse mode.
    #[test]
    fn wheel_reports_to_apps_that_track_the_mouse() {
        let at = Point::new(Line(3), Column(9));
        let none = Modifiers::empty();
        // Claude Code's fullscreen mode: alt screen + click tracking + SGR.
        let claude = TermMode::ALT_SCREEN
            | TermMode::ALTERNATE_SCROLL
            | TermMode::MOUSE_REPORT_CLICK
            | TermMode::SGR_MOUSE;
        assert_eq!(
            wheel_bytes(claude, 2, at, none),
            Some(b"\x1b[<64;10;4M\x1b[<64;10;4M".to_vec()),
            "wheel up = button 64 per line, not arrow keys"
        );
        assert_eq!(
            wheel_bytes(claude, -1, at, none),
            Some(b"\x1b[<65;10;4M".to_vec())
        );
        assert_eq!(
            wheel_bytes(claude, 1, at, Modifiers::SHIFT),
            Some(b"\x1b[<68;10;4M".to_vec()),
            "modifiers are reported like a click's"
        );
        // Mouse tracking without SGR: the old X10 encoding.
        assert_eq!(
            wheel_bytes(TermMode::MOUSE_REPORT_CLICK, 1, at, none),
            Some(vec![0x1b, b'[', b'M', 32 + 64, 32 + 1 + 9, 32 + 1 + 3])
        );
        // Alt screen without mouse tracking (less, man): arrow keys.
        assert_eq!(
            wheel_bytes(
                TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL,
                2,
                at,
                none
            ),
            Some(b"\x1bOA\x1bOA".to_vec())
        );
        // A plain shell: nothing is sent, the view scrolls back instead.
        assert_eq!(wheel_bytes(TermMode::default(), 3, at, none), None);
        assert_eq!(wheel_bytes(TermMode::default(), 0, at, none), None);
    }

    // gridspace patch 15 (find-in-pane).
    #[test]
    fn escape_literal_escapes_regex_syntax_only() {
        assert_eq!(escape_literal("needle"), "needle");
        assert_eq!(
            escape_literal(r"a.b+c*d?e(f)g|h[i]j{k}l^m$n\o"),
            r"a\.b\+c\*d\?e\(f\)g\|h\[i\]j\{k\}l\^m\$n\\o"
        );
        assert_eq!(escape_literal("C:\\work - x #1 & y"), "C:\\\\work - x #1 & y");
        // Every escaped query must still build a search.
        assert!(RegexSearch::new(&escape_literal(r"(.*[{\^$|?+")).is_ok());
    }

    struct NoEvents;
    impl EventListener for NoEvents {}

    /// A 20x5 terminal (plenty of scrollback) that was sent `text`.
    fn term_with(text: &str) -> Term<NoEvents> {
        let mut term =
            Term::new(term::Config::default(), &TermSize::new(20, 5), NoEvents);
        let mut parser: alacritty_terminal::vte::ansi::Processor =
            alacritty_terminal::vte::ansi::Processor::new();
        parser.advance(&mut term, text.replace('\n', "\r\n").as_bytes());
        term
    }

    fn selected(term: &Term<NoEvents>) -> String {
        term.selection_to_string().unwrap_or_default()
    }

    #[test]
    fn find_steps_through_matches_and_wraps() {
        let mut text = String::from("needle one\n");
        for i in 0..30 {
            text.push_str(&format!("row {i}\n"));
        }
        text.push_str("NEEDLE two\nneedle three\nend");
        let mut term = term_with(&text);
        assert!(term.history_size() > 0, "the first match is in scrollback");

        // Lower-case query: case-insensitive, newest first.
        assert_eq!(find_in(&mut term, "needle", FindStep::First), Some((3, 3)));
        assert_eq!(selected(&term), "needle");
        assert_eq!(find_in(&mut term, "needle", FindStep::Older), Some((2, 3)));
        assert_eq!(selected(&term), "NEEDLE");
        assert_eq!(find_in(&mut term, "needle", FindStep::Older), Some((1, 3)));
        // The oldest match was scrolled into view.
        assert!(term.grid().display_offset() > 0);
        // Wraps both ways.
        assert_eq!(find_in(&mut term, "needle", FindStep::Older), Some((3, 3)));
        assert_eq!(find_in(&mut term, "needle", FindStep::Newer), Some((1, 3)));
        assert_eq!(find_in(&mut term, "needle", FindStep::First), Some((3, 3)));

        // A capital makes it case-sensitive.
        assert_eq!(find_in(&mut term, "NEEDLE", FindStep::First), Some((1, 1)));
        assert_eq!(selected(&term), "NEEDLE");

        // No match (or an empty query) drops the selection.
        assert_eq!(find_in(&mut term, "haystack", FindStep::First), None);
        assert!(term.selection.is_none());
        find_in(&mut term, "needle", FindStep::First);
        assert_eq!(find_in(&mut term, "", FindStep::First), None);
        assert!(term.selection.is_none());
    }

    #[test]
    fn find_treats_the_query_as_plain_text() {
        let mut term = term_with("axb\na.b\n(x)\n");
        assert_eq!(find_in(&mut term, "a.b", FindStep::First), Some((1, 1)));
        assert_eq!(selected(&term), "a.b");
        assert_eq!(find_in(&mut term, "(x)", FindStep::First), Some((1, 1)));
        assert_eq!(find_in(&mut term, "x)|(", FindStep::First), None);
    }
}

// Real-PTY counterpart to the synthetic test above. A bounded channel loses events from an actual
// terminal session, not just from a loop with no consumer. `Bell` is the instrument: alacritty
// emits exactly one per BEL byte (`term/mod.rs::bell`), so a program printing N bells gives a known
// expected count and the loss can be measured. The same channel carries `PtyWrite` and `Exit`,
// where a loss cannot be counted, it just breaks the session.
//
// Unix only: the flood is produced by a POSIX shell (`printf`, `seq`), which the Windows runner
// does not have.
#[cfg(all(test, unix))]
mod real_pty_tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc::error::TryRecvError;

    const BELLS: usize = 5_000;

    // A real shell that prints BELLS bell bytes and then exits. Real PTY output, no hand-injected
    // events.
    fn flood_settings(bells: usize) -> BackendSettings {
        BackendSettings {
            program: "/bin/bash".to_string(),
            args: vec![
                "-c".to_string(),
                format!("printf '\\a%.0s' $(seq 1 {bells})"),
            ],
            env: HashMap::new(),
            working_directory: None,
        }
    }

    struct Drained {
        bells: usize,
        exit: bool,
    }

    // Aggressive consumer: tight loop, no per-event work, 1 ms sleep only when the queue is empty.
    // A real client does one batch per rendered frame, so whatever is lost here is lost a fortiori
    // in an application.
    fn drain(
        rx: &mut mpsc::UnboundedReceiver<Event>,
        budget: Duration,
    ) -> Drained {
        let deadline = Instant::now() + budget;
        let mut out = Drained {
            bells: 0,
            exit: false,
        };
        loop {
            match rx.try_recv() {
                Ok(Event::Bell) => out.bells += 1,
                Ok(Event::Exit) => {
                    out.exit = true;
                    return out;
                },
                Ok(_) => {},
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        return out;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                },
                Err(TryRecvError::Disconnected) => return out,
            }
        }
    }

    #[test]
    fn real_pty_flood_keeps_every_event() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _backend =
            Backend::new(1, tx, flood_settings(BELLS)).expect("pty must start");

        let got = drain(&mut rx, Duration::from_secs(10));

        assert_eq!(
            got.bells,
            BELLS,
            "lost {} of {BELLS} Bell events from a real PTY",
            BELLS - got.bells
        );
        assert!(
            got.exit,
            "Exit was lost: the stream would later panic with \
             \"terminal event channel closed unexpected\""
        );
    }
}
