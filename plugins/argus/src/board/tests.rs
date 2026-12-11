use super::*;
use crate::sessions::{Event, Kind, Meta};
use crossterm::event::KeyCode;
use ratatui::backend::TestBackend;

fn agent(pane: &str, status: Status) -> Agent {
    Agent {
        target: AgentTarget {
            pane_id: pane.into(),
            terminal_id: format!("term-{pane}"),
            agent: Some("codex".into()),
            agent_session: None,
            machine: None,
        },
        workspace_id: "w1".into(),
        tab_id: Some("w1:t1".into()),
        agent: Some(format!("agent-{pane}")),
        status,
        title: None,
        cwd: None,
    }
}

const SESSION: &str = "/run/a.sock";

fn change(at: i64, pane: &str, status: Option<Status>) -> Transition {
    Transition {
        at,
        session: SESSION.into(),
        pane_id: pane.into(),
        workspace_id: Some("w1".into()),
        agent: Some("claude".into()),
        change: status.map_or(Change::Closed, Change::Status),
    }
}

fn board() -> Board {
    Board::new(true, SESSION.into())
}

fn selected_pane(board: &Board) -> String {
    board
        .selected_lane()
        .map(|lane| lane.pane_id.clone())
        .unwrap_or_default()
}

fn labels() -> Labels {
    Labels {
        workspaces: [("w1".to_string(), "herdr".to_string())].into(),
        tabs: [("w1:t1".to_string(), "1".to_string())].into(),
    }
}

fn agents(agents: Vec<Agent>) -> Feed {
    Feed {
        agents: Some(agents),
        ..Feed::default()
    }
}

fn render(board: &mut Board, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    term.draw(|frame| board.draw(frame, frame.area()))
        .expect("draw board");
    let buffer = term.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn click(board: &mut Board, hit: Hit) -> Outcome {
    render(board, 140, 20);
    let rect = board
        .hits
        .iter()
        .find(|(_, button)| *button == hit)
        .unwrap_or_else(|| panic!("visible button {hit:?}"))
        .0;
    board.click(rect.x, rect.y)
}

fn session(provider: Provider, id: &str, cwd: &str, modified: i64) -> Session {
    Session {
        provider,
        id: id.into(),
        path: PathBuf::from(format!("/t/{id}.jsonl")),
        cwd: Some(cwd.into()),
        title: Some(format!("title {id}")),
        last_prompt: None,
        modified,
        project: sessions::cursor_key(cwd),
        size: 1024,
        profile: String::new(),
    }
}

#[test]
fn deletion_stays_on_the_confirmed_agent_across_reordering() {
    let mut board = board();
    let poll = |a, b| agents(vec![agent("a", a), agent("b", b)]);
    board.ingest(poll(Status::Blocked, Status::Working), 10);
    assert_eq!(board.key(KeyCode::Delete), Outcome::Stay);
    board.ingest(poll(Status::Working, Status::Blocked), 20);
    board.wheel(0, 0, 1);
    assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
    assert_eq!(board.key(KeyCode::Char('p')), Outcome::Stay);
    assert_eq!(board.key(KeyCode::Char('r')), Outcome::Stay);
    assert_eq!(
        board.key(KeyCode::Char('y')),
        Outcome::Delete(agent("a", Status::Working).target, None)
    );
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
}

#[test]
fn delete_is_cancelled_when_the_target_changes() {
    let mut board = board();
    board.ingest(agents(vec![agent("a", Status::Working)]), 10);
    board.key(KeyCode::Char('d'));
    let mut replacement = agent("a", Status::Working);
    replacement.target.terminal_id = "different".into();
    board.ingest(agents(vec![replacement]), 20);
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    board.ingest(agents(vec![agent("a", Status::Working)]), 21);
    board.key(KeyCode::Char('d'));
    let mut new_session = agent("a", Status::Working);
    new_session.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "new"}));
    board.ingest(agents(vec![new_session]), 22);
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    board.key(KeyCode::Char('d'));
    board.ingest(agents(vec![]), 30);
    assert!(board.pending.is_none());
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
}

