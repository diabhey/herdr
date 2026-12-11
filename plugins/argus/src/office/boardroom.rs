//! The board room: the office's room for money, and nothing else. Its wall
//! screens show what the sessions spent, day by day and floor by floor, and
//! what was made. `strip` is the room as it sits on top of the building;
//! `room` is the room opened to fill the Board room screen.
//!
//! The bars are the books themselves, drawn a pixel to a step: today's bar
//! pulses while a session is working, and a screen with nothing to show
//! stands by instead of showing a zero.

use super::canvas::{Canvas, Rgb};
use super::paint::{hang_brands, truncate};
use crate::boardroom::report::{Report, STRIP_DAYS, Summary};
use crate::building::Brand;
use crate::sessions::spend::money;

const fn c(hex: u32) -> Rgb {
    Rgb::hex(hex)
}

const WALL: Rgb = c(0x3a2038);
const WALL_TRIM: Rgb = c(0x261428);
const CARPET: Rgb = c(0x4a2037);
const CARPET_LINE: Rgb = c(0x421c31);
const SCREEN: Rgb = c(0x150d17);
const BEZEL: Rgb = c(0x50384e);
const GRID: Rgb = c(0x2a1c2c);
const TABLE: Rgb = c(0x8a5a34);
const TABLE_EDGE: Rgb = c(0x6b462b);
const CHAIR: Rgb = c(0x2e2233);
const TEXT: Rgb = c(0xedd4d8);
const MUTED: Rgb = c(0xab929f);
const GREEN: Rgb = c(0x7bd88f);
const RED: Rgb = c(0xff6b6b);
const AMBER: Rgb = c(0xffb340);
const YELLOW: Rgb = c(0xf08aa5);
const GOLD: Rgb = c(0xf5d98a);
const PLATE: Rgb = c(0x241426);
const LED_OFF: Rgb = c(0x2e2233);

/// A floor's colour on every chart, ground floor first. Neighbours differ in
/// lightness as well as hue, so stacked bars stay apart.
const FLOOR_COLORS: [Rgb; 6] = [
    c(0xf08aa5),
    c(0xedd4d8),
    c(0xc2325a),
    c(0xba91a9),
    c(0xf5cfd2),
    c(0x8f6f9e),
];

pub fn floor_color(floor: usize) -> Rgb {
    FLOOR_COLORS[floor % FLOOR_COLORS.len()]
}

/// The strip's height in terminal rows.
pub const STRIP_ROWS: u16 = 5;

/// The board room on top of the building.
pub struct Strip<'a> {
    pub width: i32,
    /// None until the transcripts have been read once.
    pub books: Option<&'a Summary>,
    /// What the room says about money made.
    pub made: &'a str,
    /// A session is working, so money is being spent now.
    pub live: bool,
    pub frame: u64,
    /// The building's signs, on the wall over the table.
    pub brands: &'a [Brand],
}

fn carpet(canvas: &mut Canvas, top: i32) {
    let (width, depth) = (canvas.w, canvas.h);
    canvas.rect(0, top, width, depth - top, CARPET);
    for y in top..depth {
        for x in 0..width {
            if (x + (y - top) * 3) % 6 == 0 {
                canvas.set(x, y, CARPET_LINE);
            }
        }
    }
    canvas.hline(0, top - 1, width, WALL_TRIM);
}

/// A long table seen from the side, with a row of chairs behind it.
fn table(canvas: &mut Canvas, x: i32, y: i32, width: i32) {
    if width < 8 {
        return;
    }
    for chair in (x + 2..x + width - 2).step_by(5) {
        canvas.rect(chair, y - 2, 2, 2, CHAIR);
    }
    canvas.hline(x, y, width, TABLE);
    canvas.hline(x + 1, y + 1, width - 2, TABLE_EDGE);
    canvas.set(x + 1, y + 2, TABLE_EDGE);
    canvas.set(x + width - 2, y + 2, TABLE_EDGE);
}

