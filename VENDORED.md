# Vendored code

## vendor/iced_term

- Upstream: https://github.com/Harzu/iced_term, commit `65bd002` (2026-11-24, after
  release 0.8.0; includes the unbounded event channel fix and `Terminal::text()`).
- License: MIT, copyright Ilia Shvyrialkin. Kept in `vendor/iced_term/LICENSE`.
- Only `src/`, `LICENSE` and a standalone `Cargo.toml` were copied (no examples/CI).

Local patches (each marked `gridspace patch` in the code):

1. **Visible-cells snapshot** (`backend.rs`, `GridSnapshot`). Upstream cloned the whole
   alacritty grid, scrollback included (up to 10,000 rows), on every sync, and a sync
   runs on every PTY wakeup. Now only the visible cells, display offset and cursor point
   are copied, into a reused buffer. Link opening reads the live grid instead.
2. **Box drawing and block elements as shapes** (`boxdraw.rs`, U+2500..U+259F). Font
   glyphs left gaps between cells, so Claude's input box looked broken.
3. **Foreground shapes painted after backgrounds** (`view.rs`, `FgOp`). Background runs
   are flushed after their cells, so shapes drawn in the loop got painted over (Claude's
   orange logo came out black). Cursor, underline, strike and box shapes are now queued
   and drawn last. Text was never affected: glyphs render in a layer above.
4. **Monochrome symbol fallback** (`view.rs`, `symbol_family`). Symbols with an emoji form
   (⏺ ✻ ✔ ▶ ⚠ ❯) fell back to colour Segoe UI Emoji; they now use Segoe UI Symbol, as
   Windows Terminal shows them.
5. **Strikethrough** is drawn (it was ignored).
6. **`Shaping::Basic` for ASCII cells** (cheaper; ASCII needs no complex shaping or font
   fallback).
7. **Windows clipboard keys** (`bindings.rs`). Upstream pasted only on Ctrl+Shift+V and
   sent plain Ctrl+V to the program as 0x16, so pasting into Claude did nothing. Now
   Ctrl+V / Shift+Insert paste, Ctrl+C copies a selection or else interrupts
   (`BindingAction::CopyOrInterrupt`), Ctrl+Insert copies. Unit test
   `windows_clipboard_keys`.
8. **Right-click copy/paste and copy-on-select** (`view.rs`). Copy-on-select goes through
   `Command::SelectionFinished` → `Action::CopyToClipboard`, so it is handled after every
   pending `SelectUpdate` and copies the final selection.
9. **Image paste** (`clipimage.rs`, arboard + png). A clipboard with only an image is
   saved as a PNG in `%TEMP%\gridspace-paste` and its path is pasted.
10. **Alt+key sends ESC + key** (it sent the bare key).
11. **`BindingAction::Passthrough`** (+ `Binding`, `BindingAction`, `InputKind` re-exported):
    the terminal neither writes nor captures the key, so the app's shortcuts reach it.
12. **Fractional cell width** (`backend.rs` `TerminalSize`, `font.rs`). Cell sizes are `f32`;
    upstream truncated them to `u16` while the font advance is fractional (Consolas 14 px:
    7.7 px, stored as 7). The width is now the real advance, measured over 100 glyphs; the
    height stays a whole pixel. Mouse/selection maths use the float sizes; background runs,
    the cursor and box-drawing cells are snapped to whole pixels so they stay sharp.
13. **Text drawn in runs** (`view.rs`, `TextRun` / `flush_run`). One `fill_text` per stretch
    of same-coloured, same-weight ASCII on a row instead of one per cell (needs 12, or the
    run drifts off the grid). Non-ASCII, box drawing and the cursor cell still draw per
    cell. 4 busy panes: 17-23% → 7-10% of one core (`scripts\perf_run.ps1`).
