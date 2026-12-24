//! gridspace patch: draw box-drawing (U+2500..U+257F) and block elements
//! (U+2580..U+259F) as shapes instead of font glyphs.
//!
//! Fonts rarely make these glyphs exactly one cell wide and tall, so lines
//! drawn from the font show gaps and kinks between cells (Claude Code's input
//! box looked broken). Alacritty, WezTerm and Windows Terminal all draw them
//! procedurally for the same reason. Every arm runs from the cell centre to
//! the cell edge, so neighbouring cells always meet.

use iced::widget::canvas::{Frame, Path, Stroke};
use iced::{Color, Point, Size};

const NONE: u8 = 0;
const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// True when `draw` paints `c` as shapes rather than leaving it to the font.
pub fn handles(c: char) -> bool {
    let cp = c as u32;
    arms(cp).is_some() || (0x256D..=0x259F).contains(&cp)
}

/// Draws `c` into the cell at (`x`, `y`). Returns false when `c` is not a
/// character this module handles, so the caller draws it as text instead.
pub fn draw(
    frame: &mut Frame,
    c: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
) -> bool {
    let cp = c as u32;
    if !(0x2500..=0x259F).contains(&cp) {
        return false;
    }
    let cell = Cell::new(x, y, w, h);
    if let Some(arms) = arms(cp) {
        cell.lines(frame, arms, color);
        return true;
    }
    match cp {
        0x256D..=0x2570 => cell.rounded(frame, cp, color),
        0x2571..=0x2573 => cell.diagonals(frame, cp, color),
        0x2580..=0x259F => cell.block(frame, cp, color),
        _ => return false,
    }
    true
}

struct Cell {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// Pixel-snapped centre, so 1px lines stay crisp.
    cx: f32,
    cy: f32,
    light: f32,
}

