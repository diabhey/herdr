//! A sidebar list of the configured tools (plugin actions, popups and panes) that runs
//! one on click, as its key binding would. Bindings that share a description, such as
//! a hand-off and its way back, share a row that shows both keys. When the description
//! names each one, like `handoff / return`, a click on a name runs that binding.

use super::render::{display_width, put_text};
use super::*;
use crate::protocol::{ClientShellCommand, ClientShellCommandAction};

/// Columns left free on the right for the sidebar collapse toggle.
const TOGGLE_GUTTER: u16 = 2;

/// One sidebar row: the commands that share a description, first-configured first.
pub(super) struct Tool<'a> {
    pub description: &'a str,
    /// The commands in configured order. A click runs the first unless the
    /// description names each one.
    pub commands: Vec<&'a ClientShellCommand>,
    pub hint: String,
}

impl Tool<'_> {
    /// Click targets inside `row` for a row drawn as ` › {description}`: one per
    /// `/`-separated name when there is a name for every command, else the whole
    /// row for the first command.
    fn targets(&self, row: Rect) -> Vec<(Rect, &ClientShellCommand)> {
        let names: Vec<&str> = self.description.split(" / ").collect();
        if names.len() < 2 || names.len() != self.commands.len() {
            return vec![(row, self.commands[0])];
        }
        let mut out = Vec::new();
        let mut start = row.x;
        let mut x = row.x + 3;
        for (index, name) in names.iter().enumerate() {
            x = x.saturating_add(display_width(name));
            // Each target ends halfway through the ` / ` after its name; the
            // last one runs to the end of the row.
            let end = if index + 1 == names.len() {
                row.right()
            } else {
                (x + 1).min(row.right())
            };
            out.push((
                Rect::new(start, row.y, end.saturating_sub(start), 1),
                self.commands[index],
            ));
            start = end;
            x = x.saturating_add(3);
        }
        out
    }
}

/// Rows for the tool commands, one per description, in configured order.
pub(super) fn tools(snapshot: Option<&ClientShellSnapshot>) -> Vec<Tool<'_>> {
    let mut rows: Vec<(Tool<'_>, Vec<&str>)> = Vec::new();
    for command in tool_commands(snapshot) {
        let description = command.description.as_deref().unwrap_or_default().trim();
        let hint = key_hint(&command.binding_label);
        match rows
            .iter_mut()
            .find(|(tool, _)| tool.description == description)
        {
            Some((tool, hints)) => {
                tool.commands.push(command);
                hints.push(hint);
            }
            None => rows.push((
                Tool {
                    description,
                    commands: vec![command],
                    hint: String::new(),
                },
                vec![hint],
            )),
        }
    }
    rows.into_iter()
        .map(|(tool, hints)| Tool {
            hint: join_hints(&hints),
            ..tool
        })
        .collect()
}

/// `shift+h` and `shift+b` read as `shift+h/b`; keys without a shared modifier
/// read as `a/b`. Empty hints are skipped.
fn join_hints(hints: &[&str]) -> String {
    let hints: Vec<&str> = hints.iter().copied().filter(|h| !h.is_empty()).collect();
    let Some(first) = hints.first() else {
        return String::new();
    };
    let modifiers = |hint: &str| hint.rfind('+').map_or("", |at| &hint[..=at]).to_owned();
    let shared = modifiers(first);
    if !shared.is_empty() && hints.iter().all(|hint| modifiers(hint) == shared) {
        let keys: Vec<&str> = hints.iter().map(|hint| &hint[shared.len()..]).collect();
        format!("{shared}{}", keys.join("/"))
    } else {
        hints.join("/")
    }
}

/// Commands worth a button: ones that open a tool and carry a description to show.
fn tool_commands(snapshot: Option<&ClientShellSnapshot>) -> Vec<&ClientShellCommand> {
    snapshot
        .map(|snapshot| {
            snapshot
                .commands
                .iter()
                // The office binding has its own row in the agents section.
                .filter(|command| !super::agent_sidebar::is_office_command(command))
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
    match tools(snapshot).len().min(u16::MAX as usize - 1) as u16 {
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
    for (offset, tool) in tools(snapshot).into_iter().enumerate() {
        let y = area.y + 1 + offset as u16;
        if y >= area.bottom() {
            break;
        }
        let row = Rect::new(area.x, y, area.width.saturating_sub(TOGGLE_GUTTER), 1);
        let hint = tool.hint.as_str();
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
            &format!(" › {}", tool.description),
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
            for (target, command) in tool.targets(row) {
                hits.tools
                    .push((target, command.command_id.clone(), command.action));
            }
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
    fn bindings_with_one_description_share_a_row() {
        let mut snapshot = super::super::tests::snapshot();
        snapshot.commands = vec![
            command("a", ClientShellCommandAction::PluginAction, Some("argus")),
            command(
                "shift+h",
                ClientShellCommandAction::Popup,
                Some("handoff / return"),
            ),
            command(
                "shift+b",
                ClientShellCommandAction::Popup,
                Some("handoff / return "),
            ),
        ];
        let rows = tools(Some(&snapshot))
            .iter()
            .map(|tool| {
                (
                    tool.description,
                    tool.hint.clone(),
                    tool.commands[0].command_id.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![
                ("argus", "a".to_owned(), "a".to_owned()),
                (
                    "handoff / return",
                    "shift+h/b".to_owned(),
                    "shift+h".to_owned()
                ),
            ]
        );
        assert_eq!(wanted_rows(Some(&snapshot)), 3);
    }

    #[test]
    fn each_named_binding_gets_its_own_click_target() {
        let mut snapshot = super::super::tests::snapshot();
        snapshot.commands = vec![
            command(
                "shift+h",
                ClientShellCommandAction::Popup,
                Some("handoff / return"),
            ),
            command(
                "shift+b",
                ClientShellCommandAction::Popup,
                Some("handoff / return"),
            ),
            command("a", ClientShellCommandAction::PluginAction, Some("argus")),
        ];
        let rows = tools(Some(&snapshot));
        let row = Rect::new(0, 5, 30, 1);
        // ` › handoff / return`: `handoff` ends at column 10.
        let targets = rows[0]
            .targets(row)
            .into_iter()
            .map(|(rect, command)| (rect.x, rect.width, command.command_id.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(targets, vec![(0, 11, "shift+h"), (11, 19, "shift+b")]);
        let whole = rows[1].targets(row);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].0, row);
    }

    #[test]
    fn joined_hints_keep_a_shared_modifier_once() {
        assert_eq!(join_hints(&["shift+h", "shift+b"]), "shift+h/b");
        assert_eq!(join_hints(&["a", "shift+b"]), "a/shift+b");
        assert_eq!(join_hints(&["", "m"]), "m");
        assert_eq!(join_hints(&[]), "");
    }

    #[test]
    fn hints_drop_the_shared_prefix() {
        assert_eq!(key_hint("prefix+shift+s"), "shift+s");
        assert_eq!(key_hint("cmd+9"), "cmd+9");
    }
}
