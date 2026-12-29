//! Draws the session list. Reads the board, writes nothing but click targets.
//!
//! ```text
//!  3 sessions   ◌ 1 waiting on you   4 agents at work                       HQ
//!
//!   1 · Work ─────────────────────────────────────────────────── 1 session
//! ▸ ◌ storefront  fix the returns flow                        waiting 41s
//!   G · Personal ─────────────────────────────────────────────── 2 sessions
//!   ∿ herdr  redesign the office                    3 agents · working 12m
//!   ✓ site  add the pricing page                 cargo test ✓ · done 3m
//!
//!  ⏎ inspect   n new   tab next waiting   z floor   ? keys         q close
//! ```
//!
//! Under the list: the selected session's agents, or the selected floor's
//! rules. `h` swaps that for past sessions and the selected one's transcript.

use super::{
    Board, CLEANUP_DAYS, Entry, Hit, Lane, MACHINE, Pending, Selected, SessionsView, clean_title,
    fit, model,
};
use crate::building::{Access, Building};
use crate::gate::Standing;
use crate::sessions::evidence::Standing as Checked;
use crate::sessions::spend::money;
use crate::sessions::team::Team;
use crate::sessions::{self, Provider, Session};
use crate::theme;
use model::Status;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Clear, Paragraph};

const ACCENT: Color = theme::ACCENT;
const MUTED: Color = theme::SUBDUED;
/// The list stops growing past this, so a title and its state stay close
/// enough to read as one line on a wide screen.
const LIST_MAX: u16 = 96;
/// The glyph for the server room and its door.
pub const DOOR: &str = "▤";

/// Rows the office keeps for the board when the list is hidden.
pub const STRIP_ROWS: u16 = 3;

/// Break text into lines no wider than `width`, at spaces where it can.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        // A word longer than a line is cut to fit.
        while word.len() > width {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            lines.push(word.drain(..width).collect());
        }
        let needed = word.len() + usize::from(!line.is_empty());
        if line.chars().count() + needed > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// What the session being answered said, in a box over the bottom of the
/// office, so the answer is written with the question in view.
pub fn draw_talk(board: &Board, frame: &mut Frame, area: Rect) {
    let Some(Pending::Talk(talk)) = &board.pending else {
        return;
    };
    let width = area.width.saturating_sub(2).min(110);
    if width < 24 || area.height < STRIP_ROWS + 5 {
        return;
    }
    let inner = width as usize - 4;
    let mut lines: Vec<Line> = talk
        .lines
        .iter()
        .flat_map(|line| wrap(line, inner))
        .map(|line| Line::raw(format!(" {line}")))
        .collect();
    if lines.is_empty() {
        let note = if talk.choosing {
            " Reading its screen…"
        } else {
            " No reply on record to show. Your message still goes to it."
        };
        lines.push(Line::styled(note, Style::new().fg(MUTED)));
    }
    // The newest lines are the ones that count.
    let most = (area.height.saturating_sub(STRIP_ROWS + 3) as usize).clamp(1, 12);
    let from = lines.len().saturating_sub(most);
    let lines = lines.split_off(from);
    let height = lines.len() as u16 + 2;
    let rect = Rect::new(
        area.x + 1,
        area.bottom().saturating_sub(STRIP_ROWS + height),
        width,
        height,
    );
    let title = if talk.choosing {
        format!(" {} asks ", talk.name)
    } else {
        format!(" {} said ", talk.name)
    };
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(title)
                .border_style(Style::new().fg(ACCENT))
                .title_style(Style::new().fg(ACCENT).bold()),
        ),
        rect,
    );
}

/// The board without its list, under a building that fills the office: the
/// counts, the selection as its row would read, then prompts and keys.
pub fn draw_strip(board: &mut Board, frame: &mut Frame, area: Rect) {
    board.hits.clear();
    frame.render_widget(Block::new().style(Style::new().bg(Color::Reset)), area);
    let [header, selection, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(board, frame, header);
    let entries = board.entries();
    let selected = entries
        .iter()
        .find(|entry| board.selected.is_some() && board.selection_of(entry) == board.selected);
    match selected {
        Some(Entry::Floor(floor)) => draw_floor(board, frame, selection, *floor, true),
        Some(Entry::Lane(lane)) => {
            let lane = board.lanes[*lane].clone();
            draw_lane(board, frame, selection, &lane, true, false);
        }
        Some(Entry::Knock(index)) => draw_knock(board, frame, selection, *index, true),
        _ if matches!(board.selected, Some(Selected::Machine(_))) => {
            if let Some(Selected::Machine(id)) = &board.selected {
                let saved = board.remotes.contains_key(id);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        marker(true),
                        Span::styled(board.machine_label(id), Style::new().fg(ACCENT).bold()),
                        Span::styled(
                            if saved {
                                "  ⏎ opens a terminal on it, in a new tab"
                            } else {
                                "  over ssh · not a saved machine"
                            },
                            Style::new().fg(MUTED),
                        ),
                    ])),
                    selection,
                );
            }
        }
        _ if board.selected == Some(Selected::ServerRoom) => {
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    marker(true),
                    Span::styled("B · Server room", Style::new().fg(ACCENT).bold()),
                    Span::styled("  ⏎ goes in", Style::new().fg(MUTED)),
                ])),
                selection,
            );
        }
        _ => {}
    }
    draw_footer(board, frame, footer);
}