impl Cell {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w,
            h,
            cx: (x + w / 2.0).floor(),
            cy: (y + h / 2.0).floor(),
            light: (h / 16.0).round().max(1.0),
        }
    }

    fn thickness(&self, weight: u8) -> f32 {
        match weight {
            HEAVY => (self.light * 2.0).max(2.0),
            _ => self.light,
        }
    }

    fn rect(&self, frame: &mut Frame, x0: f32, y0: f32, x1: f32, y1: f32, color: Color) {
        if x1 > x0 && y1 > y0 {
            frame.fill_rectangle(Point::new(x0, y0), Size::new(x1 - x0, y1 - y0), color);
        }
    }

    /// Arms in order up, right, down, left.
    fn lines(&self, frame: &mut Frame, arms: [u8; 4], color: Color) {
        let [up, right, down, left] = arms;
        let (x_end, y_end) = (self.x + self.w, self.y + self.h);
        // How far an arm reaches past the centre so that it covers the
        // thickest crossing arm and corners join without a notch.
        let reach_h = self.thickness(up.max(down)) / 2.0;
        let reach_v = self.thickness(left.max(right)) / 2.0;

        for (weight, horizontal, toward_end) in [
            (left, true, false),
            (right, true, true),
            (up, false, false),
            (down, false, true),
        ] {
            if weight == NONE {
                continue;
            }
            let t = self.thickness(weight);
            let offsets: &[f32] = if weight == DOUBLE {
                &[-self.light - t / 2.0, self.light + t / 2.0]
            } else {
                &[0.0]
            };
            for off in offsets {
                if horizontal {
                    let y0 = (self.cy + off - t / 2.0).round();
                    let (x0, x1) = if toward_end {
                        (self.cx - reach_h, x_end)
                    } else {
                        (self.x, self.cx + reach_h)
                    };
                    self.rect(frame, x0, y0, x1, y0 + t, color);
                } else {
                    let x0 = (self.cx + off - t / 2.0).round();
                    let (y0, y1) = if toward_end {
                        (self.cy - reach_v, y_end)
                    } else {
                        (self.y, self.cy + reach_v)
                    };
                    self.rect(frame, x0, y0, x0 + t, y1, color);
                }
            }
        }
    }

    /// ╭ ╮ ╯ ╰: a quarter curve between the two arms, then straight to the edges.
    fn rounded(&self, frame: &mut Frame, cp: u32, color: Color) {
        let t = self.light;
        let (cx, cy) = (self.cx + t / 2.0, self.cy + t / 2.0);
        let r = (self.w.min(self.h) / 2.0).floor();
        // (horizontal direction, vertical direction): +1 = right/down
        let (dx, dy): (f32, f32) = match cp {
            0x256D => (1.0, 1.0),   // ╭ right + down
            0x256E => (-1.0, 1.0),  // ╮ left + down
            0x256F => (-1.0, -1.0), // ╯ left + up
            _ => (1.0, -1.0),       // ╰ right + up
        };
        let edge_x = if dx > 0.0 { self.x + self.w } else { self.x };
        let edge_y = if dy > 0.0 { self.y + self.h } else { self.y };
        let path = Path::new(|b| {
            b.move_to(Point::new(edge_x, cy));
            b.line_to(Point::new(cx + dx * r, cy));
            b.quadratic_curve_to(Point::new(cx, cy), Point::new(cx, cy + dy * r));
            b.line_to(Point::new(cx, edge_y));
        });
        frame.stroke(&path, Stroke::default().with_width(t).with_color(color));
    }

    fn diagonals(&self, frame: &mut Frame, cp: u32, color: Color) {
        let stroke = Stroke::default().with_width(self.light).with_color(color);
        let (x0, y0, x1, y1) = (self.x, self.y, self.x + self.w, self.y + self.h);
        if cp == 0x2571 || cp == 0x2573 {
            frame.stroke(&Path::line(Point::new(x0, y1), Point::new(x1, y0)), stroke);
        }
        if cp == 0x2572 || cp == 0x2573 {
            frame.stroke(&Path::line(Point::new(x0, y0), Point::new(x1, y1)), stroke);
        }
    }

    fn block(&self, frame: &mut Frame, cp: u32, color: Color) {
        let (x, y, w, h) = (self.x, self.y, self.w, self.h);
        let (xe, ye) = (x + w, y + h);
        let eighth_h = |n: f32| (h * n / 8.0).round();
        let eighth_w = |n: f32| (w * n / 8.0).round();
        let (mx, my) = ((x + w / 2.0).round(), (y + h / 2.0).round());
        match cp {
            0x2580 => self.rect(frame, x, y, xe, my, color), // ▀
            0x2581..=0x2587 => {
                // ▁..▇ lower 1/8 .. 7/8
                let n = (cp - 0x2580) as f32;
                self.rect(frame, x, ye - eighth_h(n), xe, ye, color);
            }
            0x2588 => self.rect(frame, x, y, xe, ye, color), // █
            0x2589..=0x258F => {
                // ▉..▏ left 7/8 .. 1/8
                let n = (0x2590 - cp) as f32;
                self.rect(frame, x, y, x + eighth_w(n), ye, color);
            }
            0x2590 => self.rect(frame, mx, y, xe, ye, color), // ▐
            0x2591..=0x2593 => {
                // ░ ▒ ▓
                let alpha = [0.25, 0.5, 0.75][(cp - 0x2591) as usize];
                let shade = Color { a: color.a * alpha, ..color };
                self.rect(frame, x, y, xe, ye, shade);
            }
            0x2594 => self.rect(frame, x, y, xe, y + eighth_h(1.0), color), // ▔
            0x2595 => self.rect(frame, xe - eighth_w(1.0), y, xe, ye, color), // ▕
            0x2596..=0x259F => {
                // Quadrants: bits are upper-left, upper-right, lower-left, lower-right.
                let bits: u8 = match cp {
                    0x2596 => 0b0010, // ▖
                    0x2597 => 0b0001, // ▗
                    0x2598 => 0b1000, // ▘
                    0x2599 => 0b1011, // ▙
                    0x259A => 0b1001, // ▚
                    0x259B => 0b1110, // ▛
                    0x259C => 0b1101, // ▜
                    0x259D => 0b0100, // ▝
                    0x259E => 0b0110, // ▞
                    _ => 0b0111,      // ▟
                };
                if bits & 0b1000 != 0 {
                    self.rect(frame, x, y, mx, my, color);
                }
                if bits & 0b0100 != 0 {
                    self.rect(frame, mx, y, xe, my, color);
                }
                if bits & 0b0010 != 0 {
                    self.rect(frame, x, my, mx, ye, color);
                }
                if bits & 0b0001 != 0 {
                    self.rect(frame, mx, my, xe, ye, color);
                }
            }
            _ => {}
        }
    }
}

