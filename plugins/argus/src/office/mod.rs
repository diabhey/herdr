//! The office: argus's first screen. Your coding agents are the staff of a
//! company that grows from a garage to a penthouse; working agents earn cash
//! to spend on desks and furniture. The agent board sits beside the room, and
//! the shop, growth and trophy panels open in its place.
//!
//! A terminal port of Agent Office by Stefan Dirkse (MIT):
//! https://github.com/sdirkse/herdr-agent-office

pub mod agent;
mod canvas;
pub mod catalog;
pub mod credits;
pub mod engine;
pub mod journal;
mod paint;
mod people;
mod room;
pub mod server_room;
pub mod snapshot;
mod time;

use agent::Agent;
use catalog::{
    ACHIEVEMENTS, DESK_ITEMS, FLOOR_ITEMS, Item, Kind, STYLES, Style as Look, WALL_ITEMS,
};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use engine::{Engine, Piece, now_ms};
use paint::View;
use people::{FloorSpot, Scene, floor_spots};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use room::{Desk, Grid, ROOM_W};
use std::time::{Duration, Instant};

/// The board (or a panel) beside the room gets at least this much.
const SIDE_MIN: u16 = 46;
const ORANGE: Color = Color::Rgb(0xf0, 0x9a, 0x4a);
const GREEN: Color = Color::Rgb(0x7b, 0xd8, 0x8f);
const YELLOW: Color = Color::Rgb(0xff, 0xd1, 0x66);
const MUTED: Color = Color::DarkGray;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Shop,
    Growth,
    Awards,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Desk,
    Floor,
    Office,
}

const TABS: [(Tab, &str); 3] = [
    (Tab::Desk, "Desk"),
    (Tab::Floor, "Floor"),
    (Tab::Office, "Office"),
];

