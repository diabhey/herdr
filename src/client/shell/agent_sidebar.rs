use std::collections::HashMap;

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Paragraph, Widget},
};

use super::*;

pub(super) struct AgentRow {
    pub(super) pane_id: String,
    /// A short name for the office desk: the tab's name, else the space's.
    pub(super) label: String,
    /// The agent program (claude, codex, …), for its shirt in the office.
    pub(super) kind: Option<String>,
    pub(super) status: crate::api::schema::AgentStatus,
    pub(super) focused: bool,
    pub(super) rows: Vec<Vec<crate::ui::ResolvedToken>>,
}

pub(super) fn ordered_agent_pane_ids(
    snapshot: &ClientShellSnapshot,
    sort: crate::config::AgentPanelSortConfig,
) -> Vec<String> {
    if snapshot.agent_view_label.is_some() {
        return snapshot
            .agent_order
            .iter()
            .filter(|pane_id| {
                snapshot
                    .agents
                    .iter()
                    .any(|agent| agent.pane_id == pane_id.as_str())
            })
            .cloned()
            .collect();
    }
    let mut agents = snapshot.agents.iter().collect::<Vec<_>>();
    if sort == crate::config::AgentPanelSortConfig::Priority {
        agents.sort_by_key(|agent| {
            (
                std::cmp::Reverse(status_priority(agent.agent_status)),
                std::cmp::Reverse(agent.state_change_seq),
            )
        });
    }
    agents
        .into_iter()
        .map(|agent| agent.pane_id.clone())
        .collect()
}

pub(super) fn render_agent_panel(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    collapsed: bool,
    office_view: bool,
    office_spend: Option<u64>,
    agent_scroll: &mut usize,
    hits: &mut ShellHitMap,
) {
    let office_view = office_command(snapshot).map(|_| office_view);
    if !render_agent_panel_header(
        buffer,
        area,
        snapshot.agent_view_label.as_deref(),
        collapsed,
        office_view,
        AgentAttention::count(&snapshot.agents),
        config,
        hits,
    ) {
        return;
    }

    render_office_row(buffer, area, snapshot, office_spend, config, hits);
    let rows = agent_rows(snapshot, config, None);
    if office_view == Some(true) {
        let desks: Vec<&AgentRow> = rows.iter().collect();
        for (rect, index) in render_office_floor(buffer, area, &desks, config, hits) {
            hits.agents.push((rect, rows[index].pane_id.clone()));
        }
        return;
    }
    render_agent_list(
        buffer,
        area,
        &rows,
        snapshot
            .agent_view_label
            .as_ref()
            .map(|_| " no matching agents"),
        config,
        agent_scroll,
        hits,
        |row| row.rows.len(),
        |buffer, rect, row, hits| {
            hits.agents.push((rect, row.pane_id.clone()));
            render_agent_row(buffer, rect, row, config);
        },
    );
}

/// The key binding that opens the argus office: a plugin action described as
/// `office`. The sidebar shows it as the office row instead of a tool.
pub(super) fn office_command(
    snapshot: &ClientShellSnapshot,
) -> Option<&crate::protocol::ClientShellCommand> {
    snapshot
        .commands
        .iter()
        .find(|command| is_office_command(command))
}

pub(super) fn is_office_command(command: &crate::protocol::ClientShellCommand) -> bool {
    command.action == crate::protocol::ClientShellCommandAction::PluginAction
        && command
            .description
            .as_deref()
            .is_some_and(|description| description.trim().eq_ignore_ascii_case("office"))
}

/// ` ▣ open      $6.02 spent · 2 working` in the blank row under the section header.
/// A click runs the office binding, which opens the office and its agent board.
pub(super) fn render_office_row(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    office_spend: Option<u64>,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    let Some(command) = office_command(snapshot) else {
        return;
    };
    if area.height < 3 || area.width < 8 {
        return;
    }
    // Leave the collapse toggle's gutter free, as the tools rows do.
    let row = Rect::new(area.x, area.y + 2, area.width.saturating_sub(2), 1);
    let working = snapshot
        .agents
        .iter()
        .filter(|agent| agent.agent_status == crate::api::schema::AgentStatus::Working)
        .count();
    // The header already says office; this row opens it.
    let label = " ▣ open";
    let label_width = display_width(label) as u16;
    put_text(
        buffer,
        row.x,
        row.y,
        row.width,
        label,
        Style::default()
            .fg(config.palette.accent)
            .add_modifier(Modifier::BOLD),
    );
    // The longest detail that fits beside the label.
    let room = row.width.saturating_sub(label_width + 1);
    if let Some(detail) = office_details(office_spend, working, usize::from(room)) {
        let detail_width = display_width(&detail) as u16;
        put_text(
            buffer,
            row.right() - detail_width,
            row.y,
            detail_width,
            &detail,
            Style::default().fg(config.palette.overlay0),
        );
    }
    if config.mouse_capture {
        hits.tools
            .push((row, command.command_id.clone(), command.action));
    }
}

