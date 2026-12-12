//! The Board room: argus's third screen, and the office's room for money.
//! The room with its wall screens is on top; under it the same dollars are
//! split by project, session and model. One floor or the whole building,
//! today, seven days or thirty.
//!
//! Dollars are usage at API list prices (`sessions::spend`). What can't be
//! priced or read is said in words under the lists and is never drawn as zero.

pub mod income;
pub mod report;

use crate::building::Building;
use crate::office::boardroom::{self as scene, floor_color};
use crate::sessions::spend::{Prices, format_tokens, money};
use crate::theme;
use crossterm::event::KeyCode;
use income::Income;
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;
use report::{Line as Row, Period, Placed, Query, Report};

/// Frames the bars take to grow after the view changes.
const GROW_FRAMES: u64 = 8;
/// Rows of the pane below which the room is left out and the lists fill it.
const MIN_FOR_ROOM: u16 = 18;

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Scope(Option<usize>),
    Period(Period),
}

/// What a key asks the app for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    Office,
    Docker,
    Quit,
    Record,
}

/// Inputs to the spending report.
pub struct Books<'a> {
    pub placed: &'a [Placed],
    pub building: &'a Building,
    pub prices: &'a Prices,
    pub income: &'a Income,
    /// Sessions whose harness records no usage: floor and last write.
    pub unread: &'a [(usize, i64)],
    pub now: i64,
}

/// Presentation can change independently of the spending report.
pub struct View<'a> {
    pub name: &'a str,
    pub home: bool,
    /// A session is working, so money is being spent now.
    pub live: bool,
    /// The transcripts have not been read once yet.
    pub reading: bool,
}

#[derive(Default)]
pub struct Room {
    /// One floor, or the whole building.
    pub scope: Option<usize>,
    period: Period,
    report: Option<Report>,
    pub amount: Option<String>,
    pub feedback: Option<String>,
    frame: u64,
    /// The frame the view last changed on: the bars grow from there.
    changed: u64,
    hits: Vec<(Rect, Hit)>,
}

/// A horizontal bar `width` cells long, filled to `part` of it in eighths.
fn bar(width: usize, part: f64) -> String {
    const EIGHTHS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (part.clamp(0.0, 1.0) * width as f64 * 8.0).round() as usize;
    let mut out = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        out.push(EIGHTHS[eighths % 8]);
    }
    let pad = width.saturating_sub(out.chars().count());
    out.push_str(&" ".repeat(pad));
    out
}

fn fit(text: &str, width: usize) -> String {
    let cut = crate::sessions::truncate(text, width);
    let pad = width.saturating_sub(cut.chars().count());
    format!("{cut}{}", " ".repeat(pad))
}

impl Room {
    /// The screen was just switched to: the bars grow in again.
    pub fn open(&mut self) {
        self.changed = self.frame;
    }

    /// One animation frame. Returns whether the room needs drawing again:
    /// every frame while the bars grow, a few times a second otherwise.
    pub fn tick(&mut self) -> bool {
        self.frame = self.frame.wrapping_add(1);
        self.frame - self.changed <= GROW_FRAMES || self.frame.is_multiple_of(3)
    }

    fn grown(&self) -> f32 {
        let part = ((self.frame - self.changed) as f32 / GROW_FRAMES as f32).min(1.0);
        1.0 - (1.0 - part) * (1.0 - part)
    }

    fn set(&mut self, scope: Option<usize>, period: Period) {
        if (self.scope, self.period) != (scope, period) {
            self.scope = scope;
            self.period = period;
            self.invalidate();
            self.changed = self.frame;
        }
    }

    /// Step the scope through the building and its floors.
    fn step_scope(&mut self, delta: i32, floors: usize) {
        let count = floors as i32 + 1;
        let at = self.scope.map_or(0, |floor| floor as i32 + 1);
        let next = (at + delta).rem_euclid(count);
        let scope = (next > 0).then(|| next as usize - 1);
        self.set(scope, self.period);
    }

