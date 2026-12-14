use super::*;
use crate::gate::{Grant, Request, Snapshot};
use crate::sessions::evidence::Evidence;
use crate::sessions::team::Member;
use crate::sessions::{Event, Kind, Meta};
use crossterm::event::KeyCode;
use ratatui::backend::TestBackend;
use std::path::Path;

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
        ssh: None,
    }
}

/// A Claude session in `cwd` whose transcript is `<pane>`.
fn claude(pane: &str, status: Status, cwd: &str) -> Agent {
    let mut agent = agent(pane, status);
    agent.target.agent = Some("claude".into());
    agent.target.agent_session = Some(serde_json::json!({"kind": "id", "value": pane}));
    agent.cwd = Some(cwd.into());
    agent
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

/// One floor that takes every folder.
fn one_floor() -> Building {
    crate::building::parse(
        "[[floors]]\nid = \"ground\"\nname = \"Ground\"\n[[harnesses]]\nid = \"codex\"\n",
        Path::new("/home/me"),
    )
    .expect("parses")
}

/// Personal on the ground floor, work above it.
fn two_floors() -> Building {
    crate::building::parse(
        r#"
name = "HQ"
[[floors]]
id = "personal"
name = "Personal"
roots = ["/code"]
harnesses = ["codex"]
[[floors]]
id = "work"
name = "Work"
roots = ["/work"]
harnesses = ["claude-work"]
done_sound = "/sounds/work.mp3"
[[harnesses]]
id = "codex"
[[harnesses]]
id = "claude-work"
kind = "claude"
account = "me@work.example"
"#,
        Path::new("/home/me"),
    )
    .expect("parses")
}

fn board() -> Board {
    Board::new(true, SESSION.into(), one_floor())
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
        last_reply: None,
        modified,
        project: sessions::cursor_key(cwd),
        size: 1024,
        profile: String::new(),
        evidence: Default::default(),
    }
}

fn request(pane: &str, socket: &str, at: i64) -> Request {
    Request {
        pane: pane.into(),
        socket: socket.into(),
        tool: "docker".into(),
        command: "docker compose up -d".into(),
        cwd: "/work/api".into(),
        at,
    }
}

fn member(id: &str, kind: &str, last: i64, done: bool) -> Member {
    Member {
        id: id.into(),
        kind: kind.into(),
        about: format!("{kind} the code"),
        model: Some("haiku".into()),
        started: last - 100,
        last,
        done,
        depth: 1,
    }
}

// ---------- floors ----------

#[test]
fn sessions_are_listed_under_their_floor_with_the_top_floor_first() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![
            claude("home", Status::Working, "/code/herdr"),
            claude("shop", Status::Working, "/work/shop"),
            claude("stray", Status::Idle, "/tmp/scratch"),
        ]),
        1000,
    );
    let listed: Vec<String> = board
        .entries()
        .iter()
        .map(|entry| match entry {
            Entry::Floor(floor) => format!("floor {floor}"),
            Entry::Lane(index) => board.lanes[*index].pane_id.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    // A folder no floor claims lands on the ground floor.
    assert_eq!(listed, ["floor 1", "shop", "floor 0", "home", "stray"]);
    let screen = render(&mut board, 110, 16);
    for needle in [
        "1 · Work",
        "G · Personal",
        "1 session",
        "2 sessions",
        "3 sessions",
    ] {
        assert!(screen.contains(needle), "missing {needle:?}\n{screen}");
    }
    assert!(screen.contains(" HQ"), "{screen}");
}

#[test]
fn a_floor_opens_to_fill_the_office_and_esc_steps_back_out() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![
            claude("home", Status::Working, "/code/herdr"),
            claude("shop", Status::Blocked, "/work/shop"),
        ]),
        1000,
    );
    // The session waiting on you is selected, so its floor is the one in view.
    assert_eq!(selected_pane(&board), "shop");
    assert_eq!(board.selected_level(), Level::Floor(1));
    board.key(KeyCode::Char('z'));
    assert_eq!(board.zoom(), Some(1));
    assert_eq!(board.entries(), [Entry::Floor(1), Entry::Lane(0)]);
    // Down a floor while one is open opens that floor instead.
    board.key(KeyCode::Char('['));
    assert_eq!(board.zoom(), Some(0));
    assert!(board.floor_is_selected(0));
    // Under the ground floor is the server room: the lift goes there, the
    // open floor closes, and Enter walks in.
    assert_eq!(board.key(KeyCode::Char('[')), Outcome::Stay);
    assert_eq!(board.zoom(), None);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(board.key(KeyCode::Enter), Outcome::Docker);
    board.key(KeyCode::Char(']'));
    assert!(board.floor_is_selected(0));
    board.key(KeyCode::Char('z'));
    assert_eq!(board.zoom(), Some(0));
    // Esc leaves the floor first, and the office only after that.
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    assert_eq!(board.zoom(), None);
    assert_eq!(board.key(KeyCode::Esc), Outcome::Quit);
}

#[test]
fn enter_on_a_floor_opens_it_and_n_starts_a_session_there() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![claude("home", Status::Working, "/code/herdr")]),
        1000,
    );
    board.key(KeyCode::Char(']'));
    assert!(board.floor_is_selected(1));
    assert!(render(&mut board, 110, 16).contains("no sessions · n starts one"));
    assert_eq!(board.key(KeyCode::Char('n')), Outcome::Launch(1));
    assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
    assert_eq!(board.zoom(), Some(1));
    assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
    assert_eq!(board.zoom(), None, "Enter on the open floor closes it");
    // From a session, n starts another on that session's floor.
    board.key(KeyCode::Char('['));
    board.key(KeyCode::Char('j'));
    assert_eq!(selected_pane(&board), "home");
    assert_eq!(board.key(KeyCode::Char('n')), Outcome::Launch(0));
}

#[test]
fn a_selected_floor_shows_its_rules() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(agents(vec![]), 1000);
    board.select_floor(1);
    let screen = render(&mut board, 110, 20);
    for needle in [
        "folders  /work",
        "harness  Claude Code · me@work.example",
        "door     sessions ask before they use the server room",
        "done     plays /sounds/work.mp3",
    ] {
        assert!(screen.contains(needle), "missing {needle:?}\n{screen}");
    }
}

#[test]
fn a_new_building_drops_a_floor_that_is_gone() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![claude("shop", Status::Working, "/work/shop")]),
        1000,
    );
    board.set_zoom(Some(1));
    board.select_floor(1);
    board.set_building(one_floor(), None);
    assert_eq!(board.zoom(), None);
    assert_eq!(board.selected_level(), Level::Floor(0));
    assert_eq!(board.lanes[0].floor, Some(0));
}

// ---------- the server-room door ----------

