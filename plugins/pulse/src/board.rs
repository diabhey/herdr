//! Board state and drawing. `Board::ingest` turns a feed into lanes;
//! `Board::draw` only reads them and records click targets.

use crate::host::{Agent, Labels};
use crate::model::{self, Change, Observed, PaneKey, Segment, Status, Transition};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Paragraph};
use std::collections::{HashMap, HashSet};

/// Timeline windows, narrowest first. `+` zooms in, `-` zooms out.
pub const WINDOWS: [i64; 7] = [300, 900, 1800, 3600, 3 * 3600, 8 * 3600, 24 * 3600];
const DEFAULT_WINDOW: usize = 2;

/// Everything one poll learned. `agents: None` means the server did not answer.
#[derive(Default)]
pub struct Feed {
    pub agents: Option<Vec<Agent>>,
    pub labels: Option<Labels>,
    pub transitions: Vec<Transition>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// Stable identity for selection; unique even when a pane id was reused.
    pub id: String,
    pub session: String,
    pub pane_id: String,
    pub agent: String,
    pub place: String,
    pub title: Option<String>,
    /// Current status when the pane still exists.
    pub live: Option<Status>,
    pub segments: Vec<Segment>,
}

impl Lane {
    /// How long the current status has held (0 for panes that are gone).
    pub fn current_for(&self, now: i64) -> i64 {
        match (self.live, self.segments.last()) {
            (Some(status), Some(last)) if last.status == status => now - last.start,
            _ => 0,
        }
    }

    fn last_activity(&self) -> i64 {
        self.segments.last().map_or(0, |segment| segment.end)
    }
}

/// Lanes for every live agent plus every journaled pane active since `from`,
/// most urgent first. Live agents belong to `session`.
pub fn build_lanes(
    transitions: &[Transition],
    agents: Option<&[Agent]>,
    session: &str,
    observed: &HashMap<String, Observed>,
    labels: &Labels,
    now: i64,
    from: i64,
) -> Vec<Lane> {
    let grouped = model::histories(transitions);
    let horizon = transitions.iter().map(|t| t.at).max().unwrap_or(now);
    let mut lanes = Vec::new();
    let mut used = HashSet::new();
    let no_labels = Labels::default();
    for agent in agents.unwrap_or_default() {
        let key = PaneKey::new(session, &agent.pane_id);
        let index = grouped.current.get(&key).copied();
        used.extend(index);
        let past = index.map_or(&[][..], |index| grouped.panes[index].1.as_slice());
        let live = observed.get(&agent.pane_id).copied().unwrap_or(Observed {
            status: agent.status,
            since: now,
        });
        lanes.push(Lane {
            id: format!("{}\u{0}{}", key.session, key.pane_id),
            session: key.session,
            pane_id: key.pane_id,
            agent: agent
                .agent
                .clone()
                .or_else(|| last_agent_name(past))
                .unwrap_or_else(|| "agent".into()),
            place: labels.place(Some(&agent.workspace_id), agent.tab_id.as_deref()),
            title: agent.title.clone(),
            live: Some(agent.status),
            segments: model::segments(past, Some(live), now, horizon),
        });
    }
    for (index, (key, past)) in grouped.panes.iter().enumerate() {
        if used.contains(&index) || past.is_empty() {
            continue;
        }
        let segments = model::segments(past, None, now, horizon);
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            continue;
        };
        if last.end < from {
            continue;
        }
        lanes.push(Lane {
            id: format!("{}\u{0}{}\u{0}{}", key.session, key.pane_id, first.start),
            session: key.session.clone(),
            pane_id: key.pane_id.clone(),
            agent: last_agent_name(past).unwrap_or_else(|| "agent".into()),
            // Labels come from the current server; another session's ids
            // would pick up the wrong names, so show those raw.
            place: if key.session == session {
                labels
            } else {
                &no_labels
            }
            .place(
                past.iter().rev().find_map(|t| t.workspace_id.as_deref()),
                None,
            ),
            title: None,
            live: None,
            segments,
        });
    }
    lanes.sort_by(|a, b| {
        model::urgency(a.live, a.current_for(now))
            .cmp(&model::urgency(b.live, b.current_for(now)))
            .then_with(|| b.last_activity().cmp(&a.last_activity()))
            .then_with(|| a.id.cmp(&b.id))
    });
    lanes
}

