//! Draws the tray's card over the top right of the office. Reads the board,
//! writes nothing but click targets.
//!
//! ```text
//! ╭ Needs you · 1 of 3 ─────────────────────────────────── esc ✕ ╮
//! │ ◌ storefront                                     waiting 41s │
//! │   claude · Work                                              │
//! │                                                              │
//! │ Bash command                                                 │
//! │ pnpm db:migrate                                              │
//! │ Do you want to proceed?                                      │
//! │                                                              │
//! │  1  Yes                                                      │
//! │  2  Yes, and don't ask again for pnpm commands               │
//! │  3  No, and tell Claude what to do differently (esc)         │
//! │                                                              │
//! │ Other keys   Open terminal   Later   Next ›                  │
//! ╰──────────────────────────────────────────────────────────────╯
//! ```

use super::tray::{Act, Ask, Choice, Item, read};
use super::view::{DOOR, STRIP_ROWS, wrap};
use super::{Board, Hit, fit, model};
use crate::sessions;
use crate::theme;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Clear, Paragraph};

/// The card is never wider than this, so its lines stay short enough to read.
const WIDTH: u16 = 66;
/// The card says this much of a question or a reply. The rest is a click
/// away in the session's terminal.
const BODY_ROWS: usize = 12;
/// Below this the card would say too little to decide on.
const MIN_WIDTH: u16 = 38;
const MIN_ROWS: u16 = 11;
const CLOSE: &str = " esc ✕ ";