    pub fn key(&mut self, code: KeyCode, floors: usize) -> Step {
        self.feedback = None;
        if let Some(amount) = self.amount.as_mut() {
            match code {
                KeyCode::Esc => self.amount = None,
                KeyCode::Enter => return Step::Record,
                KeyCode::Backspace => {
                    amount.pop();
                }
                KeyCode::Char(c)
                    if amount.len() < 15 && (c.is_ascii_digit() || matches!(c, '.' | '-')) =>
                {
                    amount.push(c)
                }
                _ => {}
            }
            return Step::Stay;
        }
        match code {
            KeyCode::Char('i') => self.amount = Some(String::new()),
            KeyCode::Char('q') => return Step::Quit,
            KeyCode::Esc | KeyCode::Char('1') | KeyCode::Char('b') => return Step::Office,
            KeyCode::Char('2') | KeyCode::Char('D') => return Step::Docker,
            KeyCode::Char(']') | KeyCode::Right | KeyCode::Char('l') | KeyCode::Up => {
                self.step_scope(1, floors)
            }
            KeyCode::Char('[') | KeyCode::Left | KeyCode::Char('h') | KeyCode::Down => {
                self.step_scope(-1, floors)
            }
            KeyCode::Char('p') | KeyCode::Tab => self.set(self.scope, self.period.next()),
            KeyCode::Char('t') => self.set(self.scope, Period::Today),
            KeyCode::Char('w') => self.set(self.scope, Period::Week),
            KeyCode::Char('m') => self.set(self.scope, Period::Month),
            KeyCode::Char('a') | KeyCode::Char('0') => self.set(None, self.period),
            _ => {}
        }
        Step::Stay
    }

