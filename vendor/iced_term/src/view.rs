use crate::backend::{
    Backend, Command, LinkAction, MouseButton, RenderableContent,
};
use crate::bindings::{BindingAction, BindingsLayout, InputKind};
use crate::terminal::{Event, Terminal};
use crate::theme::TerminalStyle;
use alacritty_terminal::index::Point as TerminalGridPoint;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::{cell, TermMode};
use alacritty_terminal::vte::ansi::{self as ansi, NamedColor};
use iced::alignment::Vertical;
use iced::font::{Style as FontStyle, Weight as FontWeight};
use iced::mouse::{Cursor, ScrollDelta};
use iced::widget::canvas::{Frame, Path, Text};
use iced::widget::container;
use iced::{Color, Element, Font, Length, Point, Rectangle, Size, Theme};
use iced_core::clipboard::Kind as ClipboardKind;
use iced_core::keyboard::{Key, Modifiers};
use iced_core::mouse::{self, Click};
use iced_core::text::{Alignment, LineHeight, Shaping};
use iced_core::widget::operation::{self, Focusable};
use iced_graphics::core::widget::{tree, Tree};
use iced_graphics::core::Widget;
use iced_graphics::geometry::Stroke;
use std::time::{Duration, Instant};

pub struct TerminalView<'a> {
    term: &'a Terminal,
}

impl<'a> TerminalView<'a> {
    pub fn show(term: &'a Terminal) -> Element<'a, Event> {
        container(Self { term })
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| term.theme.container_style())
            .into()
    }