pub fn strip(view: &Strip) -> Canvas {
    let width = view.width;
    let depth = STRIP_ROWS as i32 * 2;
    let mut canvas = Canvas::new(width, depth, WALL);
    carpet(&mut canvas, depth - 2);

    let sign = " $  Board room ";
    canvas.bold(1, 0, sign, GOLD, Some(PLATE));
    let right = match view.books {
        Some(books) => format!(
            "{} today · {} in 7 days",
            money(books.today),
            money(books.week)
        ),
        None => "reading the transcripts…".to_owned(),
    };
    let right_x = width - right.chars().count() as i32 - 1;
    if right_x > sign.chars().count() as i32 + 2 {
        canvas.text(right_x, 0, right, MUTED, None);
    }

    // The wall screen: one bar a day, today last.
    let pitch = 3;
    let screen_w = STRIP_DAYS as i32 * pitch + 3;
    let (screen_x, screen_y, screen_h) = (2, 2, 6);
    if width >= screen_x + screen_w + 2 {
        canvas.rect(screen_x, screen_y, screen_w, screen_h, BEZEL);
        canvas.rect(
            screen_x + 1,
            screen_y + 1,
            screen_w - 2,
            screen_h - 2,
            SCREEN,
        );
        let days = view.books.map_or(&[][..], |books| books.days.as_slice());
        let peak = days.iter().copied().fold(0.0_f64, f64::max);
        let levels = (screen_h - 2) as f64;
        let floor_y = screen_y + screen_h - 2;
        for (n, spent) in days.iter().enumerate() {
            let x = screen_x + 2 + n as i32 * pitch;
            let today = n + 1 == days.len();
            let color = if !today {
                c(0xba91a9)
            } else if view.live && (view.frame / 4).is_multiple_of(2) {
                YELLOW.mix(c(0xffffff), 0.35)
            } else {
                YELLOW
            };
            if peak <= 0.0 || *spent <= 0.0 {
                canvas.set(x, floor_y, GRID);
                continue;
            }
            let height = spent / peak * levels;
            let whole = (height.floor() as i32).clamp(0, levels as i32);
            for step in 0..whole {
                canvas.rect(x, floor_y - step, 2, 1, color);
            }
            // Half a step shows as a dimmer pixel on top; any spend shows.
            if whole < levels as i32 && (height.fract() >= 0.5 || whole == 0) {
                canvas.rect(x, floor_y - whole, 2, 1, color.mix(SCREEN, 0.55));
            }
        }
        // The lamp beside the screen is on while money is being spent.
        let lamp = if !view.live {
            LED_OFF
        } else if (view.frame / 4).is_multiple_of(2) {
            GREEN
        } else {
            GREEN.darker(0.5)
        };
        canvas.set(screen_x + screen_w + 1, screen_y + 1, lamp);
        table(
            &mut canvas,
            screen_x + screen_w + 5,
            depth - 3,
            width - (screen_x + screen_w + 5) - 3,
        );
        hang_brands(
            &mut canvas,
            view.brands,
            screen_x + screen_w + 5,
            width - 2,
            1,
        );
    }
    canvas.text(
        1,
        STRIP_ROWS as i32 - 1,
        truncate(view.made, (width - 2).max(1) as usize),
        MUTED,
        None,
    );
    canvas
}

/// The board room filling the Board room screen.
pub struct Scene<'a> {
    pub width: i32,
    /// Terminal rows the room gets.
    pub rows: i32,
    pub report: &'a Report,
    /// What the books cover: the building's name, or a floor's.
    pub title: &'a str,
    /// Floor names for the legend, ground floor first.
    pub floors: &'a [String],
    pub live: bool,
    pub frame: u64,
    /// How far the bars have grown since the view changed, 0 to 1.
    pub grown: f32,
    /// The first transcripts are still being read.
    pub reading: bool,
}

