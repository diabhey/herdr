//! Terminal palette. Every color is either the terminal default (`Reset`) or one
//! of the 16 ANSI slots, so the pane follows whatever theme herdr and the host
//! terminal use, light or dark.

use ratatui::style::{Color, Modifier, Style};

/// Comment-grade text: closed ports, hints, secondary labels.
pub const SUBDUED: Color = Color::DarkGray;
/// Brand accent: the title chip, open ports, keys you can press.
pub const ACCENT: Color = Color::Green;
pub const INFO: Color = Color::Blue;
/// Open ports worth a second look.
pub const WARN: Color = Color::Yellow;
pub const DANGER: Color = Color::Red;

/// The title chip: accent in reverse video, readable on any theme.
pub fn chip() -> Style {
    Style::new()
        .fg(ACCENT)
        .add_modifier(Modifier::REVERSED | Modifier::BOLD)
}