    pub fn focus<Message: 'static>(
        id: iced::widget::Id,
    ) -> iced::Task<Message> {
        iced::widget::operation::focus(id)
    }

    fn is_cursor_in_layout(
        &self,
        cursor: Cursor,
        layout: iced_graphics::core::Layout<'_>,
    ) -> bool {
        if let Some(cursor_position) = cursor.position() {
            let layout_position = layout.position();
            let layout_size = layout.bounds();
            let is_triggered = cursor_position.x >= layout_position.x
                && cursor_position.y >= layout_position.y
                && cursor_position.x < (layout_position.x + layout_size.width)
                && cursor_position.y < (layout_position.y + layout_size.height);

            return is_triggered;
        }

        false
    }

    fn is_cursor_hovered_hyperlink(&self, state: &TerminalViewState) -> bool {
        let content = self.term.backend.renderable_content();
        if let Some(hyperlink_range) = &content.hovered_hyperlink {
            return hyperlink_range.contains(&state.mouse_position_on_grid);
        }

        false
    }

    fn handle_resize(
        &mut self,
        state: &mut TerminalViewState,
        layout: iced_graphics::core::Layout<'_>,
        shell: &mut iced_graphics::core::Shell<'_, Event>,
    ) {
        let layout_size = layout.bounds().size();
        if state.size != layout_size {
            state.size = layout_size;
            let cmd = Command::Resize(
                Some(layout_size),
                Some(self.term.font.measure),
            );
            shell.publish(Event::BackendCall(self.term.id, cmd));
        }
    }

    fn handle_focus(
        &self,
        event: &iced_core::Event,
        state: &mut TerminalViewState,
        is_cursor_in_layout: bool,
    ) {
        use iced::Event::Mouse;
        use iced_core::mouse::{Button::Left, Event::ButtonPressed};

        if let Mouse(ButtonPressed(Left)) = event {
            state.focus = is_cursor_in_layout;
        }
    }

    fn handle_mouse_event(
        &self,
        state: &mut TerminalViewState,
        layout_position: Point,
        cursor_position: Point,
        event: &iced::mouse::Event,
    ) -> Vec<Command> {
        let mut commands = Vec::new();
        let terminal_content = self.term.backend.renderable_content();
        let terminal_mode = terminal_content.terminal_mode;

        match event {
            iced_core::mouse::Event::ButtonPressed(
                iced_core::mouse::Button::Left,
            ) => {
                if !state.is_focused() {
                    return Vec::default();
                }

                let on_link = self.is_cursor_hovered_hyperlink(state);
                Self::handle_left_button_pressed(
                    state,
                    &terminal_mode,
                    cursor_position,
                    layout_position,
                    on_link,
                    &mut commands,
                );
            },
            iced_core::mouse::Event::CursorMoved { position } => {
                if !state.is_focused() {
                    return Vec::default();
                }

                Self::handle_cursor_moved(
                    state,
                    self.term.backend.renderable_content(),
                    position,
                    layout_position,
                    &mut commands,
                );
            },
            iced_core::mouse::Event::ButtonReleased(
                iced_core::mouse::Button::Left,
            ) => {
                if !state.is_focused() {
                    return Vec::default();
                }

                Self::handle_button_released(
                    state,
                    &terminal_mode,
                    &self.term.bindings,
                    &mut commands,
                );
            },
            iced::mouse::Event::WheelScrolled { delta } => {
                // gridspace patch 18: the cell under the pointer, in screen
                // rows (a mouse report never counts the scrollback).
                let point = Backend::selection_point(
                    cursor_position.x - layout_position.x,
                    cursor_position.y - layout_position.y,
                    &terminal_content.terminal_size,
                    0,
                );
                // gridspace patch: a wheel notch moves the Windows "lines per
                // notch" (3 by default), not one line.
                let delta = notch_delta(*delta, crate::wheel_lines());
                Self::handle_wheel_scrolled(
                    state,
                    delta,
                    &self.term.font.measure,
                    point,
                    &mut commands,
                );
            },
            _ => {},
        }

        commands
    }

    fn handle_left_button_pressed(
        state: &mut TerminalViewState,
        terminal_mode: &TermMode,
        cursor_position: Point,
        layout_position: Point,
        on_link: bool,
        commands: &mut Vec<Command>,
    ) {
        // gridspace patch: a click on a link opens it on release. A program
        // that reads the mouse (Claude's fullscreen view) does not get the
        // press, unless the pointer moves off the cell (a drag after all).
        state.link_press = on_link.then_some(state.mouse_position_on_grid);
        if on_link && terminal_mode.intersects(TermMode::MOUSE_MODE) {
            state.is_dragged = true;
            return;
        }
        let cmd = if terminal_mode.intersects(TermMode::MOUSE_MODE) {
            Command::MouseReport(
                MouseButton::LeftButton,
                state.keyboard_modifiers,
                state.mouse_position_on_grid,
                true,
            )
        } else {
            let current_click = Click::new(
                cursor_position,
                mouse::Button::Left,
                state.last_click,
            );
            let selection_type = match current_click.kind() {
                mouse::click::Kind::Single => SelectionType::Simple,
                mouse::click::Kind::Double => SelectionType::Semantic,
                mouse::click::Kind::Triple => SelectionType::Lines,
            };
            state.last_click = Some(current_click);
            Command::SelectStart(
                selection_type,
                (
                    cursor_position.x - layout_position.x,
                    cursor_position.y - layout_position.y,
                ),
            )
        };
        commands.push(cmd);
        state.is_dragged = true;
    }

    fn handle_cursor_moved(
        state: &mut TerminalViewState,
        terminal_content: &RenderableContent,
        position: &Point,
        layout_position: Point,
        commands: &mut Vec<Command>,
    ) {
        let cursor_x = position.x - layout_position.x;
        let cursor_y = position.y - layout_position.y;
        let before = state.mouse_position_on_grid;
        state.mouse_position_on_grid = Backend::selection_point(
            cursor_x,
            cursor_y,
            &terminal_content.terminal_size,
            terminal_content.grid.display_offset(),
        );
        let moved = before != state.mouse_position_on_grid;

        // Handle command or selection update based on terminal mode and modifiers
        if state.is_dragged {
            let terminal_mode = terminal_content.terminal_mode;
            // gridspace patch: a press on a link that moves off its cell is a
            // drag after all. In mouse mode the press was held back: send it.
            if let Some(at) = state.link_press.filter(|p| *p != state.mouse_position_on_grid) {
                state.link_press = None;
                if terminal_mode.intersects(TermMode::MOUSE_MODE) {
                    commands.push(Command::MouseReport(
                        MouseButton::LeftButton,
                        state.keyboard_modifiers,
                        at,
                        true,
                    ));
                }
            }
            // Report drags when the app requested button-motion (1002) or
            // any-motion (1003) tracking. Checking only MOUSE_MOTION left
            // 1002-mode apps (e.g. tmux with `mouse on`) seeing press and
            // release but never the drag, while the widget drew its own
            // selection over the app's — two selection systems at once.
            let cmd = if terminal_mode
                .intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
            {
                Command::MouseReport(
                    MouseButton::LeftMove,
                    state.keyboard_modifiers,
                    state.mouse_position_on_grid,
                    true,
                )
            } else {
                Command::SelectUpdate((cursor_x, cursor_y))
            };
            commands.push(cmd);
        } else if moved || !state.hovering {
            // gridspace patch: links and paths light up under the pointer
            // (no Ctrl needed); asked again only when the cell changes.
            state.hovering = true;
            commands.push(Command::ProcessLink(
                LinkAction::Hover,
                state.mouse_position_on_grid,
            ));
        }
    }

    fn handle_button_released(
        state: &mut TerminalViewState,
        terminal_mode: &TermMode,
        bindings: &BindingsLayout, // Use the actual type of your bindings here
        commands: &mut Vec<Command>,
    ) {
        let was_dragged = state.is_dragged;
        state.is_dragged = false;
        state.next_autoscroll = None;

        // gridspace patch: a click on a link (press and release on it) opens
        // it; in mouse mode the program gets neither half of that click.
        if state.link_press.take().is_some() {
            if was_dragged && !terminal_mode.intersects(TermMode::MOUSE_MODE) {
                // Clears the empty selection the press started.
                commands.push(Command::ClearSelection);
            }
            commands.push(Command::ProcessLink(
                LinkAction::Open,
                state.mouse_position_on_grid,
            ));
            return;
        }

        if terminal_mode.intersects(TermMode::MOUSE_MODE) {
            commands.push(Command::MouseReport(
                MouseButton::LeftButton,
                state.keyboard_modifiers,
                state.mouse_position_on_grid,
                false,
            ));
        } else if was_dragged {
            // gridspace patch: copy on select, as Windows Terminal can.
            commands.push(Command::SelectionFinished);
        }

        if bindings.get_action(
            InputKind::Mouse(iced_core::mouse::Button::Left),
            state.keyboard_modifiers,
            *terminal_mode,
        ) == BindingAction::LinkOpen
        {
            commands.push(Command::ProcessLink(
                LinkAction::Open,
                state.mouse_position_on_grid,
            ));
        }
    }

    fn handle_wheel_scrolled(
        state: &mut TerminalViewState,
        delta: ScrollDelta,
        font_measure: &Size<f32>,
        point: TerminalGridPoint,
        commands: &mut Vec<Command>,
    ) {
        let mods = state.keyboard_modifiers;
        match delta {
            ScrollDelta::Lines { y, .. } => {
                let lines = y.signum() * y.abs().round();
                commands.push(Command::Wheel(lines as i32, point, mods));
            },
            ScrollDelta::Pixels { y, .. } => {
                state.scroll_pixels += y;
                let line_height = font_measure.height; // Assume this method exists and gives the height of a line
                let lines = (state.scroll_pixels / line_height).trunc();
                state.scroll_pixels %= line_height;
                if lines != 0.0 {
                    commands.push(Command::Wheel(lines as i32, point, mods));
                }
            },
        }
    }

    fn handle_keyboard_event(
        &self,
        state: &mut TerminalViewState,
        clipboard: &mut dyn iced_graphics::core::Clipboard,
        event: &iced::keyboard::Event,
    ) -> Option<Command> {
        let mut binding_action = BindingAction::Ignore;
        let last_content = self.term.backend.renderable_content();
        match event {
            iced::keyboard::Event::ModifiersChanged(m) => {
                // gridspace patch: links light up without Ctrl (see
                // handle_cursor_moved), so a modifier changes nothing here.
                state.keyboard_modifiers = *m;
                return None;
            },
            iced::keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            } => match &key {
                // Use the physical character key for bindings even when text is None (e.g., Ctrl/Cmd combos)
                Key::Character(k) => {
                    let lower = k.to_ascii_lowercase();
                    binding_action = self.term.bindings.get_action(
                        InputKind::Char(lower),
                        state.keyboard_modifiers,
                        last_content.terminal_mode,
                    );

                    // If no binding matched, only write printable text (when provided)
                    if binding_action == BindingAction::Ignore {
                        // gridspace patch: Alt+key reaches the program as ESC
                        // + key (Claude Code on Windows: Alt+V pastes an
                        // image). Ctrl+Alt is AltGr on many layouts: left alone.
                        if modifiers.alt() && !modifiers.control() {
                            let s = text.as_deref().unwrap_or(k.as_str());
                            let mut bytes = vec![0x1b];
                            bytes.extend_from_slice(s.as_bytes());
                            return Some(Command::Write(bytes));
                        }
                        if let Some(c) = text {
                            return Some(Command::Write(c.as_bytes().to_vec()));
                        }
                    }
                },
                Key::Named(code) => {
                    binding_action = self.term.bindings.get_action(
                        InputKind::KeyCode(*code),
                        *modifiers,
                        last_content.terminal_mode,
                    );
                },
                _ => {},
            },
            _ => {},
        }

        match binding_action {
            BindingAction::Char(c) => {
                let mut buf = [0, 0, 0, 0];
                let str = c.encode_utf8(&mut buf);
                return Some(Command::Write(str.as_bytes().to_vec()));
            },
            BindingAction::Esc(seq) => {
                return Some(Command::Write(seq.as_bytes().to_vec()));
            },
            BindingAction::Paste => {
                return self.paste_command(clipboard);
            },
            BindingAction::Copy => {
                clipboard.write(
                    ClipboardKind::Standard,
                    self.term.backend.selectable_content(),
                );
            },
            BindingAction::CopyOrInterrupt => {
                let selected = self.term.backend.selectable_content();
                if selected.is_empty() {
                    return Some(Command::Write(vec![0x03]));
                }
                clipboard.write(ClipboardKind::Standard, selected);
                return Some(Command::ClearSelection);
            },
            _ => {},
        };

        None
    }

    /// gridspace patch: paste clipboard text; when the clipboard holds only
    /// an image (a screenshot), save it as a PNG and paste its path instead,
    /// which Claude Code attaches as an image.
    fn paste_command(
        &self,
        clipboard: &mut dyn iced_graphics::core::Clipboard,
    ) -> Option<Command> {
        let text = clipboard
            .read(ClipboardKind::Standard)
            .filter(|t| !t.is_empty())
            .or_else(|| {
                crate::clipimage::save_clipboard_image().map(|p| {
                    let p = p.display().to_string();
                    if p.contains(' ') {
                        format!("\"{p}\"")
                    } else {
                        p
                    }
                })
            })?;
        let bracketed = self
            .term
            .backend
            .renderable_content()
            .terminal_mode
            .contains(TermMode::BRACKETED_PASTE);
        Some(Command::Write(wrap_bracketed_paste(
            text.into_bytes(),
            bracketed,
        )))
    }

    /// gridspace patch: right-click copies the selection if there is one,
    /// otherwise pastes (Windows Terminal behaviour).
    fn right_click_command(
        &self,
        clipboard: &mut dyn iced_graphics::core::Clipboard,
    ) -> Option<Command> {
        let selected = self.term.backend.selectable_content();
        if selected.is_empty() {
            return self.paste_command(clipboard);
        }
        clipboard.write(ClipboardKind::Standard, selected);
        Some(Command::ClearSelection)
    }
}