/// `2026-12-05` as `Dec 5`.
pub fn short_day(day: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = day.get(5..7).and_then(|month| month.parse::<usize>().ok());
    let date = day.get(8..10).and_then(|date| date.parse::<u32>().ok());
    match (month, date) {
        (Some(month @ 1..=12), Some(date)) => format!("{} {date}", MONTHS[month - 1]),
        _ => day.to_owned(),
    }
}

/// A wall screen: a title bar over a dark panel. Returns the first row and
/// the last row inside it.
fn screen(canvas: &mut Canvas, x: i32, row: i32, width: i32, rows: i32, title: &str) -> (i32, i32) {
    canvas.rect(x, row * 2, width, rows * 2, SCREEN);
    canvas.rect(x, row * 2, width, 2, BEZEL);
    canvas.vline(x, row * 2, rows * 2, BEZEL);
    canvas.vline(x + width - 1, row * 2, rows * 2, BEZEL);
    canvas.hline(x, (row + rows) * 2, width, BEZEL);
    canvas.bold(
        x + 2,
        row,
        truncate(title, (width - 4).max(1) as usize),
        TEXT,
        Some(BEZEL),
    );
    (row + 1, row + rows - 1)
}

/// Where the chart's bars go: the days spread over the width there is.
#[derive(Clone, Copy)]
struct Columns {
    x: i32,
    width: i32,
    /// Days that fit, counted back from today.
    shown: usize,
    bar: i32,
}

impl Columns {
    fn new(x: i32, width: i32, days: usize) -> Columns {
        let shown = days.min(width.max(1) as usize).max(1);
        Columns {
            x,
            width,
            shown,
            bar: (width / shown as i32 - 1).clamp(1, 6),
        }
    }

    /// The left edge of the `n`th day shown.
    fn left(&self, n: usize) -> i32 {
        self.x + n as i32 * self.width / self.shown as i32
    }
}

/// The day-by-day chart, stacked by floor, a pixel to a step.
fn chart(canvas: &mut Canvas, view: &Scene, columns: Columns, top: i32, height: i32) {
    let days = &view.report.days;
    let (x, width, bar) = (columns.x, columns.width, columns.bar);
    if width < 4 || height < 2 || days.is_empty() {
        return;
    }
    let days = &days[days.len() - columns.shown.min(days.len())..];
    let peak = days.iter().map(|day| day.total()).fold(0.0_f64, f64::max);
    let bottom = top + height - 1;
    for line in [top, top + height / 2] {
        for dot in (x..x + width).step_by(3) {
            canvas.set(dot, line, GRID);
        }
    }
    for (n, day) in days.iter().enumerate() {
        let left = columns.left(n);
        let today = n + 1 == days.len();
        if peak <= 0.0 || day.total() <= 0.0 {
            canvas.rect(left, bottom, bar, 1, GRID);
            continue;
        }
        let pulse = today && view.live && (view.frame / 4).is_multiple_of(2);
        let mut below = 0.0;
        let mut drawn = 0;
        for (floor, spent) in day.floors.iter().enumerate() {
            below += spent;
            // Any spend shows as at least a pixel once the bars have grown.
            let reach = ((below / peak * height as f64 * view.grown as f64).round() as i32)
                .clamp(0, height)
                .max(i32::from(view.grown >= 1.0));
            let color = if pulse {
                floor_color(floor).mix(c(0xffffff), 0.35)
            } else {
                floor_color(floor)
            };
            for step in drawn..reach {
                canvas.rect(left, bottom - step, bar, 1, color);
            }
            drawn = drawn.max(reach);
        }
    }
}

