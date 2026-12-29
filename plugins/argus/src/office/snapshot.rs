//! `argus office-snapshot FILE [VIEW]`: draws a demo office, offline, into
//! JSON cells (symbol, fg, bg), so the screen can be checked without a
//! terminal. All fixtures are local and use synthetic session data.

use crate::board::host::{Agent, AgentTarget, Labels, Machine};
use crate::board::model::Status;
use crate::board::tray::Act;
use crate::board::{Board, Feed, Started};
use crate::boardroom::income::Income;
use crate::boardroom::report::{self, Placed};
use crate::boardroom::{Books, Room};
use crate::building::Building;
use crate::docker::Rack;
use crate::gate::{self, Grant, Request};
use crate::office::Office;
use crate::office::launch::Launcher;
use crate::sessions::evidence::Evidence;
use crate::sessions::spend::{Account, Meta, Prices, Tokens};
use crate::sessions::team::{Member, Team};
use crate::sessions::{Provider, Session};
use crossterm::event::KeyCode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const NOW: i64 = 1_797_000_000;
const SOCKET: &str = "/demo/herdr.sock";

const BUILDING: &str = r##"
name = "HQ"
avatar = "Rae"
brands = ["example.com", { name = "acme.io", color = "#ff5c8a" }]

[[floors]]
id = "personal"
name = "Personal"
roots = ["/demo/code"]
harnesses = ["claude", "codex"]

[[floors]]
id = "work"
name = "Work"
roots = ["/demo/work"]
harnesses = ["claude-work", "cursor"]

[[harnesses]]
id = "claude"
account = "you@example.com"
plan = "Max"

[[harnesses]]
id = "claude-work"
kind = "claude"
account = "you@work.example"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }

[[harnesses]]
id = "codex"
account = "you@example.com"

[[harnesses]]
id = "cursor"
account = "you@work.example"
"##;

/// What the session waiting on you shows at the bottom of its screen.
const QUESTION: &str = "Bash command
pnpm db:migrate --env staging
Apply the returns migration to the staging database
Do you want to proceed?
❯ 1. Yes
2. Yes, and don't ask again for pnpm db:migrate commands
3. No, and tell Claude what to do differently (esc)";

/// How the finished session's last reply ended.
const REPLY: &str = "The pricing page is in place at /pricing with the three plans from the brief.

pnpm test passes (42 tests). I left the annual toggle off because the brief does not give annual prices.

Do you want me to add the toggle with placeholder prices, or wait for the numbers?";

fn color(color: Color) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => String::new(),
        other => format!("{other:?}"),
    }
}

struct Demo {
    pane: &'static str,
    workspace: &'static str,
    kind: &'static str,
    status: Status,
    folder: &'static str,
    prompt: &'static str,
}

const SESSIONS: [Demo; 6] = [
    Demo {
        pane: "w1:p1",
        workspace: "herdr",
        kind: "claude",
        status: Status::Working,
        folder: "/demo/code/herdr",
        prompt: "redesign the office around floors",
    },
    Demo {
        pane: "w2:p1",
        workspace: "site",
        kind: "claude",
        status: Status::Done,
        folder: "/demo/code/site",
        prompt: "add the pricing page",
    },
    Demo {
        pane: "w3:p1",
        workspace: "notes",
        kind: "codex",
        status: Status::Idle,
        folder: "/demo/code/notes",
        prompt: "tidy the reading list",
    },
    Demo {
        pane: "w4:p1",
        workspace: "storefront",
        kind: "claude",
        status: Status::Blocked,
        folder: "/demo/work/storefront",
        prompt: "fix the returns flow",
    },
    Demo {
        pane: "w5:p1",
        workspace: "gradebook",
        kind: "cursor",
        status: Status::Working,
        folder: "/demo/work/gradebook",
        prompt: "wire the design tokens",
    },
    Demo {
        pane: "w6:p1",
        workspace: "api",
        kind: "claude",
        status: Status::Working,
        folder: "/demo/work/api",
        prompt: "run the integration suite",
    },
];