pub fn draw(board: &mut Board, frame: &mut Frame, area: Rect) {
    board.hits.clear();
    frame.render_widget(Block::new().style(Style::new().bg(Color::Reset)), area);
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(board, frame, header);
    // A blank line under the header and above the footer lets the list breathe.
    let body = Rect {
        y: body.y + 1,
        height: body.height.saturating_sub(2),
        ..body
    };
    if board.sessions == SessionsView::Hidden {
        let width = body.width.min(LIST_MAX);
        let body = Rect { width, ..body };
        // The list takes what it needs; the selection's detail gets the rest.
        let wanted = board.entries().len() as u16;
        let detail = detail_lines(board, width as usize);
        let detail_rows = (detail.len() as u16).min(body.height.saturating_sub(wanted + 1));
        let [list, _, below] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(u16::from(detail_rows > 0)),
            Constraint::Length(detail_rows),
        ])
        .areas(body);
        draw_list(board, frame, list);
        if detail_rows > 0 {
            frame.render_widget(
                Paragraph::new(detail[..detail_rows as usize].to_vec()),
                below,
            );
        }
    } else if body.width >= 100 {
        let list_width = (body.width * 2 / 5).clamp(40, 64);
        let [list, gap, trace] = Layout::horizontal([
            Constraint::Length(list_width),
            Constraint::Length(3),
            Constraint::Min(1),
        ])
        .areas(body);
        draw_list(board, frame, list);
        let rule = vec![Line::styled(" │ ", Style::new().fg(MUTED)); gap.height as usize];
        frame.render_widget(Paragraph::new(rule), gap);
        draw_trace(board, frame, trace);
    } else {
        let rows = (board.entries().len() as u16).min(body.height / 2).max(4);
        let [list, trace] =
            Layout::vertical([Constraint::Length(rows), Constraint::Min(1)]).areas(body);
        draw_list(board, frame, list);
        draw_trace(board, frame, trace);
    }
    draw_footer(board, frame, footer);
}

fn color(status: Status) -> Style {
    Style::new().fg(match status {
        Status::Working => theme::WORKING,
        Status::Blocked => theme::WAITING,
        Status::Done => theme::DONE,
        Status::Idle | Status::Unknown => MUTED,
    })
}

/// A working session is a live waveform, a blocked one an open thought bubble
/// waiting for your answer, an idle one a flat line.
fn glyph(status: Status) -> &'static str {
    match status {
        Status::Working => "∿",
        Status::Blocked => "◌",
        Status::Done => "✓",
        Status::Idle => "─",
        Status::Unknown => "·",
    }
}

/// The status as the board says it.
fn word(status: Status) -> &'static str {
    match status {
        Status::Working => "working",
        Status::Blocked => "waiting",
        Status::Done => "done",
        Status::Idle => "idle",
        Status::Unknown => "unknown",
    }
}

fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

fn draw_header(board: &mut Board, frame: &mut Frame, area: Rect) {
    let live = board.lanes.iter().filter(|l| l.live.is_some()).count();
    let waiting = board
        .lanes
        .iter()
        .filter(|l| l.live == Some(Status::Blocked))
        .count();
    let at_door = board.door.requests.len();
    let agents: usize = board
        .lanes
        .iter()
        .filter_map(|lane| board.team_for(lane))
        .map(Team::working)
        .sum();
    let mut spans = vec![Span::styled(
        format!(" {}", plural(live, "session")),
        Style::new().bold(),
    )];
    // With the card closed, a button says how much it holds and opens it.
    let held = board.tray_count();
    if held > 0 && !board.tray_drawn() {
        let chip = format!(" ! {held} need{} you ", if held == 1 { "s" } else { "" });
        let from = area.x + spans[0].width() as u16 + 3;
        let spot = Rect::new(from, area.y, chip.chars().count() as u16, 1).intersection(area);
        spans.push(Span::raw("   "));
        spans.push(Span::styled(
            chip,
            Style::new()
                .fg(theme::WAITING)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD),
        ));
        board.hits.push((spot, Hit::Tray(super::tray::Act::Toggle)));
    }
    if waiting > 0 {
        spans.push(Span::styled(
            format!("   {} {waiting} waiting on you", glyph(Status::Blocked)),
            color(Status::Blocked).bold(),
        ));
    }
    if at_door > 0 {
        spans.push(Span::styled(
            format!("   {DOOR} {at_door} at the door"),
            Style::new().fg(theme::WARN).bold(),
        ));
    }
    if agents > 0 {
        spans.push(Span::styled(
            format!("   {} at work", plural(agents, "agent")),
            Style::new().fg(MUTED),
        ));
    }
    if let Some(books) = board.books() {
        spans.push(Span::styled(
            format!("   {} today", money(books.today)),
            Style::new().fg(MUTED),
        ));
    }
    for review in &board.reviews {
        spans.push(Span::styled(
            format!("   {review}"),
            Style::new().fg(ACCENT),
        ));
    }
    // On the right: the building, or what is wrong with its file.
    let (right, right_style) = match &board.building_trouble {
        Some(_) => (
            "building file ignored · L loads another ".to_owned(),
            Style::new().fg(theme::DANGER),
        ),
        None if board.building.warning.is_some() => (
            "ignored building keys ".to_owned(),
            Style::new().fg(theme::WARN),
        ),
        None => (format!("{} ", board.building.name), Style::new().fg(MUTED)),
    };
    let used: usize = spans.iter().map(Span::width).sum();
    let right_width = right.chars().count();
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    if used + right_width + 2 <= area.width as usize {
        frame.render_widget(
            Paragraph::new(right).style(right_style).right_aligned(),
            area,
        );
    }
}

fn draw_list(board: &mut Board, frame: &mut Frame, area: Rect) {
    let entries = board.entries();
    if entries.is_empty() || area.is_empty() {
        return;
    }
    // Rows that would read the same get their place added so they tell apart.
    let mut seen: std::collections::HashMap<(String, Option<String>), usize> =
        std::collections::HashMap::new();
    for entry in &entries {
        if let Entry::Lane(index) = entry {
            *seen
                .entry(row_text(board, &board.lanes[*index]))
                .or_default() += 1;
        }
    }
    let rows = area.height as usize;
    // Keep the selection in view, with its heading when it opens one.
    let selected_at = entries
        .iter()
        .position(|entry| board.selected.as_ref() == board.selection_of(entry).as_ref())
        .unwrap_or(0);
    if selected_at < board.scroll {
        let lead = usize::from(
            selected_at > 0
                && matches!(
                    entries[selected_at - 1],
                    Entry::Section(_) | Entry::Floor(_)
                ),
        );
        board.scroll = selected_at - lead;
    } else if selected_at + 1 > board.scroll + rows {
        board.scroll = selected_at + 1 - rows;
    }
    board.scroll = board.scroll.min(entries.len().saturating_sub(rows));
    for (index, entry) in entries.iter().enumerate().skip(board.scroll).take(rows) {
        let rect = Rect::new(
            area.x,
            area.y + (index - board.scroll) as u16,
            area.width,
            1,
        );
        let selection = board.selection_of(entry);
        let selected = selection.is_some() && board.selected == selection;
        match entry {
            Entry::Section(label) => {
                let rule =
                    "─".repeat((area.width as usize).saturating_sub(label.chars().count() + 5));
                frame.render_widget(
                    Paragraph::new(format!(" ── {label} {rule}")).style(Style::new().fg(MUTED)),
                    rect,
                );
            }
            Entry::Floor(floor) => draw_floor(board, frame, rect, *floor, selected),
            Entry::Lane(lane) => {
                let lane = board.lanes[*lane].clone();
                let same = seen.get(&row_text(board, &lane)).is_some_and(|n| *n > 1);
                draw_lane(board, frame, rect, &lane, selected, same);
            }
            Entry::Knock(index) => draw_knock(board, frame, rect, *index, selected),
            Entry::Past(index) => {
                let session = board.catalog[*index].clone();
                draw_past(board, frame, rect, &session, selected);
            }
        }
        if let Some(selection) = selection {
            board.hits.push((rect, Hit::Pick(selection)));
        }
    }
}

