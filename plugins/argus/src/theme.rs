//! Terminal palette. Every color is either the terminal default (`Reset`) or one
//! of the 16 ANSI slots, so the pane follows whatever theme herdr and the host
//! terminal use, light or dark.

use ratatui::style::{Color, Modifier, Style};

/// Default foreground.
pub const FG: Color = Color::Reset;
/// Comment-grade text: hints, stopped containers, secondary labels.
pub const SUBDUED: Color = Color::DarkGray;

/// Brand accent: titles, healthy state, the active control.
pub const ACCENT: Color = Color::Green;
pub const INFO: Color = Color::Blue;
pub const WARN: Color = Color::Yellow;
pub const DANGER: Color = Color::Red;

// Workspace surfaces use the terminal's own background and foreground.
pub const WORK_BG: Color = Color::Reset;
pub const WORK_PANEL: Color = Color::Reset;
pub const WORK_FG: Color = Color::Reset;
pub const WORK_MUTED: Color = Color::DarkGray;
pub const WORK_BORDER: Color = Color::DarkGray;

/// Active tab or primary button: an accent chip in reverse video, readable on any theme.
pub fn selected() -> Style {
    Style::new()
        .fg(ACCENT)
        .add_modifier(Modifier::REVERSED | Modifier::BOLD)
}