#[test]
fn shortcuts_and_mouse_controls_target_the_selected_live_agent() {
    let mut board = board();
    board.key(KeyCode::Char('?'));
    board.ingest(agents(vec![agent("a", Status::Working)]), 10);
    let target = agent("a", Status::Working).target;
    assert_eq!(
        click(&mut board, Hit::Key('p')),
        Outcome::Pause(target.clone())
    );
    assert_eq!(
        board.key(KeyCode::Char('p')),
        Outcome::Pause(target.clone())
    );
    assert_eq!(
        click(&mut board, Hit::Key('r')),
        Outcome::Resume(target.clone())
    );
    assert_eq!(click(&mut board, Hit::Open), Outcome::Jump(target.clone()));
    assert_eq!(click(&mut board, Hit::Key('d')), Outcome::Stay);
    assert_eq!(click(&mut board, Hit::Cancel), Outcome::Stay);
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    click(&mut board, Hit::Key('d'));
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    click(&mut board, Hit::Key('d'));
    assert_eq!(
        click(&mut board, Hit::Confirm),
        Outcome::Delete(target, None)
    );
}

#[test]
fn saved_machines_with_agents_get_a_section_and_route_actions_there() {
    let mut board = board();
    board.ingest(agents(vec![agent("w1:p1", Status::Working)]), 1000);
    board.set_machines(
        vec![
            Machine {
                id: "m1".into(),
                label: "laptop".into(),
                enabled: true,
                ..Machine::default()
            },
            Machine {
                id: "m2".into(),
                label: "idle-box".into(),
                enabled: true,
                ..Machine::default()
            },
        ],
        1000,
    );
    let mut remote = agent("w1:p1", Status::Blocked);
    remote.target.machine = Some("m1".into());
    board.ingest_remote("m1", Ok((vec![remote.clone()], Some(labels()))), 1000);
    board.ingest_remote("m2", Err("refused".into()), 1000);

    // The idle machine has no agents, so it gets no section.
    assert_eq!(
        board.entries(),
        [
            Entry::Lane(0),
            Entry::Section("laptop".into()),
            Entry::Lane(1)
        ]
    );
    // The blocked remote agent is the most urgent; acting on it carries the
    // machine so herdr routes the call there.
    assert_eq!(
        board.key(KeyCode::Char('p')),
        Outcome::Pause(remote.target.clone())
    );
    assert_eq!(
        board.key(KeyCode::Enter),
        Outcome::Jump(remote.target.clone())
    );

    board.ingest_remote("m1", Err("ssh: timeout".into()), 1010);
    assert!(
        board
            .entries()
            .contains(&Entry::Section("laptop · unreachable, last known".into()))
    );

    board.set_machines(Vec::new(), 1020);
    assert!(
        board
            .lanes
            .iter()
            .all(|lane| !lane.session.starts_with(MACHINE))
    );
}

#[test]
fn closed_panes_stay_hidden_until_asked_for() {
    let mut board = board();
    let journal = vec![
        change(900, "gone", Some(Status::Working)),
        change(950, "gone", None),
    ];
    board.ingest(
        Feed {
            agents: Some(vec![agent("a", Status::Working)]),
            transitions: journal,
            ..Feed::default()
        },
        1000,
    );
    assert_eq!(board.entries(), [Entry::Lane(0)]);
    board.key(KeyCode::Char('c'));
    assert_eq!(
        board.entries(),
        [
            Entry::Lane(0),
            Entry::Section("closed panes".into()),
            Entry::Lane(1)
        ]
    );
    assert_eq!(board.lanes[1].pane_id, "gone");
}

#[test]
fn lanes_put_the_longest_wait_first_and_keep_recent_closed_panes() {
    let journal = [
        change(100, "p1", Some(Status::Blocked)),
        change(500, "p2", Some(Status::Blocked)),
        change(200, "p3", Some(Status::Working)),
        change(300, "gone", Some(Status::Working)),
        change(400, "gone", None),
        change(10, "ancient", Some(Status::Working)),
        change(20, "ancient", None),
    ];
    let agents = [
        agent("p2", Status::Blocked),
        agent("p3", Status::Working),
        agent("p1", Status::Blocked),
    ];
    let lanes = build_lanes(
        &journal,
        Some(&agents),
        SESSION,
        &HashMap::new(),
        &labels(),
        600,
        100,
    );
    let order: Vec<_> = lanes.iter().map(|lane| lane.pane_id.as_str()).collect();
    assert_eq!(order, ["p1", "p2", "p3", "gone"]);
    assert_eq!(lanes[0].place, "herdr/1");
    assert_eq!(lanes[0].current_for(600), 500);
    assert_eq!(lanes[3].live, None);
}