14. **No startup shrink** (`backend.rs`, `TerminalSize` default layout 0). Upstream's
    placeholder layout was 80×50 *pixels*, so the font-size resize at startup shrank the
    shell to ~10×3 cells before the real layout arrived and PowerShell's first prompt line
    came out garbled (`PS C:\>&`, or `P& ...` with 12). A 0 layout skips that resize.
15. **Find in pane** (`backend.rs` `FindStep` / `find_in` / `escape_literal`, `terminal.rs`
    `Terminal::find` / `selection_text`, `FindStep` re-exported). Finds a query as plain
    text (regex syntax escaped) in the whole buffer, scrollback included, with alacritty's
    smart case (case-insensitive unless the query has a capital). The match is the
    terminal selection: `First` takes the newest match, `Older` / `Newer` step from the
    selected one and wrap; the match is scrolled into view and `(position, total)` comes
    back. Clearing is the existing `ClearSelection`. Unit tests `escape_literal_*`,
    `find_steps_through_matches_and_wraps`, `find_treats_the_query_as_plain_text`.
16. **PTY resized only on a real change** (`backend.rs` `resize`). Every sync resizes, and
    a sync follows every PTY wakeup. ConPTY answers any resize, same size included, with
    a full-screen repaint, which woke the terminal again: measured ~64 repaints a second
    per idle pane (734 frames of `ESC[H` + one `ESC[K` per line in 11 s), and the
    erase-line codes wiped any selection on the visible screen within ~15 ms (measured for a
    find match; a mouse selection goes the same way). Now `on_resize` goes to the PTY only
    when the lines, columns or cell size change: idle wakeups dropped to none.
17. **Shift+Enter belongs to the app** (`bindings.rs`). Upstream maps Shift+Enter to CR, so
    it submitted. The entry stays as the default (marked), and gridspace's
    `app_key_bindings` adds Shift+Enter as `Passthrough`; `add_bindings` replaces an equal
    binding in place, so the default cannot shadow it. The app then writes ESC + CR (Claude
    open: a new line) or CR (shell). Unit test `app_takes_shift_enter`.
18. **The wheel follows the app's mouse mode** (`backend.rs` `wheel_bytes` / `Command::Wheel`,
    `view.rs` `handle_wheel_scrolled`; `terminal.rs` `Terminal::mode` for the test dump).
    Upstream's `Scroll(i32)` never sent wheel reports: in the alt screen it sent arrow keys,
    else it scrolled the view. Claude Code's fullscreen mode (`tui: fullscreen`) runs in the
    alt screen with mouse tracking (DECSET 1000/1002/1003 + SGR 1006), so the wheel became
    Up/Down (prompt history) and the chat never scrolled. Now Alacritty's rules: an app
    that tracks the mouse gets one button 64/65 report per line at the cell under the
    pointer (modifiers included); an alt-screen app without tracking (less, man) still gets
    arrow keys; a shell scrolls the view. The two report encoders became pure functions
    (`sgr_report`, `normal_report`), shared with clicks. Unit tests
    `wheel_reports_to_apps_that_track_the_mouse`, `wheel_carries_the_pointer_cell_and_modifiers`;
    `check.ps1 -Full` "wheel scrolls Claude's chat" (40 lines up moved a 150-line answer
    from 104-150 to 63-109 on screen).
19. **Paste from the app** (`terminal.rs` `Terminal::paste`; `view.rs` `wrap_bracketed_paste`
    made `pub(crate)`). Writes text the way Ctrl+V does, in bracketed paste when the program
    asked for it, so gridspace can paste a dropped file's path. Claude Code attaches a pasted
    image path as an image (`check.ps1` "dropped image -> Claude": `[Image #1]`).
20. **No panic when a pane closes** (`terminal.rs` `terminal_subscription_stream`). Upstream
    panicked when the terminal's event channel closed without an `Exit` first, and when the
    app side of the stream was gone. Closing a pane drops the terminal, which closes that
    channel; on a busy UI thread the stream sees it before iced drops the stream, and with
    gridspace's `panic = "abort"` the whole app vanished. The stream
    now just ends. Repro: `--churn 11 --close-stall 300` (each close holds the UI thread
    300 ms): the old code died at the first close in 3 runs of 3, the new one closes all
    (`check.ps1` "closing panes keeps the app"). After `Exit` the old loop also spun on the
    closed channel until the stream was dropped.