fn marker(selected: bool) -> Span<'static> {
    Span::styled(
        if selected { "▸ " } else { "  " },
        Style::new().fg(ACCENT).bold(),
    )
}

/// `left` then `right` flush right, in `width` columns.
fn split_line(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let right_width: usize = right.iter().map(Span::width).sum();
    let room = width.saturating_sub(right_width + 1);
    let mut used = 0;
    let mut spans = Vec::new();
    for span in left {
        let span_width = span.width();
        if used + span_width <= room {
            used += span_width;
            spans.push(span);
        } else {
            let keep = room.saturating_sub(used);
            if keep > 0 {
                let text = fit(&span.content, keep + 1);
                used += keep;
                spans.push(Span::styled(text.trim_end().to_owned(), span.style));
            }
            break;
        }
    }
    spans.push(Span::raw(
        " ".repeat(width.saturating_sub(used + right_width)),
    ));
    spans.extend(right);
    Line::from(spans)
}

/// A floor's heading: its level and name, a rule, and how many sessions.
fn draw_floor(board: &Board, frame: &mut Frame, rect: Rect, floor: usize, selected: bool) {
    let Some(spec) = board.building.floors.get(floor) else {
        return;
    };
    let count = board
        .lanes
        .iter()
        .filter(|lane| lane.floor == Some(floor))
        .count();
    let mut right = if count == 0 {
        "no sessions · n starts one".to_owned()
    } else {
        plural(count, "session")
    };
    if let Some(spent) = board
        .books()
        .and_then(|books| books.floors.get(floor).copied())
        .filter(|spent| *spent >= 0.005)
    {
        right.push_str(&format!(" · {} today", money(spent)));
    }
    let title = format!("{} · {}", Building::level(floor), spec.name);
    let width = rect.width as usize;
    let rule = "─".repeat(width.saturating_sub(title.chars().count() + right.chars().count() + 5));
    let style = if selected {
        Style::new().fg(ACCENT).bold()
    } else {
        Style::new().bold()
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            marker(selected),
            Span::styled(title, style),
            Span::styled(format!(" {rule} {right}"), Style::new().fg(MUTED)),
        ])),
        rect,
    );
}

/// A row's name and, dimmed after it, what the session is on. The name is the
/// one under its desk, so a row and its desk read the same.
fn row_text(board: &Board, lane: &Lane) -> (String, Option<String>) {
    // Of a session over ssh only this can be said here: which pane reaches it.
    if lane.ssh.is_some() {
        let from = match lane.place.as_str() {
            "" => "over ssh".to_owned(),
            place => format!("over ssh from {place}"),
        };
        return (lane.desk_name(), Some(from));
    }
    let session = board.session_for(lane);
    // A session that waits on you is shown by what it said, in its words,
    // not by what you asked it.
    let said = lane
        .live
        .filter(|status| status.waiting())
        .and(session)
        .and_then(|s| s.last_reply.as_deref())
        .map(|reply| format!("“{}”", sessions::question(reply)));
    let doing = said
        .or_else(|| session.and_then(|s| s.last_prompt.clone()))
        .or_else(|| session.and_then(|s| board.trace_title(s)))
        .or_else(|| {
            lane.title
                .as_deref()
                .map(clean_title)
                .filter(|t| !t.is_empty())
        });
    let name = lane.desk_name();
    let doing = doing.filter(|doing| *doing != name);
    let doing = match (&lane.outside, doing) {
        (Some(terminal), Some(doing)) => Some(format!("in {terminal} · {doing}")),
        (Some(terminal), None) => Some(format!("in {terminal}")),
        (None, doing) => doing,
    };
    (name, doing)
}

/// What goes before a lane's state on the right: its agents, its evidence,
/// and where it stands with the server room.
fn row_facts(board: &Board, lane: &Lane) -> Vec<Span<'static>> {
    let mut facts: Vec<Span<'static>> = Vec::new();
    let mut push = |text: String, style: Style| {
        facts.push(Span::styled(format!("{text} · "), style));
    };
    match board.standing(lane) {
        Standing::Granted(_) => push(format!("{DOOR} inside"), Style::new().fg(ACCENT)),
        Standing::Denied => push(format!("{DOOR} refused"), Style::new().fg(MUTED)),
        _ => {}
    }
    if let Some(working) = board
        .team_for(lane)
        .map(Team::working)
        .filter(|working| *working > 0)
    {
        push(plural(working, "agent"), Style::new().fg(MUTED));
    }
    // Evidence matters once a session says it is done.
    if lane.live == Some(Status::Done)
        && let Some(evidence) = board.session_for(lane).map(|session| &session.evidence)
        && let (Some(standing), Some(summary)) = (evidence.standing(), evidence.summary())
    {
        let style = match standing {
            Checked::Passed => Style::new().fg(ACCENT),
            Checked::Failed => Style::new().fg(theme::DANGER).bold(),
            Checked::Unchecked => Style::new().fg(theme::WARN),
            Checked::Ran => Style::new().fg(MUTED),
        };
        push(summary, style);
    }
    if let Some((today, _)) = board
        .session_for(lane)
        .and_then(|session| board.spent_by(session))
        .filter(|(today, _)| *today >= 0.005)
    {
        push(money(today), Style::new().fg(MUTED));
    }
    facts
}