pub fn room(view: &Scene) -> Canvas {
    let (width, rows) = (view.width, view.rows.max(6));
    let depth = rows * 2;
    let mut canvas = Canvas::new(width, depth, WALL);
    carpet(&mut canvas, depth - 4);
    let report = view.report;
    let period = report.period.label();

    // The side screens need room for a line of money; a narrow room has only
    // the chart.
    let side = if width >= 78 {
        (width / 3).clamp(30, 44)
    } else {
        0
    };
    let main_x = 2;
    let main_w = width - 4 - if side > 0 { side + 2 } else { 0 };
    let last_row = rows - 4;
    let screen_rows = last_row; // rows 1..=last_row
    if main_w < 16 || screen_rows < 4 {
        canvas.text(1, 0, "The board room needs a bigger pane.", MUTED, None);
        return canvas;
    }

    let title = format!("Spent per day · {}", view.title);
    let (first, last) = screen(&mut canvas, main_x, 1, main_w, screen_rows, &title);
    // The legend sits on the title bar, right of the title.
    let mut legend_x = main_x + main_w - 2;
    for (floor, name) in view.floors.iter().enumerate().rev() {
        let label = format!("■ {name} ");
        let label_w = label.chars().count() as i32;
        if legend_x - label_w < main_x + 4 + title.chars().count() as i32 {
            break;
        }
        legend_x -= label_w;
        let lit = report.scope.is_none_or(|scope| scope == floor);
        let color = if lit {
            floor_color(floor)
        } else {
            MUTED.darker(0.4)
        };
        canvas.text(legend_x, 1, label, color, Some(BEZEL));
    }
    let chart_x = main_x + 2;
    let chart_w = main_w - 4;
    let chart_top = first * 2 + 1;
    let chart_h = (last - first) * 2 - 1;
    let columns = Columns::new(chart_x, chart_w, report.days.len());
    if view.reading {
        canvas.text(chart_x, first + 1, "Reading the transcripts…", MUTED, None);
    } else {
        chart(&mut canvas, view, columns, chart_top, chart_h);
    }
    // The axis: the first day shown, the peak in the middle, and today.
    let shown = columns.shown.min(report.days.len());
    if let Some(day) = report.days.get(report.days.len() - shown) {
        canvas.text(chart_x, last, short_day(&day.day), MUTED, None);
    }
    let today = "today";
    canvas.text(
        (chart_x + chart_w - today.len() as i32).max(chart_x + 8),
        last,
        today,
        TEXT,
        None,
    );
    let peak = report
        .days
        .iter()
        .map(|day| day.total())
        .fold(0.0, f64::max);
    if peak > 0.0 && chart_w > 44 {
        let label = format!("peak {}", money(peak));
        let label_x = chart_x + (chart_w - label.chars().count() as i32) / 2;
        canvas.text(label_x, last, label, MUTED, None);
    }

    if side > 0 {
        let x = main_x + main_w + 2;
        // Spent takes the top half of the wall, made the bottom.
        let spent_rows = (screen_rows / 2).max(5).min(screen_rows - 4);
        let (first, last) = screen(&mut canvas, x, 1, side, spent_rows, "Spent");
        let money_x = |text: &str| x + side - 2 - text.chars().count() as i32;
        let mut row = first;
        for (label, amount, chosen) in [
            ("today", report.today, period == "today"),
            ("7 days", report.week, period == "7 days"),
            ("30 days", report.month, period == "30 days"),
        ] {
            if row > last {
                break;
            }
            let amount = money(amount);
            let color = if chosen { TEXT } else { MUTED };
            canvas.text(x + 2, row, label, color, None);
            if chosen {
                canvas.bold(money_x(&amount), row, amount, GOLD, None);
            } else {
                canvas.text(money_x(&amount), row, amount, color, None);
            }
            row += 1;
        }
        if row <= last && report.before > 0.0 {
            let change = report.total.cost - report.before;
            let (arrow, color) = if change > 0.0 {
                ("▲", AMBER)
            } else {
                ("▼", GREEN)
            };
            let text = format!(
                "{arrow} {} {} than the {period} before",
                money(change.abs()),
                if change > 0.0 { "more" } else { "less" }
            );
            canvas.text(
                x + 2,
                row,
                truncate(&text, (side - 4) as usize),
                color,
                None,
            );
        }

        let made_row = 1 + spent_rows + 1;
        let made_rows = screen_rows - spent_rows - 1;
        if made_rows >= 3 {
            let title = format!("Made · {period}");
            let (first, last) = screen(&mut canvas, x, made_row, side, made_rows, &title);
            let fit = (side - 4) as usize;
            match (&report.made_trouble, report.made) {
                (Some(trouble), _) => {
                    canvas.text(x + 2, first, truncate(trouble, fit), RED, None);
                }
                (None, Some(made)) => {
                    canvas.bold(x + 2, first, money(made), GREEN, None);
                    let net = made - report.total.cost;
                    let (sign, color) = if net >= 0.0 { ("+", GREEN) } else { ("-", RED) };
                    if first < last {
                        let text = format!("net {sign}{}", money(net.abs()));
                        canvas.text(x + 2, first + 1, text, color, None);
                    }
                }
                (None, None) => {
                    // Nothing to show: the screen stands by, a line drifting
                    // down it, and says why it is dark.
                    let inner = (last - first + 1) * 2;
                    let scan = first * 2 + ((view.frame / 3) as i32 % inner.max(1));
                    canvas.hline(x + 1, scan, side - 2, GRID);
                    canvas.text(x + 2, first, "nothing recorded yet", MUTED, None);
                    if first < last {
                        canvas.text(
                            x + 2,
                            first + 1,
                            truncate("income.toml records it", fit),
                            MUTED.darker(0.3),
                            None,
                        );
                    }
                }
            }
        }
    }

    table(&mut canvas, width / 6, depth - 3, width * 2 / 3);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boardroom::report::{Day, Line, Period};
    use ratatui::prelude::*;

    fn text(canvas: &Canvas, width: u16, rows: u16) -> String {
        let area = Rect::new(0, 0, width, rows);
        let mut buffer = Buffer::empty(area);
        canvas.blit(&mut buffer, area, 0);
        (0..rows)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn books() -> Summary {
        let mut days = vec![0.0; STRIP_DAYS];
        days[STRIP_DAYS - 1] = 12.4;
        days[STRIP_DAYS - 3] = 40.0;
        Summary {
            today: 12.4,
            week: 84.1,
            days,
            ..Summary::default()
        }
    }

    #[test]
    fn the_strip_says_what_was_spent_and_draws_a_bar_a_day() {
        let books = books();
        let brands = [
            Brand {
                name: "example.com".into(),
                color: None,
            },
            Brand {
                name: "acme.io".into(),
                color: Some((0xff, 0x5c, 0x8a)),
            },
        ];
        let view = Strip {
            width: 100,
            books: Some(&books),
            made: "made: nothing recorded yet",
            live: true,
            frame: 0,
            brands: &brands,
        };
        let canvas = strip(&view);
        let drawn = text(&canvas, 100, STRIP_ROWS);
        assert!(drawn.contains("$  Board room"), "{drawn}");
        assert!(drawn.contains("$12.40 today · $84.10 in 7 days"), "{drawn}");
        assert!(drawn.contains("made: nothing recorded yet"), "{drawn}");
        // The building's names hang over the table, each in its colour.
        assert!(drawn.contains(" example.com   acme.io"), "{drawn}");
        // The peak day's bar reaches the top of the screen; an empty day
        // leaves only the baseline.
        let peak_x = 2 + 2 + (STRIP_DAYS as i32 - 3) * 3;
        assert_eq!(canvas.get(peak_x, 3), Some(c(0xba91a9)));
        assert_eq!(canvas.get(4, 3), Some(SCREEN));
        assert_eq!(canvas.get(4, 6), Some(GRID));
        // Today's bar is its own colour, and brighter on the pulse.
        let today_x = 2 + 2 + (STRIP_DAYS as i32 - 1) * 3;
        assert_eq!(canvas.get(today_x, 6), Some(YELLOW.mix(c(0xffffff), 0.35)));
        let still = strip(&Strip {
            live: false,
            ..view
        });
        assert_eq!(still.get(today_x, 6), Some(YELLOW));
    }

    #[test]
    fn the_strip_says_it_is_still_reading_instead_of_showing_zero() {
        let canvas = strip(&Strip {
            width: 100,
            books: None,
            made: "",
            live: false,
            frame: 0,
            brands: &[],
        });
        let drawn = text(&canvas, 100, STRIP_ROWS);
        assert!(drawn.contains("reading the transcripts…"), "{drawn}");
        assert!(!drawn.contains("$0.00"), "{drawn}");
    }

    fn report() -> Report {
        let mut days: Vec<Day> = (0..30)
            .map(|n| Day {
                day: format!("2026-11-{:02}", n + 1),
                floors: vec![0.0, 0.0],
            })
            .collect();
        days[29] = Day {
            day: "2026-12-11".into(),
            floors: vec![20.0, 10.0],
        };
        days[20].floors = vec![60.0, 0.0];
        Report {
            period: Period::Week,
            days,
            today: 30.0,
            week: 90.0,
            month: 95.0,
            before: 5.0,
            total: Line {
                cost: 90.0,
                ..Line::default()
            },
            ..Report::default()
        }
    }

    #[test]
    fn the_room_charts_the_days_by_floor_and_keeps_made_dark_until_recorded() {
        let report = report();
        let floors = ["G Personal".to_owned(), "1 Work".to_owned()];
        let view = Scene {
            width: 120,
            rows: 16,
            report: &report,
            title: "HQ",
            floors: &floors,
            live: false,
            frame: 0,
            grown: 1.0,
            reading: false,
        };
        let canvas = room(&view);
        let drawn = text(&canvas, 120, 16);
        assert!(drawn.contains("Spent per day · HQ"), "{drawn}");
        assert!(drawn.contains("■ G Personal ■ 1 Work"), "{drawn}");
        assert!(drawn.contains("Nov 1"), "{drawn}");
        assert!(drawn.contains("peak $60.00"), "{drawn}");
        assert!(drawn.contains("$30.00"), "{drawn}");
        assert!(drawn.contains("$90.00"), "{drawn}");
        assert!(
            drawn.contains("▲ $85.00 more than the 7 days before"),
            "{drawn}"
        );
        assert!(drawn.contains("Made · 7 days"), "{drawn}");
        assert!(drawn.contains("nothing recorded yet"), "{drawn}");
        // Today's bar: the ground floor's colour at the bottom, the next
        // floor's stacked on it.
        let main_w = 120 - 4 - (40 + 2);
        let today_x = 4 + 29 * (main_w - 4) / 30;
        let bottom = (2 * 2 + 1) + ((12 - 2) * 2 - 1) - 1;
        assert_eq!(canvas.get(today_x, bottom), Some(floor_color(0)));
        let height = (12 - 2) * 2 - 1;
        let ground = (20.0_f64 / 60.0 * height as f64).round() as i32;
        assert_eq!(canvas.get(today_x, bottom - ground), Some(floor_color(1)));
        // Before the bars have grown there is nothing above the baseline.
        let fresh = room(&Scene { grown: 0.0, ..view });
        assert_eq!(fresh.get(today_x, bottom - 2), Some(SCREEN));

        // Money recorded: the screen shows it and the net.
        let mut made = report.clone();
        made.made = Some(1200.0);
        let drawn = text(
            &room(&Scene {
                report: &made,
                ..view
            }),
            120,
            16,
        );
        assert!(drawn.contains("$1,200.00"), "{drawn}");
        assert!(drawn.contains("net +$1,110.00"), "{drawn}");
        assert!(!drawn.contains("nothing recorded yet"), "{drawn}");
    }

    #[test]
    fn days_read_short() {
        assert_eq!(short_day("2026-12-05"), "Dec 5");
        assert_eq!(short_day("2026-01-31"), "Jan 31");
        assert_eq!(short_day("soon"), "soon");
    }
}
