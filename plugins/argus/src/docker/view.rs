use super::diagram::{self, Card, Direction, Wire};
use super::engine::display_text;
use super::logs::highlight;
use super::netmap::{EXTERNAL, Endpoint, HOST, Link, Node};
use super::resources::{Item, Kind};
use super::{App, Detail, MapScope, Modal, Resource};
use crate::navigation::{Hits, Target, row};
use crate::{host::format_bytes, theme};
use crossterm::event::KeyCode;
use ratatui::prelude::*;
use ratatui::widgets::*;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect, hits: &mut Hits) {
    if area.is_empty() {
        return;
    }
    let area = area.inner(Margin {
        horizontal: u16::from(area.width >= 42),
        vertical: 0,
    });
    let [body, footer] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    let [sidebar, _, right] = Layout::horizontal([
        Constraint::Length((body.width / 3).clamp(13, 42).min(body.width / 2)),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(body);
    draw_sidebar(frame, app, sidebar, hits);
    let mut views = vec![('m', "Live map", "Map"), ('b', "Overview", "Info")];
    if matches!(app.resource, Resource::Containers | Resource::Compose) {
        views.extend([
            ('g', "Logs", "Logs"),
            ('s', "Stats", "Stats"),
            ('t', "Top", "Top"),
        ]);
    }
    if app.resource == Resource::Containers {
        views.push(('E', "Env", "Env"));
    }
    views.push(('i', "Config", "Cfg"));
    let compact = right.width < 52;
    let active = if app.map_scope.is_some() {
        'm'
    } else {
        match app.detail {
            Detail::Overview => 'b',
            Detail::Logs => 'g',
            Detail::Stats => 's',
            Detail::Top => 't',
            Detail::Env => 'E',
            Detail::Inspect => 'i',
        }
    };
    let mut buttons = row(right, 0);
    let mut lines = 1;
    for (view, full, short) in views {
        let label = format!(" {} ", if compact { short } else { full });
        if buttons.width < label.len() as u16 && buttons.x > right.x {
            buttons = row(right, lines);
            lines += 1;
        }
        let style = if active == view {
            theme::selected()
        } else {
            muted().bg(theme::WORK_PANEL)
        };
        hits.button(frame, &mut buttons, &label, style, Target::View(view));
    }

    let [_, detail, actions] = Layout::vertical([
        Constraint::Length(lines as u16),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(right);
    hits.add(detail, Target::Content);
    let mut actions = actions;
    // Actions and Run/Up/Pull/Create come first so they survive narrow panes;
    // map controls only take whatever width is left.
    if app.selected().is_some() {
        hits.button(
            frame,
            &mut actions,
            " Actions ",
            theme::selected(),
            Target::Key(KeyCode::Char('o')),
        );
    }
    let (label, key) = match app.resource {
        Resource::Containers => (" Run ", 'n'),
        Resource::Compose => (" Up ", 'n'),
        Resource::Images => (" Pull ", 'p'),
        Resource::Volumes | Resource::Networks => (" Create ", 'n'),
    };
    hits.button(
        frame,
        &mut actions,
        label,
        muted().bg(theme::WORK_PANEL),
        Target::Key(KeyCode::Char(key)),
    );
    if app.map_scope.is_some() {
        draw_map(frame, app, detail);
        for (label, key) in [
            (
                if app.map_details {
                    " Diagram "
                } else {
                    " Endpoints "
                },
                'v',
            ),
            (" All ", 'a'),
            (" ◀ ", 'h'),
            (" ▶ ", 'l'),
        ] {
            hits.button(
                frame,
                &mut actions,
                label,
                muted().bg(theme::WORK_PANEL),
                Target::Key(KeyCode::Char(key)),
            );
        }
    } else {
        if app.detail == Detail::Logs && app.selected().is_some() {
            let follow = if app.logs.follow {
                " Pause "
            } else {
                " Follow "
            };
            for (label, key) in [
                (follow, 'f'),
                (" - ", '-'),
                (" + ", '+'),
                (" Find ", 'F'),
                (" Time ", 'T'),
                (" Wrap ", 'w'),
                (" Save ", 'S'),
            ] {
                hits.button(
                    frame,
                    &mut actions,
                    label,
                    muted().bg(theme::WORK_PANEL),
                    Target::Key(KeyCode::Char(key)),
                );
            }
        }
        draw_detail(frame, app, detail);
    }
    let mut footer = footer;
    hits.button(
        frame,
        &mut footer,
        if app.category_focus {
            " Enter Browse "
        } else {
            " Esc Back "
        },
        muted(),
        Target::Key(if app.category_focus {
            KeyCode::Enter
        } else {
            KeyCode::Esc
        }),
    );
    hits.button(
        frame,
        &mut footer,
        " / Filter ",
        muted(),
        Target::Key(KeyCode::Char('/')),
    );
    for (label, key) in [(" b Bulk ", 'b'), (" X Prune ", 'X'), (" ? Help ", '?')] {
        hits.button(
            frame,
            &mut footer,
            label,
            muted(),
            Target::Key(KeyCode::Char(key)),
        );
    }
    if !matches!(app.modal, Modal::None) {
        hits.clear();
    }

    match &app.modal {
        Modal::None => {}
        Modal::Actions {
            items,
            keys,
            selected,
            target,
        } => {
            let panel = popup(area, 48, items.len() as u16 + 4);
            frame.render_widget(Clear, panel);
            let title = format!("Actions / {}", display_text(&target.name));
            let block = panel_block(&title, theme::ACCENT);
            let [list_area, hint] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)])
                .areas(block.inner(panel));
            frame.render_widget(block, panel);
            let list = List::new(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let style = if *selected == i {
                            accent().reversed()
                        } else {
                            Style::new().fg(theme::FG)
                        };
                        let key = keys[i].map(String::from).unwrap_or_default();
                        ListItem::new(format!(" {key:<2} {} ", app.action_label(*item)))
                            .style(style)
                    })
                    .collect::<Vec<_>>(),
            );
            frame.render_widget(list, list_area);
            for i in 0..items.len() {
                hits.add(row(list_area, i), Target::Action(i));
            }
            let mut hint = hint;
            hits.button(
                frame,
                &mut hint,
                " Esc Close ",
                muted(),
                Target::Key(KeyCode::Esc),
            );
        }
        Modal::Confirm(operation) => {
            let text = display_text(&operation.describe());
            let width = 72.min(area.width);
            let message = Paragraph::new(text).wrap(Wrap { trim: false });
            let height = message.line_count(width.saturating_sub(4)) as u16 + 3;
            let panel = popup(area, width, height.clamp(7, 16));
            frame.render_widget(Clear, panel);
            let block = panel_block("Confirm Docker action", theme::WARN);
            let inner = block.inner(panel);
            frame.render_widget(block, panel);
            let [message_area, mut buttons] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
            frame.render_widget(message, message_area);
            hits.button(
                frame,
                &mut buttons,
                " Confirm ",
                Style::new().fg(theme::WARN),
                Target::Key(KeyCode::Enter),
            );
            hits.button(
                frame,
                &mut buttons,
                " Cancel ",
                muted(),
                Target::Key(KeyCode::Esc),
            );
        }
        Modal::Menu {
            title,
            choices,
            selected,
        } => {
            let panel = popup(area, 76, choices.len() as u16 + 4);
            frame.render_widget(Clear, panel);
            let block = panel_block(title, theme::ACCENT);
            let [list_area, hint] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)])
                .areas(block.inner(panel));
            frame.render_widget(block, panel);
            for (index, choice) in choices.iter().enumerate() {
                let style = if *selected == index {
                    accent().reversed()
                } else {
                    Style::new().fg(theme::FG)
                };
                let usage = match (&app.disk_usage, choice.usage) {
                    (_, None) => String::new(),
                    (None, Some(_)) => "…".into(),
                    (Some(Ok(usage)), Some(kind)) => usage
                        .get(kind)
                        .map(|size| format!("frees up to {size}"))
                        .unwrap_or_default(),
                    (Some(Err(_)), Some(_)) => String::new(),
                };
                let target = row(list_area, index);
                frame.render_widget(
                    Paragraph::new(format!(" {:<2} {}", choice.key, choice.label)).style(style),
                    target,
                );
                frame.render_widget(
                    Paragraph::new(format!("{usage} "))
                        .style(if *selected == index { style } else { muted() })
                        .right_aligned(),
                    target,
                );
                hits.add(target, Target::Action(index));
            }
            let mut hint = hint;
            hits.button(
                frame,
                &mut hint,
                " Esc Close ",
                muted(),
                Target::Key(KeyCode::Esc),
            );
        }
        Modal::Help => {
            let panel = popup(area, 74, 30);
            frame.render_widget(Clear, panel);
            hits.add(panel, Target::Key(KeyCode::Esc));
            frame.render_widget(
                Paragraph::new(vec![
                    Line::raw("← / →        Switch resource type · pan the map"),
                    Line::raw("↑ / ↓        Browse sections or rows · Enter opens"),
                    Line::raw("/            Filter by name, image, or project"),
                    Line::raw("Enter        Available actions for the selection"),
                    Line::raw("g / s / t    Logs, stats graphs, or processes (top)"),
                    Line::raw("i / E        Config or environment"),
                    Line::raw("e            Open a shell in a running container or service"),
                    Line::raw("p / n        Pull an image or create a volume / network"),
                    Line::raw("m / M        Open the full map or scope to the selection"),
                    Line::raw("v            Toggle between the diagram and endpoints"),
                    Line::raw("1 / Esc      Back to the board (Esc once nothing is open)"),
                    Line::raw("q            Close argus"),
                    Line::raw("PgUp/PgDn    Scroll details · End follows the log tail"),
                    Line::raw("r            Refresh"),
                    Line::raw("b            Bulk actions on every listed row (filter first)"),
                    Line::raw("X            Prune unused containers, images, volumes, cache"),
                    Line::raw(""),
                    Line::styled("In logs", accent()),
                    Line::raw("f            Follow or pause"),
                    Line::raw("- / +        Read less or further back"),
                    Line::raw("F            Find: keep only matching lines"),
                    Line::raw("T / w        Timestamps, wrap"),
                    Line::raw("S            Save to the plugin state directory"),
                    Line::raw(""),
                    Line::styled(
                        "Custom commands: commands.toml in the plugin config directory.",
                        muted(),
                    ),
                    Line::styled(
                        "The map may start a temporary BusyBox helper on this engine.",
                        muted(),
                    ),
                    Line::styled("Click or press Esc to close.", muted()),
                ])
                .block(panel_block("Docker keys", theme::ACCENT))
                .wrap(Wrap { trim: false }),
                panel,
            );
        }
    }
}

fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect, hits: &mut Hits) {
    // Give each list a header first, then spend spare rows where real entries can use them.
    let mut heights = [1u16; 5];
    let room = area.height.saturating_sub(5);
    for _ in 0..room {
        let index = (0..5)
            .min_by_key(|&i| {
                let count = app.inventories[i].items.len().max(1);
                let filled = heights[i] as usize >= count + 2;
                (filled, heights[i], i != app.resource as usize, i)
            })
            .unwrap();
        heights[index] += 1;
    }
    let mut top = area.y;
    for resource in Resource::ALL {
        let index = resource as usize;
        let active = resource == app.resource;
        let rect = Rect::new(area.x, top, area.width, heights[index]).intersection(area);
        top = rect.bottom();
        if rect.is_empty() {
            continue;
        }
        let inv = &app.inventories[index];
        // Compose counts projects; its service rows are part of each project.
        let count = inv
            .items
            .iter()
            .filter(|item| item.kind != Kind::Service)
            .count();
        let title = if active && (app.filtering || !app.filter.is_empty()) {
            format!(" {} /{} ", resource.label(), app.filter)
        } else {
            format!(" {} ", resource.label())
        };
        let border = if active {
            theme::ACCENT
        } else {
            theme::WORK_BORDER
        };
        let borders = if rect.height >= 4 {
            Borders::ALL
        } else {
            Borders::TOP
        };
        let mut block = Block::new()
            .borders(borders)
            .border_type(BorderType::Rounded)
            .style(Style::new().bg(theme::WORK_PANEL))
            .border_style(Style::new().fg(border))
            .title(Line::styled(
                title,
                if active {
                    accent()
                } else {
                    Style::new().fg(theme::WORK_FG).bold()
                },
            ));
        if rect.width >= 18 {
            block = block.title_top(Line::styled(format!(" {count} "), muted()).right_aligned());
        }
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        hits.add(rect, Target::Category(resource));
        let height = inner.height as usize;
        if height == 0 {
            continue;
        }
        let items: Vec<_> = if active {
            app.visible_items().collect()
        } else {
            inv.items.iter().collect()
        };
        let selected = if active { app.list.selected() } else { None };
        let mut offset = inv.offset.min(items.len().saturating_sub(height));
        if let Some(i) = selected {
            offset = offset.min(i).max((i + 1).saturating_sub(height));
        }
        if inv.error.is_some() || items.is_empty() {
            let message = if inv.error.is_some() {
                "Unavailable"
            } else if !inv.ready {
                "Loading…"
            } else if active && !app.filter.is_empty() {
                "No matches"
            } else {
                "None"
            };
            frame.render_widget(
                Paragraph::new(format!("  {message}")).style(muted()),
                row(inner, 0),
            );
        } else {
            for (n, item) in items.iter().skip(offset).take(height).enumerate() {
                let current = selected == Some(n + offset) && !app.category_focus;
                let style = if current {
                    Style::new().reversed().bold()
                } else if item.kind == Kind::Project {
                    Style::new().fg(theme::WORK_FG).bold()
                } else {
                    Style::new().fg(theme::WORK_FG)
                };
                let (mark, color) = match item.kind {
                    Kind::Container => state_mark(item, current, "● ", "○ "),
                    Kind::Service => state_mark(item, current, "  ● ", "  ○ "),
                    _ if current => ("▸ ", theme::ACCENT),
                    _ => ("  ", theme::WORK_MUTED),
                };
                let target = row(inner, n);
                let cpu = (inner.width >= 22)
                    .then(|| {
                        app.stats
                            .latest(item.containers.iter().map(|(id, _)| id.as_str()))
                    })
                    .flatten()
                    .filter(|_| item.kind != Kind::Image)
                    .map(|sample| format!(" {:.0}% ", sample.cpu))
                    .unwrap_or_default();
                let room = usize::from(inner.width)
                    .saturating_sub(Line::raw(mark).width() + cpu.chars().count());
                let name: String = display_text(&item.name).chars().take(room).collect();
                let line = Line::from(vec![
                    Span::styled(mark, Style::new().fg(color)),
                    Span::raw(name),
                ]);
                frame.render_widget(Paragraph::new(line).style(style), target);
                if !cpu.is_empty() {
                    frame.render_widget(
                        Paragraph::new(cpu)
                            .style(if current { style } else { muted() })
                            .right_aligned(),
                        target,
                    );
                }
                hits.add(
                    target,
                    Target::Item(resource, item.id.clone(), item.name.clone()),
                );
            }
        }
        app.inventories[index].offset = offset;
    }
}

