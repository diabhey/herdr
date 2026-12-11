//! The heartbyte palette: blush and rose on deep plum. Backgrounds and plain
//! text stay the terminal's own (`Reset`). Every other color is fixed, so the
//! office looks the same in any terminal. It is made for a dark background.

use ratatui::style::{Color, Modifier, Style};

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Default foreground.
pub const FG: Color = Color::Reset;
/// Comment-grade text: hints, stopped containers, secondary labels.
pub const SUBDUED: Color = rgb(0xab929f);

/// Brand accent: titles, healthy state, the active control.
pub const ACCENT: Color = rgb(0xc8adb9);
pub const INFO: Color = rgb(0xba91a9);
pub const WARN: Color = rgb(0xdeacc0);
pub const DANGER: Color = rgb(0xf08aa5);

/// What a session is doing. One family: the stronger the rose, the more it
/// needs you. herdr's `heartbyte` theme uses the same three.
pub const WORKING: Color = rgb(0xdeacc0);
pub const WAITING: Color = rgb(0xf08aa5);
pub const DONE: Color = rgb(0xedd4d8);

// Workspace surfaces use the terminal's own background and foreground.
pub const WORK_BG: Color = Color::Reset;
pub const WORK_PANEL: Color = Color::Reset;
pub const WORK_FG: Color = Color::Reset;
pub const WORK_MUTED: Color = SUBDUED;
pub const WORK_BORDER: Color = SUBDUED;

/// Active tab or primary button: an accent chip in reverse video, readable on any theme.
pub fn selected() -> Style {
    Style::new()
        .fg(ACCENT)
        .add_modifier(Modifier::REVERSED | Modifier::BOLD)
}
