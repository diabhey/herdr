//! Draws the Agents screen. Reads the board, writes nothing but click targets.
//!
//! ```text
//!  3 agents   ◌ 1 waiting on you   sync ▂▄▆█
//!
//! ▸ ◌ Herd notification sound                                      waiting 41s
//!   ∿ Fix copilot detection                                        thinking 3m
//!   ─ Docs review                                                   resting 2h
//!
//!  ⏎ jump   n next waiting   ? keys                                     q close
//! ```
//!
//! `h` adds past sessions under the agents and the selected one's transcript
//! on the right.

use super::{
    clean_title, fit, model, Board, Entry, Hit, Lane, Pending, Selected, SessionsView,
    CLEANUP_DAYS, MACHINE,
};
use crate::sessions::{self, Session};
use crate::theme;
use model::Status;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Paragraph};

const ACCENT: Color = theme::ACCENT;
const MUTED: Color = theme::SUBDUED;
/// The agent list stops growing past this, so a title and its state stay
/// close enough to read as one line on a wide screen.
const LIST_MAX: u16 = 88;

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
    if board.entries().is_empty() {
        draw_empty(board, frame, body);
    } else if board.sessions == SessionsView::Hidden {
        let width = body.width.min(LIST_MAX);
        draw_list(board, frame, Rect { width, ..body });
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
        Status::Working => Color::Green,
        Status::Blocked => Color::Red,
        Status::Done => Color::Blue,
        Status::Idle | Status::Unknown => MUTED,
    })
}

/// A working agent is a live waveform, a blocked one an open thought bubble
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
        Status::Working => "thinking",
        Status::Blocked => "waiting",
        Status::Done => "done",
        Status::Idle => "resting",
        Status::Unknown => "unknown",
    }
}

/// Four rising bars, heartbyte's waveform, lit in proportion to `score`.
fn meter(label: &str, score: Option<f64>) -> Vec<Span<'static>> {
    const BARS: [&str; 4] = ["▂", "▄", "▆", "█"];
    let lit = score.map_or(0, |score| (score * 4.0).round() as usize);
    let tone = match score {
        Some(score) if score >= 0.75 => ACCENT,
        Some(score) if score >= 0.5 => theme::WARN,
        Some(_) => theme::DANGER,
        None => MUTED,
    };
    let mut spans = vec![Span::styled(format!("   {label} "), Style::new().fg(MUTED))];
    spans.extend(BARS.iter().enumerate().map(|(index, bar)| {
        let fg = if index < lit { tone } else { MUTED };
        Span::styled(*bar, Style::new().fg(fg))
    }));
    spans
}