impl Widget<Event, Theme, iced::Renderer> for TerminalView<'_> {
    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TerminalViewState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TerminalViewState::new(self.term.id))
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<TerminalViewState>();
        if state.terminal_id != self.term.id {
            tree.state = self.state();
        }
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &iced_core::layout::Limits,
    ) -> iced_core::layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fill, Size::ZERO);
        iced::advanced::layout::Node::new(size)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: iced_core::Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn operation::Operation,
    ) {
        let state = tree.state.downcast_mut::<TerminalViewState>();
        let wid = self.term.widget_id();
        operation.focusable(Some(wid), layout.bounds(), state);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &Theme,
        _style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout,
        _cursor: Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<TerminalViewState>();
        let content = self.term.backend.renderable_content();
        let term_size = content.terminal_size;
        let cell_width = term_size.cell_width as f32;
        let cell_height = term_size.cell_height as f32;
        let font_size = self.term.font.size;
        let font_scale_factor = self.term.font.scale_factor;
        let layout_offset_x = layout.position().x;
        let layout_offset_y = layout.position().y;

        let geom = self.term.cache.draw(renderer, viewport.size(), |frame| {
            // Precompute constants used in the inner loop
            let display_offset = content.grid.display_offset() as f32;
            let cell_size = Size::new(cell_width, cell_height);
            let half_w = cell_width * 0.5;
            let half_h = cell_height * 0.5;
            // We use the background pallete color as a default
            // because the widget global background color must be the same
            let default_bg = self
                .term
                .theme
                .get_color(ansi::Color::Named(NamedColor::Background));

            let mut last_line: Option<i32> = None;
            let mut bg_batch_rect = BackgroundRect::default();
            let mut fg_ops: Vec<FgOp> = Vec::new();
            let mut run: Option<TextRun> = None;

            for indexed in content.grid.display_iter() {
                // Compute per-cell geometry cheaply
                let line = indexed.point.line.0;
                let col = indexed.point.column.0 as f32;

                // Resolve position point for this cell
                let x = layout_offset_x + (col * cell_width);
                let y = layout_offset_y
                    + (((line as f32) + display_offset) * cell_height);
                let cell_center_y = y + half_h;
                let cell_center_x = x + half_w;

                // Resolve colors for this cell
                let mut fg = self.term.theme.get_color(indexed.fg);
                let mut bg = self.term.theme.get_color(indexed.bg);
                // Pre-swap background: the block cursor is painted in the
                // cell's (pre-swap) fg, so this is the contrasting color
                // for the glyph under it regardless of INVERSE/selection.
                let cell_bg = bg;

                // If the new line was detected,
                // need to flush pending background rect and init the new one
                if last_line != Some(line) {
                    if bg_batch_rect.can_flush() {
                        let line = last_line.unwrap_or(line);
                        frame.fill(
                            &bg_batch_rect.build(line),
                            bg_batch_rect.color,
                        );
                    }

                    last_line = Some(line);
                    bg_batch_rect = BackgroundRect::default()
                        .with_cell_height(cell_height)
                        .with_display_offset(display_offset)
                        .with_layout_offset_y(layout_offset_y);
                }

                // Handle dim, inverse, and selected text
                if indexed
                    .cell
                    .flags
                    .intersects(cell::Flags::DIM | cell::Flags::DIM_BOLD)
                {
                    fg.a *= 0.7;
                }
                if indexed.cell.flags.contains(cell::Flags::INVERSE)
                    || content
                        .selectable_range
                        .is_some_and(|r| r.contains(indexed.point))
                {
                    std::mem::swap(&mut fg, &mut bg);
                }

                // Batch draw backgrounds: skip default background (container already paints it)
                if bg != default_bg {
                    if bg_batch_rect.can_extend(bg, x) {
                        // Same color and contiguous: extend current run
                        bg_batch_rect.extend(cell_width);
                    } else {
                        // New colored run (or non-contiguous): flush previous run if any
                        if bg_batch_rect.can_flush() {
                            frame.fill(
                                &bg_batch_rect.build(line),
                                bg_batch_rect.color,
                            );
                        }

                        // Start a new run but do not draw yet; wait for potential extensions
                        bg_batch_rect = BackgroundRect::default()
                            .with_cell_height(cell_height)
                            .with_display_offset(display_offset)
                            .with_layout_offset_y(layout_offset_y)
                            .activate()
                            .with_color(bg)
                            .with_start_x(x)
                            .with_width(cell_width);
                    }
                } else if bg_batch_rect.can_flush() {
                    // Background returns to default, flush current background rect and init the new one
                    frame.fill(&bg_batch_rect.build(line), bg_batch_rect.color);

                    bg_batch_rect = BackgroundRect::default()
                        .with_cell_height(cell_height)
                        .with_display_offset(display_offset)
                        .with_layout_offset_y(layout_offset_y);
                }

                // Draw hovered hyperlink underline (rare; keep per-cell for correctness)
                if content.hovered_hyperlink.as_ref().is_some_and(|range| {
                    range.contains(&indexed.point)
                        && range.contains(&state.mouse_position_on_grid)
                }) || indexed.cell.flags.contains(cell::Flags::UNDERLINE)
                {
                    let underline_height = y + cell_size.height;
                    fg_ops.push(FgOp::Line(
                        Point::new(x, underline_height),
                        Point::new(x + cell_size.width, underline_height),
                        font_size * 0.15,
                        fg,
                    ));
                }

                // Handle cursor rendering
                if content.grid.cursor.point == indexed.point
                    && content.terminal_mode.contains(TermMode::SHOW_CURSOR)
                {
                    let cursor_color =
                        self.term.theme.get_color(content.cursor.fg);
                    fg_ops.push(FgOp::Rect(Point::new(x, y), cell_size, cursor_color));
                }

                // gridspace patch: text is drawn a run at a time (TextRun):
                // one fill_text per stretch of same-styled ASCII on a row
                // instead of one per cell. A run ends at a gap, a style or
                // colour change, the cursor, or any non-ASCII cell (those
                // still draw one by one, centred in their cell).
                let is_cursor = content.grid.cursor.point == indexed.point
                    && content.terminal_mode.contains(TermMode::SHOW_CURSOR);
                let col_index = indexed.point.column.0;
                if run
                    .as_ref()
                    .is_some_and(|r| r.line != line || r.next_col != col_index)
                {
                    flush_run(frame, &mut run, font_size, font_scale_factor);
                }
                if indexed.c == ' ' || indexed.c == '\t' {
                    // Blank: nothing to draw, but it keeps a run going.
                    if let Some(r) = run.as_mut() {
                        r.push(' ');
                    }
                } else {
                    // The glyph under the block cursor must contrast with
                    // the cursor rect (painted above in the cell's pre-swap
                    // fg). Using the post-swap bg — or gating this on
                    // APP_CURSOR, a keypad mode unrelated to rendering —
                    // made the glyph invisible whenever the cell was
                    // INVERSE or inside a selection.
                    if is_cursor {
                        fg = cell_bg;
                    }
                    // Resolve font style (bold/italic) from cell flags
                    let mut font = self.term.font.font_type;
                    if indexed
                        .cell
                        .flags
                        .intersects(cell::Flags::BOLD | cell::Flags::DIM_BOLD)
                    {
                        font.weight = FontWeight::Bold;
                    }
                    if indexed.cell.flags.contains(cell::Flags::ITALIC) {
                        font.style = FontStyle::Italic;
                    }
                    if indexed.c.is_ascii_graphic() && !is_cursor {
                        match run.as_mut() {
                            Some(r) if r.color == fg && r.font == font => {
                                r.push(indexed.c)
                            },
                            _ => {
                                flush_run(
                                    frame,
                                    &mut run,
                                    font_size,
                                    font_scale_factor,
                                );
                                run = Some(TextRun {
                                    x,
                                    center_y: cell_center_y,
                                    line,
                                    next_col: col_index + 1,
                                    text: String::from(indexed.c),
                                    color: fg,
                                    font,
                                });
                            },
                        }
                    } else {
                        flush_run(frame, &mut run, font_size, font_scale_factor);
                        // gridspace patch: box drawing and blocks as shapes.
                        if crate::boxdraw::handles(indexed.c) {
                            fg_ops.push(FgOp::Box(indexed.c, x, y, fg));
                        } else {
                            // gridspace patch: symbols that have an emoji
                            // form (⏺ ✻ ✔ ▶ ...) fell back to colour Segoe UI
                            // Emoji; send them to the monochrome symbol font
                            // instead, which is what Windows Terminal shows.
                            if let Some(family) = symbol_family(indexed.c) {
                                font.family = family;
                            }
                            frame.fill_text(Text {
                                content: indexed.cell.c.to_string(),
                                position: Point::new(cell_center_x, cell_center_y),
                                font,
                                size: iced_core::Pixels(font_size),
                                color: fg,
                                align_x: Alignment::Center,
                                align_y: Vertical::Center,
                                shaping: if indexed.c.is_ascii() {
                                    Shaping::Basic
                                } else {
                                    Shaping::Advanced
                                },
                                line_height: LineHeight::Relative(
                                    font_scale_factor,
                                ),
                                ..Default::default()
                            });
                        }
                    }

                    // gridspace patch: strikethrough was not drawn.
                    if indexed.cell.flags.contains(cell::Flags::STRIKEOUT) {
                        fg_ops.push(FgOp::Line(
                            Point::new(x, cell_center_y),
                            Point::new(x + cell_size.width, cell_center_y),
                            (font_size * 0.08).max(1.0),
                            fg,
                        ));
                    }
                }
            }

            flush_run(frame, &mut run, font_size, font_scale_factor);

            // Flush any remaining background run at the end
            if bg_batch_rect.can_flush() {
                frame.fill(
                    &bg_batch_rect.build(last_line.unwrap_or(0)),
                    bg_batch_rect.color,
                );
            }

            // gridspace patch: paint foreground shapes only after every
            // background run. Background runs are flushed when the run ends,
            // i.e. after the cells in it, so shapes drawn in-loop were painted
            // over (Claude's logo: orange blocks on black came out black).
            // Text was unaffected because glyphs render in a layer above.
            for op in fg_ops.drain(..) {
                match op {
                    // gridspace patch: cells are a fractional width; shapes
                    // are snapped to whole pixels so they stay sharp and
                    // neighbouring cells' lines meet.
                    FgOp::Rect(p, s, color) => {
                        let x0 = p.x.round();
                        let x1 = (p.x + s.width).round();
                        frame.fill_rectangle(
                            Point::new(x0, p.y),
                            Size::new(x1 - x0, s.height),
                            color,
                        )
                    },
                    FgOp::Line(a, b, width, color) => frame.stroke(
                        &Path::line(a, b),
                        Stroke::default().with_width(width).with_color(color),
                    ),
                    FgOp::Box(c, bx, by, color) => {
                        let x0 = bx.round();
                        crate::boxdraw::draw(
                            frame,
                            c,
                            x0,
                            by,
                            (bx + cell_width).round() - x0,
                            cell_height,
                            color,
                        );
                    },
                }
            }
        });

        use iced::advanced::graphics::geometry::Renderer as _;
        renderer.draw_geometry(geom);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced_core::Event,
        layout: iced_graphics::core::Layout<'_>,
        cursor: Cursor,
        _renderer: &iced::Renderer,
        clipboard: &mut dyn iced_graphics::core::Clipboard,
        shell: &mut iced_graphics::core::Shell<'_, Event>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<TerminalViewState>();
        self.handle_resize(state, layout, shell);

        let is_cursor_in_layout = self.is_cursor_in_layout(cursor, layout);
        self.handle_focus(event, state, is_cursor_in_layout);

        // gridspace patch: right-click copy/paste, unless the program asked
        // for mouse reports (then the click is its business).
        if is_cursor_in_layout {
            if let iced::Event::Mouse(iced_core::mouse::Event::ButtonPressed(
                iced_core::mouse::Button::Right,
            )) = event
            {
                let mode = self.term.backend.renderable_content().terminal_mode;
                if !mode.intersects(TermMode::MOUSE_MODE) {
                    shell.capture_event();
                    if let Some(cmd) = self.right_click_command(clipboard) {
                        shell.publish(Event::BackendCall(self.term.id, cmd));
                    }
                    return;
                }
            }
        }

        use iced_core::mouse::{Button as MB, Event as ME};
        if let iced::Event::Mouse(ME::CursorMoved { position }) = event {
            state.pointer = Some(*position);
        }
        let commands = match event {
            iced::Event::Mouse(mouse_event) if is_cursor_in_layout => {
                let at = cursor.position().or(state.pointer).unwrap_or_default();
                self.handle_mouse_event(state, layout.position(), at, mouse_event)
            },
            // gridspace patch: a drag goes on outside the pane (the selection
            // follows the pointer, a release out there ends it).
            iced::Event::Mouse(m @ (ME::CursorMoved { .. } | ME::ButtonReleased(MB::Left))) if state.is_dragged => {
                let at = state.pointer.unwrap_or_default();
                self.handle_mouse_event(state, layout.position(), at, m)
            },
            // gridspace patch: the pointer left the pane: no link underline.
            // Not captured: the pane it moved to needs the event too.
            iced::Event::Mouse(ME::CursorMoved { .. } | ME::CursorLeft) if state.hovering => {
                state.hovering = false;
                let clear = Command::ProcessLink(LinkAction::Clear, state.mouse_position_on_grid);
                shell.publish(Event::BackendCall(self.term.id, clear));
                Vec::new()
            },
            iced::Event::Keyboard(keyboard_event) => {
                if !state.is_focused() {
                    return;
                }

                self.handle_keyboard_event(state, clipboard, keyboard_event)
                    .into_iter()
                    .collect()
            },
            _ => Vec::new(),
        };

        if !commands.is_empty() {
            shell.capture_event();
        }

        for cmd in commands {
            shell.publish(Event::BackendCall(self.term.id, cmd));
        }

        autoscroll(self.term, state, layout, shell);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: iced_core::Layout<'_>,
        cursor: iced_core::mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> iced_core::mouse::Interaction {
        let state = tree.state.downcast_ref::<TerminalViewState>();
        let mut cursor_mode = iced_core::mouse::Interaction::Idle;
        let terminal_mode =
            self.term.backend.renderable_content().terminal_mode;
        if self.is_cursor_in_layout(cursor, layout)
            && !terminal_mode.contains(TermMode::SGR_MOUSE)
        {
            cursor_mode = iced_core::mouse::Interaction::Text;
        }

        if self.is_cursor_hovered_hyperlink(state) {
            cursor_mode = iced_core::mouse::Interaction::Pointer;
        }

        cursor_mode
    }
}