fn member(id: &str, kind: &str, about: &str, model: &str, ago: i64, done: bool) -> Member {
    Member {
        id: id.into(),
        kind: kind.into(),
        about: about.into(),
        model: Some(model.into()),
        started: NOW - 240,
        last: NOW - ago,
        done,
        depth: 1,
    }
}

fn building() -> anyhow::Result<Building> {
    crate::building::parse(BUILDING, Path::new("/demo"))
}

/// A board with six sessions on two floors: one waiting on you, one at the
/// server-room door, one done with its checks passing, two with agents.
fn transcript(demo: &Demo) -> PathBuf {
    PathBuf::from(format!("/demo/transcripts/{}.jsonl", demo.pane))
}

fn board(building: &Building) -> Board {
    let mut board = Board::new(true, SOCKET.into(), building.clone());
    let agents: Vec<Agent> = SESSIONS
        .iter()
        .map(|demo| Agent {
            target: AgentTarget {
                pane_id: demo.pane.into(),
                terminal_id: format!("term-{}", demo.pane),
                agent: Some(demo.kind.into()),
                agent_session: Some(serde_json::json!({"kind": "id", "value": demo.pane})),
                machine: None,
            },
            workspace_id: demo.workspace.into(),
            tab_id: None,
            agent: Some(demo.kind.into()),
            status: demo.status,
            title: None,
            cwd: Some(demo.folder.into()),
            ssh: None,
            home: None,
            home_is_sure: false,
            outside: None,
        })
        .collect();
    let labels = Labels {
        workspaces: SESSIONS
            .iter()
            .map(|demo| (demo.workspace.to_owned(), demo.workspace.to_owned()))
            .collect(),
        tabs: HashMap::new(),
    };
    let catalog: Vec<Session> = SESSIONS
        .iter()
        .map(|demo| Session {
            provider: Provider::from_agent(demo.kind).unwrap_or(Provider::Claude),
            id: demo.pane.into(),
            path: transcript(demo),
            cwd: Some(demo.folder.into()),
            title: Some(demo.prompt.into()),
            last_prompt: Some(demo.prompt.into()),
            last_reply: (demo.status == Status::Done).then(|| REPLY.into()),
            modified: NOW - 30,
            project: crate::sessions::cursor_key(demo.folder),
            size: 0,
            profile: String::new(),
            at_work: None,
            evidence: if demo.workspace == "site" {
                Evidence {
                    edits: 4,
                    checks: vec![("pnpm test".into(), Some(true))],
                }
            } else {
                Evidence::default()
            },
        })
        .collect();
    board.set_catalog(catalog);
    board.ingest(
        Feed {
            agents: Some(agents),
            labels: Some(labels),
            ..Feed::default()
        },
        NOW - 600,
    );
    let teams: HashMap<PathBuf, Team> = [
        (
            transcript(&SESSIONS[0]),
            Team {
                members: vec![
                    member(
                        "a1",
                        "Explore",
                        "map the plugin's office code",
                        "haiku",
                        2,
                        false,
                    ),
                    member(
                        "a2",
                        "general-purpose",
                        "read the verification posts",
                        "fable",
                        3,
                        false,
                    ),
                    member(
                        "a3",
                        "general-purpose",
                        "read the review posts",
                        "fable",
                        40,
                        false,
                    ),
                    member("a4", "Plan", "lay out the floor painter", "opus", 90, false),
                    member("a5", "web-fetch", "index the blog", "haiku", 200, true),
                ],
            },
        ),
        (
            transcript(&SESSIONS[4]),
            Team {
                members: vec![
                    member("b1", "subagent", "", "gpt-5.5", 1, false),
                    member("b2", "subagent", "", "gpt-5.5", 70, false),
                ],
            },
        ),
    ]
    .into();
    board.set_teams(teams);
    board.set_books(Some(report::summary(
        &books(building),
        building,
        &Prices::default(),
        NOW,
    )));
    board.set_started(
        [(
            gate::key(SOCKET, "w6:p1"),
            Started {
                floor: "work".into(),
                harness: "claude-work".into(),
                persona: Some("verifier".into()),
                at: NOW - 500,
            },
        )]
        .into(),
    );
    board.set_door(gate::Snapshot {
        requests: vec![Request {
            pane: "w6:p1".into(),
            socket: SOCKET.into(),
            tool: "docker".into(),
            command: "docker compose up -d postgres".into(),
            cwd: "/demo/work/api".into(),
            at: NOW - 41,
        }],
        grants: vec![Grant {
            pane: "w5:p1".into(),
            socket: SOCKET.into(),
            at: NOW - 900,
            until: 0,
        }],
        denied: Vec::new(),
    });
    board.tick(NOW);
    board
}

