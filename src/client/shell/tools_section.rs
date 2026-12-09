//! A sidebar list of the configured tools (plugin actions, popups and panes) that runs
//! one on click, as its key binding would.

use super::render::{display_width, put_text};
use super::*;
use crate::protocol::{ClientShellCommand, ClientShellCommandAction};

/// Columns left free on the right for the sidebar collapse toggle.
const TOGGLE_GUTTER: u16 = 2;

/// Commands worth a button: ones that open a tool and carry a description to show.
pub(super) fn tool_commands(snapshot: Option<&ClientShellSnapshot>) -> Vec<&ClientShellCommand> {
    snapshot
        .map(|snapshot| {
            snapshot
                .commands
                .iter()
                .filter(|command| {
                    matches!(
                        command.action,
                        ClientShellCommandAction::PluginAction
                            | ClientShellCommandAction::Popup
                            | ClientShellCommandAction::Pane
                    ) && command
                        .description
                        .as_deref()
                        .is_some_and(|description| !description.trim().is_empty())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Expanded height including the header row, or 0 without tools.
pub(super) fn wanted_rows(snapshot: Option<&ClientShellSnapshot>) -> u16 {
    match tool_commands(snapshot).len().min(u16::MAX as usize - 1) as u16 {
        0 => 0,
        rows => rows + 1,
    }
}

/// `prefix+shift+s` reads as `shift+s`; the prefix is the same for every tool.
fn key_hint(binding_label: &str) -> &str {
    binding_label
        .strip_prefix("prefix+")
        .unwrap_or(binding_label)
}

pub(super) fn render_tools(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: Option<&ClientShellSnapshot>,
    collapsed: bool,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let palette = &config.palette;
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        &"─".repeat(area.width as usize),
        Style::default().fg(palette.surface_dim),
    );
    let header = Rect::new(area.x, area.y, area.width.saturating_sub(TOGGLE_GUTTER), 1);
    let label_width = super::sidebar_sections::render_section_header(
        buffer,
        header.x,
        header.y,
        header.width,
        super::sidebar_sections::SidebarSection::Tools,
        "tools",
        collapsed,
        config,
        hits,
    );
    if collapsed {
        return;
    }
    if config.mouse_capture {
        super::sidebar_sections::register_foot_handle(
            hits,
            header,
            label_width,
            area,
            super::sidebar_sections::SidebarSection::Tools,
            wanted_rows(snapshot),
        );
    }
    for (offset, command) in tool_commands(snapshot).into_iter().enumerate() {
        let y = area.y + 1 + offset as u16;
        if y >= area.bottom() {
            break;
        }
        let row = Rect::new(area.x, y, area.width.saturating_sub(TOGGLE_GUTTER), 1);
        let hint = key_hint(&command.binding_label);
        let hint_width = display_width(hint);
        let show_hint = !hint.is_empty() && hint_width + 6 < row.width;
        let label_width = if show_hint {
            row.width - hint_width - 1
        } else {
            row.width
        };
        put_text(
            buffer,
            row.x,
            row.y,
            label_width,
            &format!(" › {}", command.description.as_deref().unwrap_or_default()),
            Style::default().fg(palette.text),
        );
        if show_hint {
            put_text(
                buffer,
                row.right() - hint_width,
                row.y,
                hint_width,
                hint,
                Style::default().fg(palette.overlay0),
            );
        }
        if config.mouse_capture {
            hits.tools
                .push((row, command.command_id.clone(), command.action));
        }
    }
}

impl ClientShellState {
    /// Runs the clicked tool; returns false when the click missed every tool.
    pub(super) fn click_tool(&mut self, point: (u16, u16), outcome: &mut ClientShellInput) -> bool {
        let Some((_, command_id, action)) = self
            .hits
            .tools
            .iter()
            .find(|(rect, _, _)| super::contains(*rect, point))
            .cloned()
        else {
            return false;
        };
        self.invoke_command(command_id, action, outcome);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(
        id: &str,
        action: ClientShellCommandAction,
        description: Option<&str>,
    ) -> ClientShellCommand {
        ClientShellCommand {
            command_id: id.into(),
            binding_label: format!("prefix+{id}"),
            binding_labels: vec![format!("prefix+{id}")],
            action,
            description: description.map(Into::into),
        }
    }

    #[test]
    fn lists_described_tool_commands_only() {
        let mut snapshot = super::super::tests::snapshot();
        snapshot.commands = vec![
            command(
                "a",
                ClientShellCommandAction::PluginAction,
                Some("argus board"),
            ),
            command("f", ClientShellCommandAction::Popup, Some("files")),
            command("9", ClientShellCommandAction::Shell, Some("focus agent")),
            command("x", ClientShellCommandAction::Popup, None),
            command("p", ClientShellCommandAction::Pane, Some("logs")),
        ];
        let names = tool_commands(Some(&snapshot))
            .iter()
            .map(|command| command.description.as_deref().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["argus board", "files", "logs"]);
        assert_eq!(wanted_rows(Some(&snapshot)), 4);
        assert_eq!(wanted_rows(None), 0);
    }

    #[test]
    fn hints_drop_the_shared_prefix() {
        assert_eq!(key_hint("prefix+shift+s"), "shift+s");
        assert_eq!(key_hint("cmd+9"), "cmd+9");
    }
}