/// gridspace patch: while a drag is held above or below the pane, scroll
/// it (faster the further out the pointer is) and stretch the selection,
/// as other programs do. Runs on every event and keeps itself going with
/// timed redraws while the pointer holds still.
fn autoscroll(
    term: &Terminal,
    state: &mut TerminalViewState,
    layout: iced_graphics::core::Layout<'_>,
    shell: &mut iced_graphics::core::Shell<'_, Event>,
) {
    let (true, Some(p)) = (state.is_dragged, state.pointer) else {
        state.next_autoscroll = None;
        return;
    };
    let b = layout.bounds();
    let over = if p.y < b.y {
        b.y - p.y
    } else if p.y > b.y + b.height {
        b.y + b.height - p.y
    } else {
        state.next_autoscroll = None;
        return;
    };
    let now = Instant::now();
    if state.next_autoscroll.is_none_or(|t| now >= t) {
        let cell_h = term.font.measure.height.max(1.0);
        let lines = (1.0 + over.abs() / cell_h).min(AUTOSCROLL_MAX_LINES).floor() as i32 * over.signum() as i32;
        let content = term.backend.renderable_content();
        for cmd in autoscroll_commands(state, content, p, b, lines) {
            shell.publish(Event::BackendCall(term.id, cmd));
        }
        state.next_autoscroll = Some(now + AUTOSCROLL_EVERY);
    }
    if let Some(t) = state.next_autoscroll {
        shell.request_redraw_at(t);
    }
}

