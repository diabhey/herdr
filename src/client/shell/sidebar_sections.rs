//! Collapsible sidebar sections: spaces on top, agents below, system widgets at the foot.
//! A collapsed section keeps only its header row and gives its space to the others.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidebarSection {
    Spaces,
    Agents,
    System,
}

impl SidebarSection {
    const ALL: [Self; 3] = [Self::Spaces, Self::Agents, Self::System];

    fn name(self) -> &'static str {
        match self {
            Self::Spaces => "spaces",
            Self::Agents => "agents",
            Self::System => "system",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CollapsedSidebarSections {
    spaces: bool,
    agents: bool,
    system: bool,
}

impl CollapsedSidebarSections {
    pub(crate) fn contains(self, section: SidebarSection) -> bool {
        match section {
            SidebarSection::Spaces => self.spaces,
            SidebarSection::Agents => self.agents,
            SidebarSection::System => self.system,
        }
    }

    pub(crate) fn toggle(&mut self, section: SidebarSection) {
        let flag = match section {
            SidebarSection::Spaces => &mut self.spaces,
            SidebarSection::Agents => &mut self.agents,
            SidebarSection::System => &mut self.system,
        };
        *flag = !*flag;
    }

    /// Unknown names are ignored so older and newer clients can share preferences.
    pub(crate) fn from_names(names: &[String]) -> Self {
        let mut collapsed = Self::default();
        for section in SidebarSection::ALL {
            if names.iter().any(|name| name == section.name()) {
                collapsed.toggle(section);
            }
        }
        collapsed
    }

    pub(crate) fn names(self) -> Vec<String> {
        SidebarSection::ALL
            .into_iter()
            .filter(|section| self.contains(*section))
            .map(|section| section.name().to_string())
            .collect()
    }
}

/// The agent list keeps at least its header and a couple of rows while expanded.
const MIN_AGENT_ROWS: u16 = 4;
/// Divider plus header.
const AGENT_HEADER_ROWS: u16 = 2;
const MIN_SPACES_ROWS: u16 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SidebarSectionLayout {
    pub(super) spaces: Rect,
    pub(super) agents: Rect,
    pub(super) system: Option<Rect>,
    /// The draggable spaces/agents divider; empty while either is collapsed.
    pub(super) divider: Rect,
}

/// `system_rows` is the expanded widget height including its header, or 0 without readings.
pub(super) fn sidebar_section_layout(
    area: Rect,
    split_ratio: f32,
    collapsed: CollapsedSidebarSections,
    system_rows: u16,
) -> SidebarSectionLayout {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return SidebarSectionLayout::default();
    }
    let spaces_collapsed = collapsed.contains(SidebarSection::Spaces);
    let agents_collapsed = collapsed.contains(SidebarSection::Agents);
    let system_wanted = match system_rows {
        0 => 0,
        _ if collapsed.contains(SidebarSection::System) => 1,
        rows => rows,
    };

    if !spaces_collapsed && !agents_collapsed {
        let (spaces, detail) = crate::ui::expanded_sidebar_sections(area, split_ratio);
        let system_height = system_wanted.min(detail.height.saturating_sub(MIN_AGENT_ROWS));
        let (agents, system) = take_bottom(detail, system_height);
        return SidebarSectionLayout {
            spaces,
            agents,
            system,
            divider: crate::ui::sidebar_section_divider_rect(area, split_ratio),
        };
    }

    let spaces_height = if spaces_collapsed { 1 } else { MIN_SPACES_ROWS };
    let agents_height = if agents_collapsed {
        AGENT_HEADER_ROWS
    } else {
        MIN_AGENT_ROWS
    };
    let system_height =
        system_wanted.min(content.height.saturating_sub(spaces_height + agents_height));
    let (rest, system) = take_bottom(content, system_height);
    let (spaces, agents) = if spaces_collapsed {
        let agents_height = if agents_collapsed {
            AGENT_HEADER_ROWS.min(rest.height.saturating_sub(1))
        } else {
            rest.height.saturating_sub(1)
        };
        (
            Rect::new(rest.x, rest.y, rest.width, 1.min(rest.height)),
            Rect::new(rest.x, rest.y + 1, rest.width, agents_height),
        )
    } else {
        let (spaces, agents) = take_bottom(rest, AGENT_HEADER_ROWS.min(rest.height));
        (spaces, agents.unwrap_or_default())
    };
    SidebarSectionLayout {
        spaces,
        agents,
        system,
        divider: Rect::default(),
    }
}

fn take_bottom(area: Rect, height: u16) -> (Rect, Option<Rect>) {
    if height == 0 || area.height < height {
        return (area, None);
    }
    let remaining = area.height - height;
    (
        Rect::new(area.x, area.y, area.width, remaining),
        Some(Rect::new(area.x, area.y + remaining, area.width, height)),
    )
}

/// Draws `▾ label` or `▸ label` and registers the header as the section's toggle.
pub(super) fn render_section_header(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    section: SidebarSection,
    label: &str,
    collapsed: bool,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    let chevron = if collapsed { "▸" } else { "▾" };
    let label = format!(" {chevron} {label}");
    let label_width = super::render::display_width(&label).min(width);
    super::render::put_text(
        buffer,
        x,
        y,
        label_width,
        &label,
        Style::default()
            .fg(config.palette.overlay0)
            .add_modifier(Modifier::BOLD),
    );
    if config.mouse_capture && label_width > 0 {
        hits.sidebar_section_toggles
            .push((Rect::new(x, y, label_width, 1), section));
    }
}

/// Keeps the global menu reachable on a collapsed spaces header.
pub(super) fn render_header_menu(
    buffer: &mut Buffer,
    header: Rect,
    attention: bool,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    if !config.mouse_capture || header.is_empty() {
        return;
    }
    let label = if attention { "● menu" } else { "menu" };
    let width = super::render::display_width(label).min(header.width);
    hits.global_launcher = Rect::new(header.right().saturating_sub(width), header.y, width, 1);
    super::render::put_right_text(
        buffer,
        header,
        header.y,
        label,
        Style::default().fg(if attention {
            config.palette.accent
        } else {
            config.palette.overlay0
        }),
    );
}

impl ClientShellState {
    pub(super) fn toggle_sidebar_section(
        &mut self,
        section: SidebarSection,
        outcome: &mut ClientShellInput,
    ) {
        self.collapsed_sidebar_sections.toggle(section);
        match section {
            SidebarSection::Spaces => self.workspace_scroll = 0,
            SidebarSection::Agents => self.agent_scroll = 0,
            SidebarSection::System => {}
        }
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 25, 40);

