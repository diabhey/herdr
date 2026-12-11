//! `office snapshot FILE [LEVEL]`: renders a demo office, offline, into JSON
//! cells (symbol, fg, bg), so the art can be checked without a terminal.

use crate::office::agent::{Agent, Status};
use crate::office::engine::{Engine, Piece, State};
use crate::office::{Office, Panel};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use std::path::Path;

fn agent(n: usize, name: &str, kind: &str, status: Status) -> Agent {
    Agent {
        pane_id: format!("w1:p{n}"),
        name: name.into(),
        kind: kind.into(),
        status,
    }
}

fn color(color: Color) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => String::new(),
        other => format!("{other:?}"),
    }
}

pub fn write(out: &Path, variant: Option<&str>) -> anyhow::Result<()> {
    if variant == Some("server") {
        return write_server_room(out);
    }
    let mut state = State {
        cash: 182.4,
        ..State::default()
    };
    state.company.run.earned = 120.0;
    let level = match variant {
        Some("garage") => 0,
        Some("office") => 2,
        _ => 1,
    };
    state.company.level = level;
    for (desk, items) in [
        (0, vec![("monitor", 2), ("plant", 1)]),
        (1, vec![("chair", 1), ("mug", 1)]),
        (3, vec![("gold", 1), ("lamp", 1), ("monitor", 1)]),
    ] {
        for (item, count) in items {
            state
                .desk_items
                .entry(desk)
                .or_default()
                .insert(item.to_string(), count);
        }
    }
    let pieces = [
        ("sofa", 86, 46),
        ("pingpong", 82, 30),
        ("coffee", 110, 15),
        ("bigplant", 76, 15),
        ("whiteboard", 92, 14),
        ("arcade", 112, 46),
        ("aquarium", 80, 56),
        ("rug", 84, 44),
        ("clock", 30, 2),
        ("art", 72, 1),
        ("beanbag", 104, 58),
    ];
    for (uid, (item, x, y)) in pieces.into_iter().enumerate() {
        state.floor.push(Piece {
            uid: uid as u64 + 1,
            item: item.into(),
            x,
            y,
            placed: true,
        });
    }
    if level > 0 {
        state.office.floor = "wood".into();
    }
    let mut engine = Engine::new(state, None);
    engine.credits_total = 41.7;
    engine.credits_since = Some(engine.state.started_at);
    let mut app = Office::new(engine, true);
    let agents = vec![
        agent(1, "api", "claude", Status::Working),
        agent(2, "web", "codex", Status::Working),
        agent(3, "docs", "cursor", Status::Blocked),
        agent(4, "tests", "claude", Status::Working),
        agent(5, "infra", "gemini", Status::Idle),
        agent(6, "data", "claude", Status::Done),
        agent(7, "search", "opencode", Status::Idle),
        agent(8, "mobile", "copilot", Status::Idle),
        agent(9, "billing", "claude", Status::Idle),
        agent(10, "auth", "codex", Status::Working),
    ];
    app.set_agents(agents.clone());
    for _ in 0..500 {
        app.frame();
    }
    app.engine.tick(&agents, app.engine.state.last_tick + 1000);
    if variant == Some("shop") {
        app.panel = Some(Panel::Shop);
    }
    if variant == Some("growth") {
        app.panel = Some(Panel::Growth);
    }
    let mut terminal = Terminal::new(TestBackend::new(170, 48))?;
    terminal.draw(|frame| {
        if let Some(side) = app.draw(frame, frame.area()) {
            frame.render_widget(
                ratatui::widgets::Block::bordered().title(" agent board "),
                side,
            );
        }
    })?;
    let buffer = terminal.backend().buffer();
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

fn write_server_room(out: &Path) -> anyhow::Result<()> {
    use crate::docker::Rack;
    use crate::office::server_room::ServerRoom;
    let rack = |name: &str, project: &str, state: &str, cpu: Option<f64>| Rack {
        id: format!("id-{name}"),
        name: name.into(),
        project: project.into(),
        state: state.into(),
        cpu,
    };
    let racks = vec![
        rack("postgres", "hive", "running", Some(4.0)),
        rack("verdaccio", "hive", "running", Some(1.0)),
        rack("grafana", "hive", "running", Some(38.0)),
        rack("pgadmin", "hive", "exited", None),
        rack("bff", "hive", "running", Some(120.0)),
        rack("api", "shopresolve", "running", Some(12.0)),
        rack("worker", "shopresolve", "paused", None),
        rack("redis", "", "running", Some(0.5)),
    ];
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