fn racks() -> Vec<Rack> {
    let rack = |name: &str, project: &str, state: &str, cpu: Option<f64>| Rack {
        id: format!("id-{name}"),
        name: name.into(),
        project: project.into(),
        state: state.into(),
        cpu,
    };
    vec![
        rack("postgres", "platform", "running", Some(4.0)),
        rack("verdaccio", "platform", "running", Some(1.0)),
        rack("grafana", "platform", "running", Some(38.0)),
        rack("pgadmin", "platform", "exited", None),
        rack("bff", "platform", "running", Some(120.0)),
        rack("api", "storefront", "running", Some(12.0)),
        rack("worker", "storefront", "paused", None),
        rack("redis", "", "running", Some(0.5)),
    ]
}

/// A month of made-up spend for the demo sessions: busier on some days than
/// others, a different model mix for each, and none of it random.
fn books(building: &Building) -> Vec<Placed> {
    const RATES: [&str; 4] = [
        "claude-opus-5-5",
        "claude-fable-5-2",
        "claude-sonnet-5-5",
        "gpt-6.2-sol",
    ];
    let accounts = SESSIONS
        .iter()
        .enumerate()
        .map(|(n, demo)| {
            let mut account = Account {
                path: transcript(demo),
                meta: Meta {
                    cwd: Some(demo.folder.into()),
                    project: Some(demo.folder.into()),
                    harness: demo.kind.into(),
                    title: Some(demo.prompt.into()),
                    last: NOW,
                },
                days: Default::default(),
            };
            for ago in 0..30_i64 {
                let seed = crate::office::paint::hash(&format!("{}{ago}", demo.pane)) as u64;
                // About two days in three, and less at the weekend.
                if seed.is_multiple_of(3) || (ago % 7 >= 5 && seed.is_multiple_of(2)) {
                    continue;
                }
                let day = crate::sessions::local_day(NOW - ago * 86_400).0;
                let rate = RATES[(n + (seed % 2) as usize) % RATES.len()];
                account
                    .days
                    .entry(day)
                    .or_default()
                    .entry(rate.into())
                    .or_default()
                    .add(&Tokens {
                        input: 40_000 + seed % 90_000,
                        cache_read: 2_000_000 + seed % 9_000_000,
                        cache_write_5m: 100_000 + seed % 400_000,
                        output: 30_000 + seed % 160_000,
                        ..Tokens::default()
                    });
            }
            account
        })
        .collect();
    report::place(accounts, building, &Default::default())
}

fn write_boardroom(out: &Path) -> anyhow::Result<()> {
    let building = building()?;
    let placed = books(&building);
    let (prices, income) = (Prices::default(), Income::default());
    let books = Books {
        placed: &placed,
        building: &building,
        prices: &prices,
        income: &income,
        unread: &[(1, NOW)],
        now: NOW,
    };
    let mut room = Room::default();
    // Past the frames the bars take to grow.
    for _ in 0..12 {
        room.tick();
    }
    let mut terminal = Terminal::new(TestBackend::new(170, 48))?;
    room.prepare(&books);
    let view = crate::boardroom::View {
        name: &building.name,
        home: true,
        live: true,
        reading: false,
    };
    terminal.draw(|frame| room.draw(frame, frame.area(), &view))?;
    dump(out, terminal.backend().buffer())
}