    /// Returns whether the click landed on something.
    pub fn click(&mut self, column: u16, row: u16) -> bool {
        if self.amount.is_some() {
            return true;
        }
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, hit)| hit.clone());
        match hit {
            Some(Hit::Scope(scope)) => self.set(scope, self.period),
            Some(Hit::Period(period)) => self.set(self.scope, period),
            None => return false,
        }
        true
    }

    /// Called when accounts, the building, income, unread sessions or the local day change.
    pub fn invalidate(&mut self) {
        self.report = None;
    }

    /// Build once before drawing. Bars, resizes and activity updates reuse the same totals.
    pub fn prepare(&mut self, books: &Books) -> bool {
        if self.report.is_some() {
            return false;
        }
        // A floor the building no longer has is the whole building.
        self.scope = self
            .scope
            .filter(|floor| *floor < books.building.floors.len());
        self.report = Some(report::report(
            books.placed,
            &Query {
                building: books.building,
                prices: books.prices,
                income: books.income,
                scope: self.scope,
                period: self.period,
                unread: books.unread,
                now: books.now,
            },
        ));
        true
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, view: &View) {
        self.hits.clear();
        if area.height < 6 || area.width < 40 {
            frame.render_widget(
                Paragraph::new("The board room needs a bigger pane.")
                    .style(Style::new().fg(theme::SUBDUED)),
                area,
            );
            return;
        }
        // `prepare` runs before every draw; without it there is nothing to show.
        let Some(report) = self.report.as_ref() else {
            return;
        };
        let notes = notes(report, area.width);
        // Leave space for the lists and cap the scene at 30 rows even in tall panes.
        let longest = [&report.projects, &report.sessions, &report.models]
            .iter()
            .map(|rows| rows.len())
            .max()
            .unwrap_or(0) as u16;
        let rest = area.height.saturating_sub(notes.len() as u16 + 2);
        let room_rows = if area.height >= MIN_FOR_ROOM {
            let minimum = (u32::from(rest) * 2 / 5).clamp(9, 30) as u16;
            rest.saturating_sub(longest.clamp(4, 14) + 2)
                .clamp(minimum, 30)
        } else {
            0
        };
        let [head, room, lists, foot, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(room_rows),
            Constraint::Min(0),
            Constraint::Length(notes.len() as u16),
            Constraint::Length(1),
        ])
        .areas(area);
        Self::draw_head(&mut self.hits, frame, head, report, view);
        if room_rows > 0 {
            let floors: Vec<String> = report.floors.iter().map(|line| line.name.clone()).collect();
            let title = match report.scope.and_then(|floor| floors.get(floor)) {
                Some(name) => name.clone(),
                None => view.name.to_owned(),
            };
            let view = scene::Scene {
                width: room.width as i32,
                rows: room.height as i32,
                report,
                title: &title,
                floors: &floors,
                live: view.live,
                frame: self.frame,
                grown: self.grown(),
                reading: view.reading,
            };
            scene::room(&view).blit(frame.buffer_mut(), room, 0);
        }
        self.draw_lists(frame, lists, report, view);
        frame.render_widget(Paragraph::new(notes), foot);
        if let Some(amount) = &self.amount {
            let hint = self
                .feedback
                .as_deref()
                .unwrap_or("Enter save · Esc cancel");
            frame.render_widget(
                Paragraph::new(format!(" Income USD {amount}_  {hint}"))
                    .style(Style::new().fg(theme::ACCENT)),
                keys,
            );
            return;
        }
        if let Some(message) = &self.feedback {
            frame.render_widget(Paragraph::new(message.as_str()), keys);
            return;
        }
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" i income  ", Style::new().fg(theme::ACCENT)),
                Span::styled(" [ ] ", Style::new().fg(theme::ACCENT)),
                Span::raw("floor  "),
                Span::styled("p ", Style::new().fg(theme::ACCENT)),
                Span::raw("period  "),
                Span::styled("1 ", Style::new().fg(theme::ACCENT)),
                Span::raw("office  "),
                Span::styled("2 ", Style::new().fg(theme::ACCENT)),
                Span::raw("server room  "),
                Span::styled("q ", Style::new().fg(theme::ACCENT)),
                Span::raw(if view.home { "office" } else { "close" }),
            ]))
            .style(Style::new().fg(theme::SUBDUED)),
            keys,
        );
    }

    /// The building and its floors with what each spent, then the periods.
    fn draw_head(
        hits: &mut Vec<(Rect, Hit)>,
        frame: &mut Frame,
        area: Rect,
        report: &Report,
        view: &View,
    ) {
        let whole: f64 = report.floors.iter().map(|line| line.cost).sum();
        let mut chips = vec![(
            None,
            format!(" {} {} ", view.name, money(whole)),
            theme::ACCENT,
        )];
        for (floor, line) in report.floors.iter().enumerate() {
            chips.push((
                Some(floor),
                format!(" {} {} ", line.name, money(line.cost)),
                floor_color(floor).color(),
            ));
        }
        let periods: usize = Period::ALL
            .iter()
            .map(|period| period.label().len() + 3)
            .sum();
        let mut x = area.x + 1;
        let limit = area.right().saturating_sub(periods as u16 + 2);
        for (scope, text, color) in chips {
            let width = Line::raw(text.as_str()).width() as u16;
            if x + width > limit {
                break;
            }
            let style = if scope == report.scope {
                Style::new()
                    .fg(color)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::new().fg(color)
            };
            let rect = Rect::new(x, area.y, width, 1);
            frame.render_widget(Paragraph::new(text).style(style), rect);
            hits.push((rect, Hit::Scope(scope)));
            x += width + 1;
        }
        let mut x = area.right().saturating_sub(periods as u16 + 1);
        for period in Period::ALL {
            let text = format!(" {} ", period.label());
            let width = text.len() as u16;
            let style = if period == report.period {
                theme::selected()
            } else {
                Style::new().fg(theme::SUBDUED)
            };
            let rect = Rect::new(x, area.y, width, 1).intersection(area);
            frame.render_widget(Paragraph::new(text).style(style), rect);
            hits.push((rect, Hit::Period(period)));
            x += width + 1;
        }
    }

    fn draw_lists(&self, frame: &mut Frame, area: Rect, report: &Report, view: &View) {
        if area.height < 2 {
            return;
        }
        let period = report.period.label();
        let empty = if view.reading {
            "Reading the transcripts…".to_owned()
        } else {
            format!("Nothing spent in {period}.")
        };
        let panels = [
            ("By project", &report.projects),
            ("By session", &report.sessions),
            ("By model", &report.models),
        ];
        let grown = self.grown() as f64;
        let draw = |frame: &mut Frame, rect: Rect, (title, rows): (&str, &Vec<Row>)| {
            frame.render_widget(
                Paragraph::new(panel(title, rows, rect, grown, &empty)),
                rect,
            );
        };
        let gap = 2;
        if area.width >= 120 {
            let [a, _, b, _, c] = Layout::horizontal([
                Constraint::Ratio(3, 10),
                Constraint::Length(gap),
                Constraint::Ratio(4, 10),
                Constraint::Length(gap),
                Constraint::Ratio(3, 10),
            ])
            .areas(area);
            draw(frame, a, panels[0]);
            draw(frame, b, panels[1]);
            draw(frame, c, panels[2]);
        } else if area.width >= 76 {
            let [left, _, right] = Layout::horizontal([
                Constraint::Ratio(1, 2),
                Constraint::Length(gap),
                Constraint::Ratio(1, 2),
            ])
            .areas(area);
            let [top, bottom] =
                Layout::vertical([Constraint::Ratio(3, 5), Constraint::Ratio(2, 5)]).areas(left);
            draw(frame, top, panels[0]);
            draw(frame, bottom, panels[2]);
            draw(frame, right, panels[1]);
        } else {
            let [a, b, c] = Layout::vertical([Constraint::Ratio(1, 3); 3]).areas(area);
            draw(frame, a, panels[0]);
            draw(frame, b, panels[1]);
            draw(frame, c, panels[2]);
        }
    }
}