/// Prefer a labelled amount. Narrow sidebars keep the amount when the label won't fit.
fn office_details(cents: Option<u64>, working: usize, room: usize) -> Option<String> {
    let count = working.checked_ilog10().unwrap_or(0) as usize + 1;
    let Some(cents) = cents else {
        return if room >= count + " working".len() {
            Some(format!("{working} working"))
        } else {
            (room > count).then(|| format!("▶{working}"))
        };
    };
    let mut amount = format!("${}.{:02}", cents / 100, cents % 100);
    let spare = room.checked_sub(amount.len())?;
    if spare >= " spent ·  working".chars().count() + count {
        amount.push_str(&format!(" spent · {working} working"));
    } else if spare >= " spent ▶".chars().count() + count {
        amount.push_str(&format!(" spent ▶{working}"));
    } else if spare >= " spent".len() {
        amount.push_str(" spent");
    } else if spare >= 2 + count {
        amount.push_str(&format!(" ▶{working}"));
    }
    Some(amount)
}

const DESK_W: u16 = 6;
const DESK_H: u16 = 4;

/// The office: a desk for every agent, three pixel rows of half blocks and a
/// name. Working agents sit at a lit screen, a blocked one stands and waves
/// under `!`, an idle one has left an empty chair. Returns each desk drawn with
/// its index in `desks`, for the caller's click targets.
pub(super) fn render_office_floor(
    buffer: &mut Buffer,
    area: Rect,
    desks: &[&AgentRow],
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) -> Vec<(Rect, usize)> {
    // Under the header and the office row; the collapse gutter stays free.
    let floor = Rect::new(
        area.x,
        area.y.saturating_add(3),
        area.width.saturating_sub(2),
        area.height.saturating_sub(3),
    );
    hits.agent_body = floor;
    if floor.is_empty() {
        return Vec::new();
    }
    if config.mouse_capture {
        hits.office_floor = floor;
    }
    if desks.is_empty() {
        put_text(
            buffer,
            floor.x,
            floor.y,
            floor.width,
            " nobody in yet",
            Style::default()
                .fg(config.palette.overlay0)
                .add_modifier(Modifier::DIM),
        );
        return Vec::new();
    }
    let across = (floor.width / DESK_W).max(1);
    let down = (floor.height / DESK_H).max(1);
    let room = (across * down) as usize;
    let left = floor.x + floor.width.saturating_sub(across * DESK_W) / 2;
    // With more agents than desks, the last desk says how many more there are.
    let shown = if desks.len() > room {
        room.saturating_sub(1)
    } else {
        desks.len()
    };
    let mut drawn = Vec::new();
    for (index, desk) in desks.iter().take(shown).enumerate() {
        let x = left + (index as u16 % across) * DESK_W;
        let y = floor.y + (index as u16 / across) * DESK_H;
        if y + DESK_H > floor.bottom() {
            break;
        }
        let rect = Rect::new(x, y, DESK_W - 1, DESK_H);
        paint_desk(buffer, rect, desk, config);
        drawn.push((rect, index));
    }
    if shown < desks.len() {
        let index = shown as u16;
        let x = left + (index % across) * DESK_W;
        let y = floor.y + (index / across) * DESK_H + 1;
        put_text(
            buffer,
            x,
            y,
            DESK_W,
            &format!("+{}", desks.len() - shown),
            Style::default().fg(config.palette.overlay0),
        );
    }
    drawn
}

fn office_shirt(kind: Option<&str>) -> Color {
    let kind = kind.unwrap_or_default().to_ascii_lowercase();
    let (r, g, b) = [
        ("claude", (0xd9, 0x77, 0x57)),
        ("codex", (0x10, 0xa3, 0x7f)),
        ("cursor", (0x4b, 0x7b, 0xec)),
        ("gemini", (0x8e, 0x75, 0xb2)),
        ("copilot", (0x6e, 0x40, 0xc9)),
        ("opencode", (0xe5, 0xa0, 0x0d)),
    ]
    .into_iter()
    .find(|(name, _)| kind.contains(name))
    .map_or((0x8a, 0x93, 0xa6), |(_, rgb)| rgb);
    Color::Rgb(r, g, b)
}