fn add_machines(board: &mut Board) {
    board.set_machines(
        ["render", "archive"]
            .map(|name| Machine {
                id: name.into(),
                label: name.into(),
                enabled: true,
                ..Machine::default()
            })
            .to_vec(),
        NOW,
    );
    let agent = Agent {
        target: AgentTarget {
            pane_id: "w1:p1".into(),
            terminal_id: "remote".into(),
            agent: Some("codex".into()),
            agent_session: None,
            machine: Some("render".into()),
        },
        workspace_id: "assets".into(),
        tab_id: None,
        agent: Some("codex".into()),
        status: Status::Working,
        title: None,
        cwd: Some("/demo/work/assets".into()),
        ssh: None,
        home: None,
        home_is_sure: false,
        outside: None,
    };
    board.ingest_remote("render", Ok((vec![agent], None)), NOW);
    board.ingest_remote("archive", Err("offline".into()), NOW);
}

/// The size to draw at: `ARGUS_SNAPSHOT_SIZE=173x57` when set, so a layout
/// can be looked at in the width a real pane has.
fn size(default: (u16, u16)) -> (u16, u16) {
    std::env::var("ARGUS_SNAPSHOT_SIZE")
        .ok()
        .and_then(|text| {
            let (width, height) = text.split_once('x')?;
            Some((width.parse().ok()?, height.parse().ok()?))
        })
        .filter(|(width, height)| *width >= 40 && *height >= 12)
        .unwrap_or(default)
}