fn draw_detail(frame: &mut Frame, app: &mut App, detail: Rect) {
    let selected = app.selected();
    let title = if app.inventory().error.is_some() {
        "Docker engine".into()
    } else if let Some(item) = selected {
        format!("{} / {}", display_text(&item.name), app.detail.title())
    } else {
        app.detail.title().into()
    };
    let block = surface(&title);
    let inner = block.inner(detail);
    frame.render_widget(block, detail);
    let status = display_text(app.status());
    let status_height = if status.is_empty() {
        0
    } else {
        (status.lines().count() as u16 + 1).min(5)
    };
    let [content, status_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(status_height)]).areas(inner);
    if status_height > 0 {
        let color = if status.contains("failed") {
            theme::DANGER
        } else {
            theme::INFO
        };
        frame.render_widget(
            Paragraph::new(status)
                .style(Style::new().fg(color))
                .wrap(Wrap { trim: true }),
            status_area,
        );
    }
    if let Some(error) = &app.inventory().error {
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::styled(display_text(error), Style::new().fg(theme::DANGER)),
                Line::raw(""),
                Line::styled(
                    "Start or connect to a Docker engine, then press r to retry.",
                    muted(),
                ),
            ]))
            .wrap(Wrap { trim: true }),
            content,
        );
        return;
    }
    if let Some(item) = selected {
        if app.detail == Detail::Stats {
            let item = item.clone();
            draw_stats(frame, app, content, &item);
            return;
        }
        let lines = if app.detail == Detail::Overview {
            item.fields
                .iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(label, value)| {
                    let displayed = if *label == "ID" {
                        let hash = value.strip_prefix("sha256:").unwrap_or(value);
                        if hash.len() > 12 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                            format!("{}…", &hash[..12])
                        } else {
                            display_text(value)
                        }
                    } else {
                        display_text(value)
                    };
                    Line::from(vec![
                        Span::styled(format!("{:<14}", label), muted()),
                        Span::raw(displayed),
                    ])
                })
                .collect::<Vec<_>>()
        } else {
            match &app.detail_output {
                Some(Ok(output)) if app.detail == Detail::Logs => log_lines(app, output),
                Some(Ok(output)) if output.is_empty() => {
                    vec![Line::styled("No output yet", muted())]
                }
                Some(Ok(output)) => output.lines().map(Line::raw).collect(),
                Some(Err(error)) => vec![Line::styled(
                    display_text(&error.to_string()),
                    Style::new().fg(theme::WARN),
                )],
                None => vec![Line::styled("Loading…", muted())],
            }
        };
        let wrap = match app.detail {
            Detail::Inspect | Detail::Top => false,
            Detail::Logs => app.logs.wrap,
            _ => true,
        };
        app.max_scroll = scroll_lines(frame, content, lines, app.scroll, wrap);
    } else if app.inventory().ready && app.filter.is_empty() {
        let hint = match app.resource {
            Resource::Containers => "Click Run to start a container.",
            Resource::Compose => "Click Up to bring up a Compose file.",
            Resource::Images => "Press p to pull an image by name.",
            Resource::Volumes => "Press n to create a named volume.",
            Resource::Networks => "Press n to create a network.",
        };
        frame.render_widget(
            Paragraph::new(hint)
                .style(muted())
                .wrap(Wrap { trim: true }),
            content,
        );
    }
}

