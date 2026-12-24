pub mod actions;
pub mod bindings;
pub mod settings;

mod backend;
mod boxdraw;
mod clipimage;
pub mod links;
mod font;
mod terminal;
mod theme;
mod view;

pub use alacritty_terminal::event::Event as AlacrittyEvent;
// gridspace patch: let the app add its own key bindings (Passthrough).
pub use bindings::{Binding, BindingAction, InputKind};
pub use alacritty_terminal::index::Point as AlacrittyPoint;
pub use alacritty_terminal::selection::SelectionType;
pub use alacritty_terminal::term::TermMode;
pub use backend::Command as BackendCommand;
// gridspace patch: find-in-pane (`Terminal::find`).
pub use backend::{FindStep, LinkAction, MouseButton};
pub use links::LinkTarget;
pub use terminal::{Command, Event, Terminal};
pub use theme::{ColorPalette, Theme};
pub use view::TerminalView;

/// gridspace patch: lines one mouse-wheel notch moves (Windows' "lines per
/// notch", 3 by default). Set by the app from the system or its own setting.
static WHEEL_LINES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(3);

pub fn set_wheel_lines(lines: u32) {
    WHEEL_LINES.store(lines.clamp(1, 100), std::sync::atomic::Ordering::Relaxed);
}

pub fn wheel_lines() -> u32 {
    WHEEL_LINES.load(std::sync::atomic::Ordering::Relaxed)
}