fn draw_lane(
    board: &Board,
    frame: &mut Frame,
    rect: Rect,
    lane: &Lane,
    selected: bool,
    same_as_another: bool,
) {
    let width = rect.width as usize;
    let status = lane.live.unwrap_or(Status::Unknown);
    let (title, mut doing) = row_text(board, lane);
    if same_as_another && !lane.place.is_empty() {
        doing = Some(match doing {
            Some(doing) => format!("{} · {doing}", lane.place),
            None => lane.place.clone(),
        });
    }
    let title_style = match (lane.live, selected) {
        (None, _) => Style::new().fg(MUTED),
        (Some(_), true) => Style::new().fg(ACCENT).bold(),
        (Some(_), false) => Style::new().bold(),
    };
    // A knock at the door replaces the state: it is what the session waits on.
    let right = if let Standing::Asking(request) = board.standing(lane) {
        vec![Span::styled(
            format!(
                "{DOOR} wants {} · {}",
                request.tool,
                model::format_short((board.now - request.at).max(0))
            ),
            Style::new().fg(theme::WARN).bold(),
        )]
    } else {
        let state = match lane.live {
            Some(status) if lane.since_known => format!(
                "{} {}",
                word(status),
                model::format_short(lane.current_for(board.now))
            ),
            Some(status) => word(status).to_owned(),
            None => "closed".into(),
        };
        let state_style = match lane.live {
            Some(status) if status.waiting() => color(status).bold(),
            Some(_) => Style::new(),
            None => Style::new().fg(MUTED),
        };
        let mut right = row_facts(board, lane);
        right.push(Span::styled(state, state_style));
        right
    };
    let first = split_line(
        vec![
            marker(selected),
            Span::styled(format!("{} ", glyph(status)), color(status)),
            Span::styled(title, title_style),
        ]
        .into_iter()
        .chain(doing.map(|doing| Span::styled(format!("  {doing}"), Style::new().fg(MUTED))))
        .collect(),
        right,
        width,
    );
    frame.render_widget(Paragraph::new(first), rect);
}

/// A request at the door from a pane that isn't a session on this board.
fn draw_knock(board: &Board, frame: &mut Frame, rect: Rect, index: usize, selected: bool) {
    let Some(request) = board.door.requests.get(index) else {
        return;
    };
    let folder = std::path::Path::new(&request.cwd).file_name().map_or_else(
        || request.pane.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    let from = if request.socket == board.session {
        String::new()
    } else {
        format!(" ({})", super::host::session_label(&request.socket))
    };
    let style = if selected {
        Style::new().fg(ACCENT).bold()
    } else {
        Style::new().bold()
    };
    let line = split_line(
        vec![
            marker(selected),
            Span::styled(format!("{DOOR} "), Style::new().fg(theme::WARN)),
            Span::styled(format!("{folder}{from}"), style),
            Span::styled(format!("  {}", request.command), Style::new().fg(MUTED)),
        ],
        vec![Span::styled(
            format!(
                "waiting {}",
                model::format_short((board.now - request.at).max(0))
            ),
            Style::new().fg(theme::WARN).bold(),
        )],
        rect.width as usize,
    );
    frame.render_widget(Paragraph::new(line), rect);
}

fn draw_past(board: &Board, frame: &mut Frame, rect: Rect, session: &Session, selected: bool) {
    let width = rect.width as usize;
    let title = board
        .trace_title(session)
        .unwrap_or_else(|| format!("{} session {}", session.agent(), session.short_id()));
    let title_style = if selected {
        Style::new().fg(ACCENT).bold()
    } else {
        Style::new()
    };
    let mut age = model::format_short((board.now - session.modified).max(0));
    if let Some((_, kept)) = board.spent_by(session).filter(|(_, kept)| *kept >= 0.005) {
        age = format!("{} · {age}", money(kept));
    }
    let first = split_line(
        vec![
            marker(selected),
            Span::styled("· ", Style::new().fg(MUTED)),
            Span::styled(title, title_style),
        ],
        vec![Span::styled(age, Style::new().fg(MUTED))],
        width,
    );
    frame.render_widget(Paragraph::new(first), rect);
}

impl Board {
    /// The live title when this session is open in the trace, else the catalog's.
    fn trace_title(&self, session: &Session) -> Option<String> {
        let live = self
            .trace
            .session
            .as_ref()
            .filter(|open| open.path == session.path)
            .and_then(|_| self.trace.meta.title.clone());
        live.or_else(|| session.title.clone())
            .map(|title| sessions::first_line(&title, 120))
    }
}

// ---------- under the list ----------

/// What the selection is, in a few lines: a session and its agents, a
/// floor's rules, or nothing.
fn detail_lines(board: &Board, width: usize) -> Vec<Line<'static>> {
    match &board.selected {
        Some(Selected::Lane(_)) => board
            .selected_lane()
            .filter(|lane| lane.live.is_some())
            .map(|lane| {
                let mut lines = session_lines(board, lane);
                let team = team_lines(board, lane, width);
                if !team.is_empty() {
                    lines.push(Line::default());
                    lines.extend(team);
                }
                lines
            })
            .unwrap_or_default(),
        Some(Selected::Floor(floor)) => floor_lines(board, *floor),
        _ => Vec::new(),
    }
}

