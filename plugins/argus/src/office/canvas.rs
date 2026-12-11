//! A pixel canvas drawn with half blocks: each terminal cell shows two pixels,
//! one above the other, so a pixel is one column wide and half a row tall.
//! Text (names, speech bubbles, the clock) sits on top, one cell per glyph.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(value: u32) -> Rgb {
        Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
    }

    pub fn mix(self, other: Rgb, amount: f32) -> Rgb {
        let blend = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
        Rgb(
            blend(self.0, other.0),
            blend(self.1, other.1),
            blend(self.2, other.2),
        )
    }

    pub fn darker(self, by: f32) -> Rgb {
        self.mix(Rgb(0, 0, 0), by)
    }

    pub fn color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }
}

pub struct Text {
    /// Pixel x and the cell row (pixel y / 2).
    pub x: i32,
    pub row: i32,
    pub text: String,
    pub fg: Rgb,
    /// None: the pixels underneath show through as the background.
    pub bg: Option<Rgb>,
    pub bold: bool,
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pixels: Vec<Rgb>,
    texts: Vec<Text>,
    /// While set, new pixels are mixed this much into what is already there.
    pub ghost: Option<f32>,
}

impl Canvas {
    pub fn new(w: i32, h: i32, fill: Rgb) -> Canvas {
        let h = h + h % 2;
        Canvas {
            w,
            h,
            pixels: vec![fill; (w * h).max(0) as usize],
            texts: Vec::new(),
            ghost: None,
        }
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Rgb> {
        (x >= 0 && y >= 0 && x < self.w && y < self.h)
            .then(|| self.pixels[(y * self.w + x) as usize])
    }

    pub fn set(&mut self, x: i32, y: i32, color: Rgb) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let at = (y * self.w + x) as usize;
        self.pixels[at] = match self.ghost {
            Some(amount) => self.pixels[at].mix(color, amount),
            None => color,
        };
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        for py in y..y + h {
            for px in x..x + w {
                self.set(px, py, color);
            }
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, color: Rgb) {
        self.rect(x, y, w, 1, color);
    }

    pub fn vline(&mut self, x: i32, y: i32, h: i32, color: Rgb) {
        self.rect(x, y, 1, h, color);
    }

    pub fn outline(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        self.hline(x, y, w, color);
        self.hline(x, y + h - 1, w, color);
        self.vline(x, y, h, color);
        self.vline(x + w - 1, y, h, color);
    }

    pub fn text(&mut self, x: i32, row: i32, text: impl Into<String>, fg: Rgb, bg: Option<Rgb>) {
        self.texts.push(Text {
            x,
            row,
            text: text.into(),
            fg,
            bg,
            bold: false,
        });
    }

    pub fn bold(&mut self, x: i32, row: i32, text: impl Into<String>, fg: Rgb, bg: Option<Rgb>) {
        self.texts.push(Text {
            x,
            row,
            text: text.into(),
            fg,
            bg,
            bold: true,
        });
    }

    /// Text centred on pixel column `cx`.
    pub fn centered(
        &mut self,
        cx: i32,
        row: i32,
        text: impl Into<String>,
        fg: Rgb,
        bg: Option<Rgb>,
    ) {
        let text = text.into();
        // Keep it inside the canvas: a bubble by the wall slides over.
        let width = text.width() as i32;
        let x = (cx - width / 2).clamp(0, (self.w - width).max(0));
        self.text(x, row, text, fg, bg);
    }

    /// The same picture `by` times bigger: each pixel a `by`×`by` block,
    /// text at the matching place (text itself stays one cell a glyph).
    pub fn scaled(self, by: i32) -> Canvas {
        if by <= 1 {
            return self;
        }
        let mut out = Canvas::new(self.w * by, self.h * by, Rgb(0, 0, 0));
        for y in 0..self.h {
            for x in 0..self.w {
                let pixel = self.pixels[(y * self.w + x) as usize];
                out.rect(x * by, y * by, by, by, pixel);
            }
        }
        out.texts = self
            .texts
            .into_iter()
            .map(|text| Text {
                x: text.x * by,
                row: text.row * by,
                ..text
            })
            .collect();
        out
    }

    /// Draws rows `top..` of the canvas into `area`.
    pub fn blit(&self, buf: &mut Buffer, area: Rect, top: i32) {
        for row in 0..area.height as i32 {
            let cy = top + row;
            for col in 0..(area.width as i32).min(self.w) {
                let (Some(upper), Some(lower)) = (self.get(col, cy * 2), self.get(col, cy * 2 + 1))
                else {
                    continue;
                };
                let cell = &mut buf[(area.x + col as u16, area.y + row as u16)];
                if upper == lower {
                    cell.set_symbol(" ")
                        .set_style(Style::new().bg(upper.color()));
                } else {
                    cell.set_symbol("▀")
                        .set_style(Style::new().fg(upper.color()).bg(lower.color()));
                }
            }
        }
        for text in &self.texts {
            let row = text.row - top;
            if row < 0 || row >= area.height as i32 {
                continue;
            }
            let mut x = text.x;
            for grapheme in text.text.chars() {
                let width =
                    UnicodeWidthStr::width(grapheme.encode_utf8(&mut [0; 4]) as &str) as i32;
                if x >= 0 && x + width <= area.width as i32 && x + width <= self.w {
                    let bg = text
                        .bg
                        .or_else(|| self.get(x, text.row * 2))
                        .unwrap_or(Rgb(0, 0, 0));
                    let mut style = Style::new().fg(text.fg.color()).bg(bg.color());
                    if text.bold {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    let cell = &mut buf[(area.x + x as u16, area.y + row as u16)];
                    cell.set_char(grapheme).set_style(style);
                    if width == 2 && x + 1 < area.width as i32 {
                        buf[(area.x + x as u16 + 1, area.y + row as u16)].set_skip(true);
                    }
                }
                x += width.max(1);
            }
        }
    }
}