fn last_agent_name(past: &[&Transition]) -> Option<String> {
    past.iter().rev().find_map(|t| t.agent.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Lane(String),
    ZoomIn,
    ZoomOut,
}

pub enum Outcome {
    Stay,
    Quit,
    Jump(String),
}

pub struct Board {
    feed: Feed,
    /// Socket of the server this board watches; live agents belong to it.
    session: String,
    /// Changes this board saw itself, merged with the journal so the board
    /// still works when the hook lags or recording is off.
    memory: Vec<Transition>,
    history: Vec<Transition>,
    labels: Labels,
    observed: HashMap<String, Observed>,
    lanes: Vec<Lane>,
    selected: Option<String>,
    /// Until the user picks a lane, the selection follows the most urgent one
    /// so Enter always jumps to whoever has waited longest.
    pinned: bool,
    zoom: usize,
    scroll: usize,
    hits: Vec<(Rect, Hit)>,
    now: i64,
    recording: bool,
    pub notice: Option<String>,
}

impl Board {
    pub fn new(recording: bool, session: String) -> Self {
        Self {
            feed: Feed::default(),
            session,
            memory: Vec::new(),
            history: Vec::new(),
            labels: Labels::default(),
            observed: HashMap::new(),
            lanes: Vec::new(),
            selected: None,
            pinned: false,
            zoom: DEFAULT_WINDOW,
            scroll: 0,
            hits: Vec::new(),
            now: 0,
            recording,
            notice: None,
        }
    }

    fn window(&self) -> i64 {
        WINDOWS[self.zoom]
    }

    pub fn ingest(&mut self, feed: Feed, now: i64) {
        if let Some(agents) = &feed.agents {
            let live: HashSet<&str> = agents.iter().map(|a| a.pane_id.as_str()).collect();
            let memory = &mut self.memory;
            let session = &self.session;
            self.observed.retain(|pane, _| {
                let keep = live.contains(pane.as_str());
                if !keep {
                    memory.push(Transition {
                        at: now,
                        session: session.clone(),
                        pane_id: pane.clone(),
                        workspace_id: None,
                        agent: None,
                        change: Change::Closed,
                    });
                }
                keep
            });
            for agent in agents {
                let keep = self
                    .observed
                    .get(&agent.pane_id)
                    .is_some_and(|seen| seen.status == agent.status);
                if !keep {
                    self.memory.push(Transition {
                        at: now,
                        session: self.session.clone(),
                        pane_id: agent.pane_id.clone(),
                        workspace_id: Some(agent.workspace_id.clone()),
                        agent: agent.agent.clone(),
                        change: Change::Status(agent.status),
                    });
                    self.observed.insert(
                        agent.pane_id.clone(),
                        Observed {
                            status: agent.status,
                            since: now,
                        },
                    );
                }
            }
        }
        if let Some(labels) = &feed.labels {
            self.labels = labels.clone();
        }
        // Nothing older than the widest window is ever drawn, so an open board
        // holds at most a day of its own observations.
        model::prune(&mut self.memory, now - WINDOWS[WINDOWS.len() - 1]);
        self.feed = feed;
        let mut history = self.feed.transitions.clone();
        history.extend(self.memory.iter().cloned());
        // Stable: at equal times the journal stays ahead of what we observed.
        history.sort_by_key(|transition| transition.at);
        self.history = history;
        self.tick(now);
    }

    /// Rebuild lanes for the current clock.
    pub fn tick(&mut self, now: i64) {
        self.now = now;
        self.lanes = build_lanes(
            &self.history,
            self.feed.agents.as_deref(),
            &self.session,
            &self.observed,
            &self.labels,
            now,
            now - self.window(),
        );
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|id| self.lanes.iter().any(|lane| &lane.id == id));
        if !still_there || !self.pinned {
            self.selected = self.lanes.first().map(|lane| lane.id.clone());
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        self.lanes.iter().position(|lane| &lane.id == id)
    }

    fn select_offset(&mut self, delta: isize) {
        if self.lanes.is_empty() {
            return;
        }
        self.pinned = true;
        let current = self.selected_index().unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, self.lanes.len() as isize - 1) as usize;
        self.selected = Some(self.lanes[next].id.clone());
    }

    /// Cycle through agents that are waiting on a human, longest wait first.
    fn next_waiting(&mut self) {
        let waiting: Vec<usize> = (0..self.lanes.len())
            .filter(|&i| self.lanes[i].live.is_some_and(Status::waiting))
            .collect();
        self.pinned = true;
        let current = self.selected_index();
        let next = waiting
            .iter()
            .find(|&&i| current.is_none_or(|current| i > current))
            .or(waiting.first());
        if let Some(&next) = next {
            self.selected = Some(self.lanes[next].id.clone());
        }
    }

    fn jump(&self) -> Outcome {
        match self.selected_index().map(|i| &self.lanes[i]) {
            Some(lane) if lane.live.is_some() => Outcome::Jump(lane.pane_id.clone()),
            _ => Outcome::Stay,
        }
    }

    fn zoom_by(&mut self, delta: isize) {
        self.zoom = (self.zoom as isize + delta).clamp(0, WINDOWS.len() as isize - 1) as usize;
        self.tick(self.now);
    }

    pub fn key(&mut self, code: crossterm::event::KeyCode) -> Outcome {
        use crossterm::event::KeyCode;
        self.notice = None;
        match code {
            KeyCode::Char('q') | KeyCode::Esc => return Outcome::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.select_offset(-1),
            KeyCode::Down | KeyCode::Char('j') => self.select_offset(1),
            KeyCode::Home | KeyCode::Char('g') => self.select_offset(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.select_offset(isize::MAX / 2),
            KeyCode::Char('n') | KeyCode::Tab => self.next_waiting(),
            KeyCode::Char('+') | KeyCode::Char('=') => self.zoom_by(-1),
            KeyCode::Char('-') | KeyCode::Char('_') => self.zoom_by(1),
            KeyCode::Enter | KeyCode::Char(' ') => return self.jump(),
            _ => {}
        }
        Outcome::Stay
    }

    pub fn click(&mut self, column: u16, row: u16) -> Outcome {
        self.notice = None;
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, hit)| hit.clone());
        match hit {
            Some(Hit::Lane(id)) if self.selected.as_ref() == Some(&id) => return self.jump(),
            Some(Hit::Lane(id)) => {
                self.pinned = true;
                self.selected = Some(id);
            }
            Some(Hit::ZoomIn) => self.zoom_by(-1),
            Some(Hit::ZoomOut) => self.zoom_by(1),
            None => {}
        }
        Outcome::Stay
    }

    pub fn wheel(&mut self, delta: isize) {
        self.select_offset(delta);
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        self.hits.clear();
        let area = frame.area();
        frame.render_widget(Block::new().style(Style::new().bg(Color::Reset)), area);
        let [header, _, axis, body, _, detail, totals, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_header(frame, header);
        if self.lanes.is_empty() {
            self.draw_empty(frame, body);
        } else {
            let columns = Columns::new(axis.width);
            self.draw_axis(frame, axis, &columns);
            self.draw_lanes(frame, body, &columns);
            self.draw_detail(frame, detail);
        }
        self.draw_totals(frame, totals);
        self.draw_keys(frame, keys);
    }

    fn draw_header(&mut self, frame: &mut Frame, area: Rect) {
        let live: Vec<Status> = self.lanes.iter().filter_map(|lane| lane.live).collect();
        let count = |pick: fn(Status) -> bool| live.iter().filter(|s| pick(**s)).count();
        let waiting = count(Status::waiting);
        let mut spans = vec![
            Span::styled(
                " pulse ",
                Style::new()
                    .fg(ACCENT)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(format!("{} agents", live.len()), Style::new().bold()),
            Span::raw("   "),
            Span::styled(
                format!("{} ", glyph(Status::Working)),
                color(Status::Working),
            ),
            Span::raw(format!("{} working   ", count(|s| s == Status::Working))),
        ];
        if waiting > 0 {
            spans.push(Span::styled(
                format!("{} {waiting} waiting on you", glyph(Status::Blocked)),
                color(Status::Blocked).add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "nobody is waiting on you",
                Style::new().fg(MUTED),
            ));
        }
        spans.push(Span::raw("   "));
        spans.push(Span::styled(
            format!(
                "{} {} idle",
                glyph(Status::Idle),
                count(|s| s == Status::Idle)
            ),
            Style::new().fg(MUTED),
        ));
        frame.render_widget(Paragraph::new(Line::from(spans)), area);

        let label = format!(" {} ", model::format_short(self.window()));
        let width = label.len() as u16 + 6;
        if area.width > width + 50 {
            let x = area.right() - width - 1;
            let minus = Rect::new(x, area.y, 3, 1);
            let plus = Rect::new(x + 3 + label.len() as u16, area.y, 3, 1);
            let button = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("[-]", button),
                    Span::styled(label, Style::new().bold()),
                    Span::styled("[+]", button),
                ])),
                Rect::new(x, area.y, width, 1),
            );
            self.hits.push((minus, Hit::ZoomOut));
            self.hits.push((plus, Hit::ZoomIn));
        }
    }

    fn draw_axis(&self, frame: &mut Frame, area: Rect, columns: &Columns) {
        let Some(track) = columns.track(area) else {
            return;
        };
        let width = track.width as usize;
        let mut ruler = vec![' '; width];
        let mut put = |at: usize, text: &str| {
            for (i, ch) in text.chars().enumerate() {
                if let Some(slot) = ruler.get_mut(at + i) {
                    *slot = ch;
                }
            }
        };
        let start = format!("-{}", model::format_short(self.window()));
        let half = self.window() / 2;
        // 5m halves to 2m30s; the short form would round it to a wrong "2m".
        let middle = if half < 3600 && half % 60 != 0 {
            format!("-{}", model::format_duration(half))
        } else {
            format!("-{}", model::format_short(half))
        };
        put(0, &start);
        if width > 24 {
            put(width / 2 - middle.len() / 2, &middle);
        }
        put(width.saturating_sub(3), "now");
        frame.render_widget(
            Paragraph::new(ruler.into_iter().collect::<String>()).style(Style::new().fg(MUTED)),
            track,
        );
        if columns.busy > 0 {
            let x = track.right() + 1;
            frame.render_widget(
                Paragraph::new("busy").style(Style::new().fg(MUTED)),
                Rect::new(x, area.y, columns.busy, 1),
            );
        }
    }

    fn draw_lanes(&mut self, frame: &mut Frame, area: Rect, columns: &Columns) {
        let rows = area.height as usize;
        let selected = self.selected_index().unwrap_or(0);
        if selected < self.scroll {
            self.scroll = selected;
        } else if selected >= self.scroll + rows {
            self.scroll = selected + 1 - rows;
        }
        self.scroll = self.scroll.min(self.lanes.len().saturating_sub(rows));
        let from = self.now - self.window();
        for (row, index) in (self.scroll..self.lanes.len()).take(rows).enumerate() {
            let lane = &self.lanes[index];
            let rect = Rect::new(area.x, area.y + row as u16, area.width, 1);
            let is_selected = index == selected;
            let dim = lane.live.is_none();
            let mut spans = Vec::new();
            spans.push(Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::new().fg(ACCENT).bold(),
            ));
            let status = lane.live.unwrap_or(Status::Unknown);
            spans.push(Span::styled(format!("{} ", glyph(status)), color(status)));
            let name_style = if dim {
                Style::new().fg(MUTED)
            } else {
                Style::new().bold()
            };
            spans.push(Span::styled(fit(&lane.agent, columns.name), name_style));
            if columns.place > 0 {
                spans.push(Span::styled(
                    fit(&lane.place, columns.place),
                    Style::new().fg(MUTED),
                ));
            }
            let state = match lane.live {
                Some(status) => format!(
                    "{} {}",
                    status.label(),
                    model::format_short(lane.current_for(self.now))
                ),
                None => "closed".to_string(),
            };
            let state_style = match lane.live {
                Some(status) if status.waiting() => color(status).add_modifier(Modifier::BOLD),
                Some(_) => Style::new(),
                None => Style::new().fg(MUTED),
            };
            spans.push(Span::styled(fit(&state, columns.state), state_style));
            if let Some(track) = columns.track(rect) {
                let cells = model::buckets(&lane.segments, from, self.now, track.width as usize);
                for cell in cells {
                    spans.push(match cell {
                        Some(status) => Span::styled(cell_glyph(status).to_string(), color(status)),
                        None => Span::raw(" "),
                    });
                }
                if columns.busy > 0 {
                    let stats = model::lane_stats(&lane.segments, from, self.now);
                    let percent = stats.busy * 100 / self.window().max(1);
                    let label = if percent == 0 && stats.busy > 0 {
                        "<1%".to_string()
                    } else {
                        format!("{percent}%")
                    };
                    spans.push(Span::styled(
                        format!(" {label:>4}"),
                        Style::new().fg(if stats.busy > 0 { Color::Reset } else { MUTED }),
                    ));
                }
            }
            let mut line = Line::from(spans);
            if is_selected {
                line = line.patch_style(Style::new().add_modifier(Modifier::BOLD));
            }
            frame.render_widget(Paragraph::new(line), rect);
            self.hits.push((rect, Hit::Lane(lane.id.clone())));
        }
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect) {
        let Some(lane) = self.selected_index().map(|i| &self.lanes[i]) else {
            return;
        };
        let stats = model::lane_stats(&lane.segments, self.now - self.window(), self.now);
        let mut spans = vec![
            Span::styled(format!(" {} ", lane.agent), Style::new().fg(ACCENT).bold()),
            Span::styled(
                format!("{}  {}", lane.place, lane.pane_id),
                Style::new().fg(MUTED),
            ),
        ];
        if let Some(title) = &lane.title {
            spans.push(Span::raw(format!("  \"{title}\"")));
        }
        spans.push(Span::styled(
            format!(
                "  busy {} · waited {} over {} handoff{}",
                model::format_duration(stats.busy),
                model::format_duration(stats.waited),
                stats.handoffs,
                if stats.handoffs == 1 { "" } else { "s" }
            ),
            Style::new().fg(MUTED),
        ));
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_totals(&self, frame: &mut Frame, area: Rect) {
        let from = self.now - self.window();
        let mut busy = 0;
        let mut waited = 0;
        let mut handoffs = 0;
        let mut longest: Option<(i64, &Lane)> = None;
        for lane in &self.lanes {
            let stats = model::lane_stats(&lane.segments, from, self.now);
            busy += stats.busy;
            waited += stats.waited;
            handoffs += stats.handoffs;
            if stats.longest_wait > longest.map_or(0, |(seconds, _)| seconds) {
                longest = Some((stats.longest_wait, lane));
            }
        }
        let parallel = busy as f64 / self.window().max(1) as f64;
        let mut spans = vec![
            Span::styled(
                format!(" last {} ", model::format_short(self.window())),
                Style::new().bold(),
            ),
            Span::raw(format!(
                " agents worked {} ({parallel:.1} at once)",
                model::format_duration(busy)
            )),
            Span::styled("  ·  ", Style::new().fg(MUTED)),
            Span::styled(
                format!("waited on you {}", model::format_duration(waited)),
                if waited > 0 {
                    color(Status::Blocked)
                } else {
                    Style::new()
                },
            ),
            Span::raw(format!(
                " over {handoffs} handoff{}",
                if handoffs == 1 { "" } else { "s" }
            )),
        ];
        if let Some((seconds, lane)) = longest {
            spans.push(Span::styled("  ·  ", Style::new().fg(MUTED)));
            spans.push(Span::raw(format!(
                "longest {} ({} {})",
                model::format_duration(seconds),
                lane.agent,
                lane.place
            )));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_keys(&self, frame: &mut Frame, area: Rect) {
        let line = if let Some(notice) = &self.notice {
            Line::styled(format!(" {notice}"), color(Status::Blocked))
        } else if let Some(error) = &self.feed.error {
            Line::styled(format!(" {error}"), color(Status::Blocked))
        } else {
            let key = Style::new().fg(ACCENT).bold();
            let text = Style::new().fg(MUTED);
            let mut spans = Vec::new();
            for (k, what) in [
                ("↑↓", "select"),
                ("⏎", "jump to agent"),
                ("n", "next waiting"),
                ("+/-", "zoom"),
                ("q", "close"),
            ] {
                spans.push(Span::styled(format!(" {k} "), key));
                spans.push(Span::styled(format!("{what}  "), text));
            }
            spans.push(Span::styled(
                format!(
                    "{} working {} blocked {} done {} idle",
                    cell_glyph(Status::Working),
                    cell_glyph(Status::Blocked),
                    cell_glyph(Status::Done),
                    cell_glyph(Status::Idle)
                ),
                text,
            ));
            Line::from(spans)
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn draw_empty(&self, frame: &mut Frame, area: Rect) {
        let mut lines = vec![
            Line::from(""),
            Line::styled("No agents yet.", Style::new().bold()),
            Line::styled(
                "Start one in any pane. Pulse records every status change from now on.",
                Style::new().fg(MUTED),
            ),
        ];
        if !self.recording {
            lines.push(Line::styled(
                "Recording is off: HERDR_PLUGIN_STATE_DIR is unset, so only live state shows.",
                color(Status::Blocked),
            ));
        }
        frame.render_widget(Paragraph::new(lines).centered(), area);
    }
}

/// Column widths for one lane row.
struct Columns {
    name: usize,
    place: usize,
    state: usize,
    busy: u16,
}

impl Columns {
    const LEAD: u16 = 4; // selection marker + status glyph

    fn new(width: u16) -> Self {
        let wide = width >= 90;
        Self {
            name: if wide { 14 } else { 10 },
            place: if width >= 70 { 14 } else { 0 },
            state: 14,
            busy: if wide { 5 } else { 0 },
        }
    }

    fn track(&self, row: Rect) -> Option<Rect> {
        let lead = Self::LEAD + (self.name + self.place + self.state) as u16;
        let width = row.width.checked_sub(lead + self.busy + 1)?;
        (width >= 8).then(|| Rect::new(row.x + lead, row.y, width, 1))
    }
}

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;

fn color(status: Status) -> Style {
    Style::new().fg(match status {
        Status::Working => Color::Green,
        Status::Blocked => Color::Red,
        Status::Done => Color::Blue,
        Status::Idle | Status::Unknown => MUTED,
    })
}

fn glyph(status: Status) -> &'static str {
    match status {
        Status::Working => "●",
        Status::Blocked => "◆",
        Status::Done => "✓",
        Status::Idle => "○",
        Status::Unknown => "·",
    }
}

/// Distinct textures as well as colors, so the timeline reads without color.
fn cell_glyph(status: Status) -> char {
    match status {
        Status::Working => '█',
        Status::Blocked => '▓',
        Status::Done => '▒',
        Status::Idle | Status::Unknown => '▁',
    }
}

/// Truncate or pad to exactly `width` columns, leaving one space of gutter.
fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let room = width - 1;
    let mut out: String = text.chars().take(room).collect();
    if text.chars().count() > room && room > 0 {
        out.pop();
        out.push('…');
    }
    format!("{out:<width$}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(pane: &str, status: Status) -> Agent {
        Agent {
            pane_id: pane.into(),
            workspace_id: "w1".into(),
            tab_id: Some("w1:t1".into()),
            agent: Some(format!("agent-{pane}")),
            status,
            title: None,
        }
    }

    const SESSION: &str = "/run/a.sock";

    fn change(at: i64, pane: &str, status: Option<Status>) -> Transition {
        Transition {
            at,
            session: SESSION.into(),
            pane_id: pane.into(),
            workspace_id: Some("w1".into()),
            agent: Some("claude".into()),
            change: status.map_or(Change::Closed, Change::Status),
        }
    }

    fn board() -> Board {
        Board::new(true, SESSION.into())
    }

    fn selected_pane(board: &Board) -> String {
        board
            .selected_index()
            .map(|index| board.lanes[index].pane_id.clone())
            .unwrap_or_default()
    }

    fn labels() -> Labels {
        Labels {
            workspaces: [("w1".to_string(), "herdr".to_string())].into(),
            tabs: [("w1:t1".to_string(), "1".to_string())].into(),
        }
    }

    #[test]
    fn lanes_put_the_longest_wait_first_and_keep_recent_closed_panes() {
        let journal = [
            change(100, "p1", Some(Status::Blocked)),
            change(500, "p2", Some(Status::Blocked)),
            change(200, "p3", Some(Status::Working)),
            change(300, "gone", Some(Status::Working)),
            change(400, "gone", None),
            change(10, "ancient", Some(Status::Working)),
            change(20, "ancient", None),
        ];
        let agents = [
            agent("p2", Status::Blocked),
            agent("p3", Status::Working),
            agent("p1", Status::Blocked),
        ];
        let lanes = build_lanes(
            &journal,
            Some(&agents),
            SESSION,
            &HashMap::new(),
            &labels(),
            600,
            100,
        );
        let order: Vec<_> = lanes.iter().map(|lane| lane.pane_id.as_str()).collect();
        assert_eq!(order, ["p1", "p2", "p3", "gone"]);
        assert_eq!(lanes[0].place, "herdr/1");
        assert_eq!(lanes[0].current_for(600), 500);
        assert_eq!(lanes[3].live, None);
    }

    #[test]
    fn next_waiting_cycles_through_waiting_agents_only() {
        let mut board = board();
        board.ingest(
            Feed {
                agents: Some(vec![
                    agent("a", Status::Blocked),
                    agent("b", Status::Done),
                    agent("c", Status::Working),
                ]),
                ..Feed::default()
            },
            1000,
        );
        let mut visited = Vec::new();
        for _ in 0..3 {
            board.next_waiting();
            visited.push(selected_pane(&board));
        }
        assert_eq!(visited, ["b", "a", "b"]);
    }

    #[test]
    fn observed_status_survives_polls_until_it_changes() {
        let mut board = board();
        let poll = |status| Feed {
            agents: Some(vec![agent("a", status)]),
            ..Feed::default()
        };
        board.ingest(poll(Status::Working), 100);
        board.ingest(poll(Status::Working), 160);
        assert_eq!(board.lanes[0].current_for(160), 60);
        board.ingest(poll(Status::Blocked), 170);
        assert_eq!(board.lanes[0].current_for(200), 30);
        assert_eq!(board.lanes[0].segments.len(), 2);
    }

    #[test]
    fn selection_follows_the_most_urgent_lane_until_the_user_picks() {
        let mut board = board();
        let poll = |a, b| Feed {
            agents: Some(vec![agent("a", a), agent("b", b)]),
            ..Feed::default()
        };
        board.ingest(poll(Status::Blocked, Status::Working), 100);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Working, Status::Blocked), 110);
        assert_eq!(selected_pane(&board), "b");
        board.key(crossterm::event::KeyCode::Down);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Blocked, Status::Working), 120);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Working, Status::Blocked), 130);
        assert_eq!(selected_pane(&board), "a");
    }

    #[test]
    fn the_same_pane_id_in_another_session_is_a_separate_lane() {
        let elsewhere = |at, status| Transition {
            session: "/run/b.sock".into(),
            ..change(at, "p1", Some(status))
        };
        let journal = [
            change(50, "p1", Some(Status::Working)),
            elsewhere(100, Status::Blocked),
            elsewhere(150, Status::Working),
        ];
        let agents = [agent("p1", Status::Working)];
        let lanes = build_lanes(
            &journal,
            Some(&agents),
            SESSION,
            &HashMap::new(),
            &labels(),
            200,
            0,
        );
        let summary: Vec<_> = lanes
            .iter()
            .map(|lane| (lane.session.as_str(), lane.live, lane.segments.len()))
            .collect();
        assert_eq!(
            summary,
            [
                (SESSION, Some(Status::Working), 1),
                ("/run/b.sock", None, 1),
            ]
        );
        assert_eq!(lanes[0].segments[0].start, 50);
    }

    #[test]
    fn an_open_board_forgets_observations_older_than_a_day() {
        let mut board = board();
        let day = WINDOWS[WINDOWS.len() - 1];
        for step in 0..200 {
            let status = if step % 2 == 0 {
                Status::Working
            } else {
                Status::Blocked
            };
            board.ingest(
                Feed {
                    agents: Some(vec![agent("a", status)]),
                    ..Feed::default()
                },
                step * day / 50,
            );
        }
        // One day is 50 steps, plus the state carried across the cutoff.
        assert!(
            board.memory.len() <= 52,
            "memory grew to {}",
            board.memory.len()
        );
    }

    #[test]
    fn fit_pads_and_truncates() {
        assert_eq!(fit("claude", 8), "claude  ");
        assert_eq!(fit("claude-code", 8), "claude… ");
        assert_eq!(fit("x", 0), "");
    }
}