/// One desk: rows 0-2 are pixels (two per cell, top and bottom), row 3 the name.
fn paint_desk(buffer: &mut Buffer, rect: Rect, desk: &AgentRow, config: &ClientShellConfig) {
    use crate::api::schema::AgentStatus;
    const MONITOR: Color = Color::Rgb(0x26, 0x2a, 0x35);
    const DESK: Color = Color::Rgb(0xa8, 0x74, 0x44);
    const DESK_FRONT: Color = Color::Rgb(0x7d, 0x54, 0x34);
    const CHAIR: Color = Color::Rgb(0x55, 0x5b, 0x6b);
    const SKIN: Color = Color::Rgb(0xe0, 0xac, 0x7e);
    let hair = [
        Color::Rgb(0x2b, 0x1d, 0x14),
        Color::Rgb(0x5a, 0x3a, 0x22),
        Color::Rgb(0xa0, 0x64, 0x3a),
        Color::Rgb(0x1c, 0x1c, 0x1c),
    ][desk.pane_id.bytes().map(usize::from).sum::<usize>() % 4];
    let shirt = office_shirt(desk.kind.as_deref());
    let screen = match desk.status {
        AgentStatus::Working => Color::Rgb(0x4c, 0xd9, 0x64),
        AgentStatus::Blocked => Color::Rgb(0xff, 0xd1, 0x66),
        _ => Color::Rgb(0x1c, 0x1f, 0x26),
    };
    // Six pixel rows by five columns; None shows the sidebar through.
    let mut pixels: [[Option<Color>; 5]; 6] = [[None; 5]; 6];
    pixels[0][1] = Some(MONITOR);
    pixels[0][2] = Some(MONITOR);
    pixels[0][3] = Some(MONITOR);
    pixels[1][1] = Some(MONITOR);
    pixels[1][2] = Some(screen);
    pixels[1][3] = Some(MONITOR);
    pixels[2] = [Some(DESK); 5];
    pixels[3] = [Some(DESK_FRONT); 5];
    match desk.status {
        AgentStatus::Working => {
            // Seated, back to you.
            pixels[4][2] = Some(hair);
            pixels[5][1] = Some(shirt);
            pixels[5][2] = Some(shirt);
            pixels[5][3] = Some(shirt);
        }
        AgentStatus::Blocked => {
            // Standing, facing you, a hand up.
            pixels[4][2] = Some(SKIN);
            pixels[4][4] = Some(SKIN);
            pixels[5][1] = Some(shirt);
            pixels[5][2] = Some(shirt);
            pixels[5][3] = Some(shirt);
            pixels[5][4] = Some(shirt);
        }
        _ => {
            // An empty chair.
            pixels[4][2] = Some(CHAIR);
            pixels[5][1] = Some(CHAIR);
            pixels[5][3] = Some(CHAIR);
        }
    }
    let background = buffer[(rect.x, rect.y)].bg;
    for row in 0..3u16 {
        for column in 0..5u16 {
            let (x, y) = (rect.x + column, rect.y + row);
            if x >= buffer.area.right() || y >= buffer.area.bottom() {
                continue;
            }
            let top = pixels[row as usize * 2][column as usize];
            let bottom = pixels[row as usize * 2 + 1][column as usize];
            let cell = &mut buffer[(x, y)];
            match (top, bottom) {
                (None, None) => {}
                (Some(top), None) => {
                    cell.set_symbol("▀")
                        .set_style(Style::default().fg(top).bg(background));
                }
                (None, Some(bottom)) => {
                    cell.set_symbol("▄")
                        .set_style(Style::default().fg(bottom).bg(background));
                }
                (Some(top), Some(bottom)) if top == bottom => {
                    cell.set_symbol("█")
                        .set_style(Style::default().fg(top).bg(background));
                }
                (Some(top), Some(bottom)) => {
                    cell.set_symbol("▀")
                        .set_style(Style::default().fg(top).bg(bottom));
                }
            }
        }
    }
    let palette = &config.palette;
    let (prefix, color) = match desk.status {
        AgentStatus::Working => ("", status_color(desk.status, palette)),
        AgentStatus::Blocked => ("!", status_color(desk.status, palette)),
        AgentStatus::Done => ("✓", status_color(desk.status, palette)),
        _ => ("", palette.overlay0),
    };
    let name: String = format!("{prefix}{}", desk.label).chars().take(5).collect();
    let mut style = Style::default().fg(color);
    if desk.focused {
        style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    }
    put_text(buffer, rect.x, rect.y + 3, 5, &name, style);
}