#[test]
fn next_waiting_cycles_through_waiting_agents_only() {
    let mut board = board();
    board.ingest(
        agents(vec![
            agent("a", Status::Blocked),
            agent("b", Status::Done),
            agent("c", Status::Working),
        ]),
        1000,
    );
    let mut visited = Vec::new();
    for _ in 0..3 {
        board.next_waiting();
        visited.push(selected_pane(&board));
    }
    assert_eq!(visited, ["b", "a", "b"]);
}

#[test]
fn observed_status_survives_polls_until_it_changes() {
    let mut board = board();
    let poll = |status| agents(vec![agent("a", status)]);
    board.ingest(poll(Status::Working), 100);
    board.ingest(poll(Status::Working), 160);
    assert_eq!(board.lanes[0].current_for(160), 60);
    board.ingest(poll(Status::Blocked), 170);
    assert_eq!(board.lanes[0].current_for(200), 30);
    assert_eq!(board.lanes[0].segments.len(), 2);
}

#[test]
fn selection_follows_the_most_urgent_lane_until_the_user_picks() {
    let mut board = board();
    let poll = |a, b| agents(vec![agent("a", a), agent("b", b)]);
    board.ingest(poll(Status::Blocked, Status::Working), 100);
    assert_eq!(selected_pane(&board), "a");
    board.ingest(poll(Status::Working, Status::Blocked), 110);
    assert_eq!(selected_pane(&board), "b");
    board.key(KeyCode::Down);
    assert_eq!(selected_pane(&board), "a");
    board.ingest(poll(Status::Blocked, Status::Working), 120);
    assert_eq!(selected_pane(&board), "a");
}

#[test]
fn the_same_pane_id_in_another_session_is_a_separate_lane() {
    let elsewhere = |at, status| Transition {
        session: "/run/b.sock".into(),
        ..change(at, "p1", Some(status))
    };
    let journal = [
        change(50, "p1", Some(Status::Working)),
        elsewhere(100, Status::Blocked),
        elsewhere(150, Status::Working),
    ];
    let agents = [agent("p1", Status::Working)];
    let lanes = build_lanes(
        &journal,
        Some(&agents),
        SESSION,
        &HashMap::new(),
        &labels(),
        200,
        0,
    );
    let summary: Vec<_> = lanes
        .iter()
        .map(|lane| (lane.session.as_str(), lane.live, lane.segments.len()))
        .collect();
    assert_eq!(
        summary,
        [
            (SESSION, Some(Status::Working), 1),
            ("/run/b.sock", None, 1)
        ]
    );
}

#[test]
fn an_open_board_forgets_observations_older_than_a_day() {
    let mut board = board();
    let day = WINDOWS[WINDOWS.len() - 1];
    for step in 0..200 {
        let status = if step % 2 == 0 {
            Status::Working
        } else {
            Status::Blocked
        };
        board.ingest(agents(vec![agent("a", status)]), step * day / 50);
    }
    assert!(
        board.memory.len() <= 52,
        "memory grew to {}",
        board.memory.len()
    );
}