/// One row of the card under its heading.
enum Row {
    Text(Line<'static>),
    /// Buttons side by side: the first is the one most often wanted.
    Buttons(Vec<(String, Act)>),
    /// A numbered answer, a row to itself.
    Pick(Choice),
    /// Quieter things to do, as words.
    Links(Vec<(&'static str, Act)>),
}

/// A path cut to fit from the front: its last folders say where.
fn tail(path: &str, width: usize) -> String {
    let count = path.chars().count();
    if count <= width {
        return path.to_owned();
    }
    let kept: String = path.chars().skip(count + 1 - width.max(1)).collect();
    format!("…{kept}")
}

fn muted(text: impl Into<String>) -> Line<'static> {
    Line::styled(text.into(), Style::new().fg(theme::SUBDUED))
}

/// What the card says about the item, then what can be done about it.
fn rows(board: &Board, item: &Item, inner: usize) -> (Vec<Line<'static>>, Vec<Row>) {
    // A blank line between paragraphs stays, once.
    let wrapped = |lines: &[String]| -> Vec<Line<'static>> {
        let mut out: Vec<String> = Vec::new();
        for line in lines {
            if line.trim().is_empty() {
                if out.last().is_some_and(|last| !last.is_empty()) {
                    out.push(String::new());
                }
            } else {
                out.extend(wrap(line, inner));
            }
        }
        while out.last().is_some_and(String::is_empty) {
            out.pop();
        }
        out.into_iter().map(Line::raw).collect()
    };
    let open = if item.local {
        "Open terminal"
    } else {
        "Open in a new tab"
    };
    let mut links: Vec<(&'static str, Act)> = Vec::new();
    let (body, mut actions) = match &item.ask {
        Ask::Door {
            command, folder, ..
        } => {
            let minutes = board.building.server_room.grant_minutes;
            let let_in = if minutes == 0 {
                " Let in until it ends ".to_owned()
            } else {
                format!(" Let in for {minutes} min ")
            };
            let mut body = vec![muted("Wants the server room, to run:")];
            body.extend(
                wrap(command, inner.saturating_sub(2))
                    .into_iter()
                    .map(|line| Line::styled(format!("  {line}"), Style::new().bold())),
            );
            if !folder.is_empty() {
                body.push(muted(format!(
                    "in {}",
                    tail(&sessions::tilde(folder), inner.saturating_sub(3))
                )));
            }
            if item.target.is_some() {
                links.push((open, Act::Open));
            }
            (
                body,
                vec![Row::Buttons(vec![
                    (let_in, Act::LetIn),
                    (" Refuse ".into(), Act::Refuse),
                ])],
            )
        }
        Ask::Choice if item.outside.is_some() => (
            vec![
                Line::raw(format!(
                    "It asks you something in {}, outside herdr.",
                    item.outside.as_deref().unwrap_or_default()
                )),
                muted("Answer it there."),
            ],
            Vec::new(),
        ),
        Ask::Choice if !item.local => (
            vec![
                Line::raw("It shows a question on its own machine."),
                muted("Answer it in its terminal."),
            ],
            vec![Row::Buttons(vec![(format!(" {open} "), Act::Open)])],
        ),
        Ask::Choice => match board.tray.question() {
            None => (
                vec![muted("Reading its screen…")],
                vec![Row::Buttons(vec![(format!(" {open} "), Act::Open)])],
            ),
            Some(lines) => {
                let (question, choices) = read(lines);
                let actions = if let Some(label) = board.tray.sent() {
                    vec![
                        Row::Text(Line::raw(format!(
                            "Sent “{}”.",
                            fit(label, inner.saturating_sub(8)).trim_end()
                        ))),
                        Row::Text(muted("Waiting for it to carry on…")),
                    ]
                } else if choices.is_empty() {
                    // No menu to make buttons of: the keys go to it as typed.
                    vec![Row::Buttons(vec![
                        (" Answer with keys ".into(), Act::Keys),
                        (format!(" {open} "), Act::Open),
                    ])]
                } else {
                    links.push(("Other keys", Act::Keys));
                    links.push((open, Act::Open));
                    choices.into_iter().map(Row::Pick).collect()
                };
                (wrapped(&question), actions)
            }
        },
        Ask::Report(lines) => {
            let body = if lines.is_empty() {
                vec![muted(if item.local {
                    "It finished. No reply on record to show."
                } else {
                    "It finished on its own machine."
                })]
            } else {
                wrapped(lines)
            };
            let buttons = if item.local {
                vec![
                    (" Reply ".to_owned(), Act::Reply),
                    (format!(" {open} "), Act::Open),
                ]
            } else {
                vec![(format!(" {open} "), Act::Open)]
            };
            (body, vec![Row::Buttons(buttons)])
        }
    };
    links.push(("Later", Act::Later));
    if board.tray.position().1 > 1 {
        links.push(("Next ›", Act::Next));
    }
    actions.push(Row::Text(Line::default()));
    actions.push(Row::Links(links));
    (body, actions)
}

/// The item's name and how long it has waited, then where it is.
fn heading(item: &Item, inner: usize) -> Vec<Line<'static>> {
    let (glyph, color, word) = match item.ask {
        Ask::Door { .. } => (DOOR, theme::WARN, "at the door"),
        Ask::Choice => ("◌", theme::WAITING, "waiting"),
        Ask::Report(_) => ("✓", theme::DONE, "done"),
    };
    let right = format!("{word} {}", model::format_short(item.waited));
    let room = inner.saturating_sub(right.chars().count() + 3);
    let name = fit(&item.name, room);
    let name = name.trim_end();
    let gap = inner.saturating_sub(name.chars().count() + 2 + right.chars().count());
    vec![
        Line::from(vec![
            Span::styled(format!("{glyph} "), Style::new().fg(color).bold()),
            Span::styled(name.to_owned(), Style::new().fg(color).bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, Style::new().fg(theme::SUBDUED)),
        ]),
        muted(format!("  {}", fit(&item.place, inner.saturating_sub(2)))),
    ]
}

pub fn draw(board: &mut Board, frame: &mut Frame, area: Rect) {
    board.tray.rect = None;
    if !board.tray.open || board.pending.is_some() {
        return;
    }
    let Some(item) = board.tray.shown().cloned() else {
        return;
    };
    let width = area.width.saturating_sub(4).min(WIDTH);
    let most = area.height.saturating_sub(STRIP_ROWS + 2);
    if width < MIN_WIDTH || most < MIN_ROWS {
        return;
    }
    let inner = width as usize - 4;
    let head = heading(&item, inner);
    let (mut body, mut actions) = rows(board, &item, inner);
    // Every answer gets its row or none does: half a menu, or one without
    // the row that puts it off, is worse than a line that says where the
    // menu is.
    let answers = actions
        .iter()
        .filter(|row| matches!(row, Row::Pick(_)))
        .count();
    if head.len() + 2 + actions.len() + 2 + 1 > most as usize && answers > 0 {
        actions.retain(|row| !matches!(row, Row::Pick(_)));
        actions.insert(
            0,
            Row::Text(muted(format!(
                "{answers} answers, too many for this pane. Use Other keys."
            ))),
        );
    }
    // The heading and the buttons keep their rows. What the session said
    // gets the rest, and its newest lines are the ones that count.
    let fixed = head.len() + 1 + 1 + actions.len() + 2;
    let room = (most as usize).saturating_sub(fixed).clamp(1, BODY_ROWS);
    if body.len() > room {
        let from = body.len() - room;
        body = body.split_off(from);
    }
    let height = (fixed + body.len()) as u16;
    let rect = Rect::new(area.right() - width - 1, area.y + 1, width, height).intersection(area);
    let (at, of) = board.tray.position();
    let title = if of > 1 {
        format!(" Needs you · {at} of {of} ")
    } else {
        " Needs you ".to_owned()
    };
    let frame_style = Style::new().fg(theme::WAITING);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Block::bordered()
            .title(title)
            .title_top(Line::styled(CLOSE, frame_style).right_aligned())
            .border_style(frame_style)
            .title_style(frame_style.bold()),
        rect,
    );
    board.tray.rect = Some(rect);
    let close_width = CLOSE.chars().count() as u16;
    board.hits.push((
        Rect::new(rect.right() - close_width - 1, rect.y, close_width, 1),
        Hit::Tray(Act::Close),
    ));
    let content = Rect::new(rect.x + 2, rect.y + 1, inner as u16, rect.height - 2);
    let mut text = head;
    text.push(Line::default());
    text.extend(body);
    let below = content.y + text.len() as u16 + 1;
    frame.render_widget(Paragraph::new(text), content);
    for (y, row) in (below..).zip(actions) {
        if y >= content.bottom() {
            break;
        }
        let line = Rect::new(content.x, y, content.width, 1);
        match row {
            Row::Text(text) => frame.render_widget(Paragraph::new(text), line),
            Row::Buttons(buttons) => {
                let mut x = line.x;
                for (index, (label, act)) in buttons.into_iter().enumerate() {
                    let width = label.chars().count() as u16;
                    let spot = Rect::new(x, y, width, 1).intersection(line);
                    if spot.width < width {
                        break;
                    }
                    // The first button is the filled one.
                    let style = if index == 0 {
                        Style::new()
                            .fg(theme::WAITING)
                            .add_modifier(Modifier::REVERSED | Modifier::BOLD)
                    } else {
                        theme::selected()
                    };
                    frame.render_widget(Paragraph::new(label).style(style), spot);
                    board.hits.push((spot, Hit::Tray(act)));
                    x += width + 2;
                }
            }
            Row::Pick(choice) => {
                let chip = format!(" {} ", choice.key);
                let chip_width = chip.chars().count();
                let label = fit(&choice.label, inner.saturating_sub(chip_width + 1));
                let label = label.trim_end().to_owned();
                let left = inner.saturating_sub(chip_width + 1 + label.chars().count() + 3);
                let mut spans = vec![
                    Span::styled(chip, theme::selected()),
                    Span::styled(format!(" {label}"), Style::new().bold()),
                ];
                // What the answer adds, when the row has room for some of it.
                if !choice.more.is_empty() && left >= 12 {
                    spans.push(Span::styled(
                        format!("   {}", fit(&choice.more, left).trim_end()),
                        Style::new().fg(theme::SUBDUED),
                    ));
                }
                frame.render_widget(Paragraph::new(Line::from(spans)), line);
                // The whole row is the button, so it is easy to hit.
                board.hits.push((line, Hit::Tray(Act::Pick(choice))));
            }
            Row::Links(links) => {
                let mut x = line.x;
                for (label, act) in links {
                    let width = label.chars().count() as u16;
                    let spot = Rect::new(x, y, width, 1).intersection(line);
                    if spot.width < width {
                        break;
                    }
                    frame.render_widget(
                        Paragraph::new(label).style(Style::new().fg(theme::ACCENT).underlined()),
                        spot,
                    );
                    board.hits.push((spot, Hit::Tray(act)));
                    x += width + 3;
                }
            }
        }
    }
}