/// A session at a glance: where it runs, under which harness, what it was
/// asked, what it ran to back up its work, and where it stands at the door.
fn session_lines(board: &Board, lane: &Lane) -> Vec<Line<'static>> {
    let muted = Style::new().fg(MUTED);
    let row = |label: &str, value: Vec<Span<'static>>| {
        let mut spans = vec![Span::styled(format!("   {label:<9}"), muted)];
        spans.extend(value);
        Line::from(spans)
    };
    let plain = |text: String| vec![Span::raw(text)];
    let session = board.session_for(lane);
    let mut lines = vec![Line::styled(
        format!(" {}", lane.desk_name()),
        Style::new().bold(),
    )];
    // Over ssh the pane's folder is this machine's, not the session's.
    if let Some(host) = &lane.ssh {
        let from = match lane.place.as_str() {
            "" => String::new(),
            place => format!(" from {place}"),
        };
        lines.push(row("machine", plain(format!("{host}, over ssh{from}"))));
    } else if let Some(cwd) = &lane.cwd {
        lines.push(row("folder", plain(sessions::tilde(cwd))));
    }
    let harness = session
        .map(Session::agent)
        .or_else(|| lane.kind.clone())
        .unwrap_or_else(|| lane.name.clone());
    let harness = match board.persona_of(lane) {
        Some(persona) => format!("{harness} · started as {persona}"),
        None => harness,
    };
    lines.push(row("harness", plain(harness)));
    if let Some(account) = &lane.account {
        lines.push(row("account", plain(account.clone())));
    }
    if let Some(terminal) = &lane.outside {
        lines.push(row("terminal", plain(format!("{terminal}, outside herdr"))));
        let resume = board.resume_command(lane);
        if !resume.is_empty() {
            let how = "end it with d, then in a pane in its folder:".to_owned();
            lines.push(row("move it", vec![Span::styled(how, muted)]));
        }
        for part in resume {
            lines.push(row("", plain(part)));
        }
    }
    if let Some(ask) = session.and_then(|session| session.last_prompt.clone()) {
        lines.push(row("asked", plain(ask)));
    }
    if let Some(reply) = session.and_then(|session| session.last_reply.as_deref()) {
        for (index, line) in reply.lines().enumerate() {
            let label = if index == 0 { "said" } else { "" };
            lines.push(row(label, plain(line.to_owned())));
        }
    }
    // What it ran since it was asked: the evidence behind "done".
    if let Some(evidence) = session.map(|session| &session.evidence)
        && evidence.standing().is_some()
    {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (name, passed) in &evidence.checks {
            let (mark, style) = match passed {
                Some(true) => (" ✓", Style::new().fg(ACCENT)),
                Some(false) => (" ✗", Style::new().fg(theme::DANGER).bold()),
                None => ("", muted),
            };
            spans.push(Span::styled(format!("{name}{mark}   "), style));
        }
        if evidence.checks.is_empty() {
            spans.push(Span::styled(
                "none run since it was asked   ",
                Style::new().fg(theme::WARN),
            ));
        }
        spans.push(Span::styled(
            format!("{} edited", plural(evidence.edits, "file")),
            muted,
        ));
        lines.push(row("checks", spans));
    }
    if let Some(session) = session {
        lines.push(row("spent", spent_spans(board, session)));
    }
    let door = match board.standing(lane) {
        Standing::Asking(request) => Some((
            format!(
                "waiting {}: {}",
                model::format_short((board.now - request.at).max(0)),
                request.command
            ),
            Style::new().fg(theme::WARN).bold(),
        )),
        Standing::Granted(grant) if grant.until == 0 => {
            Some(("inside until it ends".to_owned(), Style::new().fg(ACCENT)))
        }
        Standing::Granted(grant) => Some((
            format!(
                "inside for {} more",
                model::format_short((grant.until - board.now).max(0))
            ),
            Style::new().fg(ACCENT),
        )),
        Standing::Denied => Some(("refused".to_owned(), muted)),
        Standing::None => None,
    };
    if let Some((text, style)) = door {
        lines.push(row("door", vec![Span::styled(text, style)]));
    }
    if let Some(host) = &lane.ssh {
        lines.push(row(
            "not read",
            vec![Span::styled(
                format!("its transcript, checks and spend stay on {host}"),
                muted,
            )],
        ));
    }
    lines
}

/// What a session spent, or why that can't be said.
fn spent_spans(board: &Board, session: &Session) -> Vec<Span<'static>> {
    let muted = Style::new().fg(MUTED);
    match board.spent_by(session) {
        None if session.provider == Provider::Cursor && board.books().is_some() => {
            vec![Span::styled("no Cursor usage recorded", muted)]
        }
        None => vec![Span::styled("reading the transcripts…", muted)],
        Some((today, kept)) => vec![
            Span::raw(format!("{} today", money(today))),
            Span::styled(format!(" · {} in 365 days", money(kept)), muted),
            Span::styled("  at API list prices", muted),
        ],
    }
}

/// The agents a session has started: the ones at work first, then the ones
/// that finished, latest first.
fn team_lines(board: &Board, lane: &Lane, width: usize) -> Vec<Line<'static>> {
    let Some(team) = board.team_for(lane).filter(|team| !team.members.is_empty()) else {
        return Vec::new();
    };
    let muted = Style::new().fg(MUTED);
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!(" agents of {}", lane.desk_name()),
            Style::new().bold(),
        ),
        Span::styled(
            format!(
                "   {} at work, {} finished",
                team.working(),
                team.finished()
            ),
            muted,
        ),
    ])];
    let mut members: Vec<_> = team.members.iter().collect();
    members.sort_by_key(|member| (member.done, std::cmp::Reverse(member.last)));
    for member in members {
        let (mark, mark_style) = if member.done {
            ("✓", muted)
        } else if member.talking(board.now) {
            ("∿", Style::new().fg(theme::WORKING).bold())
        } else {
            ("∿", Style::new().fg(theme::WORKING))
        };
        let when = if member.done {
            "done".to_owned()
        } else {
            model::format_short((board.now - member.last).max(0))
        };
        let nested = "  ".repeat(member.depth.saturating_sub(1).min(3) as usize);
        let name_style = if member.done { muted } else { Style::new() };
        lines.push(split_line(
            vec![
                Span::raw(format!("   {nested}")),
                Span::styled(format!("{mark} "), mark_style),
                Span::styled(
                    format!("{:<16}", fit(&member.kind, 17).trim_end()),
                    name_style,
                ),
                Span::styled(
                    format!(" {:<7}", member.model.as_deref().unwrap_or("")),
                    muted,
                ),
                Span::styled(format!(" {}", member.about), muted),
            ],
            vec![Span::styled(when, muted)],
            width,
        ));
    }
    lines
}