#[test]
fn a_knock_at_the_door_waits_on_you_and_y_lets_the_session_in() {
    let mut board = board();
    board.ingest(
        agents(vec![
            agent("quiet", Status::Working),
            agent("knocker", Status::Working),
            agent("asker", Status::Blocked),
        ]),
        1000,
    );
    assert_eq!(selected_pane(&board), "asker");
    board.set_door(Snapshot {
        requests: vec![request("knocker", SESSION, 900)],
        ..Snapshot::default()
    });
    // It has waited longer than the question, so it comes first.
    assert_eq!(selected_pane(&board), "knocker");
    let screen = render(&mut board, 120, 12);
    assert!(screen.contains("▤ 1 at the door"), "{screen}");
    assert!(screen.contains("▤ wants docker · 1m"), "{screen}");
    assert!(
        screen.contains("▤ knocker wants: docker compose up -d"),
        "{screen}"
    );
    assert_eq!(
        click(&mut board, Hit::Key('x')),
        Outcome::Door(Answer::Refuse {
            socket: SESSION.into(),
            pane: "knocker".into()
        })
    );
    assert_eq!(
        board.key(KeyCode::Char('y')),
        Outcome::Door(Answer::LetIn {
            socket: SESSION.into(),
            pane: "knocker".into()
        })
    );
    // Tab visits everyone waiting on you: the knock, then the question.
    board.key(KeyCode::Tab);
    assert_eq!(selected_pane(&board), "asker");
    board.key(KeyCode::Tab);
    assert_eq!(selected_pane(&board), "knocker");
}

#[test]
fn x_takes_back_what_the_door_answered() {
    let mut board = board();
    board.ingest(agents(vec![agent("a", Status::Working)]), 1000);
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    assert_eq!(
        board.notice.as_deref(),
        Some("This session hasn't asked for the server room.")
    );
    board.set_door(Snapshot {
        grants: vec![Grant {
            pane: "a".into(),
            socket: SESSION.into(),
            at: 900,
            until: 0,
        }],
        ..Snapshot::default()
    });
    assert!(render(&mut board, 120, 10).contains("▤ inside"));
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    assert_eq!(
        board.key(KeyCode::Char('x')),
        Outcome::Door(Answer::StartOver {
            socket: SESSION.into(),
            pane: "a".into()
        })
    );
}

#[test]
fn a_knock_from_a_pane_that_is_not_a_session_here_can_still_be_answered() {
    let mut board = board();
    board.ingest(agents(vec![agent("a", Status::Working)]), 1000);
    board.set_door(Snapshot {
        requests: vec![request(
            "w9:p1",
            "/h/.config/herdr/sessions/work/herdr.sock",
            990,
        )],
        ..Snapshot::default()
    });
    assert_eq!(
        board.entries(),
        [
            Entry::Floor(0),
            Entry::Lane(0),
            Entry::Section("at the server-room door".into()),
            Entry::Knock(0)
        ]
    );
    let screen = render(&mut board, 120, 12);
    assert!(
        screen.contains("▤ api (work)  docker compose up -d"),
        "{screen}"
    );
    board.key(KeyCode::Tab);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(
        board.key(KeyCode::Char('y')),
        Outcome::Door(Answer::LetIn {
            socket: "/h/.config/herdr/sessions/work/herdr.sock".into(),
            pane: "w9:p1".into()
        })
    );
}

// ---------- what the office draws ----------

#[test]
fn the_office_seats_each_session_with_its_agents_evidence_and_door() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    let mut shop = claude("shop", Status::Done, "/work/shop");
    shop.workspace_id = "w2".into();
    shop.tab_id = None;
    board.ingest(
        Feed {
            agents: Some(vec![claude("home", Status::Working, "/code/herdr"), shop]),
            labels: Some(Labels {
                workspaces: [
                    ("w1".to_string(), "herdr".to_string()),
                    ("w2".to_string(), "storefront".to_string()),
                ]
                .into(),
                tabs: [("w1:t1".to_string(), "builder".to_string())].into(),
            }),
            ..Feed::default()
        },
        1000,
    );
    let mut transcript = session(Provider::Claude, "shop", "/work/shop", 990);
    transcript.evidence = Evidence {
        edits: 2,
        checks: vec![("pytest".into(), Some(true))],
    };
    board.set_catalog(vec![
        session(Provider::Claude, "home", "/code/herdr", 995),
        transcript,
    ]);
    board.set_teams(
        [(
            PathBuf::from("/t/home.jsonl"),
            Team {
                members: vec![
                    member("a", "Explore", 999, false),
                    member("b", "Plan", 800, true),
                ],
            },
        )]
        .into(),
    );
    board.set_started(
        [(
            gate::key(SESSION, "home"),
            Started {
                floor: "personal".into(),
                harness: "codex".into(),
                persona: Some("builder".into()),
                at: 500,
            },
        )]
        .into(),
    );
    board.set_door(Snapshot {
        grants: vec![Grant {
            pane: "shop".into(),
            socket: SESSION.into(),
            at: 900,
            until: 0,
        }],
        ..Snapshot::default()
    });
    // What each session spent today and over the days kept, by transcript.
    board.set_books(Some(crate::boardroom::report::Summary {
        today: 5.5,
        week: 30.0,
        floors: vec![4.25, 1.25],
        sessions: [
            (PathBuf::from("/t/home.jsonl"), (4.25, 20.0)),
            (PathBuf::from("/t/shop.jsonl"), (1.25, 10.0)),
        ]
        .into(),
        ..Default::default()
    }));
    let seated = board.occupants();
    let home = seated.iter().find(|s| s.pane_id == "home").expect("home");
    let shop = seated.iter().find(|s| s.pane_id == "shop").expect("shop");
    // The workspace names the desk, and a named tab says what runs there.
    assert_eq!(
        (home.name.as_str(), home.level),
        ("herdr · builder", Level::Floor(0))
    );
    assert_eq!(
        (shop.name.as_str(), shop.level),
        ("storefront", Level::Floor(1))
    );
    assert_eq!((home.team.len(), home.finished), (1, 1));
    assert_eq!(shop.door, Door::Inside);
    assert_eq!(shop.note(), "✓ done · pytest ✓");

    let screen = render(&mut board, 120, 20);
    assert!(screen.contains("1 agent at work"), "{screen}");
    // Dollars: the building today in the header, each floor in its heading,
    // each session in its row.
    assert!(screen.contains("$5.50 today"), "{screen}");
    assert!(screen.contains("1 session · $4.25 today"), "{screen}");
    assert!(
        screen.contains("▤ inside · pytest ✓ · $1.25 · done"),
        "{screen}"
    );
    // The selected session's card and agents are listed under the sessions.
    board.select_pane("home");
    let screen = render(&mut board, 120, 24);
    for needle in [
        "folder   /code/herdr",
        "harness  claude · started as Builder",
        "spent    $4.25 today · $20.00 in 365 days  at API list prices",
    ] {
        assert!(screen.contains(needle), "missing {needle:?}\n{screen}");
    }
    assert!(
        screen.contains("agents of herdr · builder   1 at work, 1 finished"),
        "{screen}"
    );
    assert!(screen.contains("∿ Explore"), "{screen}");
    assert!(screen.contains("✓ Plan"), "{screen}");
    board.select_pane("shop");
    let screen = render(&mut board, 120, 24);
    assert!(
        screen.contains("checks   pytest ✓   2 files edited"),
        "{screen}"
    );
    assert!(screen.contains("door     inside until it ends"), "{screen}");

    // The list is off by default: the building is the list. Three lines stay
    // under it for the counts, the selection as its row would read, and keys.
    assert!(!board.shows_list());
    let mut term = Terminal::new(TestBackend::new(120, 3)).expect("test terminal");
    term.draw(|frame| board.draw_strip(frame, frame.area()))
        .expect("draw strip");
    let buffer = term.backend().buffer().clone();
    let line = |y: u16| -> String {
        (0..120)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    assert!(line(0).contains("$5.50 today"), "{}", line(0));
    assert!(line(1).contains("▸ ✓ storefront"), "{}", line(1));
    assert!(
        line(1).contains("▤ inside · pytest ✓ · $1.25 · done"),
        "{}",
        line(1)
    );
    assert!(line(2).contains("l list"), "{}", line(2));
    // `l` brings the list back, and so does asking for transcripts.
    board.key(KeyCode::Char('l'));
    assert!(board.shows_list());
    board.key(KeyCode::Char('l'));
    assert!(!board.shows_list());
    board.key(KeyCode::Char('h'));
    assert!(board.shows_list());
}