/// Line weights of each arm (up, right, down, left) for the straight-line
/// box-drawing characters.
fn arms(cp: u32) -> Option<[u8; 4]> {
    const L: u8 = LIGHT;
    const H: u8 = HEAVY;
    const D: u8 = DOUBLE;
    const N: u8 = NONE;
    Some(match cp {
        0x2500 | 0x2504 | 0x2508 | 0x254C => [N, L, N, L], // ─ and dashed
        0x2501 | 0x2505 | 0x2509 | 0x254D => [N, H, N, H], // ━
        0x2502 | 0x2506 | 0x250A | 0x254E => [L, N, L, N], // │
        0x2503 | 0x2507 | 0x250B | 0x254F => [H, N, H, N], // ┃
        0x250C => [N, L, L, N], // ┌
        0x250D => [N, H, L, N],
        0x250E => [N, L, H, N],
        0x250F => [N, H, H, N],
        0x2510 => [N, N, L, L], // ┐
        0x2511 => [N, N, L, H],
        0x2512 => [N, N, H, L],
        0x2513 => [N, N, H, H],
        0x2514 => [L, L, N, N], // └
        0x2515 => [L, H, N, N],
        0x2516 => [H, L, N, N],
        0x2517 => [H, H, N, N],
        0x2518 => [L, N, N, L], // ┘
        0x2519 => [L, N, N, H],
        0x251A => [H, N, N, L],
        0x251B => [H, N, N, H],
        0x251C => [L, L, L, N], // ├
        0x251D => [L, H, L, N],
        0x251E => [H, L, L, N],
        0x251F => [L, L, H, N],
        0x2520 => [H, L, H, N],
        0x2521 => [H, H, L, N],
        0x2522 => [L, H, H, N],
        0x2523 => [H, H, H, N],
        0x2524 => [L, N, L, L], // ┤
        0x2525 => [L, N, L, H],
        0x2526 => [H, N, L, L],
        0x2527 => [L, N, H, L],
        0x2528 => [H, N, H, L],
        0x2529 => [H, N, L, H],
        0x252A => [L, N, H, H],
        0x252B => [H, N, H, H],
        0x252C => [N, L, L, L], // ┬
        0x252D => [N, L, L, H],
        0x252E => [N, H, L, L],
        0x252F => [N, H, L, H],
        0x2530 => [N, L, H, L],
        0x2531 => [N, L, H, H],
        0x2532 => [N, H, H, L],
        0x2533 => [N, H, H, H],
        0x2534 => [L, L, N, L], // ┴
        0x2535 => [L, L, N, H],
        0x2536 => [L, H, N, L],
        0x2537 => [L, H, N, H],
        0x2538 => [H, L, N, L],
        0x2539 => [H, L, N, H],
        0x253A => [H, H, N, L],
        0x253B => [H, H, N, H],
        0x253C => [L, L, L, L], // ┼
        0x253D => [L, L, L, H],
        0x253E => [L, H, L, L],
        0x253F => [L, H, L, H],
        0x2540 => [H, L, L, L],
        0x2541 => [L, L, H, L],
        0x2542 => [H, L, H, L],
        0x2543 => [H, L, L, H],
        0x2544 => [H, H, L, L],
        0x2545 => [L, L, H, H],
        0x2546 => [L, H, H, L],
        0x2547 => [H, H, L, H],
        0x2548 => [L, H, H, H],
        0x2549 => [H, L, H, H],
        0x254A => [H, H, H, L],
        0x254B => [H, H, H, H],
        0x2550 => [N, D, N, D], // ═
        0x2551 => [D, N, D, N], // ║
        0x2552 => [N, D, L, N],
        0x2553 => [N, L, D, N],
        0x2554 => [N, D, D, N], // ╔
        0x2555 => [N, N, L, D],
        0x2556 => [N, N, D, L],
        0x2557 => [N, N, D, D], // ╗
        0x2558 => [L, D, N, N],
        0x2559 => [D, L, N, N],
        0x255A => [D, D, N, N], // ╚
        0x255B => [L, N, N, D],
        0x255C => [D, N, N, L],
        0x255D => [D, N, N, D], // ╝
        0x255E => [L, D, L, N],
        0x255F => [D, L, D, N],
        0x2560 => [D, D, D, N], // ╠
        0x2561 => [L, N, L, D],
        0x2562 => [D, N, D, L],
        0x2563 => [D, N, D, D], // ╣
        0x2564 => [N, D, L, D],
        0x2565 => [N, L, D, L],
        0x2566 => [N, D, D, D], // ╦
        0x2567 => [L, D, N, D],
        0x2568 => [D, L, N, L],
        0x2569 => [D, D, N, D], // ╩
        0x256A => [L, D, L, D],
        0x256B => [D, L, D, L],
        0x256C => [D, D, D, D], // ╬
        0x2574 => [N, N, N, L], // ╴
        0x2575 => [L, N, N, N], // ╵
        0x2576 => [N, L, N, N], // ╶
        0x2577 => [N, N, L, N], // ╷
        0x2578 => [N, N, N, H],
        0x2579 => [H, N, N, N],
        0x257A => [N, H, N, N],
        0x257B => [N, N, H, N],
        0x257C => [N, H, N, L], // ╼
        0x257D => [L, N, H, N], // ╽
        0x257E => [N, L, N, H], // ╾
        0x257F => [H, N, L, N], // ╿
        _ => return None,
    })
}
