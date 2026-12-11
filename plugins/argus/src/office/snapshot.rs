//! `argus office-snapshot FILE [VIEW]`: draws a demo office, offline, into
//! JSON cells (symbol, fg, bg), so the screen can be checked without a
//! terminal. Views: `building` (the default), `floor`, `launcher`,
//! `transcript`, `server` and `boardroom`.

use crate::board::host::{Agent, AgentTarget, Labels};
use crate::board::model::Status;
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
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const NOW: i64 = 1_797_000_000;
const SOCKET: &str = "/demo/herdr.sock";

const BUILDING: &str = r#"
name = "HQ"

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
"#;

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
            modified: NOW - 30,
            project: crate::sessions::cursor_key(demo.folder),
            size: 0,
            profile: String::new(),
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
    report::place(accounts, building)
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
        live: true,
        reading: false,
        now: NOW,
    };
    let mut room = Room::default();
    // Past the frames the bars take to grow.
    for _ in 0..12 {
        room.tick();
    }
    let mut terminal = Terminal::new(TestBackend::new(170, 48))?;
    terminal.draw(|frame| room.draw(frame, frame.area(), &books))?;
    dump(out, terminal.backend().buffer())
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
    let mut office = Office {
        frame: 7,
        ..Office::default()
    };
    let racks = racks();
    let mut launcher = None;
    match view {
        Some("floor") => board.set_zoom(Some(1)),
        Some("transcript") => {
            board.key(crossterm::event::KeyCode::Char('h'));
        }
        Some("launcher") => {
            let folders = ["storefront", "api", "gradebook", "docs"]
                .map(|name| format!("/demo/work/{name}"))
                .to_vec();
            launcher = Launcher::new(&building, 1, folders, None).ok();
        }
        Some("building") | None => {}
        Some(other) => {
            anyhow::bail!(
                "unknown view {other:?}: building, floor, launcher, transcript, server or boardroom"
            )
        }
    }
    let mut terminal = Terminal::new(TestBackend::new(170, 48))?;
    terminal.draw(|frame| {
        let room = crate::ServerRoom {
            racks: &racks,
            trouble: None,
            context: "desktop-linux",
        };
        crate::draw_office(
            frame,
            frame.area(),
            &mut office,
            &mut board,
            &room,
            "made: nothing recorded yet",
            NOW,
        );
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
    let mut terminal = Terminal::new(TestBackend::new(140, 40))?;
    terminal.draw(|frame| {
        let width = ServerRoom::wanted_width(racks.len());
        let area = frame.area();
        room.draw(
            frame,
            ratatui::layout::Rect::new(0, 1, width, area.height - 1),
            &racks,
            &cables,
            Some("id-grafana"),
            None,
        );
        frame.render_widget(
            ratatui::widgets::Block::bordered().title(" docker controls "),
            ratatui::layout::Rect::new(width + 1, 1, area.width - width - 1, area.height - 1),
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
            row.push(serde_json::json!([
                cell.symbol(),
                color(cell.fg),
                color(cell.bg)
            ]));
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
    fn every_view_draws_and_says_what_the_office_is_for() {
        let dir = std::env::temp_dir().join(format!("argus-snapshot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        for view in [
            "building",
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
                "floor" => " 1  Work ",
                "launcher" => "New session · 1 Work",
                "transcript" => "/demo/work/storefront",
                "boardroom" => "Spent per day · HQ",
                _ => "SERVER ROOM",
            };
            assert!(text.contains(must), "{view} lacks {must:?}:\n{text}");
        }
        assert!(write(&dir.join("x.json"), Some("shop")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