#[test]
fn done_without_a_check_says_so() {
    let mut board = board();
    board.ingest(agents(vec![claude("a", Status::Done, "/w")]), 1000);
    let mut transcript = session(Provider::Claude, "a", "/w", 990);
    transcript.evidence.edits = 3;
    board.set_catalog(vec![transcript]);
    let screen = render(&mut board, 120, 14);
    assert!(screen.contains("3 edits, no checks · done"), "{screen}");
    assert!(
        screen.contains("checks   none run since it was asked   3 files edited"),
        "{screen}"
    );
}

#[test]
fn a_building_file_that_does_not_read_is_said_on_the_board() {
    let mut board = board();
    board.ingest(agents(vec![agent("a", Status::Working)]), 1000);
    board.building_trouble = Some("Building file ignored. unknown field".into());
    assert!(render(&mut board, 120, 10).contains("building file ignored · L loads another"));
    board.key(KeyCode::Char('L'));
    assert!(board.editing());
    board.paste("~/office/building.toml\n");
    assert!(render(&mut board, 120, 10).contains("Building file to load: ~/office/building.toml"));
    board.key(KeyCode::Char('x'));
    board.key(KeyCode::Backspace);
    assert_eq!(
        board.key(KeyCode::Enter),
        Outcome::Load("~/office/building.toml".into())
    );
    assert!(!board.editing());
    board.key(KeyCode::Char('L'));
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    assert!(!board.editing());
}

// ---------- the list ----------

#[test]
fn deletion_stays_on_the_confirmed_session_across_reordering() {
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
fn shortcuts_and_mouse_controls_target_the_selected_live_session() {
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
    // `i` is inspect, as Enter is.
    assert_eq!(board.key(KeyCode::Char('i')), Outcome::Jump(target.clone()));
    assert_eq!(click(&mut board, Hit::Key('d')), Outcome::Stay);
    assert_eq!(click(&mut board, Hit::Cancel), Outcome::Stay);
    // With nothing to confirm, y ends nothing.
    assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    board.notice = None;
    click(&mut board, Hit::Key('d'));
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    click(&mut board, Hit::Key('d'));
    assert_eq!(
        click(&mut board, Hit::Confirm),
        Outcome::Delete(target, None)
    );
}

/// A saved machine, as `herdr machine list` gives it.
fn machine(id: &str, label: &str, target: &str) -> Machine {
    Machine {
        id: id.into(),
        label: label.into(),
        target: target.into(),
        enabled: true,
        ..Machine::default()
    }
}

/// The levels under the server room: each one's name and whether its
/// sessions are current.
fn levels(board: &Board) -> Vec<(String, bool)> {
    board
        .underground_levels()
        .into_iter()
        .map(|under| (under.name, under.current))
        .collect()
}

#[test]
fn a_saved_machine_has_a_level_where_its_terminal_opens() {
    let mut board = board();
    board.set_machines(vec![machine("m1", "studio", "you@studio.local")], 1000);
    // Nothing runs there, and its herdr hasn't answered yet. It still has a
    // level to walk down to.
    let under = board.underground_levels();
    assert_eq!(under.len(), 1);
    assert!(under[0].saved && under[0].current && !under[0].unreachable);
    assert!(board.desks_on(Level::Machine(0)).is_empty());
    // The list has no section for a machine with nothing running.
    assert_eq!(board.entries(), [Entry::Floor(0)]);

    board.select_floor(0);
    board.change_level(false);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    board.change_level(false);
    assert_eq!(board.selected, Some(Selected::Machine("m1".into())));
    // A refresh leaves you standing there.
    board.tick(1001);
    assert_eq!(board.selected_level(), Level::Machine(0));

    // The footer says what Enter does here, once.
    let footer = render(&mut board, 160, 12);
    assert!(footer.contains("⏎ ssh terminal"), "{footer}");
    assert!(!footer.contains("n ssh terminal"), "{footer}");
    assert!(!footer.contains("n new session"), "{footer}");

    // Enter and `n` both open a terminal on it, as it was saved.
    let terminal = Outcome::Terminal {
        machine: "studio".into(),
        destination: "you@studio.local".into(),
    };
    assert_eq!(board.key(KeyCode::Enter), terminal);
    assert_eq!(board.key(KeyCode::Char('n')), terminal);
    assert_eq!(board.terminal_at(0), terminal);
    assert_eq!(board.terminal_at(1), Outcome::Stay);

    // A herdr that stops answering is said so. The level and its key stay:
    // ssh may still get there.
    board.ingest_remote("m1", Err("ssh: timeout".into()), 1010);
    let under = board.underground_levels();
    assert!(under[0].unreachable && under[0].current);
    assert_eq!(board.key(KeyCode::Char('n')), terminal);

    // With a session there, `n` still opens a terminal from its desk.
    let mut remote = agent("w1:p1", Status::Idle);
    remote.target.machine = Some("m1".into());
    board.ingest_remote("m1", Ok((vec![remote], Some(labels()))), 1020);
    board.stand_on(Level::Machine(0), Some(0));
    assert!(board.selected_agent().is_some());
    assert_eq!(board.key(KeyCode::Char('n')), terminal);
    let footer = render(&mut board, 160, 12);
    assert!(footer.contains("⏎ open in a new tab"), "{footer}");
    assert!(footer.contains("n ssh terminal"), "{footer}");

    // Dropped from the saved machines, it loses the level.
    board.set_machines(Vec::new(), 1030);
    assert!(board.underground_levels().is_empty());
    assert_eq!(board.selected_level(), Level::Floor(0));
}

#[test]
fn the_lift_takes_you_back_up_from_a_machine_with_nothing_running() {
    let mut board = board();
    board.ingest(agents(vec![agent("w1:p1", Status::Working)]), 1000);
    board.set_machines(vec![machine("m1", "studio", "studio.local")], 1000);
    // From the ground floor's lift, down past the server room and back.
    board.select_floor(0);
    board.change_level(false);
    board.change_level(false);
    assert_eq!(board.selected, Some(Selected::Machine("m1".into())));
    board.change_level(true);
    board.change_level(true);
    // Still at the lift: there was no desk down there to give you a column.
    assert_eq!(board.selected, Some(Selected::Floor(0)));
    assert_eq!(board.selected_pane(), None);
}

#[test]
fn a_host_that_is_not_saved_has_no_terminal_to_open() {
    let mut board = board();
    board.ingest(
        agents(vec![over_ssh("w1:p1", Status::Idle, "workbox", "/code")]),
        1000,
    );
    let under = board.underground_levels();
    assert!(!under[0].saved);
    // Its name alone doesn't say which user or port reaches it, so the
    // footer offers no terminal there.
    board.stand_on(Level::Machine(0), None);
    let footer = render(&mut board, 160, 12);
    assert!(!footer.contains("ssh terminal"), "{footer}");
    assert!(!footer.contains("n new session"), "{footer}");
    assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
    assert_eq!(board.terminal_at(0), Outcome::Stay);
    assert!(
        board
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("isn't a saved machine")),
        "{:?}",
        board.notice
    );
    // On the server room `n` says where it does something.
    board.stand_on(Level::ServerRoom, None);
    assert_eq!(board.key(KeyCode::Char('n')), Outcome::Stay);
    assert!(board.notice.is_some());
}

