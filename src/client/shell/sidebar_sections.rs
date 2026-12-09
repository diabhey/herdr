//! Collapsible sidebar sections: spaces on top, agents below, then tools and system
//! widgets at the foot.
//! A collapsed section keeps only its header row and gives its space to the others.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SidebarSection {
    Spaces,
    Agents,
    Tools,
    System,
}

impl SidebarSection {
    const ALL: [Self; 4] = [Self::Spaces, Self::Agents, Self::Tools, Self::System];

    fn name(self) -> &'static str {
        match self {
            Self::Spaces => "spaces",
            Self::Agents => "agents",
            Self::Tools => "tools",
            Self::System => "system",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CollapsedSidebarSections {
    spaces: bool,
    agents: bool,
    tools: bool,
    system: bool,
}

impl CollapsedSidebarSections {
    pub(crate) fn contains(self, section: SidebarSection) -> bool {
        match section {
            SidebarSection::Spaces => self.spaces,
            SidebarSection::Agents => self.agents,
            SidebarSection::Tools => self.tools,
            SidebarSection::System => self.system,
        }
    }

    pub(crate) fn toggle(&mut self, section: SidebarSection) {
        let flag = match section {
            SidebarSection::Spaces => &mut self.spaces,
            SidebarSection::Agents => &mut self.agents,
            SidebarSection::Tools => &mut self.tools,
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
    pub(super) tools: Option<Rect>,
    pub(super) system: Option<Rect>,
    /// The draggable spaces/agents divider; empty while either is collapsed.
    pub(super) divider: Rect,
}

/// Expanded heights, including each block's header row; 0 hides the block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FootRows {
    pub(super) tools: u16,
    pub(super) system: u16,
}

pub(super) fn sidebar_section_layout(
    area: Rect,
    split_ratio: f32,
    collapsed: CollapsedSidebarSections,
    foot: FootRows,
) -> SidebarSectionLayout {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return SidebarSectionLayout::default();
    }
    let spaces_collapsed = collapsed.contains(SidebarSection::Spaces);
    let agents_collapsed = collapsed.contains(SidebarSection::Agents);
    let wanted = |rows: u16, section| match rows {
        0 => 0,
        _ if collapsed.contains(section) => 1,
        rows => rows,
    };
    let tools_wanted = wanted(foot.tools, SidebarSection::Tools);
    let system_wanted = wanted(foot.system, SidebarSection::System);
    // Tools come first: they are short and are buttons, while system rows can be trimmed.
    let allocate = |available: u16| {
        let tools = tools_wanted.min(available);
        (tools, system_wanted.min(available - tools))
    };
    let stack_foot = |area: Rect, (tools, system): (u16, u16)| {
        let (rest, system) = take_bottom(area, system);
        let (rest, tools) = take_bottom(rest, tools);
        (rest, tools, system)
    };

    if !spaces_collapsed && !agents_collapsed {
        let (spaces, detail) = crate::ui::expanded_sidebar_sections(area, split_ratio);
        let heights = allocate(detail.height.saturating_sub(MIN_AGENT_ROWS));
        let (agents, tools, system) = stack_foot(detail, heights);
        return SidebarSectionLayout {
            spaces,
            agents,
            tools,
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
    let heights = allocate(content.height.saturating_sub(spaces_height + agents_height));
    let (rest, tools, system) = stack_foot(content, heights);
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
        tools,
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
) -> u16 {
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
    label_width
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

/// Heights the user dragged the tools and system blocks to; `None` shows every row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FootRowLimits {
    pub(crate) tools: Option<u16>,
    pub(crate) system: Option<u16>,
}

/// An expanded block keeps its header and at least one row.
const MIN_FOOT_ROWS: u16 = 2;

impl FootRowLimits {
    fn slot(&mut self, section: SidebarSection) -> Option<&mut Option<u16>> {
        match section {
            SidebarSection::Tools => Some(&mut self.tools),
            SidebarSection::System => Some(&mut self.system),
            SidebarSection::Spaces | SidebarSection::Agents => None,
        }
    }

    /// The block's height given its full height: the dragged limit, never more than full.
    pub(super) fn apply(self, section: SidebarSection, full: u16) -> u16 {
        let limit = match section {
            SidebarSection::Tools => self.tools,
            SidebarSection::System => self.system,
            SidebarSection::Spaces | SidebarSection::Agents => None,
        };
        match limit {
            Some(limit) if full > 0 => limit.clamp(MIN_FOOT_ROWS.min(full), full),
            _ => full,
        }
    }

    /// Sets the height from a drag; reaching the full height clears the limit.
    fn set(&mut self, section: SidebarSection, height: u16, full: u16) -> bool {
        let next = height.clamp(MIN_FOOT_ROWS.min(full), full.max(1));
        let next = (next < full).then_some(next);
        let Some(slot) = self.slot(section) else {
            return false;
        };
        let changed = *slot != next;
        *slot = next;
        changed
    }
}

/// The top edge of an expanded tools or system block; dragging it resizes the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FootHandle {
    pub(crate) rect: Rect,
    pub(crate) section: SidebarSection,
    /// The block's bottom edge, which stays put while its top moves.
    pub(crate) bottom: u16,
    pub(crate) full_rows: u16,
}

/// Registers the part of a block's header line right of its label as a drag handle.
pub(super) fn register_foot_handle(
    hits: &mut ShellHitMap,
    header: Rect,
    label_width: u16,
    block: Rect,
    section: SidebarSection,
    full_rows: u16,
) {
    let x = header.x.saturating_add(label_width);
    if x >= header.right() {
        return;
    }
    hits.foot_handles.push(FootHandle {
        rect: Rect::new(x, header.y, header.right() - x, 1),
        section,
        bottom: block.bottom(),
        full_rows,
    });
}

impl ClientShellState {
    /// Resizes a tools or system block so its top edge sits on `row`.
    pub(super) fn drag_foot_handle(
        &mut self,
        handle: FootHandle,
        row: u16,
        outcome: &mut ClientShellInput,
    ) {
        let height = handle.bottom.saturating_sub(row);
        if self
            .foot_row_limits
            .set(handle.section, height, handle.full_rows)
        {
            outcome.repaint = true;
        }
    }

    pub(super) fn toggle_sidebar_section(
        &mut self,
        section: SidebarSection,
        outcome: &mut ClientShellInput,
    ) {
        self.collapsed_sidebar_sections.toggle(section);
        match section {
            SidebarSection::Spaces => self.workspace_scroll = 0,
            SidebarSection::Agents => self.agent_scroll = 0,
            SidebarSection::Tools | SidebarSection::System => {}
        }
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 25, 40);

    fn foot(tools: u16, system: u16) -> FootRows {
        FootRows { tools, system }
    }

    fn collapsed(sections: &[SidebarSection]) -> CollapsedSidebarSections {
        let mut collapsed = CollapsedSidebarSections::default();
        for section in sections {
            collapsed.toggle(*section);
        }
        collapsed
    }

    #[test]
    fn expanded_layout_keeps_the_split_and_carves_system_from_agents() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[]), foot(0, 8));
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 20));
        assert_eq!(layout.agents, Rect::new(0, 20, 24, 12));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
        assert!(!layout.divider.is_empty());
    }

    #[test]
    fn collapsed_spaces_give_their_rows_to_agents() {
        let layout =
            sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::Spaces]), foot(0, 8));
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 1));
        assert_eq!(layout.agents, Rect::new(0, 1, 24, 31));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
        assert!(layout.divider.is_empty());
    }

    #[test]
    fn collapsed_agents_give_their_rows_to_spaces() {
        let layout =
            sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::Agents]), foot(0, 8));
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 30));
        assert_eq!(layout.agents, Rect::new(0, 30, 24, 2));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
    }

    #[test]
    fn collapsed_system_keeps_one_header_row() {
        let layout =
            sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::System]), foot(0, 8));
        assert_eq!(layout.agents, Rect::new(0, 20, 24, 19));
        assert_eq!(layout.system, Some(Rect::new(0, 39, 24, 1)));
        let none = sidebar_section_layout(AREA, 0.5, collapsed(&[]), foot(0, 0));
        assert_eq!(none.system, None);
        assert_eq!(none.agents, Rect::new(0, 20, 24, 20));
    }

    #[test]
    fn everything_collapsed_stacks_headers() {
        let all = collapsed(&SidebarSection::ALL);
        let layout = sidebar_section_layout(AREA, 0.5, all, foot(0, 8));
        assert_eq!(layout.spaces, Rect::new(0, 0, 24, 1));
        assert_eq!(layout.agents, Rect::new(0, 1, 24, 2));
        assert_eq!(layout.system, Some(Rect::new(0, 39, 24, 1)));
    }

    #[test]
    fn tools_stack_above_system_and_take_room_first() {
        let layout = sidebar_section_layout(AREA, 0.5, collapsed(&[]), foot(5, 8));
        assert_eq!(layout.agents, Rect::new(0, 20, 24, 7));
        assert_eq!(layout.tools, Some(Rect::new(0, 27, 24, 5)));
        assert_eq!(layout.system, Some(Rect::new(0, 32, 24, 8)));
        let tight =
            sidebar_section_layout(Rect::new(0, 0, 25, 20), 0.5, collapsed(&[]), foot(5, 8));
        assert_eq!(tight.agents, Rect::new(0, 10, 24, 4));
        assert_eq!(tight.tools, Some(Rect::new(0, 14, 24, 5)));
        assert_eq!(tight.system, Some(Rect::new(0, 19, 24, 1)));
        let folded =
            sidebar_section_layout(AREA, 0.5, collapsed(&[SidebarSection::Tools]), foot(5, 8));
        assert_eq!(folded.tools, Some(Rect::new(0, 31, 24, 1)));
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

#[cfg(test)]
mod foot_limit_tests {
    use super::*;

    #[test]
    fn limits_clamp_and_clear_at_full_height() {
        let mut limits = FootRowLimits::default();
        assert_eq!(limits.apply(SidebarSection::System, 11), 11);
        assert!(limits.set(SidebarSection::System, 4, 11));
        assert_eq!(limits.apply(SidebarSection::System, 11), 4);
        assert_eq!(
            limits.apply(SidebarSection::System, 3),
            3,
            "never taller than its rows"
        );
        assert!(limits.set(SidebarSection::System, 0, 11));
        assert_eq!(limits.system, Some(2), "keeps the header and one row");
        assert!(limits.set(SidebarSection::System, 20, 11));
        assert_eq!(limits.system, None, "full height clears the limit");
        assert!(!limits.set(SidebarSection::Agents, 3, 10));
        assert_eq!(limits.apply(SidebarSection::Tools, 0), 0);
    }
}
