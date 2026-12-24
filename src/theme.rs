//! Colour themes. A theme recolours the app (bars, sidebar, buttons, status
//! colours) and the terminals' palette together. "Dark" is gridspace's
//! original look; the others are well-known terminal schemes, with the app's
//! colours worked out from each scheme's background, foreground and accents.
//!
//! The current theme is a process-wide setting (`set`), read by the style
//! functions in main.rs while the window is drawn.

use iced::theme::Palette;
use iced::Color;
use iced_term::ColorPalette;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// The app's own colours.
#[derive(Debug, Clone)]
pub struct Chrome {
    pub text: Color,
    /// The focused pane's number and other text that stands out.
    pub text_strong: Color,
    pub muted: Color,
    /// Needs you: borders, the inbox button, notices.
    pub attention: Color,
    pub accent: Color,
    pub green: Color,
    pub grey: Color,
    pub teal: Color,
    pub running: Color,
    pub bar: Color,
    pub side: Color,
    pub card: Color,
    pub border: Color,
    pub notice: Color,
    pub title: Color,
    pub title_focused: Color,
    pub button: Color,
    pub button_hover: Color,
    pub ghost_hover: Color,
    pub ws_hover: Color,
    pub selected: Color,
    pub selected_hover: Color,
    pub attention_button: Color,
    pub attention_button_hover: Color,
}

pub struct Theme {
    pub name: &'static str,
    pub chrome: Chrome,
    /// The terminals' palette.
    pub term: ColorPalette,
    /// For iced's own widgets (text boxes, pick lists, scroll bars).
    pub iced: iced::Theme,
}

/// A scheme: foreground, background, then the 16 ANSI colours (black, red,
/// green, yellow, blue, magenta, cyan, white, then the bright ones), and the
/// scheme's orange for "needs you".
struct Scheme {
    name: &'static str,
    colors: [&'static str; 18],
    attention: &'static str,
}

const SCHEMES: &[Scheme] = &[
    Scheme {
        name: "Light",
        // One Half Light (Windows Terminal).
        colors: [
            "#383a42", "#fafafa", "#383a42", "#e45649", "#50a14f", "#c18401", "#0184bc", "#a626a4", "#0997b3", "#fafafa",
            "#4f525e", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#ffffff",
        ],
        attention: "#d75f00",
    },
    Scheme {
        name: "Dracula",
        colors: [
            "#f8f8f2", "#282a36", "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
            "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
        ],
        attention: "#ffb86c",
    },
    Scheme {
        name: "Nord",
        colors: [
            "#d8dee9", "#2e3440", "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0",
            "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4",
        ],
        attention: "#d08770",
    },
    Scheme {
        name: "Gruvbox Dark",
        colors: [
            "#ebdbb2", "#282828", "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
            "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
        ],
        attention: "#fe8019",
    },
    Scheme {
        name: "Solarized Dark",
        // Windows Terminal's values (bright black is base02, not the background).
        colors: [
            "#839496", "#002b36", "#002b36", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
            "#073642", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
        ],
        attention: "#cb4b16",
    },
    Scheme {
        name: "Catppuccin Mocha",
        colors: [
            "#cdd6f4", "#1e1e2e", "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
            "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
        ],
        attention: "#fab387",
    },
    Scheme {
        name: "Tokyo Night",
        colors: [
            "#c0caf5", "#1a1b26", "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6",
            "#414868", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5",
        ],
        attention: "#ff9e64",
    },
    Scheme {
        name: "One Half Dark",
        colors: [
            "#dcdfe4", "#282c34", "#282c34", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#dcdfe4",
            "#5a6374", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#dcdfe4",
        ],
        attention: "#d19a66",
    },
];

pub const DEFAULT: &str = "Dark";

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static THEMES: OnceLock<Vec<Theme>> = OnceLock::new();

/// Every theme, "Dark" first.
pub fn all() -> &'static [Theme] {
    THEMES.get_or_init(|| {
        let mut v = vec![dark()];
        v.extend(SCHEMES.iter().map(from_scheme));
        v
    })
}

pub fn names() -> Vec<&'static str> {
    all().iter().map(|t| t.name).collect()
}

/// The theme called `name`, or "Dark" when there is none.
pub fn find(name: &str) -> &'static Theme {
    all().iter().find(|t| t.name.eq_ignore_ascii_case(name)).unwrap_or(&all()[0])
}