/// gridspace patch: a wheel notch (a whole line in winit's terms) moves
/// `lines` lines; a touchpad's pixel deltas stay as they are.
fn notch_delta(delta: ScrollDelta, lines: u32) -> ScrollDelta {
    match delta {
        ScrollDelta::Lines { x, y } => ScrollDelta::Lines { x, y: y * lines as f32 },
        d => d,
    }
}

/// gridspace patch: drag auto-scroll speed (see `TerminalView::autoscroll`).
const AUTOSCROLL_EVERY: Duration = Duration::from_millis(40);
const AUTOSCROLL_MAX_LINES: f32 = 10.0;

/// One auto-scroll step: `lines` up (positive) or down, then the drag moves
/// to the pointer, held to the pane's top or bottom row. A program that reads
/// the mouse gets wheel and drag reports; otherwise the widget scrolls its
/// own history and stretches its own selection.
fn autoscroll_commands(
    state: &TerminalViewState,
    content: &RenderableContent,
    pointer: Point,
    bounds: Rectangle,
    lines: i32,
) -> Vec<Command> {
    let (x, y) = (pointer.x - bounds.x, pointer.y - bounds.y);
    let screen = Backend::selection_point(x, y, &content.terminal_size, 0);
    let mut out = vec![Command::Wheel(lines, screen, state.keyboard_modifiers)];
    let mode = content.terminal_mode;
    if mode.intersects(TermMode::MOUSE_MODE) {
        if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
            out.push(Command::MouseReport(MouseButton::LeftMove, state.keyboard_modifiers, screen, true));
        }
    } else {
        out.push(Command::SelectUpdate((x, y)));
    }
    out
}

/// gridspace patch: foreground shapes queued during the cell loop and painted
/// after all backgrounds (see the end of `draw`).
enum FgOp {
    Rect(Point, Size, Color),
    Line(Point, Point, f32, Color),
    Box(char, f32, f32, Color),
}

/// gridspace patch: consecutive same-styled ASCII cells on one row, drawn
/// with a single fill_text. Cells are exactly one font advance wide
/// (TerminalSize.cell_width), so the run's glyphs land on the cell grid.
struct TextRun {
    x: f32,
    center_y: f32,
    line: i32,
    next_col: usize,
    text: String,
    color: Color,
    font: Font,
}

impl TextRun {
    fn push(&mut self, c: char) {
        self.text.push(c);
        self.next_col += 1;
    }
}

fn flush_run(
    frame: &mut Frame,
    run: &mut Option<TextRun>,
    font_size: f32,
    font_scale_factor: f32,
) {
    let Some(r) = run.take() else { return };
    let content = r.text.trim_end();
    if content.is_empty() {
        return;
    }
    frame.fill_text(Text {
        content: content.to_string(),
        position: Point::new(r.x, r.center_y),
        font: r.font,
        size: iced_core::Pixels(font_size),
        color: r.color,
        align_x: Alignment::Left,
        align_y: Vertical::Center,
        shaping: Shaping::Basic,
        line_height: LineHeight::Relative(font_scale_factor),
        ..Default::default()
    });
}

/// gridspace patch: font family for symbols that would otherwise fall back to
/// a colour emoji font. Ranges: Misc Technical (⏺ ⎿), Geometric Shapes (▶ ●),
/// Misc Symbols (☐ ⚠), Dingbats (✻ ✔ ✘ ❯).
fn symbol_family(c: char) -> Option<iced::font::Family> {
    match c as u32 {
        0x2300..=0x23FF | 0x25A0..=0x25FF | 0x2600..=0x26FF | 0x2700..=0x27BF => {
            Some(iced::font::Family::Name("Segoe UI Symbol"))
        },
        _ => None,
    }
}

impl<'a> From<TerminalView<'a>> for Element<'a, Event, Theme, iced::Renderer> {
    fn from(widget: TerminalView<'a>) -> Self {
        Self::new(widget)
    }
}

#[derive(Debug, Clone)]
struct TerminalViewState {
    focus: bool,
    is_dragged: bool,
    last_click: Option<mouse::Click>,
    scroll_pixels: f32,
    keyboard_modifiers: Modifiers,
    size: Size<f32>,
    mouse_position_on_grid: TerminalGridPoint,
    terminal_id: u64,
    /// gridspace patch: the cell a press on a link started on (see
    /// `handle_left_button_pressed`).
    link_press: Option<TerminalGridPoint>,
    /// gridspace patch: a link hover was asked for since the pointer came in.
    hovering: bool,
    /// gridspace patch: the last pointer position (window coordinates), also
    /// outside the pane during a drag.
    pointer: Option<Point>,
    /// gridspace patch: when the next drag auto-scroll step is due.
    next_autoscroll: Option<Instant>,
}