#[derive(Clone, Copy, Debug)]
enum Row {
    Buy(&'static Item),
    Stored(u64),
    Arrange,
    Style(&'static Look),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Browse,
    /// Buying a desk item: pick the desks to put it on.
    PickDesk(&'static str),
    /// A piece follows the keys or the pointer until it is put down. `uid` is
    /// set for a piece that already exists (from storage, or being moved).
    Place {
        item: String,
        uid: Option<u64>,
        x: i32,
        y: i32,
    },
    /// Moving placed pieces around, or putting them in storage.
    Arrange {
        selected: Option<u64>,
    },
}

/// What a click in the room asks argus to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Stay,
    /// Focus this local agent pane.
    Jump(String),
    /// A vacant desk: open a tab for a new agent.
    NewTab,
}

pub struct Office {
    pub engine: Engine,
    pub scene: Scene,
    pub agents: Vec<Agent>,
    /// False while another argus runs the office: this one only watches.
    pub owner: bool,
    /// The pane selected on the board; its desk lights up.
    pub highlight: Option<String>,
    pub panel: Option<Panel>,
    tab: Tab,
    selected: usize,
    pub mode: Mode,
    cursor: usize,
    /// First room row shown, when the room is taller than the screen.
    scroll: i32,
    notice: Option<(String, Instant)>,
    raise_armed: bool,
    /// Where the room was last drawn.
    room_area: Rect,
    panel_width: u16,
    drag: Option<u64>,
}

/// What the room looks like right now: its desks, depth, walls and spots.
pub struct Plan {
    pub desks: usize,
    pub depth: i32,
    pub grid: Grid,
    pub spots: Vec<FloorSpot>,
}

impl Office {
    pub fn new(engine: Engine, owner: bool) -> Office {
        Office {
            engine,
            scene: Scene::new(now_ms() as u64),
            agents: Vec::new(),
            owner,
            highlight: None,
            panel: None,
            tab: Tab::Desk,
            selected: 0,
            mode: Mode::Browse,
            cursor: 0,
            scroll: 0,
            notice: None,
            raise_armed: false,
            room_area: Rect::default(),
            panel_width: SIDE_MIN,
            drag: None,
        }
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    pub fn plan(&self) -> Plan {
        let highest = self.engine.state.desks.values().copied().max();
        let highest = highest.max(self.engine.state.desk_items.keys().copied().max());
        let (desks, depth) = room::size(self.engine.level().depth, highest);
        let pieces: Vec<&Piece> = self.engine.placed().collect();
        let grid = Grid::new(depth, desks, &pieces);
        let spots = floor_spots(&pieces, &grid, depth);
        Plan {
            desks,
            depth,
            grid,
            spots,
        }
    }

    /// One animation frame.
    pub fn frame(&mut self) {
        let plan = self.plan();
        self.scene.step(
            &self.agents,
            &self.engine.state.desks,
            &plan.grid,
            &plan.spots,
        );
    }

    pub fn set_agents(&mut self, agents: Vec<Agent>) {
        self.agents = agents;
        if self.owner {
            self.engine.assign_desks(&self.agents);
        }
    }

    /// Something is open that takes the keys: a panel, or placing a piece.
    pub fn wants_keys(&self) -> bool {
        self.mode != Mode::Browse || self.panel.is_some()
    }

    /// The office's own keys, free on the board: s shop, u growth, t trophies.
    pub fn hotkey(&mut self, code: KeyCode) -> bool {
        let panel = match code {
            KeyCode::Char('s') => Panel::Shop,
            KeyCode::Char('u') => Panel::Growth,
            KeyCode::Char('t') => Panel::Awards,
            _ => return false,
        };
        self.toggle(panel);
        true
    }

    // ---------- drawing ----------

    /// Draws the office into `area`. Returns where the board goes, unless a
    /// panel is open there.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect) -> Option<Rect> {
        let [stats, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);
        self.draw_stats(frame, stats);
        let side = SIDE_MIN.max(body.width.saturating_sub(ROOM_W as u16 + 1));
        let room_width = body.width.saturating_sub(side + 1);
        let [room_column, _, side] = Layout::horizontal([
            Constraint::Length(room_width),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(body);
        let [room_area, footer] =
            Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).areas(room_column);
        if room_width > 0 {
            self.draw_room(frame, room_area);
            self.draw_footer(frame, footer);
        }
        if self.panel.is_some() {
            frame.render_widget(Clear, side);
            self.panel_width = side.width;
            self.draw_panel(frame, side);
            None
        } else {
            Some(side)
        }
    }

    fn draw_stats(&self, frame: &mut Frame, area: Rect) {
        let engine = &self.engine;
        let per_second = engine.per_second(&self.agents);
        let mut stats = vec![
            Span::styled(" CASH ", Style::new().fg(MUTED)),
            Span::styled(
                catalog::money(engine.state.cash),
                Style::new().fg(GREEN).bold(),
            ),
            Span::styled(
                format!(" +{}/s", rate_text(per_second)),
                Style::new().fg(MUTED),
            ),
            Span::raw("   "),
            Span::styled("◆ ", Style::new().fg(MUTED)),
            Span::styled(
                format!("{:.2}", engine.credits()),
                Style::new().fg(Color::Rgb(0x9a, 0xb8, 0xff)).bold(),
            ),
        ];
        match engine.credits_since {
            Some(since) => stats.push(Span::styled(
                format!(" API costs saved since {}", time::date_text(since)),
                Style::new().fg(MUTED),
            )),
            None => stats.push(Span::styled(" counting…", Style::new().fg(MUTED))),
        }
        if engine.state.company.rounds > 0 {
            stats.push(Span::styled(
                format!("   income ×{}", engine.multiplier()),
                Style::new().fg(ORANGE),
            ));
        }
        if !self.owner {
            stats.push(Span::styled(
                "   watching: another argus runs the office",
                Style::new().fg(YELLOW),
            ));
        }

        let ready = engine.growth_ready();
        let growth = format!(
            " {} · {}{} ",
            engine.level().name,
            catalog::stage_name(engine.state.company.rounds),
            if ready { " ●" } else { "" }
        );
        let button = |key: &str, label: String, on: bool, lit: bool| {
            let style = if on {
                Style::new().fg(Color::Black).bg(YELLOW)
            } else if lit {
                Style::new().fg(GREEN).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Gray)
            };
            vec![
                Span::styled(key.to_string(), Style::new().fg(MUTED)),
                Span::styled(label, style),
                Span::raw(" "),
            ]
        };
        let mut right = Vec::new();
        right.extend(button(
            "s",
            " Shop ".into(),
            self.panel == Some(Panel::Shop),
            false,
        ));
        right.extend(button(
            "u",
            growth,
            self.panel == Some(Panel::Growth),
            ready,
        ));
        right.extend(button(
            "t",
            " Trophies ".into(),
            self.panel == Some(Panel::Awards),
            false,
        ));
        let [left, right_area] = Layout::horizontal([
            Constraint::Min(10),
            Constraint::Length(Line::from(right.clone()).width() as u16),
        ])
        .areas(area);
        frame.render_widget(Line::from(stats), left);
        frame.render_widget(Line::from(right), right_area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        if let Some((text, at)) = &self.notice
            && at.elapsed() < Duration::from_secs(5)
        {
            frame.render_widget(
                Line::styled(format!(" {text}"), Style::new().fg(YELLOW)),
                area,
            );
            return;
        }
        let hints: &[(&str, &str)] = match (&self.mode, self.panel) {
            (Mode::PickDesk(_), _) => &[("←↑↓→", "desk"), ("⏎", "put it here"), ("esc", "done")],
            (Mode::Place { .. }, _) => &[
                ("←↑↓→/mouse", "move"),
                ("⏎/click", "put it down"),
                ("esc", "cancel"),
            ],
            (Mode::Arrange { .. }, _) => &[
                ("tab", "next"),
                ("←↑↓→/drag", "move"),
                ("x", "store"),
                ("esc", "done"),
            ],
            (Mode::Browse, Some(Panel::Shop)) => &[
                ("↑↓", "item"),
                ("←→", "tab"),
                ("⏎", "buy"),
                ("esc", "board"),
            ],
            (Mode::Browse, Some(Panel::Growth)) => &[("⏎", "move / raise"), ("esc", "board")],
            (Mode::Browse, Some(Panel::Awards)) => &[("esc", "board")],
            (Mode::Browse, None) => &[
                ("click", "go to agent"),
                ("s", "shop"),
                ("u", "growth"),
                ("t", "trophies"),
            ],
        };
        let mut spans = vec![Span::raw(" ")];
        for (key, what) in hints {
            spans.push(Span::styled(*key, Style::new().fg(Color::Gray).bold()));
            spans.push(Span::styled(format!(" {what}  "), Style::new().fg(MUTED)));
        }
        frame.render_widget(Line::from(spans), area);
    }

    fn draw_room(&mut self, frame: &mut Frame, area: Rect) {
        let plan = self.plan();
        let rows = (plan.depth + 1) / 2;
        let max_scroll = (rows - area.height as i32).max(0);
        self.scroll = self.scroll.clamp(0, max_scroll);
        let (ghost_item, ghost) = match &self.mode {
            Mode::Place { item, uid, x, y } => {
                let others: Vec<&Piece> = self
                    .engine
                    .placed()
                    .filter(|piece| Some(piece.uid) != *uid)
                    .collect();
                let fits = room::fits(
                    item,
                    *x,
                    *y,
                    plan.depth,
                    room::desk_rows_end(plan.desks),
                    self.engine.level().garage,
                    &others,
                );
                (Some(item.clone()), Some((*x, *y, fits)))
            }
            _ => (None, None),
        };
        let placing = match &self.mode {
            Mode::PickDesk(id) => catalog::item_by_id(id),
            _ => None,
        };
        let cursor = match placing {
            Some(_) => Some(self.cursor),
            None => self
                .highlight
                .as_ref()
                .and_then(|pane| self.engine.state.desks.get(pane).copied()),
        };
        let selected = match &self.mode {
            Mode::Arrange { selected } => *selected,
            Mode::Place { uid, .. } => *uid,
            _ => None,
        };
        let view = View {
            engine: &self.engine,
            agents: &self.agents,
            scene: &self.scene,
            spots: &plan.spots,
            desks: plan.desks,
            depth: plan.depth,
            cursor,
            placing,
            ghost: ghost_item
                .as_deref()
                .zip(ghost)
                .map(|(item, (x, y, fits))| (item, x, y, fits)),
            selected,
            clock: time::local_clock(),
        };
        let canvas = paint::paint(&view);
        let width = (ROOM_W as u16).min(area.width);
        let height = area.height.min(rows as u16);
        let target = Rect::new(area.x, area.y, width, height);
        canvas.blit(frame.buffer_mut(), target, self.scroll);
        self.room_area = target;
        if max_scroll > 0 {
            let note = format!(" ↕ {}/{} ", self.scroll, max_scroll);
            frame.render_widget(
                Line::styled(note.clone(), Style::new().fg(Color::Black).bg(Color::Gray)),
                Rect::new(
                    target.right().saturating_sub(note.len() as u16 + 1),
                    target.y,
                    note.len() as u16,
                    1,
                ),
            );
        }
    }

    fn rows(&self) -> Vec<Row> {
        match self.tab {
            Tab::Desk => DESK_ITEMS.iter().map(Row::Buy).collect(),
            Tab::Floor => {
                let mut rows: Vec<Row> = FLOOR_ITEMS.iter().map(Row::Buy).collect();
                rows.extend(
                    self.engine
                        .stored()
                        .filter(|piece| !room::is_wall(&piece.item))
                        .map(|piece| Row::Stored(piece.uid)),
                );
                if self.engine.placed().next().is_some() {
                    rows.push(Row::Arrange);
                }
                rows
            }
            Tab::Office => {
                let mut rows: Vec<Row> = WALL_ITEMS.iter().map(Row::Buy).collect();
                rows.extend(
                    self.engine
                        .stored()
                        .filter(|piece| room::is_wall(&piece.item))
                        .map(|piece| Row::Stored(piece.uid)),
                );
                rows.extend(STYLES.iter().map(Row::Style));
                rows
            }
        }
    }

    fn draw_panel(&self, frame: &mut Frame, area: Rect) {
        let (title, lines, focus) = match self.panel {
            Some(Panel::Shop) => {
                let (lines, focus) = self.shop_lines();
                (" 🛒 Shop ", lines, focus)
            }
            Some(Panel::Growth) => (
                " 📈 Growth ",
                self.growth_lines(area.width.saturating_sub(4)),
                0,
            ),
            _ => (" 🏆 Achievements ", self.award_lines(), 0),
        };
        let block = Block::new()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(MUTED))
            .title(Span::styled(title, Style::new().bold()))
            .style(Style::new().bg(Color::Rgb(0x22, 0x24, 0x30)));
        let inner_height = area.height.saturating_sub(2) as usize;
        let offset = focus.saturating_sub(inner_height.saturating_sub(5));
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false })
                .scroll((offset as u16, 0)),
            area,
        );
    }

    fn shop_lines(&self) -> (Vec<Line<'static>>, usize) {
        let engine = &self.engine;
        let mut lines = Vec::new();
        let mut tabs = vec![Span::raw(" ")];
        for (tab, name) in TABS {
            let style = if tab == self.tab {
                Style::new().fg(Color::Black).bg(ORANGE).bold()
            } else {
                Style::new().fg(Color::Gray)
            };
            tabs.push(Span::styled(format!(" {name} "), style));
            tabs.push(Span::raw(" "));
        }
        lines.push(Line::from(tabs));
        lines.push(Line::raw(""));
        let mut focus = 0;
        for (n, row) in self.rows().into_iter().enumerate() {
            let chosen = n == self.selected;
            if chosen {
                focus = lines.len();
            }
            let marker = if chosen { "▸ " } else { "  " };
            let (name, price, about, effect, available) = match row {
                Row::Buy(item) => {
                    let owned = match item.kind {
                        Kind::Floor | Kind::Wall => {
                            format!(" {}/{}", engine.owned(item.id), item.max)
                        }
                        _ => String::new(),
                    };
                    let affordable = engine.can_afford(item.price, item.credits);
                    let room_left = match item.kind {
                        Kind::Floor | Kind::Wall => engine.owned(item.id) < item.max,
                        _ => true,
                    };
                    (
                        format!(
                            "{}{}",
                            item.name,
                            if item.max > 1 { owned } else { String::new() }
                        ),
                        catalog::price_text(item.price, item.credits),
                        item.about.to_string(),
                        item.effect.to_string(),
                        affordable && room_left,
                    )
                }
                Row::Stored(uid) => {
                    let name = engine
                        .state
                        .floor
                        .iter()
                        .find(|piece| piece.uid == uid)
                        .and_then(|piece| catalog::item_by_id(&piece.item))
                        .map_or("Piece", |item| item.name);
                    (
                        format!("{name} (stored)"),
                        "free".into(),
                        "Put it back in the room.".into(),
                        String::new(),
                        true,
                    )
                }
                Row::Arrange => (
                    "Arrange furniture".into(),
                    String::new(),
                    "Move pieces around, or store them.".into(),
                    String::new(),
                    true,
                ),
                Row::Style(look) => {
                    let (price, available) = if !engine.can_style() {
                        ("—".into(), false)
                    } else if engine.style_in_use(look.id) {
                        ("in use".into(), true)
                    } else if engine.owns_style(look.id) {
                        ("owned".into(), true)
                    } else {
                        (
                            catalog::price_text(look.price, false),
                            engine.can_afford(look.price, false),
                        )
                    };
                    let about = if engine.can_style() {
                        "Bought once, switch back any time.".into()
                    } else {
                        "Not in the garage.".into()
                    };
                    (
                        look.name.to_string(),
                        price,
                        about,
                        String::new(),
                        available,
                    )
                }
            };
            let name_style = match (chosen, available) {
                (true, _) => Style::new().fg(YELLOW).bold(),
                (false, true) => Style::new().fg(Color::White),
                (false, false) => Style::new().fg(MUTED),
            };
            let width = (self.panel_width as usize).saturating_sub(4);
            let gap = width.saturating_sub(
                marker.chars().count() + name.chars().count() + price.chars().count(),
            );
            lines.push(Line::from(vec![
                Span::styled(marker, Style::new().fg(YELLOW)),
                Span::styled(name, name_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(
                    price,
                    if available {
                        Style::new().fg(GREEN)
                    } else {
                        Style::new().fg(MUTED)
                    },
                ),
            ]));
            lines.push(Line::styled(
                format!("  {about}"),
                Style::new().fg(Color::Gray),
            ));
            if !effect.is_empty() {
                lines.push(Line::styled(format!("  {effect}"), Style::new().fg(ORANGE)));
            }
        }
        (lines, focus)
    }

    fn growth_lines(&self, width: u16) -> Vec<Line<'static>> {
        let engine = &self.engine;
        let company = &engine.state.company;
        let mut lines = vec![
            Line::styled(
                format!(
                    " {} · {}",
                    engine.level().name,
                    catalog::stage_name(company.rounds)
                ),
                Style::new().bold(),
            ),
            Line::styled(
                format!(" {}", engine.level().about),
                Style::new().fg(Color::Gray),
            ),
        ];
        if company.rounds > 0 {
            lines.push(Line::styled(
                format!(" Income ×{} from funding", engine.multiplier()),
                Style::new().fg(ORANGE),
            ));
        }
        lines.push(Line::raw(""));
        let (heading, about, action, ready) = match (engine.next_level(), engine.next_round()) {
            (Some(next), _) => (
                format!(" Next: {}", next.name),
                next.about.to_string(),
                format!("⏎ Move to the {}", next.name),
                engine.can_move(),
            ),
            (None, Some(_)) => (
                " Raise a funding round".to_string(),
                "Start over in the garage with +50% income for good.".to_string(),
                if self.raise_armed {
                    "⏎ again: raise now".into()
                } else {
                    "⏎ Raise".into()
                },
                engine.can_raise(),
            ),
            (None, None) => {
                lines.push(Line::styled(
                    " You rang the bell.",
                    Style::new().fg(GREEN).bold(),
                ));
                lines.push(Line::styled(
                    " There is nothing left to raise.",
                    Style::new().fg(Color::Gray),
                ));
                return lines;
            }
        };
        lines.push(Line::styled(heading, Style::new().fg(YELLOW).bold()));
        lines.push(Line::styled(
            format!(" {about}"),
            Style::new().fg(Color::Gray),
        ));
        lines.push(Line::raw(""));
        let bar_width = width.saturating_sub(22).max(8) as usize;
        for goal in engine.next_goals() {
            let (have, need) = engine.progress(goal);
            let done = have >= need;
            lines.push(Line::from(vec![
                Span::styled(
                    if done { " ✓ " } else { " · " },
                    Style::new().fg(if done { GREEN } else { MUTED }),
                ),
                Span::raw(goal.label()),
            ]));
            let filled = ((have / need).min(1.0) * bar_width as f64).round() as usize;
            let amount = match goal {
                catalog::Goal::Earned(_) => format!(
                    "{} / {}",
                    paint::short_money(have.min(need)),
                    catalog::whole_money(need)
                ),
                _ => format!("{} / {}", have.min(need) as u64, need as u64),
            };
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(
                    "█".repeat(filled),
                    Style::new().fg(if done { GREEN } else { ORANGE }),
                ),
                Span::styled("░".repeat(bar_width - filled), Style::new().fg(MUTED)),
                Span::styled(format!(" {amount}"), Style::new().fg(Color::Gray)),
            ]));
        }
        lines.push(Line::raw(""));
        if self.raise_armed {
            for text in [
                " Raising starts the company over:",
                " cash, desk upgrades, furniture and the",
                " office go. Spent credits come back.",
                " Every round adds +50% income for good.",
            ] {
                lines.push(Line::styled(text, Style::new().fg(YELLOW)));
            }
            lines.push(Line::raw(""));
        }
        let style = if ready {
            Style::new().fg(Color::Black).bg(GREEN).bold()
        } else {
            Style::new().fg(MUTED)
        };
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!(" {action} "), style),
        ]));
        lines
    }

    fn award_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (n, award) in ACHIEVEMENTS.iter().enumerate() {
            match self.engine.raised_at(n as u32 + 1) {
                Some(at) => {
                    lines.push(Line::styled(
                        format!(" {} {}", award.icon, award.title),
                        Style::new().bold(),
                    ));
                    lines.push(Line::styled(
                        format!("    {}", award.about),
                        Style::new().fg(Color::Gray),
                    ));
                    lines.push(Line::styled(
                        format!("    +50% income for good · {}", time::date_text(at)),
                        Style::new().fg(ORANGE),
                    ));
                }
                None => {
                    lines.push(Line::styled(" 🔒 ???", Style::new().fg(MUTED)));
                }
            }
            lines.push(Line::raw(""));
        }
        lines
    }

    // ---------- input ----------

    /// Keys while a panel is open or a piece is being placed.
    pub fn key(&mut self, key: KeyEvent) {
        match self.mode.clone() {
            Mode::PickDesk(id) => return self.key_pick_desk(key, id),
            Mode::Place { .. } => return self.key_place(key),
            Mode::Arrange { selected } => return self.key_arrange(key, selected),
            Mode::Browse => {}
        }
        if self.hotkey(key.code) {
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.panel = None;
                self.raise_armed = false;
            }
            KeyCode::PageDown => self.scroll += 8,
            KeyCode::PageUp => self.scroll -= 8,
            _ => match self.panel {
                Some(Panel::Shop) => self.key_shop(key),
                Some(Panel::Growth) => self.key_growth(key),
                _ => {}
            },
        }
    }

    fn toggle(&mut self, panel: Panel) {
        self.raise_armed = false;
        if !self.owner {
            self.panel = None;
            return self.notify("Another argus runs the office. Shop and grow from there.");
        }
        self.panel = if self.panel == Some(panel) {
            None
        } else {
            Some(panel)
        };
    }

    fn move_cursor(&mut self, code: KeyCode) -> bool {
        let desks = self.plan().desks;
        let per_row = room::DESKS_PER_ROW as usize;
        let cursor = self.cursor;
        self.cursor = match code {
            KeyCode::Left | KeyCode::Char('h') => cursor.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') => (cursor + 1).min(desks - 1),
            KeyCode::Up | KeyCode::Char('k') => cursor.checked_sub(per_row).unwrap_or(cursor),
            KeyCode::Down | KeyCode::Char('j') => {
                if cursor + per_row < desks {
                    cursor + per_row
                } else {
                    cursor
                }
            }
            _ => return false,
        };
        self.scroll_to(Desk::at(self.cursor).y);
        true
    }

    fn scroll_to(&mut self, y: i32) {
        let row = y / 2;
        let height = self.room_area.height as i32;
        if height == 0 {
            return;
        }
        if row - 3 < self.scroll {
            self.scroll = (row - 3).max(0);
        } else if row + 8 > self.scroll + height {
            self.scroll = row + 8 - height;
        }
    }

    /// Follow the board: keep the selected agent's desk in view.
    pub fn show_pane(&mut self, pane: &str) {
        if let Some(desk) = self.engine.state.desks.get(pane).copied() {
            self.scroll_to(Desk::at(desk).y);
        }
    }

    fn open_desk(&self, desk: usize) -> Ask {
        match self.engine.agent_at(desk) {
            Some(pane) => Ask::Jump(pane.to_string()),
            None => Ask::NewTab,
        }
    }

    fn key_shop(&mut self, key: KeyEvent) {
        let rows = self.rows();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(rows.len().saturating_sub(1))
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::Char('h')
            | KeyCode::Char('l') => {
                let at = TABS
                    .iter()
                    .position(|(tab, _)| *tab == self.tab)
                    .unwrap_or(0);
                let step = if matches!(key.code, KeyCode::Left | KeyCode::Char('h')) {
                    TABS.len() - 1
                } else {
                    1
                };
                self.tab = TABS[(at + step) % TABS.len()].0;
                self.selected = 0;
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(row) = rows.get(self.selected).copied() {
                    self.choose(row);
                }
            }
            _ => {}
        }
    }

    fn choose(&mut self, row: Row) {
        let engine = &mut self.engine;
        match row {
            Row::Buy(item) if item.kind == Kind::Desk => {
                if !engine.can_afford(item.price, item.credits) {
                    return self.notify(format!(
                        "{} costs {}.",
                        item.name,
                        catalog::price_text(item.price, item.credits)
                    ));
                }
                self.mode = Mode::PickDesk(item.id);
                self.notify(format!("Pick a desk for the {}.", item.name.to_lowercase()));
            }
            Row::Buy(item) => {
                if engine.owned(item.id) >= item.max {
                    return self.notify(format!(
                        "The office has all the {} it can hold.",
                        item.name.to_lowercase()
                    ));
                }
                if !engine.can_afford(item.price, item.credits) {
                    return self.notify(format!(
                        "{} costs {}.",
                        item.name,
                        catalog::price_text(item.price, item.credits)
                    ));
                }
                self.start_placing(item.id.to_string(), None);
            }
            Row::Stored(uid) => {
                if let Some(item) = engine
                    .state
                    .floor
                    .iter()
                    .find(|piece| piece.uid == uid)
                    .map(|piece| piece.item.clone())
                {
                    self.start_placing(item, Some(uid));
                }
            }
            Row::Arrange => {
                self.mode = Mode::Arrange {
                    selected: engine.placed().next().map(|piece| piece.uid),
                };
            }
            Row::Style(look) => {
                if !engine.can_style() {
                    return self.notify("The garage stays a garage. Styles come with the Loft.");
                }
                if !engine.use_style(look.id) {
                    self.notify(format!(
                        "{} costs {}.",
                        look.name,
                        catalog::price_text(look.price, false)
                    ));
                }
            }
        }
    }

    fn start_placing(&mut self, item: String, uid: Option<u64>) {
        let plan = self.plan();
        let others: Vec<&Piece> = self
            .engine
            .placed()
            .filter(|piece| Some(piece.uid) != uid)
            .collect();
        let place = room::free_place(
            &item,
            plan.depth,
            room::desk_rows_end(plan.desks),
            self.engine.level().garage,
            &others,
        );
        let Some((x, y)) = place else {
            return self.notify("There's no room left for that. Store something first.");
        };
        self.scroll_to(y);
        self.mode = Mode::Place { item, uid, x, y };
    }

    fn key_pick_desk(&mut self, key: KeyEvent, id: &'static str) {
        if self.move_cursor(key.code) {
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Browse,
            KeyCode::Enter | KeyCode::Char(' ') => self.put_on_desk(id, self.cursor),
            _ => {}
        }
    }

    fn put_on_desk(&mut self, id: &str, desk: usize) {
        let Some(item) = catalog::item_by_id(id) else {
            return;
        };
        if !self.engine.fits_desk(item, desk) {
            self.notify(format!(
                "That desk has all the {} it can take.",
                item.name.to_lowercase()
            ));
        } else if !self.engine.buy_desk_item(item, desk) {
            self.notify(format!(
                "Out of money: {} costs {}.",
                item.name,
                catalog::price_text(item.price, item.credits)
            ));
            self.mode = Mode::Browse;
        } else {
            self.notify(format!(
                "{} bought. Pick another desk, or esc when done.",
                item.name
            ));
        }
    }

    fn key_place(&mut self, key: KeyEvent) {
        let Mode::Place { item, uid, x, y } = self.mode.clone() else {
            return;
        };
        let wall = room::is_wall(&item);
        let (dx, dy) = match key.code {
            KeyCode::Left | KeyCode::Char('h') => (-2, 0),
            KeyCode::Right | KeyCode::Char('l') => (2, 0),
            KeyCode::Up | KeyCode::Char('k') if !wall => (0, -1),
            KeyCode::Down | KeyCode::Char('j') if !wall => (0, 1),
            KeyCode::Esc | KeyCode::Char('q') => {
                self.mode = Mode::Browse;
                return;
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                self.put_down();
                return;
            }
            _ => return,
        };
        let depth = self.plan().depth;
        let (x, y) = ((x + dx).clamp(0, ROOM_W - 1), (y + dy).clamp(0, depth - 1));
        self.scroll_to(y);
        self.mode = Mode::Place { item, uid, x, y };
    }

    fn put_down(&mut self) {
        let Mode::Place { item, uid, x, y } = self.mode.clone() else {
            return;
        };
        let plan = self.plan();
        let others: Vec<&Piece> = self
            .engine
            .placed()
            .filter(|piece| Some(piece.uid) != uid)
            .collect();
        if !room::fits(
            &item,
            x,
            y,
            plan.depth,
            room::desk_rows_end(plan.desks),
            self.engine.level().garage,
            &others,
        ) {
            return self.notify("It doesn't fit there.");
        }
        match uid {
            Some(uid) => {
                self.engine.move_piece(uid, x, y);
                self.mode = match self.mode {
                    Mode::Place { .. } if self.panel.is_none() => Mode::Arrange {
                        selected: Some(uid),
                    },
                    _ => Mode::Browse,
                };
            }
            None => {
                let Some(found) = catalog::item_by_id(&item) else {
                    return;
                };
                if self.engine.buy_piece(found, x, y) {
                    self.notify(format!("{} placed.", found.name));
                } else {
                    self.notify(format!(
                        "Out of money: {} costs {}.",
                        found.name,
                        catalog::price_text(found.price, found.credits)
                    ));
                }
                self.mode = Mode::Browse;
            }
        }
    }

    fn key_arrange(&mut self, key: KeyEvent, selected: Option<u64>) {
        let placed: Vec<u64> = self.engine.placed().map(|piece| piece.uid).collect();
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.mode = Mode::Browse,
            KeyCode::Tab | KeyCode::Char('n') => {
                let at = selected.and_then(|uid| placed.iter().position(|p| *p == uid));
                let next = at.map_or(0, |at| (at + 1) % placed.len().max(1));
                self.mode = Mode::Arrange {
                    selected: placed.get(next).copied(),
                };
            }
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => {
                if let Some(uid) = selected {
                    self.engine.store_piece(uid);
                    self.notify("Stored. Find it in the shop to put it back.");
                    let rest: Vec<u64> = self.engine.placed().map(|piece| piece.uid).collect();
                    self.mode = Mode::Arrange {
                        selected: rest.first().copied(),
                    };
                }
            }
            code => {
                let Some(uid) = selected else {
                    return;
                };
                let (dx, dy) = match code {
                    KeyCode::Left | KeyCode::Char('h') => (-2, 0),
                    KeyCode::Right | KeyCode::Char('l') => (2, 0),
                    KeyCode::Up | KeyCode::Char('k') => (0, -1),
                    KeyCode::Down | KeyCode::Char('j') => (0, 1),
                    _ => return,
                };
                self.nudge(uid, dx, dy);
            }
        }
    }

    /// Moves a placed piece if it fits there.
    fn nudge(&mut self, uid: u64, dx: i32, dy: i32) {
        let Some(piece) = self
            .engine
            .state
            .floor
            .iter()
            .find(|piece| piece.uid == uid)
            .cloned()
        else {
            return;
        };
        let (dx, dy) = if room::is_wall(&piece.item) {
            (dx, 0)
        } else {
            (dx, dy)
        };
        self.move_to(uid, piece.x + dx, piece.y + dy);
    }

    fn move_to(&mut self, uid: u64, x: i32, y: i32) {
        let Some(piece) = self
            .engine
            .state
            .floor
            .iter()
            .find(|piece| piece.uid == uid)
            .cloned()
        else {
            return;
        };
        let y = if room::is_wall(&piece.item) {
            piece.y
        } else {
            y
        };
        let plan = self.plan();
        let others: Vec<&Piece> = self
            .engine
            .placed()
            .filter(|other| other.uid != uid)
            .collect();
        if room::fits(
            &piece.item,
            x,
            y,
            plan.depth,
            room::desk_rows_end(plan.desks),
            self.engine.level().garage,
            &others,
        ) {
            self.engine.move_piece(uid, x, y);
            self.scroll_to(y);
        }
    }

    fn key_growth(&mut self, key: KeyEvent) {
        if !matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
            return;
        }
        let now = now_ms();
        if self.engine.next_level().is_some() {
            if self.engine.move_up(now) {
                self.scene.clear();
                self.notify(format!(
                    "Moving day! Welcome to the {}.",
                    self.engine.level().name
                ));
            } else {
                self.notify("Not yet: meet the goals first.");
            }
            return;
        }
        if !self.engine.can_raise() {
            return self.notify("Not yet: meet the goal first.");
        }
        if !self.raise_armed {
            self.raise_armed = true;
            return;
        }
        self.raise_armed = false;
        if self.engine.raise(now) {
            self.scene.clear();
            let round = catalog::stage_name(self.engine.state.company.rounds);
            self.notify(format!(
                "{round} raised! Back to the garage, with income ×{} for good.",
                self.engine.multiplier()
            ));
        }
    }

    // ---------- mouse ----------

    /// The room pixel under a terminal cell, if it is on the room.
    fn room_pixel(&self, column: u16, row: u16) -> Option<(i32, i32)> {
        let area = self.room_area;
        if column < area.x || row < area.y || column >= area.right() || row >= area.bottom() {
            return None;
        }
        Some((
            (column - area.x) as i32,
            (row - area.y) as i32 * 2 + self.scroll * 2 + 1,
        ))
    }

    /// Is this cell on the room?
    pub fn contains(&self, column: u16, row: u16) -> bool {
        self.room_area.contains(Position::new(column, row))
    }

    pub fn mouse(&mut self, mouse: MouseEvent) -> Ask {
        match mouse.kind {
            MouseEventKind::ScrollDown => self.scroll += 2,
            MouseEventKind::ScrollUp => self.scroll -= 2,
            MouseEventKind::Moved | MouseEventKind::Drag(MouseButton::Left) => {
                self.pointer(mouse.column, mouse.row)
            }
            MouseEventKind::Down(MouseButton::Left) => return self.click(mouse.column, mouse.row),
            MouseEventKind::Up(MouseButton::Left) => self.drag = None,
            _ => {}
        }
        Ask::Stay
    }

    fn pointer(&mut self, column: u16, row: u16) {
        let Some((x, y)) = self.room_pixel(column, row) else {
            return;
        };
        match self.mode.clone() {
            Mode::Place { item, uid, .. } => {
                let shape = room::shape(&item);
                let y = if room::is_wall(&item) {
                    room::wall_y(&item)
                } else {
                    y - shape.h / 2
                };
                self.mode = Mode::Place {
                    x: x - shape.w / 2,
                    y,
                    item,
                    uid,
                };
            }
            Mode::Arrange { .. } => {
                if let Some(uid) = self.drag
                    && let Some(piece) = self
                        .engine
                        .state
                        .floor
                        .iter()
                        .find(|piece| piece.uid == uid)
                        .cloned()
                {
                    let shape = room::shape(&piece.item);
                    self.move_to(uid, x - shape.w / 2, y - shape.h / 2);
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, column: u16, row: u16) -> Ask {
        let Some((x, y)) = self.room_pixel(column, row) else {
            return Ask::Stay;
        };
        match self.mode.clone() {
            Mode::Place { .. } => {
                self.pointer(column, row);
                self.put_down();
            }
            Mode::Arrange { .. } => {
                let hit = self
                    .engine
                    .placed()
                    .filter(|piece| {
                        let (px, py, w, h) = room::piece_rect(piece);
                        x >= px && x < px + w && y >= py - 1 && y < py + h + 1
                    })
                    .map(|piece| piece.uid)
                    .last();
                if hit.is_some() {
                    self.mode = Mode::Arrange { selected: hit };
                    self.drag = hit;
                }
            }
            Mode::PickDesk(id) => {
                if let Some(desk) = self.desk_at(x, y) {
                    self.cursor = desk;
                    self.put_on_desk(id, desk);
                }
            }
            Mode::Browse => {
                let person = self
                    .scene
                    .people
                    .iter()
                    .find(|(_, person)| {
                        (x - person.x).abs() <= 1 && y >= person.y - 5 && y <= person.y + 1
                    })
                    .map(|(pane, _)| pane.clone());
                if let Some(pane) = person {
                    return Ask::Jump(pane);
                }
                if let Some(desk) = self.desk_at(x, y) {
                    return self.open_desk(desk);
                }
            }
        }
        Ask::Stay
    }

    fn desk_at(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.plan().desks).find(|desk| {
            let (bx, by, w, h) = Desk::at(*desk).bounds();
            x >= bx && x < bx + w && y >= by && y < by + h
        })
    }
}

fn rate_text(per_second: f64) -> String {
    if per_second >= 1.0 {
        format!("${per_second:.2}")
    } else {
        format!("${per_second:.3}")
    }
}