fn state_mark(
    item: &Item,
    current: bool,
    up: &'static str,
    down: &'static str,
) -> (&'static str, Color) {
    match item.state.as_str() {
        "running" => (up, theme::ACCENT),
        "paused" | "restarting" => (up, theme::WARN),
        "dead" => (down, theme::DANGER),
        _ if current => (down, theme::WORK_FG),
        _ => (down, theme::WORK_MUTED),
    }
}

/// Log output under a one-line header of the current options, keeping only
/// lines that match the search and highlighting the match.
fn log_lines<'a>(app: &App, output: &'a str) -> Vec<Line<'a>> {
    let view = &app.logs;
    let mut header = vec![Span::styled(view.describe(), muted())];
    if view.searching || !view.search.is_empty() {
        header.push(Span::styled("  ·  find ", muted()));
        header.push(Span::styled(
            format!("{}{}", view.search, if view.searching { "▏" } else { "" }),
            Style::new().fg(theme::WARN).bold(),
        ));
    }
    let lines = view.filter(output);
    if !view.search.is_empty() {
        header.push(Span::styled(format!("  {} lines", lines.len()), muted()));
    }
    let mut result = vec![Line::from(header), Line::raw("")];
    if lines.is_empty() {
        result.push(Line::styled(
            if view.search.is_empty() {
                "No output yet"
            } else {
                "No matching lines"
            },
            muted(),
        ));
        return result;
    }
    let mark = Style::new().fg(theme::WARN).bold().reversed();
    result.extend(lines.into_iter().map(|line| {
        Line::from(
            highlight(line, &view.search)
                .into_iter()
                .map(|(text, hit)| {
                    if hit {
                        Span::styled(text, mark)
                    } else {
                        Span::raw(text)
                    }
                })
                .collect::<Vec<_>>(),
        )
    }));
    result
}