/// A floor's rules: its folders, the harnesses it can start, and its rule at
/// the server-room door.
fn floor_lines(board: &Board, floor: usize) -> Vec<Line<'static>> {
    let building = &board.building;
    let Some(spec) = building.floors.get(floor) else {
        return Vec::new();
    };
    let muted = Style::new().fg(MUTED);
    let row = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("   {label:<9}"), muted),
            Span::raw(value),
        ])
    };
    let mut lines = vec![Line::styled(
        format!(" {} · {}", Building::level(floor), spec.name),
        Style::new().bold(),
    )];
    let folders = if spec.roots.is_empty() {
        "everything no other floor claims".to_owned()
    } else {
        spec.roots
            .iter()
            .map(|root| sessions::tilde(&root.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    lines.push(row("folders", folders));
    let harnesses = building.harnesses_on(floor);
    if harnesses.is_empty() {
        lines.push(row("harness", "none: nothing can start here".into()));
    }
    for (index, harness) in harnesses.iter().enumerate() {
        lines.push(row(
            if index == 0 { "harness" } else { "" },
            harness.label(),
        ));
    }
    lines.push(row(
        "door",
        match building.door_rule(floor, None) {
            Access::Ask => "sessions ask before they use the server room",
            Access::Allow => "sessions use the server room freely; every command is logged",
            Access::Deny => "sessions may look at the server room, not change it",
        }
        .into(),
    ));
    if let Some(spent) = board
        .books()
        .and_then(|books| books.floors.get(floor).copied())
    {
        lines.push(row(
            "spent",
            format!("{} today · b opens the board room", money(spent)),
        ));
    }
    if let Some(sound) = building.done_sound(floor) {
        lines.push(row(
            "done",
            format!("plays {}", sessions::tilde(&sound.to_string_lossy())),
        ));
    }
    lines
}

fn draw_trace(board: &mut Board, frame: &mut Frame, area: Rect) {
    board.hits.push((area, Hit::Trace));
    let muted = Style::new().fg(MUTED);
    let Some(session) = board.trace.session.clone() else {
        let message = trace_placeholder(board);
        frame.render_widget(
            Paragraph::new(vec![Line::default(), Line::styled(message, muted)]),
            area,
        );
        return;
    };
    let chips = u16::from(board.show_keys);
    let [title_row, meta_row, chips_row, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(chips),
        Constraint::Min(1),
    ])
    .areas(area);
    let title = board
        .trace_title(&session)
        .unwrap_or_else(|| "Untitled session".into());
    frame.render_widget(
        Paragraph::new(split_line(
            vec![Span::styled(title, Style::new().fg(ACCENT).bold())],
            vec![Span::styled(
                format!("{} {}", session.agent(), session.short_id()),
                muted,
            )],
            area.width as usize,
        )),
        title_row,
    );
    let mut meta = Vec::new();
    let place = board
        .trace
        .meta
        .cwd
        .as_deref()
        .map(sessions::tilde)
        .unwrap_or_else(|| session.place());
    if !place.is_empty() {
        meta.push(place);
    }
    if let Some(model) = &board.trace.meta.model {
        meta.push(model.clone());
    }
    let shown = board.trace.shown();
    let total = board.trace.events.len();
    meta.push(if shown == total {
        format!("{total} events")
    } else {
        format!("{shown} of {total} events")
    });
    if board.trace.meta.truncated {
        meta.push("large file: recent part only".into());
    }
    frame.render_widget(Paragraph::new(meta.join(" · ")).style(muted), meta_row);
    if board.show_keys {
        draw_chips(board, frame, chips_row);
    }

    if let Some(error) = &board.trace.error {
        frame.render_widget(
            Paragraph::new(format!("Could not read the transcript: {error}"))
                .style(Style::new().fg(theme::DANGER)),
            body,
        );
        return;
    }
    if !board.trace.loaded {
        frame.render_widget(Paragraph::new("Reading…").style(muted), body);
        return;
    }
    let height = body.height as usize;
    let wanted = board.trace.scroll;
    let lines = board.trace.lines(body.width);
    let total = lines.len();
    let scroll = wanted.min(total.saturating_sub(height));
    let start = total.saturating_sub(height + scroll);
    let visible: Vec<Line> = lines[start..(start + height).min(total)].to_vec();
    board.trace.scroll = scroll;
    if visible.is_empty() {
        let message = if board.trace.search.is_empty() {
            "No events match this filter."
        } else {
            "No events match the search."
        };
        frame.render_widget(Paragraph::new(message).style(muted), body);
        return;
    }
    frame.render_widget(Paragraph::new(visible), body);
    if scroll > 0 {
        let note = format!(" ↓ {scroll} newer lines · F follow ");
        let width = note.chars().count() as u16;
        if body.width > width {
            let rect = Rect::new(body.right() - width, body.bottom() - 1, width, 1);
            frame.render_widget(
                Paragraph::new(note).style(
                    Style::new()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::REVERSED),
                ),
                rect,
            );
            board.hits.push((rect, Hit::Key('F')));
        }
    }
}

/// Why the trace is empty for the selection.
fn trace_placeholder(board: &Board) -> String {
    let Some(lane) = board.selected_lane() else {
        return "Select a session to read it here.".into();
    };
    if let Some(machine) = lane.session.strip_prefix(MACHINE) {
        return format!(
            "Transcripts stay on {}. Install argus there to read them.",
            board.machine_label(machine)
        );
    }
    if let Some(host) = &lane.ssh {
        return format!("This session runs on {host}, over ssh. Its transcript stays there.");
    }
    let Some(agent) = board.agent_of(lane) else {
        return "This pane is closed.".into();
    };
    match super::provider_of(agent) {
        None => format!(
            "argus reads Claude, Codex and Cursor transcripts. {} isn't one of them.",
            lane.name
        ),
        Some(provider) => format!(
            "No {} transcript found for {} yet.",
            provider.label(),
            agent
                .cwd
                .as_deref()
                .map(sessions::tilde)
                .unwrap_or_else(|| "this pane".into())
        ),
    }
}

fn draw_chips(board: &mut Board, frame: &mut Frame, area: Rect) {
    let trace = &board.trace;
    let search = if trace.searching {
        format!("/{}▏", trace.search)
    } else if trace.search.is_empty() {
        "search".into()
    } else {
        format!("\"{}\"", trace.search)
    };
    let chips: Vec<(char, String)> = vec![
        ('f', trace.filter.label().into()),
        ('a', trace.actor_label()),
        (
            'e',
            if trace.expanded {
                "expanded"
            } else {
                "compact"
            }
            .into(),
        ),
        ('/', search),
        ('S', "digest".into()),
    ];
    let mut x = area.x;
    for (key, label) in chips {
        let text = format!("{key} {label}");
        let width = text.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
        if rect.width < width {
            break;
        }
        let active = match key {
            'f' => trace.filter != super::Filter::All,
            'a' => trace.actor != super::trace::Actor::Everyone,
            'e' => trace.expanded,
            '/' => trace.searching || !trace.search.is_empty(),
            _ => false,
        };
        let label_style = if active {
            Style::new().fg(theme::WARN).bold()
        } else {
            Style::new().fg(MUTED)
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(key.to_string(), Style::new().fg(ACCENT).bold()),
                Span::styled(format!(" {label}"), label_style),
            ])),
            rect,
        );
        board.hits.push((rect, Hit::Key(key)));
        x += width + 3;
    }
}

