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

#[test]
fn the_office_binding_is_a_row_under_the_agents_header_that_opens_it() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let mut projection = snapshot();
    projection.commands = vec![
        crate::protocol::ClientShellCommand {
            command_id: "office-cmd".into(),
            binding_label: "prefix+shift+o".into(),
            binding_labels: vec!["prefix+shift+o".into()],
            action: crate::protocol::ClientShellCommandAction::PluginAction,
            description: Some("office".into()),
        },
        crate::protocol::ClientShellCommand {
            command_id: "files-cmd".into(),
            binding_label: "prefix+f".into(),
            binding_labels: vec!["prefix+f".into()],
            action: crate::protocol::ClientShellCommandAction::Popup,
            description: Some("files".into()),
        },
    ];
    state.set_snapshot(Box::new(projection));
    state.set_pane_surface(surface());
    assert!(state.receive_office_spend(Some(602)));
    assert!(!state.receive_office_spend(Some(602)));
    state.compose(106, 30).expect("sidebar frame");

    let office_rows: Vec<Rect> = state
        .hits
        .tools
        .iter()
        .filter(|(_, id, _)| id == "office-cmd")
        .map(|(rect, _, _)| *rect)
        .collect();
    assert_eq!(office_rows.len(), 1, "one office row, not also a tool row");
    let row = office_rows[0];
    assert!(row.y < state.hits.agent_body.y, "above the agent list");
    assert!(
        state.hits.tools.iter().any(|(_, id, _)| id == "files-cmd"),
        "other tools stay in the tools section"
    );

    let outcome = click(&mut state, row);
    let [ClientShellAction::Endpoint { request, .. }] = &outcome.actions[..] else {
        panic!("expected the office command: {:?}", outcome.actions);
    };
    let crate::api::schema::Method::CommandInvoke(params) = &request.method else {
        panic!("expected a command invocation");
    };
    assert_eq!(params.command_id, "office-cmd");
}

fn office_state() -> ClientShellState {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let mut projection = snapshot();
    projection.commands = vec![crate::protocol::ClientShellCommand {
        command_id: "office-cmd".into(),
        binding_label: "prefix+shift+o".into(),
        binding_labels: vec!["prefix+shift+o".into()],
        action: crate::protocol::ClientShellCommandAction::PluginAction,
        description: Some("office".into()),
    }];
    projection.agents = [
        ("pane_1", "claude", AgentStatus::Working),
        ("pane_2", "codex", AgentStatus::Blocked),
        ("pane_3", "cursor", AgentStatus::Idle),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(n, (pane, agent, status))| crate::protocol::ClientShellAgent {
            pane_id: pane.into(),
            workspace_id: "ws_1".into(),
            tab_id: "tab_1".into(),
            name: None,
            display_agent: None,
            agent: Some(agent.into()),
            title: None,
            terminal_title: None,
            terminal_title_stripped: None,
            agent_status: status,
            state_change_seq: n as u64,
            state_labels: Vec::new(),
            tokens: Vec::new(),
            focused: false,
        },
    )
    .collect();
    state.set_snapshot(Box::new(projection));
    state.set_pane_surface(surface());
    state.receive_office_spend(Some(602));
    state
}

#[test]
fn the_office_shortcut_invokes_the_plugin_from_the_visible_pane_each_time() {
    let mut state = office_state();
    for _ in 0..2 {
        let outcome = state.handle_input_bytes(b"\x02O");
        let [ClientShellAction::Endpoint { request, .. }] = &outcome.actions[..] else {
            panic!("expected an office invocation, got {:?}", outcome.actions);
        };
        let crate::api::schema::Method::CommandInvoke(params) = &request.method else {
            panic!("expected command.invoke");
        };
        assert_eq!(params.command_id, "office-cmd");
        assert_eq!(params.pane_id.as_deref(), Some("pane_1"));
        assert_eq!(params.tab_id.as_deref(), Some("tab_1"));
        assert!(outcome.requests.is_empty());
    }
}

#[test]
fn the_office_replaces_the_agent_list_and_swaps_back() {
    let mut state = office_state();
    let frame = state.compose(106, 30).expect("sidebar frame");
    let buffer = frame.to_ratatui_buffer().expect("buffer");
    let sidebar: Vec<String> = (0..30)
        .map(|y| {
            (0..26)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect()
        })
        .collect();
    let text = sidebar.join("\n");
    assert!(text.contains("office"), "the section is the office");
    assert!(text.contains("☰ list"));
    assert!(!state.hits.office_view_toggle.is_empty());
    let desks = state.hits.agents.clone();
    assert!(!desks.is_empty(), "every agent has a desk to click");

    // A desk jumps to its agent; it does not swap views.
    let desk = desks[0].0;
    click(&mut state, desk);
    assert!(state.office_view);

    // The switch shows the list, and `▣` brings the office back.
    let toggle = state.hits.office_view_toggle;
    click(&mut state, toggle);
    assert!(!state.office_view);
    state.compose(106, 30).expect("list frame");
    assert!(
        !state.hits.agent_sort_toggle.is_empty(),
        "the list has its sort toggle"
    );
    let toggle = state.hits.office_view_toggle;
    click(&mut state, toggle);
    assert!(state.office_view);

    // Open floor under the desks shows the list too.
    state.compose(106, 30).expect("office frame");
    let floor = state.hits.office_floor;
    let empty = Rect::new(floor.x, floor.bottom() - 1, 1, 1);
    assert!(!state
        .hits
        .agents
        .iter()
        .any(|(rect, _)| super::super::contains(*rect, (empty.x, empty.y))));
    click(&mut state, empty);
    assert!(!state.office_view);
}

#[test]
fn without_an_office_binding_the_section_stays_the_agent_list() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("sidebar frame");
    assert!(state.hits.office_view_toggle.is_empty());
    assert!(state.hits.office_floor.is_empty());
    assert!(!state.hits.agent_sort_toggle.is_empty());
}