#[test]
fn live_agents_link_to_their_transcripts_and_the_rest_are_recent_sessions() {
    let mut board = board();
    let now = 100_000;
    let mut claude = agent("a", Status::Working);
    claude.target.agent = Some("claude".into());
    claude.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "c1"}));
    let mut codex = agent("b", Status::Idle);
    codex.target.agent = Some("codex".into());
    codex.cwd = Some("/w".into());
    let mut shell = agent("c", Status::Idle);
    shell.target.agent = Some("aider".into());
    shell.agent = Some("aider".into());
    board.ingest(agents(vec![claude, codex, shell]), now);
    board.key(KeyCode::Char('h'));
    board.set_catalog(vec![
        session(Provider::Claude, "c1", "/elsewhere", now - 10),
        session(Provider::Codex, "x-old", "/w", now - 500),
        session(Provider::Codex, "x-new", "/w", now - 50),
        session(Provider::Cursor, "cu", "/w", now - 60),
        session(Provider::Claude, "ancient", "/w", now - RECENT_SECONDS - 1),
    ]);
    let linked: Vec<_> = board
        .lanes
        .iter()
        .map(|lane| board.session_for(lane).map(|s| s.id.clone()))
        .collect();
    assert_eq!(linked, [Some("c1".into()), Some("x-new".into()), None]);
    let past: Vec<&str> = board
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::Past(index) => Some(board.catalog[*index].id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(past, ["cu", "x-old"]);

    // The working claude agent is most urgent, so its transcript is open.
    assert_eq!(
        board.trace.session.as_ref().map(|s| s.id.as_str()),
        Some("c1")
    );
    board.key(KeyCode::Char('G'));
    assert_eq!(
        board.trace.session.as_ref().map(|s| s.id.as_str()),
        Some("x-old")
    );
    // An agent argus can't read leaves the trace empty with a reason.
    board.key(KeyCode::Char('g'));
    board.key(KeyCode::Down);
    board.key(KeyCode::Down);
    assert_eq!(selected_pane(&board), "c");
    assert!(board.trace.session.is_none());
    let screen = render(&mut board, 140, 16);
    assert!(screen.contains("aider isn't one of them"), "{screen}");
}

#[test]
fn the_trace_shows_events_filters_searches_and_digests() {
    let mut board = board();
    board.key(KeyCode::Char('h'));
    let mut claude = agent("a", Status::Working);
    claude.target.agent = Some("claude".into());
    claude.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "c1"}));
    board.ingest(agents(vec![claude]), 1000);
    assert_eq!(board.key(KeyCode::Char('S')), Outcome::Stay);
    board.set_catalog(vec![session(Provider::Claude, "c1", "/w", 990)]);
    assert_eq!(board.key(KeyCode::Char('S')), Outcome::Stay);
    assert_eq!(
        board.notice.as_deref(),
        Some("Still reading the transcript.")
    );
    let event = |kind, label: &str, text: &str| Event {
        at: Some(990),
        actor: None,
        kind,
        label: label.into(),
        text: text.into(),
    };
    board.ingest_trace(TraceUpdate {
        path: "/t/c1.jsonl".into(),
        reset: true,
        meta: Meta {
            title: Some("Fix the login".into()),
            ..Meta::default()
        },
        events: vec![
            event(Kind::Prompt, "", "please fix login"),
            event(Kind::Tool, "Bash", "cargo test"),
            event(Kind::Reply, "", "fixed"),
        ],
        error: None,
    });
    // The conversation by default; tool calls wait behind `f`.
    let screen = render(&mut board, 140, 16);
    for needle in [
        "Fix the login",
        "❯ please fix login",
        "⏺ fixed",
        "2 of 3 events",
    ] {
        assert!(screen.contains(needle), "missing {needle:?}\n{screen}");
    }
    assert!(!screen.contains("cargo test"), "{screen}");
    board.key(KeyCode::Char('f'));
    let screen = render(&mut board, 140, 16);
    assert!(screen.contains("▸ Bash cargo test"), "{screen}");
    assert!(screen.contains("3 events"), "{screen}");
    board.key(KeyCode::Char('f'));
    board.key(KeyCode::Char('/'));
    assert!(board.editing());
    for c in "cargo".chars() {
        board.key(KeyCode::Char(c));
    }
    board.key(KeyCode::Enter);
    assert_eq!(board.trace.shown(), 1);
    // q is a search character while typing, and quits once the search is done.
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    assert_eq!(board.trace.search, "");
    match board.key(KeyCode::Char('S')) {
        Outcome::Digest { name, text } => {
            assert_eq!(name, "claude-c1");
            assert!(text.contains("# Fix the login"), "{text}");
        }
        other => panic!("expected a digest, got {other:?}"),
    }
}