/// A titled list of bars, biggest first, that fits `rect`.
fn panel(title: &str, rows: &[Row], rect: Rect, grown: f64, empty: &str) -> Vec<Line<'static>> {
    let width = rect.width as usize;
    let total: f64 = rows.iter().map(|row| row.cost).sum();
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!(" {title}"),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {}", rows.len()), Style::new().fg(theme::SUBDUED)),
    ])];
    let room = (rect.height as usize).saturating_sub(1);
    if rows.is_empty() {
        if room > 0 {
            lines.push(Line::styled(
                format!(" {empty}"),
                Style::new().fg(theme::SUBDUED),
            ));
        }
        return lines;
    }
    // Each list is sorted by descending cost. Only format the widest amount.
    let peak = rows[0].cost;
    let money_w = money(peak).len().max(8);
    let bar_w = (width / 4).clamp(4, 22);
    let name_w = width.saturating_sub(bar_w + money_w + 9).max(6);
    let shown = if rows.len() > room {
        room.saturating_sub(1)
    } else {
        rows.len()
    };
    for row in rows.iter().take(shown) {
        let color = row
            .floor
            .map_or(theme::ACCENT, |floor| floor_color(floor).color());
        let mut name = vec![Span::raw(" ")];
        let label = crate::sessions::truncate(&row.name, name_w);
        let used = label.chars().count();
        name.push(Span::raw(label));
        // A session's harness and project follow its name where there is room.
        let rest = name_w.saturating_sub(used);
        if !row.detail.is_empty() && rest > 6 {
            name.push(Span::styled(
                fit(&format!("  {}", row.detail), rest),
                Style::new().fg(theme::SUBDUED),
            ));
        } else {
            name.push(Span::raw(" ".repeat(rest)));
        }
        let mut line = name;
        if row.cost <= 0.0 && row.unpriced > 0 {
            // Tokens without a price are not a zero: say so in the money column.
            line.push(Span::styled(
                format!(
                    " {:>w$}",
                    format!("{} tokens, no price", format_tokens(row.unpriced)),
                    w = bar_w + money_w + 7
                ),
                Style::new().fg(theme::WARN),
            ));
        } else {
            let part = if peak > 0.0 {
                row.cost / peak * grown
            } else {
                0.0
            };
            let share = if total > 0.0 {
                row.cost / total * 100.0
            } else {
                0.0
            };
            line.push(Span::raw(" "));
            line.push(Span::styled(bar(bar_w, part), Style::new().fg(color)));
            line.push(Span::raw(format!(" {:>money_w$}", money(row.cost))));
            line.push(Span::styled(
                format!(" {share:>3.0}%"),
                Style::new().fg(theme::SUBDUED),
            ));
            if row.unpriced > 0 {
                line.push(Span::styled("+", Style::new().fg(theme::WARN)));
            }
        }
        lines.push(Line::from(line));
    }
    if rows.len() > shown && room > 0 {
        let rest: f64 = rows.iter().skip(shown).map(|row| row.cost).sum();
        lines.push(Line::styled(
            format!(" +{} more · {}", rows.len() - shown, money(rest)),
            Style::new().fg(theme::SUBDUED),
        ));
    }
    lines
}