/// CPU and memory graphs from the background stats poller, newest on the right.
fn draw_stats(frame: &mut Frame, app: &mut App, area: Rect, item: &Item) {
    app.max_scroll = 0;
    if area.is_empty() {
        return;
    }
    let series = app
        .stats
        .series(item.containers.iter().map(|(id, _)| id.as_str()));
    let Some((sampled_at, latest)) = series.last().copied() else {
        let message = if item.containers.is_empty() {
            "No containers"
        } else if item.state != "running" {
            "Not running, so there is nothing to sample."
        } else {
            "Waiting for the first sample…"
        };
        frame.render_widget(Paragraph::new(message).style(muted()), area);
        return;
    };
    let width = usize::from(area.width);
    let recent: Vec<_> = series.iter().rev().take(width).collect();
    let peak_cpu = recent.iter().map(|(_, s)| s.cpu).fold(0.0, f64::max);
    let peak_memory = recent.iter().map(|(_, s)| s.memory).max().unwrap_or(0);
    let span = series
        .first()
        .map(|(first, _)| series[series.len() - 1].0.duration_since(*first))
        .unwrap_or_default();
    let rate = |pick: fn(&super::stats::Sample) -> u64| -> u64 {
        let [.., (before, older), (after, newer)] = series.as_slice() else {
            return 0;
        };
        let seconds = after.duration_since(*before).as_secs_f64();
        if seconds <= 0.0 {
            return 0;
        }
        (pick(newer).saturating_sub(pick(older)) as f64 / seconds) as u64
    };
    let graph = (area.height.saturating_sub(9) / 2).clamp(1, 8);
    let [cpu_label, cpu_graph, _, memory_label, memory_graph, _, rest] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(graph),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(graph),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let label = |name: &str, now: String, peak: String| {
        Line::from(vec![
            Span::styled(format!("{name:<12}"), muted()),
            Span::styled(now, Style::new().fg(theme::WORK_FG).bold()),
            Span::styled(format!("   peak {peak}"), muted()),
        ])
    };
    // The poller only reports running containers; once this one stops, the
    // history stays but its newest numbers are no longer live.
    let live = app
        .stats
        .latest(item.containers.iter().map(|(id, _)| id.as_str()))
        .is_some();
    // Say so first, before the numbers, so a narrow pane can't clip it.
    let cpu_line = if live {
        label(
            "CPU",
            format!("{:.1}%", latest.cpu),
            format!("{peak_cpu:.1}%"),
        )
    } else {
        Line::from(vec![
            Span::styled(format!("{:<12}", "CPU"), muted()),
            Span::styled(
                format!(
                    "not running · last sampled {}s ago",
                    sampled_at.elapsed().as_secs()
                ),
                Style::new().fg(theme::WARN).bold(),
            ),
            Span::styled(format!("   last {:.1}%", latest.cpu), muted()),
        ])
    };
    frame.render_widget(Paragraph::new(cpu_line), cpu_label);
    let sparkline = |data: Vec<u64>, max: u64, color: Color| {
        Sparkline::default()
            .data(data)
            .max(max.max(1))
            .direction(RenderDirection::RightToLeft)
            .style(Style::new().fg(color))
    };
    frame.render_widget(
        sparkline(
            recent.iter().map(|(_, s)| (s.cpu * 10.0) as u64).collect(),
            (peak_cpu * 10.0).max(10.0) as u64,
            theme::ACCENT,
        ),
        cpu_graph,
    );
    let limit = if latest.memory_limit > 0 && item.containers.len() == 1 {
        format!(" / {}", format_bytes(latest.memory_limit))
    } else {
        String::new()
    };
    let memory_now = if live {
        format!("{}{limit}", format_bytes(latest.memory))
    } else {
        format!("last {}", format_bytes(latest.memory))
    };
    frame.render_widget(
        Paragraph::new(label("Memory", memory_now, format_bytes(peak_memory))),
        memory_label,
    );
    frame.render_widget(
        sparkline(
            recent.iter().map(|(_, s)| s.memory).collect(),
            peak_memory.max(1024 * 1024),
            theme::INFO,
        ),
        memory_graph,
    );
    let row = |name: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("{name:<12}"), muted()),
            Span::raw(value),
        ])
    };
    let mut lines = vec![
        row(
            "Network",
            format!(
                "↓ {}/s  ↑ {}/s   total ↓ {}  ↑ {}",
                format_bytes(rate(|s| s.net_rx)),
                format_bytes(rate(|s| s.net_tx)),
                format_bytes(latest.net_rx),
                format_bytes(latest.net_tx)
            ),
        ),
        row(
            "Disk",
            format!(
                "read {}/s  write {}/s   total read {}  write {}",
                format_bytes(rate(|s| s.block_read)),
                format_bytes(rate(|s| s.block_write)),
                format_bytes(latest.block_read),
                format_bytes(latest.block_write)
            ),
        ),
        row("Processes", latest.pids.to_string()),
    ];
    if item.containers.len() > 1 {
        lines.push(row(
            "Containers",
            format!("{} summed", item.containers.len()),
        ));
    }
    lines.push(Line::styled(
        format!(
            "{} samples over {}s, one every ~2s. CPU is percent of one core.",
            series.len(),
            span.as_secs()
        ),
        muted(),
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), rest);
}