#[test]
fn terminal_titles_lose_their_spinners() {
    assert_eq!(
        clean_title("✳ Herd notification sound"),
        "Herd notification sound"
    );
    assert_eq!(clean_title("⠂ 12 files"), "12 files");
}

#[test]
fn fit_pads_and_truncates() {
    assert_eq!(fit("claude", 8), "claude  ");
    assert_eq!(fit("claude-code", 8), "claude… ");
    assert_eq!(fit("x", 0), "");
}

#[test]
#[ignore = "prints the agents screen for a visual check"]
fn print_board() {
    let now = 100_000;
    let mut board = board();
    let mut claude = agent("w1:p1", Status::Blocked);
    claude.target.agent = Some("claude".into());
    claude.agent = Some("claude".into());
    claude.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "c1"}));
    let mut codex = agent("w1:p2", Status::Working);
    codex.agent = Some("codex".into());
    codex.cwd = Some("/w".into());
    codex.title = Some("⠂ Fix copilot detection".into());
    board.ingest(
        Feed {
            agents: Some(vec![claude, codex]),
            labels: Some(labels()),
            transitions: vec![
                change(now - 1500, "w1:p1", Some(Status::Working)),
                change(now - 41, "w1:p1", Some(Status::Blocked)),
            ],
            error: None,
        },
        now,
    );
    board.set_catalog(vec![
        session(Provider::Claude, "c1", "/w", now - 5),
        session(Provider::Cursor, "cu", "/Users/me/hive/app", now - 7200),
    ]);
    let event = |at, kind, label: &str, text: &str| Event {
        at: Some(at),
        actor: None,
        kind,
        label: label.into(),
        text: text.into(),
    };
    board.ingest_trace(TraceUpdate {
        path: "/t/c1.jsonl".into(),
        reset: true,
        meta: Meta {
            title: Some("Herd notification sound".into()),
            model: Some("claude-opus-5-5".into()),
            cwd: Some("/w".into()),
            truncated: false,
        },
        events: vec![
            event(now - 300, Kind::Prompt, "", "herd notification sound"),
            event(now - 290, Kind::Thinking, "", "Find where sounds play"),
            event(now - 280, Kind::Tool, "Bash", "grep -rn sound src"),
            event(now - 279, Kind::Result, "Bash", "src/sound.rs:1: Sound notifications"),
            event(now - 200, Kind::Reply, "", "Herdr plays two built-in sounds: done and request. Override them under [ui.sound] in config.toml."),
            event(now - 100, Kind::Prompt, "", "I want a robot saying done"),
        ],
        error: None,
    });
    println!("{}", render(&mut board, 130, 14));
}

#[test]
#[ignore = "renders this machine's live agents and transcripts"]
fn print_live_board() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let mut board = Board::new(false, host::server_socket().unwrap_or_default());
    board.ingest(
        Feed {
            agents: host::agents(None).ok(),
            labels: host::labels(None).ok(),
            ..Feed::default()
        },
        now,
    );
    let home = dirs::home_dir().expect("home");
    board.set_catalog(sessions::Catalog::new(home).scan(now - 30 * 86_400));
    if let Some(session) = board.trace.session.clone() {
        let mut reader = sessions::parse::Reader::new(session.clone());
        let events = reader.poll().expect("read transcript");
        board.ingest_trace(TraceUpdate {
            path: session.path,
            reset: true,
            meta: reader.meta.clone(),
            events,
            error: None,
        });
    }
    println!("{}", render(&mut board, 160, 40));
    board.key(KeyCode::Char('X'));
    let screen = render(&mut board, 160, 40);
    println!("{}", screen.lines().last().unwrap_or_default());
}