/// What the numbers leave out, and what they are, in plain words.
fn notes(report: &Report, width: u16) -> Vec<Line<'static>> {
    let dim = Style::new().fg(theme::SUBDUED);
    let warn = Style::new().fg(theme::WARN);
    let fit = |text: String| crate::sessions::truncate(&text, width.saturating_sub(2) as usize);
    let mut lines = Vec::new();
    if width < 78 {
        // No room for the wall's side screens: their numbers go here.
        let made = match (&report.made_trouble, report.made) {
            (Some(_), _) => "made: unreadable".to_owned(),
            (None, Some(made)) => format!("made {}", money(made)),
            (None, None) => "made: nothing recorded yet".to_owned(),
        };
        lines.push(Line::raw(fit(format!(
            " today {} · 7 days {} · 30 days {} · {made}",
            money(report.today),
            money(report.week),
            money(report.month)
        ))));
    }
    if let Some(trouble) = &report.made_trouble {
        lines.push(Line::styled(fit(format!(" {trouble}")), warn));
    }
    if let Some(reminder) = &report.price_reminder {
        lines.push(Line::styled(fit(format!(" {reminder}")), warn));
    }
    if !report.unpriced.is_empty() {
        let models: Vec<String> = report
            .unpriced
            .iter()
            .take(3)
            .map(|(model, tokens)| format!("{model} ({} tokens)", format_tokens(*tokens)))
            .collect();
        lines.push(Line::styled(
            fit(format!(
                " No price for {}. Add one under [[prices]] in the building file.",
                models.join(", ")
            )),
            warn,
        ));
    }
    if report.unpriced_searches > 0 {
        lines.push(Line::styled(
            fit(format!(
                " {} searches lack a price. Set search_usd in [[prices]].",
                report.unpriced_searches
            )),
            warn,
        ));
    }
    if report.unread > 0 {
        lines.push(Line::styled(
            fit(format!(
                " {} Cursor session{} not counted: no recorded usage.",
                report.unread,
                if report.unread == 1 { " is" } else { "s are" }
            )),
            warn,
        ));
    }
    let plans = report
        .plans
        .map(|plans| format!(" The plans here cost {} a month.", money(plans)))
        .unwrap_or_default();
    lines.push(Line::styled(
        fit(format!(
            " Dollars are usage at API list prices. A subscription bills a flat fee instead.{plans}"
        )),
        dim,
    ));
    if let Some(plans) = report.plans {
        let delta = report.month - plans;
        lines.push(Line::styled(
            fit(format!(
                " 30-day usage {} · {} {} plan cost",
                money(report.month),
                money(delta.abs()),
                if delta >= 0. { "above" } else { "below" }
            )),
            dim,
        ));
    }
    if report.scope.is_none()
        && let Some(limit) = report.budget_30d
    {
        let alert = report.month >= limit;
        lines.insert(
            0,
            Line::styled(
                fit(format!(
                    " {} · {} of {} in 30 days",
                    if alert { "Budget reached" } else { "Budget" },
                    money(report.month),
                    money(limit)
                )),
                if alert { warn } else { dim },
            ),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::building::parse;
    use ratatui::backend::TestBackend;
    use report::tests::{BUILDING, now, placed};
    use std::path::Path;

    fn draw(room: &mut Room, books: &Books, width: u16, height: u16) -> String {
        room.prepare(books);
        let view = View {
            name: &books.building.name,
            home: false,
            live: false,
            reading: books.placed.is_empty(),
        };
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| room.draw(frame, frame.area(), &view))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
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

    #[test]
    fn the_board_room_shows_dollars_by_floor_project_session_and_model() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let (prices, income) = (Prices::default(), Income::default());
        let books = Books {
            placed: &placed,
            building: &building,
            prices: &prices,
            income: &income,
            unread: &[(1, now())],
            now: now(),
        };
        let mut room = Room::default();
        for _ in 0..=GROW_FRAMES {
            room.tick();
        }
        let drawn = draw(&mut room, &books, 150, 44);
        // The building and each floor over the period, then the periods.
        assert!(drawn.contains("HQ $90.00"), "{drawn}");
        assert!(drawn.contains("G Personal $60.00"), "{drawn}");
        assert!(drawn.contains("1 Work $30.00"), "{drawn}");
        assert!(drawn.contains("today   7 days   30 days"), "{drawn}");
        // The room, then the lists.
        assert!(drawn.contains("Spent per day · HQ"), "{drawn}");
        assert!(drawn.contains("nothing recorded yet"), "{drawn}");
        assert!(drawn.contains("By project  3"), "{drawn}");
        assert!(drawn.contains("By session  3"), "{drawn}");
        assert!(drawn.contains("By model  4"), "{drawn}");
        let line = |needle: &str| {
            drawn
                .lines()
                .find(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("no line with {needle:?} in\n{drawn}"))
                .to_owned()
        };
        assert!(
            line(" herdr ").contains("$60.00  67%"),
            "{}",
            line(" herdr ")
        );
        // A session's harness and project follow its name, cut to fit.
        assert!(line("herdr task").contains("claude · her"), "{drawn}");
        assert!(line("opus 5.5").contains("$40.00"));
        // What isn't counted is said, never drawn as zero dollars.
        assert!(line("gpt-9-nova  ").contains("700k tokens, no price"));
        assert!(
            drawn.contains("No price for gpt-9-nova (700k tokens)."),
            "{drawn}"
        );
        assert!(drawn.contains("1 Cursor session is not counted"), "{drawn}");
        assert!(
            drawn.contains("The plans here cost $300.00 a month."),
            "{drawn}"
        );

        // One floor: its own projects only.
        assert_eq!(room.key(KeyCode::Char(']'), 2), Step::Stay);
        assert_eq!(room.key(KeyCode::Char(']'), 2), Step::Stay);
        assert_eq!(room.scope, Some(1));
        for _ in 0..=GROW_FRAMES {
            room.tick();
        }
        let drawn = draw(&mut room, &books, 150, 44);
        assert!(drawn.contains("Spent per day · 1 Work"), "{drawn}");
        assert!(drawn.contains("By project  2"), "{drawn}");
        assert!(!drawn.contains("herdr task"), "{drawn}");
        assert!(
            drawn.contains("The plans here cost $100.00 a month."),
            "{drawn}"
        );
        // Tall terminals have more than 30 rows in the top two fifths.
        let tall = draw(&mut room, &books, 150, 100);
        assert!(tall.contains("Spent per day · 1 Work"), "{tall}");
        assert!(tall.contains("By project  2"), "{tall}");
        // Past the top floor is the whole building again.
        room.key(KeyCode::Char(']'), 2);
        assert_eq!(room.scope, None);
        room.key(KeyCode::Char('['), 2);
        assert_eq!(room.scope, Some(1));
    }

    #[test]
    fn keys_and_clicks_change_the_period_and_leave_the_room() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let (prices, income) = (Prices::default(), Income::default());
        let books = Books {
            placed: &placed,
            building: &building,
            prices: &prices,
            income: &income,
            unread: &[],
            now: now(),
        };
        let mut room = Room::default();
        assert_eq!(room.period, Period::Week);
        room.key(KeyCode::Char('p'), 2);
        assert_eq!(room.period, Period::Month);
        room.key(KeyCode::Char('t'), 2);
        assert_eq!(room.period, Period::Today);
        assert_eq!(room.key(KeyCode::Esc, 2), Step::Office);
        assert_eq!(room.key(KeyCode::Char('2'), 2), Step::Docker);
        assert_eq!(room.key(KeyCode::Char('q'), 2), Step::Quit);
        // The view just changed: the bars are still growing, so every frame draws.
        assert!(room.tick());
        let drawn = draw(&mut room, &books, 130, 40);
        assert!(drawn.contains("HQ $30.00"), "{drawn}");
        // Click the Work floor's chip, then "30 days".
        let x = drawn
            .lines()
            .next()
            .and_then(|line| line.find("1 Work"))
            .expect("chip");
        assert!(room.click(x as u16 + 1, 0));
        assert_eq!(room.scope, Some(1));
        assert!(room.prepare(&books));
        let x = drawn
            .lines()
            .next()
            .and_then(|line| line.find("30 days"))
            .expect("period");
        assert!(room.click(x as u16 + 1, 0));
        assert_eq!(room.period, Period::Month);
        assert!(room.prepare(&books));
        assert!(!room.click(3, 20));
    }

    #[test]
    fn a_small_pane_drops_the_room_and_keeps_the_numbers() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let (prices, income) = (Prices::default(), Income::default());
        let books = Books {
            placed: &placed,
            building: &building,
            prices: &prices,
            income: &income,
            unread: &[],
            now: now(),
        };
        let mut room = Room::default();
        let drawn = draw(&mut room, &books, 70, 16);
        assert!(!drawn.contains("Spent per day"), "{drawn}");
        assert!(drawn.contains("By project  3"), "{drawn}");
        assert!(
            drawn.contains("today $30.00 · 7 days $90.00 · 30 days $95.00 · made: nothing"),
            "{drawn}"
        );
        // Nothing read yet is said, not shown as nothing spent.
        room.invalidate();
        let reading = Books {
            placed: &[],
            ..books
        };
        let drawn = draw(&mut room, &reading, 150, 44);
        assert!(drawn.contains("Reading the transcripts…"), "{drawn}");
        assert!(!drawn.contains("Nothing spent"), "{drawn}");
    }

    #[test]
    fn report_survives_frames_but_tracks_changes_to_the_books_and_selection() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let books = Books {
            placed: &placed,
            building: &building,
            prices: &Prices::default(),
            income: &Income::default(),
            unread: &[],
            now: now(),
        };
        let mut room = Room::default();
        assert!(room.prepare(&books));
        assert_eq!(room.report.as_ref().unwrap().unread, 0);
        room.open();
        room.tick();
        room.key(KeyCode::Char('w'), 2);
        assert!(!room.prepare(&books));

        room.invalidate();
        let updated = Books {
            unread: &[(1, now())],
            ..books
        };
        room.prepare(&updated);
        assert_eq!(room.report.as_ref().unwrap().unread, 1);
        room.key(KeyCode::Char('t'), 2);
        assert!(room.report.is_none());
        room.prepare(&updated);
        assert_eq!(room.report.as_ref().unwrap().period, Period::Today);
        room.key(KeyCode::Right, 2);
        assert!(room.report.is_none());
        room.prepare(&updated);
        assert_eq!(room.report.as_ref().unwrap().unread, 0);
    }

    #[test]
    fn a_budget_applies_to_the_building_and_survives_a_redraw() {
        let mut building = parse(BUILDING, Path::new("/w")).expect("building");
        building.budget_30d = Some(5.);
        let placed = placed(&building);
        let books = Books {
            placed: &placed,
            building: &building,
            prices: &Prices::default(),
            income: &Income::default(),
            unread: &[],
            now: now(),
        };
        let mut room = Room::default();
        for _ in 0..2 {
            assert!(draw(&mut room, &books, 130, 38).contains("Budget reached"));
        }
        room.key(KeyCode::Right, 2);
        assert!(!draw(&mut room, &books, 130, 38).contains("Budget reached"));
    }

    #[test]
    fn income_editor_keeps_numbers_out_of_navigation() {
        let mut room = Room::default();
        for c in "i123.45".chars() {
            assert_eq!(room.key(KeyCode::Char(c), 2), Step::Stay);
        }
        assert_eq!(room.amount.as_deref(), Some("123.45"));
        assert_eq!(room.key(KeyCode::Enter, 2), Step::Record);
        room.key(KeyCode::Esc, 2);
        assert!(room.amount.is_none());
    }

    #[test]
    fn bars_fill_in_eighths() {
        assert_eq!(bar(4, 1.0), "████");
        assert_eq!(bar(4, 0.5), "██  ");
        assert_eq!(bar(4, 0.0), "    ");
        assert_eq!(bar(2, 0.3125), "▋ ");
    }
}