// ---------- the footer ----------

/// A prompt on the left, then its buttons.
fn draw_prompt(
    board: &mut Board,
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    style: Style,
    buttons: Vec<(String, Hit)>,
) {
    let mut x = area.x;
    // The buttons keep their room: a long prompt is the part that gets cut.
    let buttons_width: u16 = buttons
        .iter()
        .map(|(label, _)| label.chars().count() as u16 + 1)
        .sum();
    let room = area.width.saturating_sub(buttons_width).max(8) as usize;
    let prompt = if prompt.chars().count() > room {
        format!("{} ", fit(prompt, room).trim_end())
    } else {
        prompt.to_owned()
    };
    let width = prompt.chars().count() as u16;
    frame.render_widget(
        Paragraph::new(prompt).style(style),
        Rect::new(x, area.y, width, 1).intersection(area),
    );
    x += width;
    for (label, hit) in buttons {
        let width = label.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
        if rect.width < width {
            break;
        }
        frame.render_widget(Paragraph::new(label).style(theme::selected()), rect);
        board.hits.push((rect, hit));
        x += width + 1;
    }
}

fn yes_no() -> Vec<(String, Hit)> {
    vec![
        (" y Yes ".into(), Hit::Confirm),
        (" n Cancel ".into(), Hit::Cancel),
    ]
}

fn total_size(sessions: &[Session]) -> String {
    sessions::trash::format_size(sessions.iter().map(|s| s.size).sum())
}

/// The door, for the selection: a request to answer, or access to take back.
fn door_prompt(board: &Board) -> Option<(String, Vec<(String, Hit)>)> {
    let (name, standing) = if let Some(request) = board.selected_knock() {
        let folder = std::path::Path::new(&request.cwd).file_name().map_or_else(
            || request.pane.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        (folder, Standing::Asking(request.clone()))
    } else {
        let lane = board.selected_lane().filter(|lane| lane.live.is_some())?;
        (lane.desk_name(), board.standing(lane))
    };
    match standing {
        Standing::Asking(request) => Some((
            format!(" {DOOR} {name} wants: {} ", request.command),
            vec![
                (" y Let in ".into(), Hit::Key('y')),
                (" x Refuse ".into(), Hit::Key('x')),
            ],
        )),
        _ => None,
    }
}

fn draw_footer(board: &mut Board, frame: &mut Frame, area: Rect) {
    let warn = color(Status::Blocked).bold();
    match board.pending.clone() {
        Some(Pending::Close {
            name,
            outside,
            session,
            ..
        }) => {
            let prompt = match outside {
                Some(terminal) => format!(" End {name}, in {terminal} outside herdr? "),
                None => format!(" End {name} and close its pane? "),
            };
            let mut buttons = vec![(" y End ".to_owned(), Hit::Confirm)];
            if let Some(session) = session {
                buttons.push((
                    format!(
                        " t End and delete its transcript ({}) ",
                        sessions::trash::format_size(session.size)
                    ),
                    Hit::ConfirmWithSession,
                ));
            }
            buttons.push((" n Cancel ".to_owned(), Hit::Cancel));
            return draw_prompt(board, frame, area, &prompt, warn, buttons);
        }
        Some(Pending::Trash(session)) => {
            let prompt = format!(
                " Move this {} session ({}) to the Trash? ",
                session.agent(),
                sessions::trash::format_size(session.size)
            );
            return draw_prompt(board, frame, area, &prompt, warn, yes_no());
        }
        Some(Pending::Choose) => {
            let buttons = CLEANUP_DAYS
                .iter()
                .enumerate()
                .map(|(index, &days)| {
                    let found = board.cleanup_candidates(days);
                    let key = char::from(b'1' + index as u8);
                    (
                        format!(
                            " {key} {days} days: {}, {} ",
                            found.len(),
                            total_size(&found)
                        ),
                        Hit::Key(key),
                    )
                })
                .chain([(" Esc Cancel ".to_owned(), Hit::Cancel)])
                .collect();
            return draw_prompt(
                board,
                frame,
                area,
                " Clean up sessions older than ",
                warn,
                buttons,
            );
        }
        Some(Pending::Cleanup { days, sessions }) => {
            let prompt = format!(
                " Move {} older than {days} days ({}) to the Trash? Open panes keep theirs. ",
                sessions::plural(sessions.len()),
                total_size(&sessions)
            );
            return draw_prompt(board, frame, area, &prompt, warn, yes_no());
        }
        Some(Pending::Talk(talk)) => {
            let prompt = if talk.choosing {
                format!(
                    " answer {}: press its option (1-9, y, n, ⏎, ↑ ↓) · esc back",
                    talk.name
                )
            } else {
                // A long message shows its end, where you are typing.
                let head = format!(" message {}: ", talk.name);
                let tail = "▏  ⏎ send · esc cancel";
                let room = (area.width as usize)
                    .saturating_sub(head.chars().count() + tail.chars().count());
                let typed: Vec<char> = talk.text.chars().collect();
                let shown: String = typed[typed.len().saturating_sub(room)..].iter().collect();
                format!("{head}{shown}{tail}")
            };
            frame.render_widget(
                Paragraph::new(prompt).style(Style::new().fg(ACCENT).bold()),
                area,
            );
            return;
        }
        Some(Pending::Load(path)) => {
            let prompt = format!(" Building file to load: {path}▏  ⏎ load · esc cancel");
            frame.render_widget(
                Paragraph::new(prompt).style(Style::new().fg(ACCENT).bold()),
                area,
            );
            return;
        }
        None => {}
    }
    if let Some(message) = board.notice.clone().or_else(|| board.feed.error.clone()) {
        frame.render_widget(Paragraph::new(format!(" {message}")).style(warn), area);
        return;
    }
    if let Some((prompt, buttons)) = door_prompt(board) {
        let style = Style::new().fg(theme::WARN).bold();
        return draw_prompt(board, frame, area, &prompt, style, buttons);
    }
    let key = Style::new().fg(ACCENT).bold();
    let text = Style::new().fg(MUTED);
    if !board.show_keys {
        return draw_essentials(board, frame, area);
    }
    let mut x = area.x + 1;
    let outside = board
        .selected_lane()
        .is_some_and(|lane| lane.outside.is_some());
    let ends = board
        .selected_lane()
        .is_some_and(|lane| board.can_end(lane));
    let buttons: Vec<(&str, Hit)> = if outside {
        ends.then_some(("d End", Hit::Key('d')))
            .into_iter()
            .collect()
    } else if board.selected_agent().is_some() {
        vec![
            ("⏎ Inspect", Hit::Open),
            ("p Pause", Hit::Key('p')),
            ("r Resume", Hit::Key('r')),
            ("d End", Hit::Key('d')),
        ]
    } else if board.selected_past().is_some() {
        vec![("d Move to Trash", Hit::Key('d'))]
    } else {
        Vec::new()
    };
    let history = match board.sessions {
        SessionsView::Hidden => "h transcripts",
        SessionsView::Recent => "h all sessions",
        SessionsView::All => "h hide transcripts",
    };
    for (label, hit) in buttons.into_iter().chain([
        ("n New", Hit::Key('n')),
        ("z Floor", Hit::Key('z')),
        ("X Clean up", Hit::Key('X')),
        (history, Hit::Key('h')),
    ]) {
        let width = label.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
        if rect.width < width {
            break;
        }
        let (k, rest) = label.split_once(' ').unwrap_or((label, ""));
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(k.to_owned(), key),
                Span::styled(format!(" {rest}"), Style::new()),
            ])),
            rect,
        );
        board.hits.push((rect, hit));
        x += width + 3;
    }
    let available = area.right().saturating_sub(x);
    let hints = [
        "arrows move · j k list · Shift+arrows walk · < > stairs · [ ] lift · tab waiting · ! needs you · y/x door · L load · c closed · D server room · ? less ",
        "arrows move · j k list · Shift+arrows walk · < > stairs · [ ] lift ",
        "arrows move · j k list · Shift+arrows walk ",
        "arrows move · j k list ",
    ];
    if let Some(hint) = hints
        .into_iter()
        .find(|hint| hint.len() <= available as usize)
    {
        frame.render_widget(
            Paragraph::new(hint).style(text).right_aligned(),
            Rect::new(x, area.y, available, 1),
        );
    }
}