impl TerminalViewState {
    fn new(terminal_id: u64) -> Self {
        Self {
            focus: false,
            is_dragged: false,
            last_click: None,
            scroll_pixels: 0.0,
            keyboard_modifiers: Modifiers::empty(),
            size: Size::from([0.0, 0.0]),
            mouse_position_on_grid: TerminalGridPoint::default(),
            terminal_id,
            link_press: None,
            hovering: false,
            pointer: None,
            next_autoscroll: None,
        }
    }
}

impl operation::Focusable for TerminalViewState {
    fn is_focused(&self) -> bool {
        self.focus
    }

    fn focus(&mut self) {
        self.focus = true;
    }

    fn unfocus(&mut self) {
        self.focus = false;
    }
}

#[derive(Default)]
struct BackgroundRect {
    display_offset: f32,
    cell_height: f32,
    layout_offset_y: f32,
    is_active: bool,
    color: Color,
    start_x: f32,
    width: f32,
}

impl BackgroundRect {
    fn with_display_offset(mut self, value: f32) -> Self {
        self.display_offset = value;
        self
    }

    fn with_cell_height(mut self, value: f32) -> Self {
        self.cell_height = value;
        self
    }

    fn with_layout_offset_y(mut self, value: f32) -> Self {
        self.layout_offset_y = value;
        self
    }

    fn with_width(mut self, value: f32) -> Self {
        self.width = value;
        self
    }

    fn with_start_x(mut self, value: f32) -> Self {
        self.start_x = value;
        self
    }

    fn with_color(mut self, value: Color) -> Self {
        self.color = value;
        self
    }

    fn activate(mut self) -> Self {
        self.is_active = true;
        self
    }

    fn build(&self, line: i32) -> Path {
        let flush_y = self.layout_offset_y
            + ((line as f32 + self.display_offset) * self.cell_height);
        // gridspace patch: cells are a fractional width; snap the run's
        // edges to whole pixels so neighbouring runs meet without a seam.
        let x0 = self.start_x.round();
        let x1 = (self.start_x + self.width).round();
        Path::rectangle(
            Point::new(x0, flush_y),
            Size::new(x1 - x0, self.cell_height),
        )
    }

    fn can_flush(&self) -> bool {
        self.is_active && self.width > 0.0
    }

    fn can_extend(&self, bg: Color, x: f32) -> bool {
        self.is_active
            && bg == self.color
            // gridspace patch: fractional cell widths add up with rounding
            // error, so "touching" needs a tolerance, not EPSILON.
            && (self.start_x + self.width - x).abs() < 0.01
    }

    fn extend(&mut self, value: f32) {
        self.width += value;
    }
}