    fn collapsed(sections: &[SidebarSection]) -> CollapsedSidebarSections {
        let mut collapsed = CollapsedSidebarSections::default();
        for section in sections {
            collapsed.toggle(*section);
        }
        collapsed
    }

    #[test]
    fn expanded_layout_keeps_the_split_and_carves_system_from_agents() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[]), 8);
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 20));
        assert_eq!(layout.agents, Rect::new(0, 20, 24, 12));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
        assert!(!layout.divider.is_empty());
    }

    #[test]
    fn collapsed_spaces_give_their_rows_to_agents() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::Spaces]), 8);
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 1));
        assert_eq!(layout.agents, Rect::new(0, 1, 24, 31));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
        assert!(layout.divider.is_empty());
    }

    #[test]
    fn collapsed_agents_give_their_rows_to_spaces() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::Agents]), 8);
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 30));
        assert_eq!(layout.agents, Rect::new(0, 30, 24, 2));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
    }

    #[test]
    fn collapsed_system_keeps_one_header_row() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::System]), 8);
        assert_eq!(layout.agents, Rect::new(0, 20, 24, 19));
        assert_eq!(layout.system, Some(Rect::new(0, 39, 24, 1)));
        let none = sidebar_section_layout(AREA, 0.5, collapsed(&[]), 0);
        assert_eq!(none.system, None);
        assert_eq!(none.agents, Rect::new(0, 20, 24, 20));
    }

    #[test]
    fn everything_collapsed_stacks_headers() {
        let all = collapsed(&SidebarSection::ALL);
        let layout = sidebar_section_layout(AREA, 0.5, all, 8);
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 1));
        assert_eq!(layout.agents, Rect::new(0, 1, 24, 2));
        assert_eq!(layout.system, Some(Rect::new(0, 39, 24, 1)));
    }

    #[test]
    fn names_round_trip_and_ignore_unknown_sections() {
        let sections = collapsed(&[SidebarSection::Agents, SidebarSection::System]);
        assert_eq!(sections.names(), vec!["agents", "system"]);
        let mut names = sections.names();
        names.push("future".to_string());
        assert_eq!(CollapsedSidebarSections::from_names(&names), sections);
    }
}