/// Agents waiting on the user, shown on the header while the list is folded away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AgentAttention {
    pub(super) blocked: usize,
    pub(super) done: usize,
}

impl AgentAttention {
    pub(super) fn count<'a>(
        agents: impl IntoIterator<Item = &'a crate::protocol::ClientShellAgent>,
    ) -> Self {
        agents
            .into_iter()
            .fold(Self::default(), |mut attention, agent| {
                match agent.agent_status {
                    crate::api::schema::AgentStatus::Blocked => attention.blocked += 1,
                    crate::api::schema::AgentStatus::Done => attention.done += 1,
                    _ => {}
                }
                attention
            })
    }

    fn spans(self, config: &ClientShellConfig) -> Vec<(String, Style)> {
        let icon = |status| status_icon(status, config.status_indicators);
        let mut spans = Vec::new();
        for (count, status) in [
            (self.blocked, crate::api::schema::AgentStatus::Blocked),
            (self.done, crate::api::schema::AgentStatus::Done),
        ] {
            if count > 0 {
                if !spans.is_empty() {
                    spans.push((" ".to_string(), Style::default()));
                }
                spans.push((
                    format!("{}{count}", icon(status)),
                    Style::default()
                        .fg(status_color(status, &config.palette))
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }
        spans
    }
}

pub(super) fn render_agent_panel_header(
    buffer: &mut Buffer,
    area: Rect,
    agent_view_label: Option<&str>,
    collapsed: bool,
    // None without an office binding: the section is the plain agent list.
    office_view: Option<bool>,
    attention: AgentAttention,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) -> bool {
    hits.office_view_toggle = Rect::default();
    hits.office_floor = Rect::default();
    if area.height == 0 {
        return false;
    }
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        &"─".repeat(area.width as usize),
        Style::default().fg(config.palette.surface_dim),
    );
    if area.height < 2 {
        return false;
    }
    super::sidebar_sections::render_section_header(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        super::sidebar_sections::SidebarSection::Agents,
        if office_view.is_some() {
            "office"
        } else {
            "agents"
        },
        collapsed,
        config,
        hits,
    );
    if collapsed {
        hits.agent_sort_toggle = Rect::default();
        let spans = attention.spans(config);
        let width = spans
            .iter()
            .map(|(text, _)| display_width(text))
            .sum::<usize>()
            .min(area.width as usize) as u16;
        let mut x = area.right().saturating_sub(width + 2);
        for (text, style) in spans {
            let text_width = display_width(&text) as u16;
            put_text(buffer, x, area.y + 1, text_width, &text, style);
            x += text_width;
        }
        return false;
    }
    if office_view == Some(true) {
        // The office replaces the list; `☰ list` swaps it back in.
        hits.agent_sort_toggle = Rect::default();
        let label = "☰ list";
        let width = display_width(label) as u16;
        let rect = Rect::new(area.right().saturating_sub(width), area.y + 1, width, 1);
        put_text(
            buffer,
            rect.x,
            rect.y,
            rect.width,
            label,
            Style::default()
                .fg(config.palette.overlay0)
                .add_modifier(Modifier::BOLD),
        );
        if config.mouse_capture {
            hits.office_view_toggle = rect;
        }
        return true;
    }
    let sort_label = agent_view_label.unwrap_or(match config.agent_panel_sort {
        crate::config::AgentPanelSortConfig::Spaces => "grouped",
        crate::config::AgentPanelSortConfig::Priority => "priority",
    });
    let sort_width = display_width(sort_label).min(area.width as usize) as u16;
    let sort_rect = Rect::new(
        area.right().saturating_sub(sort_width),
        area.y + 1,
        sort_width,
        1,
    );
    hits.agent_sort_toggle = if config.mouse_capture && agent_view_label.is_none() {
        sort_rect
    } else {
        Rect::default()
    };
    // `▣` left of the sort label brings the office back.
    let office_rect = Rect::new(sort_rect.x.saturating_sub(2), area.y + 1, 1, 1);
    if office_view.is_some() && office_rect.x > area.x + 8 {
        put_text(
            buffer,
            office_rect.x,
            office_rect.y,
            1,
            "▣",
            Style::default().fg(config.palette.accent),
        );
        if config.mouse_capture {
            hits.office_view_toggle = office_rect;
        }
    }
    put_text(
        buffer,
        sort_rect.x,
        sort_rect.y,
        sort_rect.width,
        sort_label,
        Style::default()
            .fg(if agent_view_label.is_some() {
                config.palette.accent
            } else {
                config.palette.overlay0
            })
            .add_modifier(Modifier::BOLD),
    );
    !collapsed
}

pub(super) fn render_agent_list<T>(
    buffer: &mut Buffer,
    area: Rect,
    rows: &[T],
    empty_message: Option<&str>,
    config: &ClientShellConfig,
    agent_scroll: &mut usize,
    hits: &mut ShellHitMap,
    row_lines: impl Fn(&T) -> usize,
    mut render_row: impl FnMut(&mut Buffer, Rect, &T, &mut ShellHitMap),
) {
    let body = Rect::new(
        area.x,
        area.y.saturating_add(3),
        area.width,
        area.height.saturating_sub(3),
    );
    hits.agent_body = body;
    if body.is_empty() || rows.is_empty() {
        *agent_scroll = 0;
        if let Some(message) = empty_message.filter(|_| !body.is_empty()) {
            put_text(
                buffer,
                body.x,
                body.y,
                body.width,
                message,
                Style::default()
                    .fg(config.palette.overlay0)
                    .add_modifier(Modifier::DIM),
            );
        }
        return;
    }

    let row_heights = rows
        .iter()
        .map(|row| row_lines(row).max(1).min(u16::MAX as usize) as u16)
        .collect::<Vec<_>>();
    let gaps = rows
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if index + 1 < rows.len() {
                config.agents.row_gap
            } else {
                0
            }
        })
        .collect::<Vec<_>>();
    let metrics =
        super::scroll::list_scroll_metrics(&row_heights, &gaps, body.height, *agent_scroll);
    hits.agent_max_scroll = metrics.max_offset_from_bottom;
    hits.agent_scroll_metrics = Some(metrics);
    *agent_scroll = metrics
        .max_offset_from_bottom
        .saturating_sub(metrics.offset_from_bottom);
    let show_scrollbar = metrics.max_offset_from_bottom > 0 && body.width > 1;
    let content_width = body.width.saturating_sub(u16::from(show_scrollbar));
    let mut y = body.y;
    for (index, row) in rows.iter().enumerate().skip(*agent_scroll) {
        let height = row_heights[index].min(body.height);
        if y.saturating_add(height) > body.bottom() {
            break;
        }
        let rect = Rect::new(body.x, y, content_width, height);
        render_row(buffer, rect, row, hits);
        y = y
            .saturating_add(height)
            .saturating_add(if index + 1 < rows.len() {
                config.agents.row_gap
            } else {
                0
            });
    }

    if show_scrollbar {
        let track = Rect::new(body.right().saturating_sub(1), body.y, 1, body.height);
        hits.agent_scrollbar = track;
        super::scroll::render_list_scrollbar(buffer, track, metrics, &config.palette);
    }
}