/// A Codex session reached through a pane here that runs `ssh <host>`. The
/// pane's own folder is `cwd`.
fn over_ssh(pane: &str, status: Status, host: &str, cwd: &str) -> Agent {
    let mut agent = agent(pane, status);
    agent.cwd = Some(cwd.into());
    agent.ssh = Some(host.into());
    agent
}

#[test]
fn a_session_over_ssh_sits_with_its_machine_and_borrows_nothing_from_the_pane() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    let mut far = over_ssh("w1:p2", Status::Working, "studio", "/code/notes");
    far.title = Some("⠋ storefront".into());
    board.ingest(
        Feed {
            agents: Some(vec![
                claude("w1:p1", Status::Idle, "/code/notes"),
                far.clone(),
            ]),
            labels: Some(labels()),
            ..Feed::default()
        },
        1000,
    );
    // The newest Codex transcript in the pane's own folder is some earlier
    // session's, not this one's. Nor was this one started as what the office
    // once started in that pane.
    let mut old = session(Provider::Codex, "old", "/code/notes", 900);
    old.last_prompt = Some("old ask".into());
    board.set_catalog(vec![old]);
    board.set_started(
        [(
            gate::key(SESSION, "w1:p2"),
            Started {
                floor: "personal".into(),
                harness: "codex".into(),
                persona: Some("builder".into()),
                at: 500,
            },
        )]
        .into(),
    );
    board.set_machines(vec![machine("m1", "Studio", "you@studio")], 1000);

    let lane = board
        .lanes
        .iter()
        .find(|lane| lane.pane_id == "w1:p2")
        .expect("the session over ssh")
        .clone();
    // It is on no floor of this building. It is with the machine it runs
    // on, under the server room, and that machine's cabinet counts it.
    assert_eq!(lane.floor, None);
    assert_eq!(lane.under.as_deref(), Some("m1"));
    assert_eq!(levels(&board), [("Studio".to_owned(), true)]);
    let index = board
        .lanes
        .iter()
        .position(|lane| lane.pane_id == "w1:p2")
        .expect("listed");
    assert_eq!(
        board.entries(),
        [
            Entry::Floor(1),
            Entry::Floor(0),
            Entry::Lane(1 - index),
            Entry::Section("Studio".into()),
            Entry::Lane(index),
        ]
    );
    let hosts = board.hosts();
    assert_eq!((hosts[0].sessions, hosts[0].working), (1, 1));
    let seat = board
        .occupants()
        .into_iter()
        .find(|seat| seat.pane_id == "w1:p2")
        .expect("a desk");
    assert_eq!(seat.level, Level::Machine(0));
    // It is called what the far side put in the title, not what this
    // machine's workspace and tab are called.
    assert_eq!(seat.name, "storefront");
    assert_eq!(seat.ask, None);

    // Nothing is read for it here, and what it spends isn't counted here.
    assert!(board.session_for(&lane).is_none());
    assert!(!board.anyone_working());
    assert!(board.select_pane("w1:p2"));
    board.key(KeyCode::Char('l'));
    let drawn = render(&mut board, 120, 30);
    assert!(drawn.contains("over ssh from herdr/1"), "{drawn}");
    assert!(drawn.contains("studio, over ssh from herdr/1"), "{drawn}");
    assert!(
        drawn.contains("its transcript, checks and spend stay on studio"),
        "{drawn}"
    );
    assert!(!drawn.contains("title old"), "{drawn}");
    assert!(!drawn.contains("old ask"), "{drawn}");
    assert!(!drawn.contains("started as"), "{drawn}");
    assert!(!drawn.contains("/code/notes"), "{drawn}");
    // With transcripts showing, the empty side says where its transcript is.
    board.key(KeyCode::Char('h'));
    let drawn = render(&mut board, 160, 30);
    assert!(
        drawn.contains("This session runs on studio, over ssh."),
        "{drawn}"
    );
    board.key(KeyCode::Char('h'));
    board.key(KeyCode::Char('h'));

    // The pane is here, so Enter goes to it and a message reaches it.
    // Suspending is left to its own terminal: Ctrl+Z would land on the far
    // shell, where the office can't tell whether fg is safe.
    assert_eq!(board.key(KeyCode::Enter), Outcome::Jump(far.target.clone()));
    for key in ['p', 'r'] {
        board.notice = None;
        assert_eq!(board.key(KeyCode::Char(key)), Outcome::Stay);
        assert!(
            board
                .notice
                .as_deref()
                .is_some_and(|notice| notice.starts_with("Over ssh.")),
            "{key}: {:?}",
            board.notice
        );
    }
    board.key(KeyCode::Char('m'));
    assert!(board.editing());
}

#[test]
fn a_host_that_is_no_saved_machine_gets_a_level_of_its_own() {
    let mut board = board();
    board.ingest(
        agents(vec![over_ssh("w1:p1", Status::Blocked, "workbox", "/code")]),
        1000,
    );

    assert_eq!(board.lanes[0].under.as_deref(), Some("ssh:workbox"));
    assert_eq!(levels(&board), [("workbox".to_owned(), true)]);
    assert_eq!(
        board.entries(),
        [
            Entry::Floor(0),
            Entry::Section("workbox · over ssh".into()),
            Entry::Lane(0)
        ]
    );
    // No cabinet: the server room shows the machines that are saved.
    assert!(board.hosts().is_empty());
    assert_eq!(board.occupants()[0].level, Level::Machine(0));
    // With no title from the far side it goes by its harness.
    assert_eq!(board.occupants()[0].name, "codex");
    // It waits on you, so it is selected, and its level can be stood on.
    assert_eq!(board.selected_level(), Level::Machine(0));
    board.stand_on(Level::Machine(0), None);
    assert_eq!(
        board.selected,
        Some(Selected::Machine("ssh:workbox".into()))
    );
    assert_eq!(board.machine_label("ssh:workbox"), "workbox");
}

