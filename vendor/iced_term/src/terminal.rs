use crate::actions::Action;
use crate::backend;
use crate::bindings::{Binding, BindingAction, BindingsLayout, InputKind};
use crate::font::TermFont;
use crate::settings::{FontSettings, Settings, ThemeSettings};
use crate::theme::{ColorPalette, Theme};
use crate::AlacrittyEvent;
use iced::futures::stream::BoxStream;
use iced::futures::{SinkExt, StreamExt};
use iced::widget::canvas::Cache;
use iced::Subscription;
use std::hash::{Hash, Hasher};
use std::io::Result;
use std::sync::Arc;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub enum Event {
    BackendCall(u64, backend::Command),
}

#[derive(Debug, Clone)]
pub enum Command {
    ChangeTheme(Box<ColorPalette>),
    ChangeFont(FontSettings),
    AddBindings(Vec<(Binding<InputKind>, BindingAction)>),
    ProxyToBackend(backend::Command),
}

pub struct Terminal {
    pub id: u64,
    widget_id: iced::widget::Id,
    pub(crate) font: TermFont,
    pub(crate) theme: Theme,
    pub(crate) cache: Cache,
    pub(crate) bindings: BindingsLayout,
    pub(crate) backend: backend::Backend,
    backend_event_rx: Arc<Mutex<UnboundedReceiver<AlacrittyEvent>>>,
}

impl Terminal {
    pub fn new(id: u64, settings: Settings) -> Result<Self> {
        let (backend_event_tx, backend_event_rx) = mpsc::unbounded_channel();
        let theme = Theme::new(settings.theme);
        let font = TermFont::new(settings.font);

        Ok(Self {
            id,
            widget_id: iced::widget::Id::unique(),
            font,
            theme,
            bindings: BindingsLayout::default(),
            cache: Cache::default(),
            backend: backend::Backend::new(
                id,
                backend_event_tx,
                settings.backend,
            )?,
            backend_event_rx: Arc::new(Mutex::new(backend_event_rx)),
        })
    }

    pub fn widget_id(&self) -> &iced::widget::Id {
        &self.widget_id
    }

    pub fn subscription(&self) -> Subscription<Event> {
        let data = TerminalSubscriptionData {
            id: self.id,
            event_receiver: self.backend_event_rx.clone(),
        };

        Subscription::run_with(data, terminal_subscription_stream)
    }

    /// The terminal's text, scrollback first and the visible screen last, one
    /// `String` per line.
    ///
    /// For callers that need to read what the terminal shows rather than only
    /// draw it: scraping the output of a command an application wrote into the
    /// PTY itself, asserting on a terminal's contents in a test, or handing the
    /// screen to an accessibility layer. [`Self::handle`] can write into the
    /// PTY already; this is the other half of that conversation.
    ///
    /// A line is a *logical* line, not a grid row: output that wrapped across
    /// the terminal's width comes back joined, so a reader is not looking at
    /// where the window happened to be split. Trailing blanks are trimmed.
    pub fn text(&self) -> Vec<String> {
        self.backend.text()
    }

    /// gridspace patch: find-in-pane. Selects the match of `query` (plain
    /// text, smart case) that `step` lands on, scrolls it into view and
    /// returns `(position, total)` counted from the oldest match; `None` and
    /// no selection when nothing matches. Clear the selection afterwards with
    /// `Command::ProxyToBackend(BackendCommand::ClearSelection)`.
    pub fn find(
        &mut self,
        query: &str,
        step: backend::FindStep,
    ) -> Option<(usize, usize)> {
        let found = self.backend.find(query, step);
        self.sync_and_redraw();
        found
    }

    /// gridspace patch: the modes the app in the terminal switched on
    /// (alternate screen, mouse reporting, ...).
    pub fn mode(&self) -> alacritty_terminal::term::TermMode {
        self.backend.renderable_content().terminal_mode
    }

    /// gridspace patch 19: paste `text` the way Ctrl+V does: in bracketed
    /// paste when the program asked for it (Claude Code's input box, a
    /// shell's line editor), so it arrives as one block, not as keystrokes.
    pub fn paste(&mut self, text: &str) {
        let bracketed = self
            .backend
            .renderable_content()
            .terminal_mode
            .contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        let bytes = crate::view::wrap_bracketed_paste(
            text.as_bytes().to_vec(),
            bracketed,
        );
        self.handle(Command::ProxyToBackend(backend::Command::Write(bytes)));
    }

    /// gridspace patch (tests): a click on the visible text `needle` (its
    /// first character, the newest match), the way the view's mouse handler
    /// asks for it: hover, then open. Returns what the backend answered.
    pub fn click_text(&mut self, needle: &str) -> Option<crate::actions::Action> {
        let point = self.backend.locate(needle)?;
        self.handle(Command::ProxyToBackend(backend::Command::ProcessLink(backend::LinkAction::Hover, point)));
        Some(self.handle(Command::ProxyToBackend(backend::Command::ProcessLink(backend::LinkAction::Open, point))))
    }

    /// gridspace patch: the selected text, if anything is selected.
    pub fn selection_text(&self) -> Option<String> {
        let text = self.backend.selectable_content();
        (!text.is_empty()).then_some(text)
    }

    pub fn handle(&mut self, cmd: Command) -> Action {
        let mut action = Action::default();

        match cmd {
            Command::ChangeTheme(color_pallete) => {
                self.theme = Theme::new(ThemeSettings::new(color_pallete));
            },
            Command::ChangeFont(font_settings) => {
                self.font = TermFont::new(font_settings);
            },
            Command::AddBindings(bindings) => {
                self.bindings.add_bindings(bindings);
            },
            Command::ProxyToBackend(cmd) => {
                action = self.backend.handle(cmd);
            },
        };

        self.sync_and_redraw();
        action
    }

    fn sync_and_redraw(&mut self) {
        self.sync_font();
        self.backend.sync();
        self.redraw();
    }

    fn sync_font(&mut self) {
        self.font.sync();
        self.backend
            .handle(backend::Command::Resize(None, Some(self.font.measure)));
    }

    fn redraw(&mut self) {
        self.cache.clear();
    }
}

#[derive(Clone)]
struct TerminalSubscriptionData {
    id: u64,
    event_receiver: Arc<Mutex<UnboundedReceiver<AlacrittyEvent>>>,
}

impl Hash for TerminalSubscriptionData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

fn terminal_subscription_stream(
    data: &TerminalSubscriptionData,
) -> BoxStream<'static, Event> {
    let id = data.id;
    let event_receiver = data.event_receiver.clone();
    // gridspace patch: end the stream quietly when either side is gone. The
    // event channel closes when the app drops the terminal (closing a pane),
    // and on a busy UI thread that can happen before iced drops this stream:
    // the old `panic!` there aborted the whole app (release builds use
    // panic = "abort"). After `Exit` the old loop also spun on a closed
    // channel until the stream was dropped.
    iced::stream::channel(1000, async move |mut output| {
        loop {
            let Some(event) = event_receiver.lock().await.recv().await else { return };
            let event = Event::BackendCall(id, backend::Command::ProcessAlacrittyEvent(event));
            if output.send(event).await.is_err() {
                return;
            }
        }
    })
    .boxed()
}