pub(super) fn agent_rows(
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    machine: Option<&str>,
) -> Vec<AgentRow> {
    ordered_agent_pane_ids(snapshot, config.agent_panel_sort)
        .into_iter()
        .filter_map(|pane_id| agent_row(snapshot, &pane_id, config, machine))
        .collect()
}

pub(super) fn agent_row(
    snapshot: &ClientShellSnapshot,
    pane_id: &str,
    config: &ClientShellConfig,
    machine: Option<&str>,
) -> Option<AgentRow> {
    let agent = snapshot
        .agents
        .iter()
        .find(|agent| agent.pane_id == pane_id)?;
    let workspace = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == agent.workspace_id)?;
    let tab = snapshot.tabs.iter().find(|tab| tab.tab_id == agent.tab_id);
    let pane = snapshot
        .panes
        .iter()
        .find(|pane| pane.pane_id == agent.pane_id);
    let tab_count = snapshot
        .tabs
        .iter()
        .filter(|candidate| candidate.workspace_id == agent.workspace_id)
        .count();
    let tab_label = tab
        .filter(|tab| tab_count > 1 || tab.custom_label)
        .map(|tab| tab.label.as_str());
    let agent_label = agent
        .display_agent
        .as_deref()
        .or(agent.name.as_deref())
        .or(agent.agent.as_deref())
        .or(agent.title.as_deref());
    let labels = agent
        .state_labels
        .iter()
        .cloned()
        .collect::<HashMap<_, _>>();
    let tokens = agent.tokens.iter().cloned().collect::<HashMap<_, _>>();
    let state_text = labels
        .get(status_text(agent.agent_status))
        .map(String::as_str)
        .unwrap_or_else(|| sidebar_status_text(agent.agent_status));
    let canonical_agent = agent
        .agent
        .as_deref()
        .and_then(crate::detect::parse_agent_label);
    let rows = crate::ui::sidebar_agent_rows(
        &config.agents,
        crate::ui::AgentTokenContext {
            machine,
            workspace: &workspace.label,
            tab: tab_label,
            pane: agent
                .title
                .as_deref()
                .or_else(|| pane.and_then(|pane| pane.label.as_deref())),
            agent_label,
            terminal_title: agent.terminal_title.as_deref(),
            terminal_title_stripped: agent.terminal_title_stripped.as_deref(),
            canonical_agent,
            tokens: &tokens,
        },
        state_text,
    );
    Some(AgentRow {
        pane_id: agent.pane_id.clone(),
        label: tab_label.unwrap_or(&workspace.label).to_string(),
        kind: agent.agent.clone(),
        status: agent.agent_status,
        focused: agent.focused,
        rows,
    })
}