/// Makes `name` the current theme (an unknown name gives "Dark").
pub fn set(name: &str) -> &'static Theme {
    let i = all().iter().position(|t| t.name.eq_ignore_ascii_case(name)).unwrap_or(0);
    CURRENT.store(i, Ordering::Relaxed);
    &all()[i]
}

pub fn current() -> &'static Theme {
    &all()[CURRENT.load(Ordering::Relaxed)]
}

pub fn chrome() -> &'static Chrome {
    &current().chrome
}

/// gridspace's original colours, unchanged.
fn dark() -> Theme {
    let c = |r: f32, g: f32, b: f32| Color::from_rgb(r, g, b);
    Theme {
        name: DEFAULT,
        chrome: Chrome {
            text: Color::WHITE,
            text_strong: Color::WHITE,
            muted: c(0.58, 0.61, 0.66),
            attention: c(0.91, 0.50, 0.28),
            accent: c(0.35, 0.55, 0.95),
            green: c(0.31, 0.75, 0.48),
            grey: c(0.42, 0.45, 0.50),
            teal: c(0.45, 0.65, 0.62),
            running: c(0.55, 0.60, 0.75),
            bar: c(0.09, 0.10, 0.12),
            side: c(0.11, 0.12, 0.14),
            card: c(0.15, 0.16, 0.19),
            border: c(0.20, 0.21, 0.24),
            notice: c(0.20, 0.13, 0.08),
            title: c(0.12, 0.13, 0.15),
            title_focused: c(0.16, 0.20, 0.30),
            button: c(0.17, 0.18, 0.21),
            button_hover: c(0.24, 0.26, 0.31),
            ghost_hover: c(0.24, 0.26, 0.31),
            ws_hover: c(0.16, 0.17, 0.20),
            selected: c(0.16, 0.20, 0.30),
            selected_hover: c(0.18, 0.23, 0.34),
            attention_button: c(0.45, 0.24, 0.12),
            attention_button_hover: c(0.55, 0.30, 0.15),
        },
        term: ColorPalette::default(),
        iced: iced::Theme::Dark,
    }
}

fn from_scheme(s: &Scheme) -> Theme {
    let col: Vec<Color> = s.colors.iter().map(|h| hex(h)).collect();
    let (fg, bg) = (col[0], col[1]);
    let ansi = &col[2..];
    let dark = luminance(bg) < 0.5;
    let attention = hex(s.attention);
    // Accent and status colours: the bright variants read better on a dark
    // background, the normal ones on a light one.
    let pick = |n: usize| if dark { ansi[n + 8] } else { ansi[n] };
    let accent = pick(4);
    let shade = |k: f32| mix(bg, if dark { Color::BLACK } else { Color::from_rgb(0.55, 0.55, 0.58) }, k);
    // Some schemes keep their text soft on purpose (Solarized): the app's
    // labels and buttons get a firmer version of it.
    let far = if dark { Color::WHITE } else { Color::BLACK };
    let text = if contrast(fg, bg) < 6.0 { mix(fg, far, 0.35) } else { fg };
    let chrome = Chrome {
        text,
        text_strong: mix(text, far, 0.6),
        muted: mix(text, bg, 0.38),
        attention,
        accent,
        green: pick(2),
        grey: mix(text, bg, 0.5),
        teal: pick(6),
        running: mix(accent, text, 0.5),
        bar: shade(if dark { 0.30 } else { 0.16 }),
        side: shade(if dark { 0.15 } else { 0.08 }),
        card: mix(bg, fg, 0.08),
        border: mix(bg, fg, 0.18),
        notice: mix(bg, attention, 0.16),
        title: mix(bg, fg, 0.05),
        title_focused: mix(bg, accent, 0.24),
        button: mix(bg, fg, 0.11),
        button_hover: mix(bg, fg, 0.20),
        ghost_hover: mix(bg, fg, 0.16),
        ws_hover: mix(bg, fg, 0.08),
        selected: mix(bg, accent, 0.26),
        selected_hover: mix(bg, accent, 0.34),
        attention_button: mix(bg, attention, if dark { 0.42 } else { 0.30 }),
        attention_button_hover: mix(bg, attention, if dark { 0.54 } else { 0.42 }),
    };
    let palette = Palette { background: bg, text, primary: accent, success: pick(2), warning: attention, danger: pick(1) };
    Theme { name: s.name, chrome, term: term_palette(&s.colors, bg), iced: iced::Theme::custom(s.name, palette) }
}