// Wrap pasted text in bracketed paste when the target application has enabled the mode. The markers
// `\x1b[200~` / `\x1b[201~` make the application (readline, TUIs) receive the paste as a single BLOCK, so
// inner newlines are not interpreted as Enter (a multi-line paste is not submitted line by line). When
// the mode is off, the bytes are written unchanged (historical behavior).
//
// ESC (0x1b) and Ctrl-C (0x03) are stripped from the pasted text first, mirroring Alacritty: otherwise a
// clipboard that itself contains `\x1b[201~` would close the bracketed paste early (the rest would be
// interpreted as keystrokes), and some shells terminate bracketed paste on 0x03.
pub(crate) fn wrap_bracketed_paste(input: Vec<u8>, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return input;
    }
    let filtered: Vec<u8> = input
        .into_iter()
        .filter(|&b| b != 0x1b && b != 0x03)
        .collect();
    let mut out = Vec::with_capacity(filtered.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(&filtered);
    out.extend_from_slice(b"\x1b[201~");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    mod wrap_bracketed_paste_tests {
        use super::*;

        #[test]
        fn wraps_only_when_active() {
            let input = b"line 1\nline 2".to_vec();
            assert_eq!(wrap_bracketed_paste(input.clone(), false), input);
            let wrapped = wrap_bracketed_paste(input.clone(), true);
            assert!(wrapped.starts_with(b"\x1b[200~"));
            assert!(wrapped.ends_with(b"\x1b[201~"));
            assert_eq!(&wrapped[6..wrapped.len() - 6], input.as_slice());
        }

        #[test]
        fn filters_escape_and_ctrl_c() {
            // A clipboard containing `\x1b[201~` must not be able to close the bracketed paste early.
            let wrapped =
                wrap_bracketed_paste(b"a\x1b[201~b\x03c".to_vec(), true);
            let body = &wrapped[6..wrapped.len() - 6];
            assert_eq!(body, b"a[201~bc");
            assert!(!body.contains(&0x1b));
            assert!(!body.contains(&0x03));
        }
    }

    mod handle_left_button_pressed_tests {
        use super::*;
        use alacritty_terminal::index::{Column, Line};

        #[test]
        fn handles_mouse_mode_with_left_click() {
            let mut state = TerminalViewState::new(0);
            let terminal_mode = TermMode::MOUSE_MODE;
            let layout_position = Point { x: 5.0, y: 5.0 };
            let cursor_position = Point { x: 100.0, y: 150.0 };
            let mut commands = Vec::new();
            let _modifiers = Modifiers::empty();

            TerminalView::handle_left_button_pressed(
                &mut state,
                &terminal_mode,
                cursor_position,
                layout_position,
                false,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::MouseReport(
                    MouseButton::LeftButton,
                    _modifiers,
                    TerminalGridPoint {
                        line: Line(0),
                        column: Column(0),
                    },
                    true,
                )
            ));
            assert!(state.is_dragged);
        }

        #[test]
        fn starts_simple_selection_with_left_click() {
            let terminal_mode = TermMode::SGR_MOUSE;
            let cursor_position = Point { x: 200.0, y: 150.0 };
            let layout_position = Point { x: 50.0, y: 50.0 };

            let cases = vec![
                SelectionType::Simple,
                SelectionType::Semantic,
                SelectionType::Lines,
            ];

            for _selection_type in cases {
                let mut state = TerminalViewState::new(0);
                state.keyboard_modifiers = Modifiers::SHIFT;
                let mut commands = Vec::new();

                TerminalView::handle_left_button_pressed(
                    &mut state,
                    &terminal_mode,
                    cursor_position,
                    layout_position,
                    false,
                    &mut commands,
                );

                assert_eq!(commands.len(), 1);
                assert!(matches!(
                    commands[0],
                    Command::SelectStart(_selection_type, (150.0, 100.0))
                ),);
                assert!(state.is_dragged);
            }
        }
    }

    mod handle_cursor_moved_tests {
        use alacritty_terminal::index::{Column, Line};

        use super::*;

        #[test]
        fn updates_mouse_position_on_grid() {
            let mut state = TerminalViewState::new(0);
            let terminal_content = RenderableContent::default();
            let mut commands = Vec::new();
            let cases = vec![
                (
                    Point { x: 0.0, y: 0.0 },
                    Point { x: 1.0, y: 1.0 },
                    TerminalGridPoint {
                        line: Line(1),
                        column: Column(1),
                    },
                ),
                (
                    Point { x: 0.0, y: 0.0 },
                    Point { x: 2.0, y: 2.0 },
                    TerminalGridPoint {
                        line: Line(2),
                        column: Column(2),
                    },
                ),
                (
                    Point { x: 0.0, y: 0.0 },
                    Point { x: 30.0, y: 2.0 },
                    TerminalGridPoint {
                        line: Line(2),
                        column: Column(30),
                    },
                ),
                (
                    Point { x: 10.0, y: 0.0 },
                    Point { x: 30.0, y: 2.0 },
                    TerminalGridPoint {
                        line: Line(2),
                        column: Column(20),
                    },
                ),
                (
                    Point { x: 10.0, y: 10.0 },
                    Point { x: 30.0, y: 2.0 },
                    TerminalGridPoint {
                        line: Line(0),
                        column: Column(20),
                    },
                ),
            ];

            for (layout_position, cursor_position, expected) in cases {
                TerminalView::handle_cursor_moved(
                    &mut state,
                    &terminal_content,
                    &cursor_position,
                    layout_position,
                    &mut commands,
                );

                assert_eq!(state.mouse_position_on_grid, expected);
            }
        }

        #[test]
        fn generates_drag_update_command_when_dragged() {
            let mut state = TerminalViewState::new(0);
            state.is_dragged = true; // Simulate an ongoing drag operation
            let terminal_content = RenderableContent::default();
            let layout_position = Point { x: 5.0, y: 5.0 };
            let cursor_position = Point { x: 100.0, y: 150.0 };
            let mut commands = Vec::new();

            TerminalView::handle_cursor_moved(
                &mut state,
                &terminal_content,
                &cursor_position,
                layout_position,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::SelectUpdate((95.0, 145.0))
            ));
        }

        #[test]
        fn generates_drag_update_command_when_dragged_in_mouse_motion_mode() {
            let mut state = TerminalViewState::new(0);
            state.is_dragged = true; // Simulate an ongoing drag operation
            let mut terminal_content = RenderableContent::default();
            terminal_content.terminal_mode = TermMode::MOUSE_MOTION;
            let layout_position = Point { x: 5.0, y: 5.0 };
            let cursor_position = Point { x: 100.0, y: 150.0 };
            let mut commands = Vec::new();
            let _modifiers = Modifiers::empty();

            TerminalView::handle_cursor_moved(
                &mut state,
                &terminal_content,
                &cursor_position,
                layout_position,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::MouseReport(
                    MouseButton::LeftMove,
                    _modifiers,
                    TerminalGridPoint {
                        line: Line(49),
                        column: Column(79),
                    },
                    true,
                )
            ));
        }

        #[test]
        fn reports_drag_when_dragged_in_mouse_drag_mode() {
            // Button-motion tracking (1002) — what e.g. tmux with `mouse on`
            // requests — must also report drags, not fall back to the
            // widget's own selection.
            let mut state = TerminalViewState::new(0);
            state.is_dragged = true;
            let mut terminal_content = RenderableContent::default();
            terminal_content.terminal_mode = TermMode::MOUSE_DRAG;
            let layout_position = Point { x: 5.0, y: 5.0 };
            let cursor_position = Point { x: 100.0, y: 150.0 };
            let mut commands = Vec::new();
            let _modifiers = Modifiers::empty();

            TerminalView::handle_cursor_moved(
                &mut state,
                &terminal_content,
                &cursor_position,
                layout_position,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::MouseReport(
                    MouseButton::LeftMove,
                    _modifiers,
                    TerminalGridPoint {
                        line: Line(49),
                        column: Column(79),
                    },
                    true,
                )
            ));
        }

        #[test]
        fn generates_drag_update_command_when_dragged_in_srg_mode_with_key_mods(
        ) {
            let mut state = TerminalViewState::new(0);
            state.keyboard_modifiers = Modifiers::SHIFT;
            state.is_dragged = true; // Simulate an ongoing drag operation
            let mut terminal_content = RenderableContent::default();
            terminal_content.terminal_mode = TermMode::SGR_MOUSE;
            let layout_position = Point { x: 5.0, y: 5.0 };
            let cursor_position = Point { x: 100.0, y: 150.0 };
            let mut commands = Vec::new();

            TerminalView::handle_cursor_moved(
                &mut state,
                &terminal_content,
                &cursor_position,
                layout_position,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::SelectUpdate((95.0, 145.0))
            ));
        }

        // gridspace patch: links light up without Ctrl, asked once per cell
        // and never during a drag (a drag selects).
        #[test]
        fn hover_is_asked_once_per_cell_and_not_while_dragging() {
            let mut state = TerminalViewState::new(0);
            let terminal_content = RenderableContent::default();
            let layout_position = Point { x: 5.0, y: 5.0 };
            let mut commands = Vec::new();
            let at = Point { x: 100.0, y: 150.0 };
            TerminalView::handle_cursor_moved(&mut state, &terminal_content, &at, layout_position, &mut commands);
            assert!(matches!(commands[..], [Command::ProcessLink(LinkAction::Hover, _)]));
            commands.clear();
            let same_cell = Point { x: 100.5, y: 150.5 };
            TerminalView::handle_cursor_moved(&mut state, &terminal_content, &same_cell, layout_position, &mut commands);
            assert!(commands.is_empty());
            state.is_dragged = true;
            let far = Point { x: 10.0, y: 10.0 };
            TerminalView::handle_cursor_moved(&mut state, &terminal_content, &far, layout_position, &mut commands);
            assert!(matches!(commands[..], [Command::SelectUpdate(_)]));
        }

        // gridspace patch: in mouse mode a press on a link is held back; if
        // the pointer leaves the cell it is a drag and the press is sent late.
        #[test]
        fn press_on_a_link_then_drag_sends_the_press_late() {
            let mut state = TerminalViewState::new(0);
            let mut terminal_content = RenderableContent::default();
            terminal_content.terminal_mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
            let layout_position = Point { x: 0.0, y: 0.0 };
            let mut commands = Vec::new();
            let mode = terminal_content.terminal_mode;
            TerminalView::handle_left_button_pressed(&mut state, &mode, Point::ORIGIN, layout_position, true, &mut commands);
            assert!(commands.is_empty());
            assert!(state.link_press.is_some() && state.is_dragged);
            let away = Point { x: 300.0, y: 300.0 };
            TerminalView::handle_cursor_moved(&mut state, &terminal_content, &away, layout_position, &mut commands);
            assert!(matches!(
                commands[..],
                [Command::MouseReport(MouseButton::LeftButton, _, _, true), Command::MouseReport(MouseButton::LeftMove, _, _, true)]
            ));
            assert!(state.link_press.is_none());
        }
    }

    mod handle_button_released_tests {
        use super::*;
        use alacritty_terminal::index::{Column, Line};

        // gridspace patch: press and release on a link opens it, and a
        // program reading the mouse gets neither half of the click.
        #[test]
        fn click_on_a_link_opens_it() {
            for mode in [TermMode::MOUSE_MODE, TermMode::empty()] {
                let mut state = TerminalViewState::new(0);
                state.is_dragged = true;
                state.link_press = Some(TerminalGridPoint::new(Line(3), Column(7)));
                state.mouse_position_on_grid = TerminalGridPoint::new(Line(3), Column(7));
                let bindings = BindingsLayout::new();
                let mut commands = Vec::new();
                TerminalView::handle_button_released(&mut state, &mode, &bindings, &mut commands);
                let open = Command::ProcessLink(LinkAction::Open, TerminalGridPoint::new(Line(3), Column(7)));
                match mode.is_empty() {
                    true => assert!(matches!(&commands[..], [Command::ClearSelection, o] if format!("{o:?}") == format!("{open:?}"))),
                    false => assert!(matches!(&commands[..], [o] if format!("{o:?}") == format!("{open:?}"))),
                }
                assert!(state.link_press.is_none() && !state.is_dragged);
            }
        }

        // gridspace patch: drag auto-scroll steps.
        #[test]
        fn a_wheel_notch_moves_the_set_lines() {
            assert!(matches!(notch_delta(ScrollDelta::Lines { x: 0.0, y: -1.0 }, 3), ScrollDelta::Lines { y, .. } if y == -3.0));
            assert!(matches!(notch_delta(ScrollDelta::Pixels { x: 0.0, y: 7.5 }, 3), ScrollDelta::Pixels { y, .. } if y == 7.5));
        }
        #[test]
        fn autoscroll_scrolls_then_moves_the_drag() {
            let state = TerminalViewState::new(0);
            let mut content = RenderableContent::default();
            let bounds = Rectangle { x: 10.0, y: 50.0, width: 400.0, height: 300.0 };
            let above = Point { x: 100.0, y: 20.0 };
            let cmds = autoscroll_commands(&state, &content, above, bounds, 3);
            assert!(matches!(cmds[..], [Command::Wheel(3, _, _), Command::SelectUpdate((x, y))] if x == 90.0 && y == -30.0));
            content.terminal_mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
            let below = Point { x: 100.0, y: 400.0 };
            let cmds = autoscroll_commands(&state, &content, below, bounds, -2);
            assert!(matches!(cmds[..], [Command::Wheel(-2, p, _), Command::MouseReport(MouseButton::LeftMove, _, q, true)] if p == q));
        }

        #[test]
        fn mouse_mode_activated() {
            let mut state = TerminalViewState::new(0);
            let terminal_mode = TermMode::MOUSE_MODE;
            let bindings = BindingsLayout::new();
            let mut commands = Vec::new();
            let _modifiers = Modifiers::empty();

            TerminalView::handle_button_released(
                &mut state,
                &terminal_mode,
                &bindings,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::MouseReport(
                    MouseButton::LeftButton,
                    _modifiers,
                    TerminalGridPoint {
                        line: Line(0),
                        column: Column(0)
                    },
                    false
                )
            ));
        }

        #[test]
        fn link_open_on_button_release() {
            let mut state = TerminalViewState::new(0);
            state.keyboard_modifiers = Modifiers::COMMAND;
            let terminal_mode = TermMode::MOUSE_MODE;
            let bindings = BindingsLayout::new();
            let mut commands = Vec::new();
            let _modifiers = Modifiers::empty();

            TerminalView::handle_button_released(
                &mut state,
                &terminal_mode,
                &bindings,
                &mut commands,
            );

            assert_eq!(commands.len(), 2);
            assert!(matches!(
                commands[0],
                Command::MouseReport(
                    MouseButton::LeftButton,
                    _modifiers,
                    TerminalGridPoint {
                        line: Line(0),
                        column: Column(0)
                    },
                    false
                )
            ));
            assert!(matches!(
                commands[1],
                Command::ProcessLink(
                    LinkAction::Open,
                    TerminalGridPoint {
                        line: Line(0),
                        column: Column(0)
                    }
                ),
            ));
        }

        #[test]
        fn link_open_on_button_release_in_non_mouse_mode() {
            let mut state = TerminalViewState::new(0);
            state.keyboard_modifiers = Modifiers::COMMAND;
            state.mouse_position_on_grid = TerminalGridPoint {
                line: Line(4),
                column: Column(10),
            };
            let terminal_mode = TermMode::empty(); // Assume SGR_MOUSE mode doesn't affect link opening
            let bindings = BindingsLayout::new();
            let mut commands = Vec::new();

            TerminalView::handle_button_released(
                &mut state,
                &terminal_mode,
                &bindings,
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(
                commands[0],
                Command::ProcessLink(
                    LinkAction::Open,
                    TerminalGridPoint {
                        line: Line(4),
                        column: Column(10)
                    }
                ),
            ));
        }
    }

    mod handle_wheel_scrolled_tests {
        use super::*;
        use crate::font::TermFont;
        use crate::settings::FontSettings;
        use alacritty_terminal::index::{Column, Line};

        fn at() -> TerminalGridPoint {
            TerminalGridPoint::new(Line(2), Column(5))
        }

        #[test]
        fn scroll_with_lines_downward() {
            let mut state = TerminalViewState::new(0);
            let font = TermFont::new(FontSettings::default());
            let mut commands = Vec::new();

            TerminalView::handle_wheel_scrolled(
                &mut state,
                ScrollDelta::Lines { y: 3.0, x: 0.0 }, // Scroll down 3 lines
                &font.measure,
                at(),
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(commands[0], Command::Wheel(3, _, _)));
        }

        #[test]
        fn scroll_with_lines_upward() {
            let mut state = TerminalViewState::new(0);
            let font = TermFont::new(FontSettings::default());
            let mut commands = Vec::new();

            TerminalView::handle_wheel_scrolled(
                &mut state,
                ScrollDelta::Lines { y: -2.0, x: 0.0 },
                &font.measure,
                at(),
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(commands[0], Command::Wheel(-2, _, _)));
        }

        #[test]
        fn scroll_with_pixels_accumulating_downward() {
            let mut state = TerminalViewState::new(0);
            let font = TermFont::new(FontSettings::default());
            let mut commands = Vec::new();

            TerminalView::handle_wheel_scrolled(
                &mut state,
                ScrollDelta::Pixels { y: 45.0, x: 0.0 },
                &font.measure,
                at(),
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(commands[0], Command::Wheel(2, _, _)));
            assert_eq!(state.scroll_pixels, 8.600002);
        }

        #[test]
        fn scroll_with_pixels_accumulating_upward() {
            let mut state = TerminalViewState::new(0);
            let font = TermFont::new(FontSettings::default());
            let mut commands = Vec::new();

            TerminalView::handle_wheel_scrolled(
                &mut state,
                ScrollDelta::Pixels { y: -60.0, x: 0.0 },
                &font.measure,
                at(),
                &mut commands,
            );

            assert_eq!(commands.len(), 1);
            assert!(matches!(commands[0], Command::Wheel(-3, _, _)));
            assert_eq!(state.scroll_pixels, -5.4000034);
        }

        // gridspace patch 18.
        #[test]
        fn wheel_carries_the_pointer_cell_and_modifiers() {
            let mut state = TerminalViewState::new(0);
            state.keyboard_modifiers = Modifiers::SHIFT;
            let font = TermFont::new(FontSettings::default());
            let mut commands = Vec::new();

            TerminalView::handle_wheel_scrolled(
                &mut state,
                ScrollDelta::Lines { y: 1.0, x: 0.0 },
                &font.measure,
                at(),
                &mut commands,
            );

            assert!(matches!(
                commands[0],
                Command::Wheel(1, p, m) if p == at() && m == Modifiers::SHIFT
            ));
        }
    }
}