#[test]
fn sessions_over_ssh_share_the_level_of_the_saved_machine_they_are_on() {
    let mut board = board();
    board.set_machines(
        vec![
            machine("m1", "laptop", "laptop.local"),
            machine("m2", "spare", "you@10.0.0.7"),
        ],
        1000,
    );
    let mut remote = agent("w1:p1", Status::Idle);
    remote.target.machine = Some("m1".into());
    board.ingest_remote("m1", Ok((vec![remote], Some(labels()))), 1000);
    board.ingest_remote("m2", Err("refused".into()), 1000);
    board.ingest(
        agents(vec![
            // A host is the same host in any case. The spare was saved by its
            // address, and its label names it too.
            over_ssh("w1:p1", Status::Working, "LAPTOP.local", "/code"),
            over_ssh("w1:p2", Status::Idle, "Spare", "/code"),
            over_ssh("w1:p3", Status::Idle, "elsewhere", "/code"),
        ]),
        1000,
    );

    // The machine's own herdr sessions and the one over ssh share a level.
    // The spare's herdr doesn't answer, which says nothing about a session
    // that ssh reaches.
    assert_eq!(
        levels(&board),
        [
            ("laptop".to_owned(), true),
            ("spare".to_owned(), true),
            ("elsewhere".to_owned(), true)
        ]
    );
    let on = |level| {
        board
            .occupants()
            .iter()
            .filter(|seat| seat.level == Level::Machine(level))
            .count()
    };
    assert_eq!((on(0), on(1), on(2)), (2, 1, 1));
    assert_eq!(board.desks_on(Level::Machine(0)).len(), 2);
    let sessions: Vec<usize> = board.hosts().iter().map(|host| host.sessions).collect();
    assert_eq!(sessions, [2, 1]);

    // When the laptop's herdr stops answering, its own session is the last
    // one known, and the level says so.
    board.ingest_remote("m1", Err("ssh: timeout".into()), 1010);
    assert_eq!(levels(&board)[0], ("laptop".to_owned(), false));
    assert!(
        board
            .entries()
            .contains(&Entry::Section("laptop · unreachable, last known".into()))
    );
    assert!(board.entries().contains(&Entry::Section("spare".into())));
}

#[test]
fn a_pane_that_runs_ssh_keeps_its_standing_at_the_door() {
    let mut board = board();
    board.ingest(
        agents(vec![over_ssh("w1:p1", Status::Working, "studio", "/code")]),
        1000,
    );
    // The door keeps its book by pane. Something on this machine asked from
    // that pane, so the knock shows on its session and can be answered.
    board.set_door(Snapshot {
        requests: vec![request("w1:p1", SESSION, 940)],
        ..Snapshot::default()
    });
    assert!(board.strays().is_empty());
    let screen = render(&mut board, 120, 12);
    assert!(screen.contains("▤ wants docker · 1m"), "{screen}");
    assert_eq!(
        board.key(KeyCode::Char('y')),
        Outcome::Door(Answer::LetIn {
            socket: SESSION.into(),
            pane: "w1:p1".into()
        })
    );
}

#[test]
fn hosts_typed_in_different_case_share_one_level() {
    let mut board = board();
    board.ingest(
        agents(vec![
            over_ssh("w1:p1", Status::Idle, "Workbox", "/code"),
            over_ssh("w1:p2", Status::Idle, "workbox", "/code"),
        ]),
        1000,
    );
    assert_eq!(levels(&board), [("workbox".to_owned(), true)]);
    assert_eq!(board.desks_on(Level::Machine(0)).len(), 2);
}

#[test]
fn a_closed_pane_on_a_saved_machine_keeps_that_machines_level() {
    let mut board = board();
    board.set_machines(vec![machine("m1", "laptop", "laptop.local")], 1000);
    let remote = |pane: &str| {
        let mut remote = agent(pane, Status::Idle);
        remote.target.machine = Some("m1".into());
        remote
    };
    board.ingest_remote(
        "m1",
        Ok((vec![remote("w1:p1"), remote("w1:p2")], Some(labels()))),
        1000,
    );
    board.ingest_remote("m1", Ok((vec![remote("w1:p1")], None)), 1010);
    board.key(KeyCode::Char('c'));
    let closed = board
        .lanes
        .iter()
        .find(|lane| lane.live.is_none())
        .expect("the closed pane is listed")
        .clone();
    assert_eq!(board.level_of(&closed), Some(Level::Machine(0)));
    // Selected, it still stands the office on its machine's level, so a new
    // session isn't started on some floor by mistake.
    board.select(Selected::Lane(closed.id.clone()));
    assert_eq!(board.selected_level(), Level::Machine(0));
}

#[test]
fn saved_machines_with_sessions_get_a_section_and_route_actions_there() {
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

    // The idle machine has no sessions, so it gets no section, though it has
    // a level. A session on another machine is on no floor of this building.
    let remote_lane = board
        .lanes
        .iter()
        .position(|lane| lane.session.starts_with(MACHINE))
        .expect("remote lane");
    assert_eq!(board.lanes[remote_lane].floor, None);
    assert_eq!(
        board.entries(),
        [
            Entry::Floor(0),
            Entry::Lane(1 - remote_lane),
            Entry::Section("laptop".into()),
            Entry::Lane(remote_lane)
        ]
    );
    // It sits on its machine's level instead, under the server room, known
    // to the office by its own id since pane ids repeat across machines.
    let seats = board.occupants();
    assert_eq!(seats.len(), 2);
    let below = seats
        .iter()
        .find(|seat| seat.level == Level::Machine(0))
        .expect("the remote session");
    assert_eq!(below.pane_id, board.lanes[remote_lane].id);
    assert_eq!(
        levels(&board),
        [("laptop".to_owned(), true), ("idle-box".to_owned(), true)]
    );
    // The blocked remote session is the most urgent; acting on it carries the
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
    assert_eq!(board.entries(), [Entry::Floor(0), Entry::Lane(0)]);
    board.key(KeyCode::Char('c'));
    assert_eq!(
        board.entries(),
        [
            Entry::Floor(0),
            Entry::Lane(0),
            Entry::Section("closed panes".into()),
            Entry::Lane(1)
        ]
    );
    assert_eq!(board.lanes[1].pane_id, "gone");
    assert!(board.occupants().iter().all(|seat| seat.pane_id != "gone"));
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
    // A tab called by its number says nothing; the workspace names the desk.
    assert_eq!(lanes[0].desk_name(), "herdr");
}