pub fn write(out: &Path, view: Option<&str>) -> anyhow::Result<()> {
    if view == Some("server") {
        return write_server_room(out);
    }
    if view == Some("boardroom") {
        return write_boardroom(out);
    }
    let building = building()?;
    let mut board = board(&building);
    board.home = true;
    let mut office = Office {
        frame: 7,
        clock: Some((10, 0, 0)),
        ..Office::default()
    };
    let racks = racks();
    let mut launcher = None;
    match view {
        Some("desk") => {
            board.select_pane("w2:p1");
        }
        Some("brands") => board.select_floor(0),
        Some("list") => {
            board.key(KeyCode::Char('l'));
        }
        Some("basement" | "underground" | "cabinets" | "short") => {
            add_machines(&mut board);
            board.select_floor(0);
            if matches!(view, Some("basement" | "underground")) {
                board.change_level(false);
            }
            if view == Some("underground") {
                // Past the machine with nothing running, to the one at work.
                board.change_level(false);
                board.change_level(false);
            }
        }
        Some("lift" | "stairs" | "walking") => {
            board.select_pane("w1:p1");
        }
        Some("floor") => board.set_zoom(Some(1)),
        Some("transcript") => {
            use crate::sessions::{Event, Kind};
            board.key(KeyCode::Char('h'));
            let event = |kind, text: &str| Event {
                at: Some(NOW - 60),
                actor: None,
                kind,
                label: String::new(),
                text: text.into(),
                call: String::new(),
            };
            board.ingest_trace(crate::board::trace::TraceUpdate {
                path: transcript(&SESSIONS[3]), reset: true, meta: Default::default(),
                events: vec![
                    event(Kind::Prompt, "Fix the returns flow for split shipments."),
                    event(Kind::Reply, "The order has two tracking numbers. Should each parcel get its own return label?"),
                ],
                error: None,
            });
        }
        Some("launcher") => {
            let folders = ["storefront", "api", "gradebook", "docs"]
                .map(|name| format!("/demo/work/{name}"))
                .to_vec();
            launcher =
                Some(Launcher::new(&building, 1, folders, None).map_err(anyhow::Error::msg)?);
        }
        Some("building" | "needs-choice" | "needs-door" | "needs-report") | None => {}
        Some(other) => {
            anyhow::bail!(
                "unknown view {other:?}: building, desk, walking, stairs, lift, brands, basement, cabinets, underground, short, list, floor, launcher, transcript, needs-choice, needs-door, needs-report, server or boardroom"
            )
        }
    }
    board.tick(NOW);
    // The card opens by itself on whoever has waited longest. The other
    // views show the office under it.
    match view {
        Some("needs-choice") => {
            if let Some((item, _)) = board.tray_screen() {
                board.set_tray_question(item, QUESTION.lines().map(str::to_owned).collect());
            }
        }
        Some("needs-door") => {
            board.tray_act(Act::Next);
        }
        Some("needs-report") => {
            board.tray_act(Act::Next);
            board.tray_act(Act::Next);
        }
        _ => {
            board.tray_act(Act::Close);
        }
    }
    let (width, height) = size(if view == Some("short") {
        (96, 28)
    } else {
        (170, 48)
    });
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    let room = crate::app::ServerRoom {
        racks: &racks,
        trouble: None,
        context: "desktop-linux",
    };
    let render = |frame: &mut ratatui::Frame, office: &mut Office, board: &mut Board| {
        crate::app::draw_office(
            frame,
            frame.area(),
            office,
            board,
            &room,
            "made: nothing recorded yet",
            NOW,
        );
    };
    if matches!(view, Some("lift" | "stairs" | "walking")) {
        terminal.draw(|frame| render(frame, &mut office, &mut board))?;
        if view == Some("stairs") {
            office.take_stairs();
        }
        board.key(KeyCode::Up);
        terminal.draw(|frame| render(frame, &mut office, &mut board))?;
        for _ in 0..80 {
            office.tick();
            if view == Some("walking") && office.frame == 13 {
                break;
            }
            if office.nav.in_transit() {
                break;
            }
        }
        if view != Some("walking") {
            anyhow::ensure!(office.nav.in_transit(), "visitor did not reach the landing");
            office.tick();
            office.tick();
        }
    }
    terminal.draw(|frame| {
        render(frame, &mut office, &mut board);
        if let Some(launcher) = &mut launcher {
            launcher.draw(frame, frame.area());
        }
    })?;
    dump(out, terminal.backend().buffer())
}

fn write_server_room(out: &Path) -> anyhow::Result<()> {
    use crate::office::server_room::ServerRoom;
    let racks = racks();
    let cable = |from: &str, to: &str, port: &str, rate: u64, open: bool| crate::docker::Cable {
        from: from.into(),
        to: to.into(),
        port: port.into(),
        rate,
        open,
        busy: rate > 0,
    };
    let cables = vec![
        cable("id-bff", "id-postgres", ":5432", 40_000, true),
        cable("id-grafana", "id-postgres", ":5432", 0, true),
        cable("id-api", "id-redis", ":6379", 2_000_000, true),
        cable("id-bff", "id-verdaccio", ":4873", 0, false),
        cable(crate::docker::HOST_END, "id-bff", ":9080", 9_000, true),
        cable("id-api", crate::docker::EXTERNAL_END, ":443", 1_000, true),
    ];
    let mut room = ServerRoom::default();
    room.fix_frame(7);
    // Render the live map at its native width, without placeholder controls.
    let mut terminal = Terminal::new(TestBackend::new(ServerRoom::wanted_width(racks.len()), 40))?;
    terminal.draw(|frame| {
        room.draw(
            frame,
            frame.area(),
            &racks,
            &cables,
            Some("id-grafana"),
            None,
        );
    })?;
    dump(out, terminal.backend().buffer())
}