fn term_palette(c: &[&'static str; 18], bg: Color) -> ColorPalette {
    let s = |i: usize| c[i].to_string();
    // Bright black is the "quiet text" colour (PowerShell's parameters,
    // Claude's hints). Several schemes keep it close to the background (Nord,
    // Tokyo Night, Solarized): it is moved towards the text colour until it
    // reads (3:1).
    let readable = |i: usize| {
        let (start, fg) = (hex(c[i]), hex(c[0]));
        let mut k = 0.0;
        let mut col = start;
        while contrast(col, bg) < 3.0 && k < 1.0 {
            k += 0.05;
            col = mix(start, fg, k);
        }
        to_hex(col)
    };
    let dim = |i: usize| to_hex(mix(hex(c[i]), bg, 0.4));
    ColorPalette {
        foreground: s(0),
        background: s(1),
        black: s(2),
        red: s(3),
        green: s(4),
        yellow: s(5),
        blue: s(6),
        magenta: s(7),
        cyan: s(8),
        white: s(9),
        bright_black: readable(10),
        bright_red: s(11),
        bright_green: s(12),
        bright_yellow: s(13),
        bright_blue: s(14),
        bright_magenta: s(15),
        bright_cyan: s(16),
        bright_white: s(17),
        bright_foreground: None,
        dim_foreground: dim(0),
        dim_black: dim(2),
        dim_red: dim(3),
        dim_green: dim(4),
        dim_yellow: dim(5),
        dim_blue: dim(6),
        dim_magenta: dim(7),
        dim_cyan: dim(8),
        dim_white: dim(9),
    }
}

/// `a` moved `k` of the way towards `b`.
pub fn mix(a: Color, b: Color, k: f32) -> Color {
    Color::from_rgb(a.r + (b.r - a.r) * k, a.g + (b.g - a.g) * k, a.b + (b.b - a.b) * k)
}

fn hex(h: &str) -> Color {
    let v = u32::from_str_radix(h.trim_start_matches('#'), 16).expect("theme colours are #rrggbb");
    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn to_hex(c: Color) -> String {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

/// Relative luminance (WCAG).
fn luminance(c: Color) -> f32 {
    let lin = |x: f32| if x <= 0.03928 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio, 1 to 21.
fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_readable() {
        let names = names();
        assert_eq!(names[0], "Dark");
        assert!(names.len() >= 9, "{names:?}");
        for t in all() {
            let c = &t.chrome;
            let bg = hex(&t.term.background);
            // Terminal text, the app's text on its bars, buttons and cards.
            assert!(contrast(hex(&t.term.foreground), bg) >= 4.5, "{}: terminal text", t.name);
            let quiet = contrast(hex(&t.term.bright_black), bg);
            assert!(quiet >= 3.0, "{}: bright black (quiet text) = {quiet:.2}", t.name);
            for (what, back) in [("bar", c.bar), ("side", c.side), ("card", c.card), ("button", c.button), ("selected", c.selected)] {
                assert!(contrast(c.text, back) >= 4.5, "{}: text on {what} = {:.2}", t.name, contrast(c.text, back));
            }
            assert!(contrast(c.text, c.attention_button) >= 3.0, "{}: text on the attention button", t.name);
            // Hints and labels may be quieter, but still readable.
            for (what, back) in [("bar", c.bar), ("side", c.side), ("card", c.card)] {
                assert!(contrast(c.muted, back) >= 2.5, "{}: muted on {what} = {:.2}", t.name, contrast(c.muted, back));
            }
            // Every palette entry parses (iced_term panics on a bad one).
            for h in [&t.term.dim_foreground, &t.term.dim_white, &t.term.bright_white, &t.term.black] {
                assert!(h.len() == 7 && h.starts_with('#') && u32::from_str_radix(&h[1..], 16).is_ok(), "{}: {h}", t.name);
            }
        }
    }

    #[test]
    fn names_are_unique_and_unknown_falls_back_to_dark() {
        let names = names();
        for (i, n) in names.iter().enumerate() {
            assert!(!names[..i].contains(n), "{n} twice");
        }
        assert_eq!(find("no such theme").name, "Dark");
        assert_eq!(find("dracula").name, "Dracula");
        assert_eq!(find("Light").term.background, "#fafafa");
    }
}