pub(super) fn render_agent_row(
    buffer: &mut Buffer,
    rect: Rect,
    row: &AgentRow,
    config: &ClientShellConfig,
) {
    let palette = &config.palette;
    let row_style = if row.focused {
        Style::default().bg(palette.active_row_bg)
    } else {
        Style::default()
    };
    let name_style = if row.focused {
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(palette.subtext0)
            .add_modifier(Modifier::BOLD)
    };
    let status_style = Style::default().fg(status_color(row.status, palette));
    let secondary = Style::default().fg(palette.overlay0);
    let icon = (
        status_icon(row.status, config.status_indicators),
        Style::default().fg(status_color(row.status, palette)),
    );
    let rows = if row.rows.is_empty() {
        vec![vec![crate::ui::ResolvedToken {
            kind: crate::ui::ResolvedTokenKind::StateIcon,
            style: Default::default(),
        }]]
    } else {
        row.rows.clone()
    };
    for (index, tokens) in rows.iter().take(rect.height as usize).enumerate() {
        let indent = if index == 0 { 1 } else { 3 };
        let mut spans = vec![ratatui::text::Span::raw(" ".repeat(indent))];
        spans.extend(crate::ui::resolved_token_spans(
            tokens,
            icon,
            status_style,
            name_style,
            secondary,
            secondary,
            palette,
            rect.width.saturating_sub(indent as u16) as usize,
        ));
        Paragraph::new(Line::from(spans)).style(row_style).render(
            Rect::new(rect.x, rect.y + index as u16, rect.width, 1),
            buffer,
        );
    }
}

fn put_text(buffer: &mut Buffer, x: u16, y: u16, width: u16, text: &str, style: Style) {
    for (offset, character) in text.chars().take(width as usize).enumerate() {
        if let Some(cell) = buffer.cell_mut((x + offset as u16, y)) {
            cell.set_char(character).set_style(style);
        }
    }
}

fn display_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

fn sidebar_status_text(status: crate::api::schema::AgentStatus) -> &'static str {
    use crate::api::schema::AgentStatus;
    match status {
        AgentStatus::Blocked => "waiting",
        AgentStatus::Done => "done",
        AgentStatus::Working => "working",
        AgentStatus::Idle | AgentStatus::Unknown => "idle",
    }
}

#[cfg(test)]
mod office_tests {
    use super::office_details;

    #[test]
    fn office_details_shorten_to_fit() {
        for (width, expected) in [
            (23, "$6.02 spent · 2 working"),
            (14, "$6.02 spent ▶2"),
            (11, "$6.02 spent"),
            (8, "$6.02 ▶2"),
            (5, "$6.02"),
        ] {
            assert_eq!(
                office_details(Some(602), 2, width).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(office_details(Some(602), 2, 4), None);
        assert_eq!(
            office_details(Some(5), 10, 14).as_deref(),
            Some("$0.05 spent")
        );
        assert_eq!(office_details(None, 1, 10).as_deref(), Some("1 working"));
        assert_eq!(office_details(None, 1, 2).as_deref(), Some("▶1"));
        assert_eq!(office_details(None, 12, 2), None);
    }
}