/// The footer most of the time: the few keys that run the office.
fn draw_essentials(board: &mut Board, frame: &mut Frame, area: Rect) {
    let key = Style::new().fg(ACCENT).bold();
    let text = Style::new().fg(MUTED);
    let mut x = area.x + 1;
    let outside = board
        .selected_lane()
        .is_some_and(|lane| lane.outside.is_some());
    // Enter and `d` say what they do to the selection.
    let open = match &board.selected {
        Some(Selected::Floor(floor)) if board.zoom == Some(*floor) => Some("⏎ whole building"),
        Some(Selected::Floor(_)) => Some("⏎ open floor"),
        Some(Selected::ServerRoom) => Some("⏎ server room"),
        Some(Selected::Machine(id)) if board.remotes.contains_key(id) => Some("⏎ ssh terminal"),
        // Nothing here can go to it or message it.
        _ if outside => None,
        // A remote desk's terminal opens in a tab of its own, over ssh.
        _ if board
            .selected_lane()
            .is_some_and(|lane| lane.session.starts_with(MACHINE)) =>
        {
            Some("⏎ open in a new tab")
        }
        _ if board.selected_agent().is_some() => Some("⏎ inspect"),
        _ => None,
    };
    let remove = if board
        .selected_lane()
        .is_some_and(|lane| board.can_end(lane))
    {
        Some(("d end", Hit::Key('d')))
    } else if board.selected_past().is_some() {
        Some(("d delete", Hit::Key('d')))
    } else {
        None
    };
    // A local session can be answered from here; one that waits says so.
    let message = board
        .selected_lane()
        .filter(|lane| !lane.session.starts_with(MACHINE) && lane.live.is_some() && !outside)
        .map(|lane| {
            let label = if lane.live.is_some_and(Status::waiting) {
                "m answer"
            } else {
                "m message"
            };
            (label, Hit::Key('m'))
        });
    let essentials = open
        .map(|label| (label, Hit::Open))
        .into_iter()
        .chain(message)
        // Under the server room `n` is a terminal on that machine. At the
        // lift there Enter already says so.
        .chain(match board.selected_level() {
            crate::office::Level::Machine(_) if open == Some("⏎ ssh terminal") => None,
            crate::office::Level::Machine(_) if board.on_saved_machine() => {
                Some(("n ssh terminal", Hit::Key('n')))
            }
            // A host that isn't saved has nothing for `n` to open.
            crate::office::Level::Machine(_) => None,
            _ => Some(("n new session", Hit::Key('n'))),
        })
        .chain([
            ("tab next waiting", Hit::Key('w')),
            (
                if board.show_list {
                    "l hide list"
                } else {
                    "l list"
                },
                Hit::Key('l'),
            ),
        ])
        .chain(remove)
        .chain([("? keys", Hit::Key('?')), ("h history", Hit::Key('h'))]);
    for (label, hit) in essentials {
        let width = label.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
        if rect.width < width {
            break;
        }
        let (k, rest) = label.split_once(' ').unwrap_or((label, ""));
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(k.to_owned(), key),
                Span::styled(format!(" {rest}"), text),
            ])),
            rect,
        );
        board.hits.push((rect, hit));
        x += width + 3;
    }
    let close = if board.home { "q back " } else { "q close " };
    let width = close.chars().count() as u16;
    if area.right().saturating_sub(x) > width {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("q", key),
                Span::styled(&close[1..], text),
            ])),
            Rect::new(area.right() - width, area.y, width, 1),
        );
    }
    if !board.recording && area.width > 60 {
        // Said once, quietly: history needs the hook's journal.
        let note = "not recording ";
        let width = note.chars().count() as u16;
        let at = area.right().saturating_sub(width + 9);
        if at > x {
            frame.render_widget(
                Paragraph::new(note).style(text),
                Rect::new(at, area.y, width, 1),
            );
        }
    }
}