fn draw_map(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(map) = &app.map else {
        let message = app
            .map_error
            .as_deref()
            .unwrap_or("Sampling Docker socket tables…");
        let color = if app.map_error.is_some() {
            theme::DANGER
        } else {
            theme::WORK_MUTED
        };
        frame.render_widget(
            Paragraph::new(display_text(message))
                .style(Style::new().fg(color))
                .block(surface("Topology"))
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    };
    let scope = app.map_scope.as_ref().expect("map is visible");
    let include_node = |node: &Node| match scope {
        MapScope::All => true,
        MapScope::Containers(ids, _) => ids.contains(&node.id),
        MapScope::Network(name) => node.networks.contains(name),
        MapScope::Project(name) => &node.project == name,
    };
    let scope_ids: HashSet<_> = map
        .nodes
        .iter()
        .filter(|node| include_node(node))
        .map(|node| node.id.as_str())
        .collect();
    let links: Vec<_> = map
        .links
        .iter()
        .filter(|link| {
            let from = scope_ids.contains(link.key.from.as_str());
            let to = scope_ids.contains(link.key.to.as_str());
            match scope {
                MapScope::All | MapScope::Containers(..) | MapScope::Project(_) => from || to,
                MapScope::Network(_) => {
                    (from && (to || pseudo(&link.key.to))) || (to && pseudo(&link.key.from))
                }
            }
        })
        .collect();
    let linked: HashSet<_> = links
        .iter()
        .flat_map(|link| [link.key.from.as_str(), link.key.to.as_str()])
        .collect();
    let nodes: Vec<_> = map
        .nodes
        .iter()
        .filter(|node| scope_ids.contains(node.id.as_str()) || linked.contains(node.id.as_str()))
        .collect();
    let names: BTreeMap<_, _> = nodes
        .iter()
        .map(|node| (node.id.as_str(), node.name.as_str()))
        .collect();
    let name = |id: &str| match id {
        HOST => "Docker host".to_owned(),
        EXTERNAL => "External".to_owned(),
        _ => display_text(names.get(id).copied().unwrap_or(id)),
    };

    let age = map.sampled_at.elapsed();
    let live = links.iter().filter(|link| link.open()).count();
    let running = nodes.iter().filter(|node| node.running()).count();
    let membership = links.is_empty()
        && nodes
            .iter()
            .any(|node| node.running() && !node.networks.is_empty());
    let section = if app.map_details {
        "Endpoints"
    } else if membership {
        "Network attachments"
    } else {
        "Topology"
    };
    let scope_name = display_text(scope.name());
    let title = format!("{section} · {scope_name}");
    let block = surface(&title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let active = age.as_secs() < 5 && app.map_error.is_none();
    let mut status = vec![
        Span::styled(
            if active { "●  " } else { "○  " },
            if active { accent() } else { muted() },
        ),
        Span::styled(
            format!("{running} running  ·  {live} open links"),
            Style::new().fg(theme::WORK_FG).bold(),
        ),
    ];
    if inner.width >= 55 {
        status.push(Span::styled(
            format!("   {} · {:.1}s ago", map.source, age.as_secs_f64()),
            muted(),
        ));
    }
    let mut header = vec![Line::from(status)];
    if membership && !app.map_details {
        header.push(Line::styled(
            "No observed traffic yet · cables appear when containers connect",
            muted(),
        ));
    } else if !app.map_details {
        // The server room's cables.
        header.push(Line::from(vec![
            Span::styled("━ ", Style::new().fg(Color::Rgb(0xf0, 0xa0, 0x4b))),
            Span::styled("traffic   ", muted()),
            Span::styled("━ ", Style::new().fg(Color::Rgb(0x8a, 0x70, 0x52))),
            Span::styled("open   ", muted()),
            Span::styled("┄ ", Style::new().fg(Color::Rgb(0x6b, 0x72, 0x80))),
            Span::styled("closed   ", muted()),
            Span::styled("click a rack to select it", muted()),
        ]));
    }
    if let Some(warning) = app.map_error.as_ref().or(map.warning.as_ref()) {
        header.push(Line::styled(
            display_text(warning),
            Style::new().fg(theme::WARN),
        ));
    }
    let header = Paragraph::new(header).wrap(Wrap { trim: true });
    let head = header.line_count(inner.width).min(5) as u16;
    let [summary, canvas] =
        Layout::vertical([Constraint::Length(head), Constraint::Min(0)]).areas(inner);
    frame.render_widget(header, summary);
    if canvas.is_empty() {
        return;
    }
    let canvas = Rect::new(
        canvas.x,
        canvas.y + 1,
        canvas.width,
        canvas.height.saturating_sub(1),
    );

    if nodes.is_empty() {
        app.max_scroll = 0;
        app.map_max_x = 0;
        frame.render_widget(
            Paragraph::new("No running containers in this view.")
                .style(muted())
                .wrap(Wrap { trim: true }),
            canvas,
        );
        return;
    }

    if !app.map_details {
        // The diagram is the office's server room: racks and their cables.
        // Containers Docker no longer lists are gone: the map remembers them
        // for a while, the room doesn't keep their racks.
        let containers = &app.inventories[Resource::Containers as usize];
        let racks: Vec<super::Rack> = nodes
            .iter()
            .filter(|node| {
                node.running()
                    || !containers.ready
                    || containers.items.iter().any(|item| item.id == node.id)
            })
            .map(|node| {
                let listed = containers.items.iter().find(|item| item.id == node.id);
                super::Rack {
                    id: node.id.clone(),
                    name: node.name.clone(),
                    project: node.project.clone(),
                    state: listed.map_or_else(
                        || if node.running() { "running" } else { "exited" }.to_owned(),
                        |item| item.state.clone(),
                    ),
                    cpu: app
                        .stats
                        .latest([node.id.as_str()])
                        .map(|sample| sample.cpu),
                }
            })
            .collect();
        let cables: Vec<super::Cable> = links.iter().map(|link| super::cable_of(link)).collect();
        let selected = app.selected_container().map(str::to_owned);
        app.max_scroll = 0;
        app.map_max_x = 0;
        app.room
            .draw(frame, canvas, &racks, &cables, selected.as_deref(), None);
        return;
    }

    if app.map_details {
        let mut lines = Vec::new();
        if !map.accounting && !links.is_empty() {
            lines.push(Line::styled(
                "Link traffic rates require conntrack accounting on the Docker engine.",
                muted(),
            ));
        }
        if !links.is_empty() {
            lines.push(Line::styled("Connections", accent()));
            for link in &links {
                let (_, color, _) = link_style(link, app.frame);
                let endpoint = match &link.key.target {
                    Endpoint::Tcp(port) => format!("TCP {port}"),
                    Endpoint::Unix(path) => format!("UNIX {}", display_text(path)),
                };
                lines.push(Line::from(vec![
                    Span::styled(name(&link.key.from), Style::new().fg(theme::WORK_FG).bold()),
                    Span::styled("  →  ", Style::new().fg(color)),
                    Span::styled(name(&link.key.to), Style::new().fg(theme::WORK_FG).bold()),
                    Span::styled(format!("   {endpoint}"), Style::new().fg(color)),
                ]));
                let mut metrics = Vec::new();
                if link.established > 0 {
                    metrics.push(format!("{} open", link.established));
                }
                if link.connecting > 0 {
                    metrics.push(format!("{} connecting", link.connecting));
                }
                if link.closing > 0 {
                    metrics.push(format!("{} closing", link.closing));
                }
                if link.fresh > 0 {
                    metrics.push(format!("+{} new", link.fresh));
                }
                if link.rate > 0 {
                    metrics.push(format!("{}/s", format_bytes(link.rate)));
                }
                if link.total > 1 {
                    metrics.push(format!("{} observed", link.total));
                }
                if metrics.is_empty() {
                    metrics.push(format!("seen {}s ago", link.seen.elapsed().as_secs()));
                }
                metrics.extend(link.remotes.iter().map(|remote| display_text(remote)));
                lines.push(Line::styled(
                    format!("  {}", metrics.join("  ·  ")),
                    muted(),
                ));
            }
            lines.push(Line::raw(""));
        }
        lines.push(Line::styled("Containers", accent()));
        for node in nodes {
            lines.push(Line::styled(
                display_text(&node.name),
                Style::new().fg(theme::WORK_FG).bold(),
            ));
            let mut data = Vec::new();
            if !node.addresses.is_empty() {
                data.push(
                    node.addresses
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            if !node.networks.is_empty() {
                data.push(display_text(&node.networks.join(", ")));
            }
            if !node.ports.is_empty() {
                data.push(format!(
                    "listens {}",
                    node.ports
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !node.unix.is_empty() {
                data.push(format!("unix {}", display_text(&node.unix.join(", "))));
            }
            if !node.published.is_empty() {
                data.push(format!("published {}", display_text(&node.published)));
            }
            if let Some((rx, tx)) = node.rate {
                data.push(format!("↓ {}/s ↑ {}/s", format_bytes(rx), format_bytes(tx)));
            }
            if node.shared_namespace {
                data.push("shared namespace".into());
            }
            if !node.running() {
                data.push("stopped".into());
            } else if !node.sampled {
                data.push("socket tables unavailable".into());
            }
            if !data.is_empty() {
                lines.push(Line::styled(format!("  {}", data.join("  ·  ")), muted()));
            }
        }
        app.map_max_x = 0;
        app.max_scroll = scroll_lines(frame, canvas, lines, app.scroll, true);
        return;
    }

    let mut cards: Vec<_> = nodes
        .iter()
        .map(|node| {
            let focused = matches!(scope, MapScope::Containers(ids, _) if ids.contains(&node.id));
            let color = if focused {
                theme::ACCENT
            } else if !node.running() {
                theme::SUBDUED
            } else if !node.sampled {
                theme::WARN
            } else {
                theme::WORK_BORDER
            };
            let caption = if !node.running() {
                "Stopped".into()
            } else if !node.sampled {
                "Sockets unavailable".into()
            } else if !node.project.is_empty() {
                display_text(&node.project)
            } else if let Some(ip) = node.addresses.first() {
                ip.to_string()
            } else {
                "Running".into()
            };
            Card {
                id: node.id.clone(),
                name: display_text(&node.name),
                caption,
                color,
            }
        })
        .collect();
    for (id, caption) in [(HOST, "Published ports"), (EXTERNAL, "Outside Docker")] {
        if linked.contains(id) {
            cards.push(Card {
                id: id.into(),
                name: name(id),
                caption: caption.into(),
                color: theme::INFO,
            });
        }
    }

    let mut pairs = BTreeMap::<_, Vec<_>>::new();
    for link in links {
        let left = link.key.from.as_str();
        let right = link.key.to.as_str();
        pairs
            .entry((left.min(right), left.max(right)))
            .or_default()
            .push(link);
    }
    let mut wires: Vec<_> = pairs
        .into_values()
        .map(|links| {
            let first = links[0];
            let two_way = links.iter().any(|link| link.key.from != first.key.from);
            let port = links.iter().find_map(|link| match link.key.target {
                Endpoint::Tcp(port) => Some(port),
                _ => None,
            });
            let unix = links
                .iter()
                .any(|link| matches!(link.key.target, Endpoint::Unix(_)));
            let label = match (port, unix) {
                (Some(port), true) if canvas.width < 65 => format!(":{port}·unix"),
                (Some(port), true) => format!(":{port} · unix"),
                (Some(port), false) if links.len() > 1 => format!(":{port} +{}", links.len() - 1),
                (Some(port), false) => format!(":{port}"),
                (None, _) => "unix".into(),
            };
            let (state, color, pulse) = links
                .iter()
                .map(|link| link_style(link, app.frame))
                .max_by_key(|style| style.0)
                .unwrap();
            Wire {
                from: first.key.from.clone(),
                to: first.key.to.clone(),
                label,
                color,
                pulse,
                direction: if two_way {
                    Direction::Both
                } else {
                    Direction::Forward
                },
                dashed: matches!(state, 0 | 2),
            }
        })
        .collect();
    if membership {
        let mut network_cards = BTreeMap::new();
        for node in nodes.iter().filter(|node| node.running()) {
            for network in &node.networks {
                if matches!(scope, MapScope::Network(name) if name != network) {
                    continue;
                }
                let id = format!("@network:{network}");
                network_cards.entry(network).or_insert_with(|| Card {
                    id: id.clone(),
                    name: display_text(network),
                    caption: "Docker network".into(),
                    color: theme::INFO,
                });
                wires.push(Wire {
                    from: node.id.clone(),
                    to: id,
                    label: String::new(),
                    color: theme::INFO,
                    direction: Direction::Undirected,
                    dashed: true,
                    pulse: None,
                });
            }
        }
        cards.extend(network_cards.into_values());
    }
    let mut graph = diagram::draw(&cards, &wires, usize::from(canvas.width));
    if wires.is_empty() {
        graph.lines.insert(
            0,
            Line::styled("No observed connections yet.", muted()).centered(),
        );
        graph.lines.insert(1, Line::raw(""));
    }
    app.max_scroll = graph
        .lines
        .len()
        .saturating_sub(usize::from(canvas.height))
        .min(u16::MAX as usize) as u16;
    app.map_max_x = graph
        .width
        .saturating_sub(usize::from(canvas.width))
        .min(u16::MAX as usize) as u16;
    let offset = (app.scroll.min(app.max_scroll), app.map_x.min(app.map_max_x));
    frame.render_widget(Paragraph::new(graph.lines).scroll(offset), canvas);
}

fn link_style(link: &Link, frame: std::time::Instant) -> (u8, Color, Option<usize>) {
    if let Some(activity) = link.activity {
        let elapsed = frame.saturating_duration_since(activity);
        if elapsed < Duration::from_secs(2) {
            return (4, theme::ACCENT, Some((elapsed.as_millis() / 125) as usize));
        }
    }
    if link.established > 0 {
        (3, theme::INFO, None)
    } else if link.connecting > 0 {
        (2, theme::WARN, None)
    } else if link.closing > 0 {
        (1, theme::WORK_MUTED, None)
    } else {
        (0, theme::WORK_BORDER, None)
    }
}

fn pseudo(id: &str) -> bool {
    matches!(id, HOST | EXTERNAL)
}

fn scroll_lines(
    frame: &mut Frame,
    area: Rect,
    lines: Vec<Line<'_>>,
    scroll: u16,
    wrap: bool,
) -> u16 {
    if area.is_empty() {
        return 0;
    }
    let mut paragraph = Paragraph::new(Text::from(lines));
    if wrap {
        paragraph = paragraph.wrap(Wrap { trim: false });
    }
    let count = paragraph.line_count(area.width);
    let max = count
        .saturating_sub(usize::from(area.height))
        .min(u16::MAX as usize) as u16;
    frame.render_widget(paragraph.scroll((scroll.min(max), 0)), area);
    max
}

pub(crate) fn accent() -> Style {
    Style::new().fg(theme::ACCENT).bold()
}
pub(crate) fn muted() -> Style {
    Style::new().fg(theme::WORK_MUTED)
}

pub(crate) fn surface(title: &str) -> Block<'_> {
    Block::new()
        .style(Style::new().fg(theme::WORK_FG).bg(theme::WORK_PANEL))
        .borders(Borders::TOP)
        .border_style(Style::new().fg(theme::WORK_BORDER))
        .title(Line::styled(
            format!(" {title} "),
            Style::new().fg(theme::WORK_FG).bold(),
        ))
        .padding(Padding::new(1, 1, 1, 0))
}

pub(crate) fn panel_block(title: &str, color: Color) -> Block<'_> {
    Block::new()
        .style(Style::new().fg(theme::WORK_FG).bg(theme::WORK_PANEL))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Line::styled(
            format!(" {title} "),
            Style::new().fg(theme::FG),
        ))
        .padding(Padding::horizontal(1))
}

pub(crate) fn popup(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}