fn draw_header(board: &mut Board, frame: &mut Frame, area: Rect) {
    let live = board.lanes.iter().filter(|l| l.live.is_some()).count();
    let waiting = board
        .lanes
        .iter()
        .filter(|l| l.live.is_some_and(Status::waiting))
        .count();
    let mut spans = vec![Span::styled(
        format!(" {live} agent{}", if live == 1 { "" } else { "s" }),
        Style::new().bold(),
    )];
    if waiting > 0 {
        spans.push(Span::styled(
            format!("   {} {waiting} waiting on you", glyph(Status::Blocked)),
            color(Status::Blocked).bold(),
        ));
    }
    if board.sync.is_some() {
        spans.extend(meter("sync", board.sync));
    }
    match board.energy {
        // Lit bars are what is left of the day's budget.
        Some((used, Some(budget))) => {
            let left = 1.0 - used as f64 / budget as f64;
            spans.extend(meter("energy", Some(left.max(0.0))));
        }
        Some((used, None)) if used > 0 => spans.push(Span::styled(
            format!(
                "   {} tokens today",
                crate::sessions::usage::format_tokens(used)
            ),
            Style::new().fg(MUTED),
        )),
        _ => {}
    }
    if board.streak >= 2 {
        spans.push(Span::styled(
            format!("   {} days in sync", board.streak),
            Style::new().fg(MUTED),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Rows each entry takes. One each, so the list reads at a glance.
fn height(_entry: &Entry) -> usize {
    1
}

fn draw_list(board: &mut Board, frame: &mut Frame, area: Rect) {
    let entries = board.entries();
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
    // Keep the selection in view, with its section title when it opens one.
    let mut top = 0usize;
    let mut offsets = Vec::with_capacity(entries.len());
    for entry in &entries {
        offsets.push(top);
        top += height(entry);
    }
    let selected_at = entries
        .iter()
        .position(|entry| board.selected.as_ref() == board.selection_of(entry).as_ref())
        .unwrap_or(0);
    let start = offsets[selected_at];
    let end = start + height(&entries[selected_at]);
    if start < board.scroll {
        let lead =
            usize::from(selected_at > 0 && matches!(entries[selected_at - 1], Entry::Section(_)));
        board.scroll = start - lead.min(start);
    } else if end > board.scroll + rows {
        board.scroll = end - rows;
    }
    let mut y = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        let line_top = offsets[index];
        if line_top + height(entry) <= board.scroll {
            continue;
        }
        if line_top >= board.scroll + rows {
            break;
        }
        y = line_top - board.scroll;
        let rect = Rect::new(area.x, area.y + y as u16, area.width, height(entry) as u16)
            .intersection(area);
        match entry {
            Entry::Section(label) => {
                let rule =
                    "─".repeat((area.width as usize).saturating_sub(label.chars().count() + 5));
                frame.render_widget(
                    Paragraph::new(format!(" ── {label} {rule}")).style(Style::new().fg(MUTED)),
                    rect,
                );
            }
            Entry::Lane(lane) => {
                let lane = board.lanes[*lane].clone();
                let selected = board.selected == Some(Selected::Lane(lane.id.clone()));
                let same = seen.get(&row_text(board, &lane)).is_some_and(|n| *n > 1);
                draw_lane(board, frame, rect, &lane, selected, same);
                board
                    .hits
                    .push((rect, Hit::Pick(Selected::Lane(lane.id.clone()))));
            }
            Entry::Past(index) => {
                let session = board.catalog[*index].clone();
                let selected = board.selected == Some(Selected::Past(session.path.clone()));
                draw_past(board, frame, rect, &session, selected);
                board
                    .hits
                    .push((rect, Hit::Pick(Selected::Past(session.path.clone()))));
            }
        }
    }
    let _ = y;
}

fn marker(selected: bool) -> Span<'static> {
    Span::styled(
        if selected { "▸ " } else { "  " },
        Style::new().fg(ACCENT).bold(),
    )
}

/// `title` on the left, `right` flush right, in `width` columns.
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

/// A row's name and, dimmed after it, what the agent is on. The name is the
/// tab's when the tab has one; otherwise the latest prompt leads.
fn row_text(board: &Board, lane: &Lane) -> (String, Option<String>) {
    let session = board.session_for(lane);
    let doing = session
        .and_then(|s| s.last_prompt.clone())
        .or_else(|| session.and_then(|s| board.trace_title(s)))
        .or_else(|| {
            lane.title
                .as_deref()
                .map(clean_title)
                .filter(|t| !t.is_empty())
        })
        .unwrap_or_else(|| lane.name.clone());
    match &lane.tab {
        Some(tab) => (tab.clone(), Some(doing).filter(|doing| doing != tab)),
        None => (doing, None),
    }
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
    let first = split_line(
        vec![
            marker(selected),
            Span::styled(format!("{} ", glyph(status)), color(status)),
            Span::styled(title, title_style),
        ]
        .into_iter()
        .chain(doing.map(|doing| Span::styled(format!("  {doing}"), Style::new().fg(MUTED))))
        .collect(),
        vec![Span::styled(state, state_style)],
        width,
    );
    frame.render_widget(Paragraph::new(first), rect);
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
    let age = model::format_short((board.now - session.modified).max(0));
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
        return "Select an agent or a recent session to read it here.".into();
    };
    if let Some(machine) = lane.session.strip_prefix(MACHINE) {
        return format!(
            "Transcripts stay on {}. Install argus there to read them.",
            board.machine_label(machine)
        );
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

/// A warning prompt on the left, then its buttons.
fn draw_prompt(
    board: &mut Board,
    frame: &mut Frame,
    area: Rect,
    prompt: &str,
    buttons: Vec<(String, Hit)>,
) {
    let warn = color(Status::Blocked).bold();
    let mut x = area.x;
    let width = prompt.chars().count() as u16;
    frame.render_widget(
        Paragraph::new(prompt.to_owned()).style(warn),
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

fn draw_footer(board: &mut Board, frame: &mut Frame, area: Rect) {
    let warn = color(Status::Blocked).bold();
    match board.pending.clone() {
        Some(Pending::Close { session, .. }) => {
            let name = board
                .selected_lane()
                .map_or_else(|| "the agent".into(), |lane| lane.name.clone());
            let prompt = format!(" End {name} and close its pane? ");
            let mut buttons = vec![(" y End ".to_owned(), Hit::Confirm)];
            if let Some(session) = session {
                buttons.push((
                    format!(
                        " t End and delete its session ({}) ",
                        sessions::trash::format_size(session.size)
                    ),
                    Hit::ConfirmWithSession,
                ));
            }
            buttons.push((" n Cancel ".to_owned(), Hit::Cancel));
            return draw_prompt(board, frame, area, &prompt, buttons);
        }
        Some(Pending::Trash(session)) => {
            let prompt = format!(
                " Move this {} session ({}) to the Trash? ",
                session.agent(),
                sessions::trash::format_size(session.size)
            );
            return draw_prompt(board, frame, area, &prompt, yes_no());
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
                buttons,
            );
        }
        Some(Pending::Cleanup { days, sessions }) => {
            let prompt = format!(
                " Move {} older than {days} days ({}) to the Trash? Open panes keep theirs. ",
                sessions::plural(sessions.len()),
                total_size(&sessions)
            );
            return draw_prompt(board, frame, area, &prompt, yes_no());
        }
        None => {}
    }
    if let Some(message) = board.notice.clone().or_else(|| board.feed.error.clone()) {
        frame.render_widget(Paragraph::new(format!(" {message}")).style(warn), area);
        return;
    }
    let key = Style::new().fg(ACCENT).bold();
    let text = Style::new().fg(MUTED);
    if !board.show_keys {
        return draw_essentials(board, frame, area);
    }
    let mut x = area.x + 1;
    let buttons: Vec<(&str, Hit)> = if board.selected_agent().is_some() {
        vec![
            ("⏎ Jump", Hit::Open),
            ("p Pause", Hit::Key('p')),
            ("r Resume", Hit::Key('r')),
            ("d Close", Hit::Key('d')),
        ]
    } else if board.selected_past().is_some() {
        vec![("d Move to Trash", Hit::Key('d'))]
    } else {
        Vec::new()
    };
    let history = match board.sessions {
        SessionsView::Hidden => "h sessions",
        SessionsView::Recent => "h all sessions",
        SessionsView::All => "h hide sessions",
    };
    for (label, hit) in buttons
        .into_iter()
        .chain([("X Clean up", Hit::Key('X')), (history, Hit::Key('h'))])
    {
        let width = label.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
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
    let hints = "j/k select · J/K scroll · c closed · +/- window · D docker · ? less ";
    let width = hints.chars().count() as u16;
    if area.right().saturating_sub(x) > width {
        frame.render_widget(
            Paragraph::new(hints).style(text),
            Rect::new(area.right() - width, area.y, width, 1),
        );
    }
}

/// The footer most of the time: three keys and a way to the rest.
fn draw_essentials(board: &mut Board, frame: &mut Frame, area: Rect) {
    let key = Style::new().fg(ACCENT).bold();
    let text = Style::new().fg(MUTED);
    let mut x = area.x + 1;
    // `d` says what it does to the selection: end a live agent, or delete a
    // past session. Closed panes have nothing to remove.
    let remove = if board.selected_agent().is_some() {
        Some(("d end", Hit::Key('d')))
    } else if board.selected_past().is_some() {
        Some(("d delete", Hit::Key('d')))
    } else {
        None
    };
    let essentials = [("⏎ jump", Hit::Open), ("n next waiting", Hit::Key('n'))]
        .into_iter()
        .chain(remove)
        .chain([("? keys", Hit::Key('?'))]);
    for (label, hit) in essentials {
        let width = label.chars().count() as u16;
        let rect = Rect::new(x, area.y, width, 1).intersection(area);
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
    let close = "q close ";
    let width = close.chars().count() as u16;
    if area.right().saturating_sub(x) > width {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("q", key),
                Span::styled(" close ", text),
            ])),
            Rect::new(area.right() - width, area.y, width, 1),
        );
    }
}

fn draw_empty(board: &Board, frame: &mut Frame, area: Rect) {
    let mut lines = vec![
        Line::from(""),
        Line::styled("No agents running.", Style::new().bold()),
        Line::styled(
            "Start Claude, Codex or Cursor in any pane. Recent sessions show here once they write a transcript.",
            Style::new().fg(MUTED),
        ),
    ];
    if !board.recording {
        lines.push(Line::styled(
            "Recording is off: HERDR_PLUGIN_STATE_DIR is unset, so only live state shows.",
            color(Status::Blocked),
        ));
    }
    frame.render_widget(Paragraph::new(lines).centered(), area);
}