#[test]
fn next_waiting_cycles_through_waiting_sessions_only() {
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
fn selection_follows_the_most_urgent_session_until_the_user_picks() {
    let mut board = board();
    let poll = |a, b| agents(vec![agent("a", a), agent("b", b)]);
    board.ingest(poll(Status::Blocked, Status::Working), 100);
    assert_eq!(selected_pane(&board), "a");
    board.ingest(poll(Status::Working, Status::Blocked), 110);
    assert_eq!(selected_pane(&board), "b");
    board.key(KeyCode::Char('j'));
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
    for step in 0..200 {
        let status = if step % 2 == 0 {
            Status::Working
        } else {
            Status::Blocked
        };
        board.ingest(agents(vec![agent("a", status)]), step * MEMORY / 50);
    }
    assert!(
        board.memory.len() <= 52,
        "memory grew to {}",
        board.memory.len()
    );
}

#[test]
fn live_sessions_link_to_their_transcripts_and_the_rest_are_recent_sessions() {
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
    assert_eq!(board.watched().len(), 2, "the two with transcripts");
    let past: Vec<&str> = board
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::Past(index) => Some(board.catalog[*index].id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(past, ["cu", "x-old"]);

    // The working claude session is most urgent, so its transcript is open.
    assert_eq!(
        board.trace.session.as_ref().map(|s| s.id.as_str()),
        Some("c1")
    );
    board.key(KeyCode::Char('G'));
    assert_eq!(
        board.trace.session.as_ref().map(|s| s.id.as_str()),
        Some("x-old")
    );
    // A session argus can't read leaves the trace empty with a reason.
    board.key(KeyCode::Char('g'));
    assert!(board.floor_is_selected(0), "the list starts at its floor");
    for _ in 0..3 {
        board.key(KeyCode::Char('j'));
    }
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
        call: String::new(),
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
        "> please fix login",
        "  fixed",
        "2 of 3 events",
    ] {
        assert!(screen.contains(needle), "missing {needle:?}\n{screen}");
    }
    assert!(!screen.contains("cargo test"), "{screen}");
    board.key(KeyCode::Char('f'));
    let screen = render(&mut board, 140, 16);
    assert!(screen.contains("● Bash cargo test"), "{screen}");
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
#[ignore = "prints the session list for a visual check"]
fn print_board() {
    let now = 100_000;
    let mut board = Board::new(true, SESSION.into(), two_floors());
    let mut shop = claude("w1:p1", Status::Blocked, "/work/shop");
    shop.agent = Some("claude".into());
    let mut herdr = claude("w1:p2", Status::Working, "/code/herdr");
    herdr.title = Some("⠂ Fix copilot detection".into());
    board.ingest(
        Feed {
            agents: Some(vec![shop, herdr]),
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
        session(Provider::Claude, "w1:p1", "/work/shop", now - 5),
        session(Provider::Claude, "w1:p2", "/code/herdr", now - 9),
    ]);
    board.set_teams(
        [(
            PathBuf::from("/t/w1:p2.jsonl"),
            Team {
                members: vec![
                    member("a", "Explore", now - 2, false),
                    member("b", "general-purpose", now - 60, false),
                    member("c", "Plan", now - 400, true),
                ],
            },
        )]
        .into(),
    );
    board.set_door(Snapshot {
        requests: vec![request("w1:p2", SESSION, now - 30)],
        ..Snapshot::default()
    });
    println!("{}", render(&mut board, 110, 18));
    board.select_pane("w1:p2");
    println!("{}", render(&mut board, 110, 18));
}

#[test]
#[ignore = "renders this machine's live sessions and transcripts"]
fn print_live_board() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (building, _) = crate::building::load(&crate::paths::config_dir());
    let mut board = Board::new(false, host::server_socket().unwrap_or_default(), building);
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
    let mut scanner = sessions::team::Scanner::default();
    let teams = board
        .watched()
        .iter()
        .map(|session| (session.path.clone(), scanner.scan(session, now)))
        .collect();
    board.set_teams(teams);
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
    // With nobody in, the list starts at its floor; the past session is below.
    board.key(KeyCode::Char('j'));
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
    assert_eq!(board.entries(), [Entry::Floor(0)]);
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
    assert_eq!(board.entries(), [Entry::Floor(0)]);
    board.key(KeyCode::Char('h'));
    assert!(board.shows_transcripts());
    let now = 100 * 86_400;
    board.ingest(agents(vec![]), now);
    board.set_catalog(vec![
        session(Provider::Claude, "new", "/w", now - 60),
        session(Provider::Claude, "old", "/w", now - 50 * 86_400),
    ]);
    assert_eq!(board.entries().len(), 3);
    board.key(KeyCode::Char('h'));
    assert_eq!(board.entries()[1], Entry::Section("all sessions".into()));
    assert_eq!(board.entries().len(), 4);
}

#[test]
fn an_open_floor_lists_its_own_past_sessions() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    let now = 100_000;
    board.ingest(agents(vec![]), now);
    board.key(KeyCode::Char('h'));
    board.set_catalog(vec![
        session(Provider::Claude, "home", "/code/herdr", now - 60),
        session(Provider::Claude, "shop", "/work/shop", now - 90),
    ]);
    let past = |board: &Board| -> Vec<String> {
        board
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Past(index) => Some(board.catalog[*index].id.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(past(&board), ["home", "shop"]);
    board.set_zoom(Some(1));
    assert_eq!(past(&board), ["shop"]);
}

#[test]
fn ending_a_session_can_delete_its_transcript_too() {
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
    assert!(
        screen.contains("t End and delete its transcript"),
        "{screen}"
    );
    assert_eq!(
        board.key(KeyCode::Char('t')),
        Outcome::Delete(target, Some(Box::new(transcript)))
    );
    assert!(board.pending.is_none());
}

/// A building on screen with `per_row` desks side by side on every level.
fn seated(board: &mut Board, per_row: usize, capacity: Vec<(Level, usize)>) {
    board.seat(Some(&Seating { per_row, capacity }));
}

#[test]
fn each_arrow_moves_the_way_it_points() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![
            claude("a", Status::Working, "/code/x"),
            claude("b", Status::Idle, "/code/y"),
            claude("c", Status::Idle, "/code/x"),
            claude("d", Status::Idle, "/code/y"),
            claude("e", Status::Idle, "/code/x"),
            claude("p", Status::Idle, "/work/z"),
            claude("q", Status::Idle, "/work/z"),
        ]),
        1000,
    );
    // The ground floor seats three to a row: a b c over d e. Upstairs: p q.
    seated(&mut board, 3, vec![]);
    let at = |board: &Board| board.selected_pane().map(str::to_owned);
    let press = |board: &mut Board, keys: &[KeyCode]| {
        for key in keys {
            board.key(*key);
        }
        at(board)
    };
    board.select_pane("a");
    assert_eq!(press(&mut board, &[KeyCode::Right]).as_deref(), Some("b"));
    assert_eq!(press(&mut board, &[KeyCode::Down]).as_deref(), Some("e"));
    assert_eq!(press(&mut board, &[KeyCode::Left]).as_deref(), Some("d"));
    // The left wall: you stay, and never wrap to the row above.
    assert_eq!(press(&mut board, &[KeyCode::Left]).as_deref(), Some("d"));
    assert_eq!(press(&mut board, &[KeyCode::Up]).as_deref(), Some("a"));
    // A short row ends at its last desk.
    board.select_pane("c");
    assert_eq!(press(&mut board, &[KeyCode::Down]).as_deref(), Some("e"));
    // Past a row's right end is the lift: the floor itself is selected.
    assert_eq!(press(&mut board, &[KeyCode::Right]), None);
    assert!(board.floor_is_selected(0));
    assert_eq!(press(&mut board, &[KeyCode::Right]), None, "the right wall");
    // Out of the lift the nearest desk ends the top row.
    assert_eq!(press(&mut board, &[KeyCode::Left]).as_deref(), Some("c"));
    // Up from the top row is the floor above, in the column you left.
    board.select_pane("b");
    assert_eq!(press(&mut board, &[KeyCode::Up]).as_deref(), Some("q"));
    // Nothing is above the top floor: you stay at your desk.
    assert_eq!(press(&mut board, &[KeyCode::Up]).as_deref(), Some("q"));
    // Down from the bottom row is the floor below, arriving in its top row.
    assert_eq!(press(&mut board, &[KeyCode::Down]).as_deref(), Some("b"));
    // Up from a lower row arrives in the bottom row of the floor above.
    board.select_pane("e");
    assert_eq!(
        press(&mut board, &[KeyCode::Up, KeyCode::Up]).as_deref(),
        Some("q")
    );
    board.select_pane("p");
    assert_eq!(press(&mut board, &[KeyCode::Down]).as_deref(), Some("a"));
    // From the lift you ride to the lift.
    assert_eq!(
        press(
            &mut board,
            &[KeyCode::Right, KeyCode::Right, KeyCode::Right]
        ),
        None
    );
    assert_eq!(press(&mut board, &[KeyCode::Up]), None);
    assert!(board.floor_is_selected(1));
    // The stairs keys change floor from any row, and keep the column too.
    board.select_pane("b");
    board.change_level(true);
    assert_eq!(at(&board).as_deref(), Some("q"));
    board.select_pane("e");
    board.key(KeyCode::Char(']'));
    assert_eq!(at(&board).as_deref(), Some("q"));
    // Down to the server room and up again ends where it began, at a desk
    // or at the lift.
    board.select_pane("e");
    assert_eq!(press(&mut board, &[KeyCode::Down]), None);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(press(&mut board, &[KeyCode::Up]).as_deref(), Some("e"));
    press(&mut board, &[KeyCode::Right, KeyCode::Down]);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(press(&mut board, &[KeyCode::Up]), None);
    assert!(board.floor_is_selected(0));
}

