use super::*;
use crate::client::shell::sidebar_sections::SidebarSection;
use crossterm::event::{MouseButton, MouseEventKind};

fn click(state: &mut ClientShellState, rect: Rect) -> ClientShellInput {
    state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x,
        row: rect.y,
        modifiers: KeyModifiers::empty(),
    })])
}

fn toggle(state: &ClientShellState, section: SidebarSection) -> Rect {
    state
        .hits
        .sidebar_section_toggles
        .iter()
        .find(|(_, candidate)| *candidate == section)
        .map(|(rect, _)| *rect)
        .expect("section toggle")
}

#[test]
fn clicking_section_headers_collapses_them_and_persists() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-sections-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("sidebar frame");
    assert!(!state.hits.workspaces.is_empty());
    assert!(!state.hits.sidebar_section_divider.is_empty());

    let spaces = toggle(&state, SidebarSection::Spaces);
    let outcome = click(&mut state, spaces);
    assert!(outcome.repaint);
    assert!(outcome.actions.is_empty());
    state.compose(106, 30).expect("collapsed spaces frame");
    assert!(state.hits.workspaces.is_empty());
    assert!(state.hits.sidebar_section_divider.is_empty());
    assert!(
        !state.hits.global_launcher.is_empty(),
        "menu stays on the collapsed header"
    );
    assert_eq!(
        toggle(&state, SidebarSection::Agents).y,
        2,
        "agents move up under the one-row spaces header"
    );

    let reloaded = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert!(reloaded
        .collapsed_sidebar_sections
        .contains(SidebarSection::Spaces));

    let spaces = toggle(&state, SidebarSection::Spaces);
    click(&mut state, spaces);
    state.compose(106, 30).expect("expanded spaces frame");
    assert!(!state.hits.workspaces.is_empty());
    std::fs::remove_file(path).expect("remove sidebar section preferences");
}

fn mouse(state: &mut ClientShellState, kind: MouseEventKind, column: u16, row: u16) {
    state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })]);
}

#[test]
fn dragging_the_system_line_resizes_it_and_persists() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-foot-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.receive_system_readings(crate::client::shell::SystemReadings::default());
    state.compose(106, 30).expect("sidebar frame");
    let handle = state
        .hits
        .foot_handles
        .iter()
        .find(|handle| handle.section == SidebarSection::System)
        .copied()
        .expect("system handle");
    assert_eq!(handle.full_rows, 4, "header plus ram, swap and disk");

    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        handle.rect.x,
        handle.rect.y,
    );
    mouse(
        &mut state,
        MouseEventKind::Drag(MouseButton::Left),
        handle.rect.x,
        handle.rect.y + 1,
    );
    mouse(
        &mut state,
        MouseEventKind::Up(MouseButton::Left),
        handle.rect.x,
        handle.rect.y + 1,
    );
    assert_eq!(state.foot_row_limits.system, Some(3));
    state.compose(106, 30).expect("shorter system frame");
    let moved = state
        .hits
        .foot_handles
        .iter()
        .find(|handle| handle.section == SidebarSection::System)
        .copied()
        .expect("system handle after drag");
    assert_eq!(moved.rect.y, handle.rect.y + 1);

    let reloaded = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(reloaded.foot_row_limits.system, Some(3));

    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        moved.rect.x,
        moved.rect.y,
    );
    mouse(
        &mut state,
        MouseEventKind::Drag(MouseButton::Left),
        moved.rect.x,
        0,
    );
    mouse(
        &mut state,
        MouseEventKind::Up(MouseButton::Left),
        moved.rect.x,
        0,
    );
    assert_eq!(
        state.foot_row_limits.system, None,
        "dragging past full height restores it"
    );
    std::fs::remove_file(path).expect("remove sidebar preferences");
}