21. **Links and paths, clickable** (new `links.rs`; `backend.rs` `link_at`,
    `Command::SetCwd`, `locate`; `view.rs` press/move/release; `actions.rs`
    `Action::OpenLink`; `terminal.rs` `click_text` for tests). Upstream only lit up URLs with
    Ctrl held, matched them with a regex over the whole screen, and on Ctrl+click locked the
    terminal a second time (a deadlock) and panicked if `open::that` failed. Now the cell
    under the pointer is looked up when it changes (no Ctrl), in its logical line: an OSC 8
    hyperlink, a web link (punctuation around it dropped, brackets that pair up kept), or a
    file path (absolute, `C:/` style, Git Bash `/c/...`, `%VAR%`, `~`, relative to the
    shell's folder, a `:line[:col]` suffix, spaces found by trying neighbouring words; it
    must exist, or for an absolute path its folder). A click (press and release on it)
    returns `Action::OpenLink` and the app opens it; a program that reads the mouse gets
    neither half of that click, and a press that moves off the cell is a drag after all
    (the held-back press is sent then). Network paths are skipped (checking them can hang).
    Unit tests in `links.rs`, `press_on_a_link_then_drag_sends_the_press_late`,
    `click_on_a_link_opens_it`, `hover_is_asked_once_per_cell_and_not_while_dragging`.
22. **Wheel speed** (`lib.rs` `set_wheel_lines` / `wheel_lines`, `view.rs` `notch_delta`). A
    notch moved one line; now it moves the app's setting (Windows' "lines per notch", 3 by
    default), in every mode (scrollback, arrow keys, wheel reports), as Alacritty does.
23. **Drag selection past the edge** (`view.rs` `update`, `autoscroll`,
    `autoscroll_commands`). Mouse events outside the widget were dropped, so a drag that
    left the pane stopped following and a release out there left the drag stuck. Now a drag
    keeps getting moves and the release; while the pointer is above or below the pane it
    scrolls 1-10 lines (by distance) every 40 ms, kept going with timed redraws, and the
    selection follows (wheel + drag reports for a program that reads the mouse). Unit test
    `autoscroll_scrolls_then_moves_the_drag`. Leaving the pane also clears its link underline.

## vendor/conpty

- `conpty.dll` and `OpenConsole.exe` (x64): Microsoft's console host from Windows Terminal, unmodified and signed by
  Microsoft. Source: https://github.com/microsoft/terminal
- From the NuGet package `Microsoft.Windows.Console.ConPTY` 1.25.261218001
  (`runtimes/win-x64/native/conpty.dll`, `build/native/runtimes/x64/OpenConsole.exe`).
- License: MIT, copyright Microsoft Corporation. Kept in `vendor/conpty/LICENSE`.
- SHA-256: `conpty.dll` `0942fb3251d93a0da10fdb14a67addd841ed884fa2e3198edebcf11a226d6a12`,
  `OpenConsole.exe` `df8593637a0609b291633c5652bdf887b3d7375c2e68194f56a6593525744980`.

`build.rs` copies both next to `gridspace.exe`, and alacritty_terminal uses a `conpty.dll` it finds there instead of the
console host built into Windows. The built-in one (seen in 10.0.26100) redraws the screen itself. When a program draws a
row that fills the width after the row below it, both reach the terminal without a line break between them, so the
terminal takes them for one wrapped line and joins them when the pane gets wider. Claude Code draws like that all the
time: 43 KB of its output replayed in a 43-column terminal gave 25 rows wrongly marked as wrapped, and none with this
version. Check: `check.ps1` "wider pane keeps rows apart".