#[test]
fn the_arrows_move_in_the_building_with_the_list_open_and_in_the_list_without_one() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    board.ingest(
        agents(vec![
            claude("a", Status::Idle, "/code/x"),
            claude("b", Status::Working, "/code/y"),
            claude("c", Status::Idle, "/work/z"),
        ]),
        1000,
    );
    seated(&mut board, 3, vec![]);
    board.key(KeyCode::Char('l'));
    // The list puts the working session first. The arrows go by the desks.
    board.select_pane("a");
    board.key(KeyCode::Right);
    assert_eq!(board.selected_pane(), Some("b"));
    board.key(KeyCode::Left);
    assert_eq!(board.selected_pane(), Some("a"));
    board.key(KeyCode::Up);
    assert_eq!(board.selected_pane(), Some("c"));
    // `j` and `k` are the list's keys.
    board.select_pane("b");
    board.key(KeyCode::Char('j'));
    assert_eq!(board.selected_pane(), Some("a"));
    // A pane too narrow for the building is all list: up and down move
    // through it, and left and right have nowhere to go.
    board.seat(None);
    board.select_pane("b");
    board.key(KeyCode::Down);
    assert_eq!(board.selected_pane(), Some("a"));
    board.key(KeyCode::Right);
    board.key(KeyCode::Left);
    assert_eq!(board.selected_pane(), Some("a"));
    // The lift keys still change floor there, to the floor itself.
    board.key(KeyCode::Char(']'));
    assert!(board.floor_is_selected(1));
    assert_eq!(board.selected_pane(), None);
}

#[test]
fn sessions_past_the_last_desk_are_stepped_through_at_that_desk() {
    let mut board = Board::new(true, SESSION.into(), two_floors());
    let names = ["a", "b", "c", "d", "e", "f"];
    board.ingest(
        agents(
            names
                .iter()
                .map(|name| claude(name, Status::Idle, "/code/x"))
                .collect(),
        ),
        1000,
    );
    // Two rows of two: a b over c and a desk that stands for d, e and f.
    seated(&mut board, 2, vec![(Level::Floor(0), 4)]);
    board.select_pane("c");
    for expected in ["d", "e", "f"] {
        board.key(KeyCode::Right);
        assert_eq!(board.selected_pane(), Some(expected));
    }
    board.key(KeyCode::Up);
    assert_eq!(board.selected_pane(), Some("b"));
    board.key(KeyCode::Down);
    assert_eq!(board.selected_pane(), Some("d"));
    board.key(KeyCode::Left);
    assert_eq!(board.selected_pane(), Some("c"));
    board.select_pane("f");
    board.key(KeyCode::Right);
    assert!(
        board.floor_is_selected(0),
        "past the last of them is the lift"
    );
}

#[test]
fn the_lift_goes_down_to_the_server_room_and_to_each_machines_level() {
    let mut board = board();
    board.ingest(agents(vec![agent("w1:p1", Status::Working)]), 1000);
    board.set_machines(
        vec![Machine {
            id: "m1".into(),
            label: "laptop".into(),
            enabled: true,
            ..Machine::default()
        }],
        1000,
    );
    let mut remote = agent("w9:p1", Status::Idle);
    remote.target.machine = Some("m1".into());
    board.ingest_remote("m1", Ok((vec![remote.clone()], None)), 1000);
    seated(&mut board, 4, vec![]);
    board.select_pane("w1:p1");
    // Down from the ground floor is the server room. Enter goes in.
    board.key(KeyCode::Down);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(board.selected_pane(), None);
    // You stay there while the office refreshes around you.
    board.tick(1001);
    board.ingest(agents(vec![agent("w1:p1", Status::Working)]), 1002);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    assert_eq!(board.key(KeyCode::Enter), Outcome::Docker);
    // Down again is the machine's level, at its first desk.
    board.key(KeyCode::Down);
    assert_eq!(board.selected_level(), Level::Machine(0));
    assert_eq!(
        board.key(KeyCode::Enter),
        Outcome::Jump(remote.target.clone())
    );
    board.key(KeyCode::Down);
    assert_eq!(
        board.selected_level(),
        Level::Machine(0),
        "nothing is deeper"
    );
    board.key(KeyCode::Up);
    assert_eq!(board.selected_level(), Level::ServerRoom);
    // Back up, to the desk you left.
    board.key(KeyCode::Up);
    assert_eq!(board.selected_pane(), Some("w1:p1"));
}

#[test]
fn a_free_walker_stays_on_the_remote_after_refresh_and_starts_nothing_here() {
    let mut board = board();
    board.set_machines(vec![machine("m1", "render", "render.local")], 1000);
    let mut remote = agent("w1:p1", Status::Working);
    remote.target.machine = Some("m1".into());
    board.ingest_remote("m1", Ok((vec![remote], None)), 1000);
    board.stand_on(Level::Machine(0), None);
    board.tick(1001);
    assert_eq!(board.selected_level(), Level::Machine(0));
    assert_eq!(board.selected_pane(), None);
    // `n` down here is a terminal on that machine, never a session on a floor.
    assert_eq!(
        board.key(KeyCode::Char('n')),
        Outcome::Terminal {
            machine: "render".into(),
            destination: "render.local".into()
        }
    );
    board.stand_on(Level::Machine(0), Some(0));
    board.tick(1002);
    assert!(board.selected_pane().is_some());
    board.set_machines(vec![], 1003);
    assert_eq!(board.selected_level(), Level::Floor(0));
}

#[test]
fn unknown_building_keys_warn_without_blocking_launch() {
    let mut board = board();
    let config = crate::building::parse(
        "future = 1\n[[harnesses]]\nid = 'codex'",
        std::path::Path::new("/demo"),
    )
    .unwrap();
    board.set_building(config, None);
    assert!(board.building_trouble.is_none());
    assert!(render(&mut board, 120, 10).contains("ignored building keys"));
    assert_eq!(board.key(KeyCode::Char('n')), Outcome::Launch(0));
}