fn dump(out: &Path, buffer: &ratatui::buffer::Buffer) -> anyhow::Result<()> {
    let mut rows = Vec::new();
    for y in 0..buffer.area.height {
        let mut row = Vec::new();
        for x in 0..buffer.area.width {
            let cell = &buffer[(x, y)];
            let (mut fg, mut bg) = (color(cell.fg), color(cell.bg));
            // A reversed cell is a button: say its colours the way a
            // terminal draws them, with the defaults the image tool uses.
            if cell.modifier.contains(ratatui::style::Modifier::REVERSED) {
                let or = |color: String, default: &str| {
                    if color.is_empty() {
                        default.to_owned()
                    } else {
                        color
                    }
                };
                (fg, bg) = (or(bg, "#100a12"), or(fg, "#edd4d8"));
            }
            row.push(serde_json::json!([cell.symbol(), fg, bg]));
        }
        rows.push(row);
    }
    std::fs::write(out, serde_json::to_vec(&rows)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_arrows_follow_proximity_and_leave_list_input_alone() {
        use crossterm::event::{KeyEvent, KeyModifiers};
        let building = building().unwrap();
        let mut board = board(&building);
        let mut office = Office::default();
        let racks = racks();
        let room = crate::app::ServerRoom {
            racks: &racks,
            trouble: None,
            context: "demo",
        };
        let mut terminal = Terminal::new(TestBackend::new(170, 48)).unwrap();
        let mut draw = |office: &mut Office, board: &mut Board| {
            terminal
                .draw(|frame| {
                    crate::app::draw_office(frame, frame.area(), office, board, &room, "", NOW)
                })
                .unwrap();
        };
        draw(&mut office, &mut board);
        let key = KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT);
        for _ in 0..2 {
            assert!(crate::app::move_visitor(&mut office, &mut board, key));
            draw(&mut office, &mut board);
        }
        board.tick(NOW + 1);
        assert!(board.floor_is_selected(1));
        assert_eq!(board.selected_pane(), None);
        assert!(crate::app::move_visitor(&mut office, &mut board, key));
        board.tick(NOW + 2);
        assert_eq!(board.selected_pane(), Some("w5:p1"));
        // The list beside the building doesn't stop the walk. A text field does.
        board.key(KeyCode::Char('l'));
        draw(&mut office, &mut board);
        assert!(crate::app::move_visitor(&mut office, &mut board, key));
        board.key(KeyCode::Char('L'));
        assert!(!crate::app::move_visitor(&mut office, &mut board, key));
    }

    #[test]
    fn the_arrows_follow_the_desks_as_they_are_drawn() {
        use crate::office::Level;
        use crossterm::event::{KeyEvent, KeyModifiers};
        let building = building().unwrap();
        let mut board = board(&building);
        let mut office = Office::default();
        let racks = racks();
        let room = crate::app::ServerRoom {
            racks: &racks,
            trouble: None,
            context: "demo",
        };
        // Beside the list the building seats two to a row, so each floor's
        // three sessions sit two over one.
        let mut terminal = Terminal::new(TestBackend::new(170, 80)).unwrap();
        let mut draw = |office: &mut Office, board: &mut Board| {
            terminal
                .draw(|frame| {
                    crate::app::draw_office(frame, frame.area(), office, board, &room, "", NOW)
                })
                .unwrap();
        };
        board.key(KeyCode::Char('l'));
        board.select_pane("w1:p1");
        draw(&mut office, &mut board);
        assert_eq!(office.seating().map(|seating| seating.per_row), Some(2));
        let mut press = |office: &mut Office, board: &mut Board, code: KeyCode| {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            if !crate::app::move_visitor(office, board, key) {
                board.key(code);
            }
            draw(office, board);
            board.selected_pane().map(str::to_owned)
        };
        for (code, expected) in [
            (KeyCode::Right, Some("w2:p1")),
            (KeyCode::Down, Some("w3:p1")),
            (KeyCode::Left, Some("w3:p1")),
            (KeyCode::Up, Some("w1:p1")),
            // The floor above, entered from below: its bottom row.
            (KeyCode::Up, Some("w6:p1")),
            (KeyCode::Up, Some("w4:p1")),
            (KeyCode::Right, Some("w5:p1")),
            (KeyCode::Right, None),
            (KeyCode::Down, None),
            (KeyCode::Down, None),
        ] {
            assert_eq!(
                press(&mut office, &mut board, code).as_deref(),
                expected,
                "{code:?}"
            );
        }
        // The server room has no desks: left and right walk its aisle.
        assert_eq!(board.selected_level(), Level::ServerRoom);
        // On the way down the key waits: it doesn't pull the selection back.
        press(&mut office, &mut board, KeyCode::Right);
        assert_eq!(board.selected_level(), Level::ServerRoom);
        for _ in 0..200 {
            office.tick();
        }
        assert_eq!(office.whereabouts(), Some(Level::ServerRoom));
        let before = office.nav.avatar.expect("you are in the server room").feet;
        press(&mut office, &mut board, KeyCode::Right);
        let after = office.nav.avatar.expect("still there").feet;
        assert!(after.0 > before.0, "{before:?} {after:?}");
        assert_eq!(board.selected_level(), Level::ServerRoom);
        press(&mut office, &mut board, KeyCode::Up);
        assert!(board.floor_is_selected(0));
    }

    #[test]
    fn a_floor_out_of_view_still_says_how_many_desks_it_has() {
        use crate::office::Level;
        let building = building().unwrap();
        let mut board = board(&building);
        let mut office = Office::default();
        let racks = racks();
        let room = crate::app::ServerRoom {
            racks: &racks,
            trouble: None,
            context: "demo",
        };
        // A pane this short shows one floor at a time.
        let mut terminal = Terminal::new(TestBackend::new(100, 21)).unwrap();
        board.select_pane("w1:p1");
        terminal
            .draw(|frame| {
                crate::app::draw_office(
                    frame,
                    frame.area(),
                    &mut office,
                    &mut board,
                    &room,
                    "",
                    NOW,
                )
            })
            .unwrap();
        let seating = office.seating().expect("the building is drawn");
        for level in [Level::Floor(0), Level::Floor(1)] {
            let fits = seating.capacity.iter().find(|(drawn, _)| *drawn == level);
            assert_eq!(fits, Some(&(level, seating.per_row)), "{seating:?}");
        }
    }

    #[test]
    fn every_view_draws_and_says_what_the_office_is_for() {
        let dir = std::env::temp_dir().join(format!("argus-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        for view in [
            "building",
            "desk",
            "walking",
            "stairs",
            "lift",
            "brands",
            "basement",
            "cabinets",
            "underground",
            "short",
            "list",
            "floor",
            "launcher",
            "transcript",
            "server",
            "boardroom",
        ] {
            let out = dir.join(format!("{view}.json"));
            write(&out, Some(view)).unwrap_or_else(|error| panic!("{view}: {error:#}"));
            let rows: Vec<Vec<(String, String, String)>> =
                serde_json::from_slice(&std::fs::read(&out).expect("read")).expect("json");
            let text: String = rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.0.as_str()).collect::<String>() + "\n")
                .collect();
            let must = match view {
                "building" => " B  Server room ",
                "desk" | "walking" | "stairs" | "lift" | "basement" => " Rae ",
                "brands" => "example.com   acme.io",
                "underground" => " U2  render ",
                "cabinets" => "unreachable",
                "short" => "2 underground hidden",
                "list" => "storefront",
                "floor" => " 1  Work ",
                "launcher" => "New session · 1 Work",
                "transcript" => "split shipments",
                "boardroom" => "Spent per day · HQ",
                _ => "SERVER ROOM",
            };
            assert!(text.contains(must), "{view} lacks {must:?}:\n{text}");
        }
        assert!(write(&dir.join("x.json"), Some("shop")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