#[test]
fn a_past_session_goes_to_the_trash_only_after_yes() {
    let mut board = board();
    board.key(KeyCode::Char('h'));
    let now = 100_000;
    board.ingest(agents(vec![]), now);
    let old = session(Provider::Codex, "old", "/w", now - 60);
    board.set_catalog(vec![old.clone()]);
    assert_eq!(
        board.trace.session.as_ref().map(|s| s.id.as_str()),
        Some("old")
    );
    assert_eq!(board.key(KeyCode::Char('d')), Outcome::Stay);
    let screen = render(&mut board, 140, 12);
    assert!(
        screen.contains("Move this codex session (1.0 KB) to the Trash?"),
        "{screen}"
    );
    assert_eq!(board.key(KeyCode::Char('n')), Outcome::Stay);
    board.key(KeyCode::Char('d'));
    assert_eq!(
        click(&mut board, Hit::Confirm),
        Outcome::Trash(vec![old.clone()])
    );
    board.forget(&[old]);
    assert!(board.entries().is_empty());
}

#[test]
fn cleanup_picks_an_age_counts_first_and_spares_open_panes() {
    let mut board = board();
    let now = 100 * 86_400;
    let mut claude = agent("a", Status::Idle);
    claude.target.agent = Some("claude".into());
    claude.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "live"}));
    board.ingest(agents(vec![claude]), now);
    board.set_catalog(vec![
        session(Provider::Claude, "live", "/w", now - 40 * 86_400),
        session(Provider::Claude, "month", "/w", now - 40 * 86_400),
        session(Provider::Codex, "week", "/w", now - 10 * 86_400),
        session(Provider::Cursor, "today", "/w", now - 3600),
    ]);
    let ids = |sessions: Vec<Session>| sessions.into_iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(ids(board.cleanup_candidates(7)), ["week", "month"]);
    assert_eq!(ids(board.cleanup_candidates(30)), ["month"]);

    board.key(KeyCode::Char('X'));
    let screen = render(&mut board, 160, 12);
    assert!(screen.contains("1 7 days: 2, 2.0 KB"), "{screen}");
    assert!(screen.contains("3 90 days: 0, 0 B"), "{screen}");
    // An age with nothing to clean says so instead of asking.
    board.key(KeyCode::Char('3'));
    assert!(board.pending.is_none());
    assert_eq!(
        board.notice.as_deref(),
        Some("No sessions older than 90 days.")
    );

    board.key(KeyCode::Char('X'));
    assert_eq!(click(&mut board, Hit::Key('2')), Outcome::Stay);
    let screen = render(&mut board, 160, 12);
    assert!(
        screen.contains("Move 1 session older than 30 days"),
        "{screen}"
    );
    match board.key(KeyCode::Char('y')) {
        Outcome::Trash(sessions) => assert_eq!(ids(sessions), ["month"]),
        other => panic!("expected trash, got {other:?}"),
    }
}

#[test]
fn h_lists_every_session_not_only_recent_ones() {
    let mut board = board();
    assert!(board.entries().is_empty());
    board.key(KeyCode::Char('h'));
    let now = 100 * 86_400;
    board.ingest(agents(vec![]), now);
    board.set_catalog(vec![
        session(Provider::Claude, "new", "/w", now - 60),
        session(Provider::Claude, "old", "/w", now - 50 * 86_400),
    ]);
    assert_eq!(board.entries().len(), 2);
    board.key(KeyCode::Char('h'));
    assert_eq!(board.entries()[0], Entry::Section("all sessions".into()));
    assert_eq!(board.entries().len(), 3);
}

#[test]
fn ending_an_agent_can_delete_its_session_too() {
    let mut board = board();
    let mut claude = agent("a", Status::Idle);
    claude.target.agent = Some("claude".into());
    claude.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "c1"}));
    let target = claude.target.clone();
    board.ingest(agents(vec![claude]), 1000);
    let transcript = session(Provider::Claude, "c1", "/w", 990);
    board.set_catalog(vec![transcript.clone()]);
    // The footer offers `d` without `?`.
    assert!(render(&mut board, 120, 10).contains("d end"));
    board.key(KeyCode::Char('d'));
    let screen = render(&mut board, 160, 10);
    assert!(screen.contains("t End and delete its session"), "{screen}");
    assert_eq!(
        board.key(KeyCode::Char('t')),
        Outcome::Delete(target, Some(transcript))
    );
    assert!(board.pending.is_none());
}