fn render_with_talk(board: &mut Board, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    term.draw(|frame| {
        board.draw(frame, frame.area());
        board.draw_talk(frame, frame.area());
    })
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

#[test]
fn a_waiting_session_is_shown_by_what_it_said_and_m_answers_it() {
    let mut board = board();
    let now = 100_000;
    board.ingest(agents(vec![claude("c1", Status::Done, "/w")]), now);
    let mut said = session(Provider::Claude, "c1", "/w", now - 10);
    said.last_prompt = Some("fix the returns flow".into());
    said.last_reply = Some(
        "The labels come from one place.\nDo split shipments need their own return label?".into(),
    );
    board.set_catalog(vec![said]);
    // Its row is its question, in its words, and the footer offers to answer.
    let drawn = render(&mut board, 140, 24);
    assert!(
        drawn.contains("“Do split shipments need their own return label?”"),
        "{drawn}"
    );
    assert!(drawn.contains("m answer"), "{drawn}");
    // The card has both: what you asked and what it said.
    assert!(drawn.contains("fix the returns flow"), "{drawn}");
    assert!(drawn.contains("The labels come from one place."), "{drawn}");

    let name = board.selected_lane().expect("selected").desk_name();
    let target = claude("c1", Status::Done, "/w").target;
    assert_eq!(board.key(KeyCode::Char('m')), Outcome::Stay);
    assert!(board.editing(), "typing goes to the message");
    assert!(board.choosing().is_none(), "this one takes text");
    for c in "one eacj".chars() {
        assert_eq!(board.key(KeyCode::Char(c)), Outcome::Stay);
    }
    board.key(KeyCode::Backspace);
    board.paste("h, please\nand keep the old ones");
    let drawn = render_with_talk(&mut board, 140, 24);
    assert!(drawn.contains(&format!(" {name} said ")), "{drawn}");
    assert!(
        drawn.contains("Do split shipments need their own return label?"),
        "{drawn}"
    );
    assert!(
        drawn.contains(&format!(
            "message {name}: one each, please and keep the old ones"
        )),
        "{drawn}"
    );
    assert_eq!(
        board.key(KeyCode::Enter),
        Outcome::Say {
            target,
            name,
            text: "one each, please and keep the old ones".into(),
        }
    );
    assert!(!board.editing());

    // An empty message sends nothing, and Esc drops one half written.
    board.key(KeyCode::Char('m'));
    assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
    assert!(!board.editing());
    board.key(KeyCode::Char('m'));
    board.key(KeyCode::Char('q'));
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    assert!(!board.editing());

    // Once you have said something back, its old words no longer stand in
    // for it: the catalog drops them and the row is your prompt again.
    let mut answered = session(Provider::Claude, "c1", "/w", now - 5);
    answered.last_prompt = Some("one each, please".into());
    board.set_catalog(vec![answered]);
    let drawn = render(&mut board, 140, 24);
    assert!(!drawn.contains("return label?”"), "{drawn}");
    assert!(drawn.contains("one each, please"), "{drawn}");
}

#[test]
fn a_session_asking_for_a_choice_takes_keys_until_it_carries_on() {
    let mut board = board();
    board.ingest(agents(vec![agent("a", Status::Blocked)]), 10);
    let target = agent("a", Status::Blocked).target;
    assert_eq!(board.key(KeyCode::Char('m')), Outcome::Stay);
    assert_eq!(board.choosing(), Some(&target));
    // Until its screen is read the box says so; then it shows the question.
    let drawn = render_with_talk(&mut board, 120, 24);
    assert!(drawn.contains("Reading its screen"), "{drawn}");
    board.set_question(vec![
        "Do you want to proceed?".into(),
        "❯ 1. Yes".into(),
        "2. No".into(),
    ]);
    let drawn = render_with_talk(&mut board, 120, 24);
    assert!(drawn.contains(" asks "), "{drawn}");
    assert!(drawn.contains("Do you want to proceed?"), "{drawn}");
    assert!(drawn.contains("press its option"), "{drawn}");
    // Your keys go to it.
    assert_eq!(
        board.key(KeyCode::Char('2')),
        Outcome::Press(target.clone(), "2".into())
    );
    assert_eq!(
        board.key(KeyCode::Down),
        Outcome::Press(target.clone(), "down".into())
    );
    assert_eq!(
        board.key(KeyCode::Enter),
        Outcome::Press(target.clone(), "enter".into())
    );
    // A key it has no use for is not sent, and the message stays open.
    assert_eq!(board.key(KeyCode::Char('/')), Outcome::Stay);
    assert!(board.choosing().is_some());
    // It carried on: the message closes and says so.
    board.ingest(agents(vec![agent("a", Status::Working)]), 12);
    assert!(board.choosing().is_none());
    assert!(
        board
            .notice
            .as_deref()
            .is_some_and(|notice| notice.ends_with("carried on.")),
        "{:?}",
        board.notice
    );
    // Esc leaves without sending anything.
    board.ingest(agents(vec![agent("a", Status::Blocked)]), 14);
    board.key(KeyCode::Char('m'));
    assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
    assert!(board.choosing().is_none());
    // A session whose pane closed mid-message ends the message too.
    board.key(KeyCode::Char('m'));
    assert!(board.choosing().is_some());
    board.ingest(agents(Vec::new()), 16);
    assert!(board.choosing().is_none());
    // With no session selected there is nobody to message.
    assert_eq!(board.key(KeyCode::Char('m')), Outcome::Stay);
    assert!(!board.editing());
}

#[test]
fn a_desk_is_read_by_pane_with_the_transcript_herdr_names_and_no_other() {
    let mut board = board();
    let now = 100_000;
    let there = |desk: Desk| match desk {
        Desk::There(status, session) => (status, session.map(|session| session.id.clone())),
        other => panic!("{other:?}"),
    };
    // Before herdr has answered at all, nothing can be said.
    assert!(matches!(board.at_desk("c1", None), Desk::Unknown));
    // Two Claude sessions in one folder: only the reported id tells them apart.
    board.ingest(
        agents(vec![
            claude("c1", Status::Done, "/w"),
            claude("c2", Status::Working, "/w"),
        ]),
        now,
    );
    board.set_catalog(vec![
        session(Provider::Claude, "c1", "/w", now - 10),
        session(Provider::Claude, "c2", "/w", now - 5),
    ]);
    assert_eq!(
        there(board.at_desk("c1", None)),
        (Status::Done, Some("c1".to_owned()))
    );
    assert_eq!(
        there(board.at_desk("c2", Some("term-c2"))),
        (Status::Working, Some("c2".to_owned()))
    );
    assert!(matches!(board.at_desk("nobody", None), Desk::Empty));
    // The pane id was given to another terminal since: that is not the
    // session that was started there.
    assert!(matches!(board.at_desk("c2", Some("term-old")), Desk::Empty));
    // A session herdr gives no id for has no transcript to trust, even
    // though one in the same folder is on record.
    let mut unnamed = claude("c3", Status::Idle, "/w");
    unnamed.target.agent_session = None;
    board.ingest(agents(vec![unnamed]), now + 1);
    assert_eq!(there(board.at_desk("c3", None)), (Status::Idle, None));
    assert!(
        matches!(board.at_desk("c1", None), Desk::Empty),
        "its pane closed"
    );
    // herdr stops answering: that is not everybody leaving.
    board.ingest(Feed::default(), now + 2);
    assert!(matches!(board.at_desk("c3", None), Desk::Unknown));
    // A team at work is said in the header.
    board.set_reviews(vec!["security review of storefront 2/3".into()]);
    let drawn = render(&mut board, 140, 20);
    assert!(
        drawn.contains("security review of storefront 2/3"),
        "{drawn}"
    );
}
