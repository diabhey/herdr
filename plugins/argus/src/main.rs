mod accounts;
mod app;
mod board;
mod boardroom;
mod building;
mod cli;
mod docker;
mod form;
mod gate;
mod host;
mod navigation;
mod office;
mod outside;
mod paths;
mod pollers;
mod process;
mod reviews;
mod sessions;
mod sound;
mod stop;
mod theme;
mod workspace;

use board::host::Machine;
use board::journal::{Journal, Sessions};

use board::{Answer, Board, Outcome, Started, host as herdr};
use boardroom::income::Income;
use boardroom::report::{self, Period, Placed};
use building::Building;
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseButton,
    MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use gate::Door;
use office::launch::{Launcher, Step};
use office::{Hit, Office, Scene};
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;
use sessions::parse::Reader;
use sessions::spend::{Ledger, Prices, format_tokens, money};

use sessions::{Catalog, Session};
use std::collections::HashMap;
use std::io::{IsTerminal, Stdout, stdout};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace::{Request, Workspace};

type Tui = Terminal<CrosstermBackend<Stdout>>;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Office,
    Docker,
    Boardroom,
}

// ---------- sessions the office started ----------

fn started_path(state_dir: &Path) -> PathBuf {
    state_dir.join("started.json")
}

fn load_started(state_dir: &Path) -> HashMap<String, Started> {
    std::fs::read_to_string(started_path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_started(state_dir: &Path, started: &HashMap<String, Started>) {
    let path = started_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string(started)
        && std::fs::write(&tmp, text).is_ok()
    {
        let _ = std::fs::rename(tmp, path);
    }
}

/// A session that was just started.
struct Begun {
    pane_id: String,
    tab_id: String,
    /// The terminal herdr made for it, when herdr said.
    terminal_id: Option<String>,
    started: Started,
    /// What to say: the harness and the folder.
    label: String,
    /// The task has to be typed in the session, so go there.
    focus: bool,
    typed: bool,
}

/// What to start and where: what the dialog asked for, or one member of a
/// review team.
struct Spec<'a> {
    floor: usize,
    folder: &'a Path,
    harness: usize,
    persona: Option<&'a building::Persona>,
    /// The tab's name. None: the persona's, when there is one.
    tab: Option<&'a str>,
    task: &'a str,
}

/// Start the session the dialog asked for.
fn begin(
    request: &office::launch::Request,
    building: &Building,
    shims: &Path,
    state_dir: &Path,
) -> anyhow::Result<Begun> {
    let spec = Spec {
        floor: request.floor,
        folder: &request.folder,
        harness: request.harness,
        persona: request
            .persona
            .and_then(|index| building.personas.get(index)),
        tab: None,
        task: &request.task,
    };
    begin_with(&spec, building, shims, state_dir)
}

/// Start a session: a new pane in the folder, running the harness.
fn begin_with(
    spec: &Spec,
    building: &Building,
    shims: &Path,
    state_dir: &Path,
) -> anyhow::Result<Begun> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    let floor = building
        .floors
        .get(spec.floor)
        .context("That floor is gone.")?;
    let harness = building
        .harnesses
        .get(spec.harness)
        .context("That harness is gone.")?;
    let persona = spec.persona;
    let order = building::launch::Order {
        floor,
        harness,
        persona,
        task: spec.task,
        shims: Some(shims),
    };
    // The script holds the task, so only you can read it, and it removes
    // itself as it starts.
    let dir = state_dir.join("launch");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let script = dir.join(format!("{}-{nanos}.sh", std::process::id()));
    let sandbox = &building.server_room.sandbox;
    if let Some(program) = sandbox.first() {
        let meta = std::fs::metadata(program)
            .with_context(|| format!("Cannot start sandbox {program}"))?;
        anyhow::ensure!(
            meta.is_file() && meta.permissions().mode() & 0o111 != 0,
            "Sandbox {program} is not executable"
        );
    }
    std::fs::write(&script, order.script(sandbox))?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;

    let folder = spec.folder.to_string_lossy().into_owned();
    let tab_label = spec
        .tab
        .map(str::to_owned)
        .or_else(|| persona.map(|persona| persona.name.to_lowercase()));
    let run = herdr::open_in(&folder, tab_label.as_deref()).and_then(|opened| {
        let command = format!(
            "sh {}",
            building::launch::sh_quote(&script.to_string_lossy())
        );
        herdr::run_in(&opened.pane_id, &command).map(|()| opened)
    });
    let opened = match run {
        Ok(opened) => opened,
        Err(error) => {
            let _ = std::fs::remove_file(&script);
            return Err(error);
        }
    };
    // The folder picked what it starts under. The account it is signed in to
    // picks the floor it sits on, and that is the one to say.
    let seat = building.floor_for(
        harness.home.as_ref(),
        harness.signed_in.as_deref(),
        Some(&folder),
    );
    let seat = building.floors.get(seat).unwrap_or(floor);
    let mut tokens = vec![("floor", seat.name.as_str())];
    if let Some(persona) = persona {
        tokens.push(("persona", persona.name.as_str()));
    }
    herdr::tag(&opened.pane_id, &tokens);
    let typed = order.task_is_typed();
    Ok(Begun {
        pane_id: opened.pane_id,
        tab_id: opened.tab_id,
        terminal_id: opened.terminal_id,
        started: Started {
            floor: floor.id.clone(),
            harness: harness.id.clone(),
            persona: persona.map(|persona| persona.id.clone()),
            at: now(),
        },
        label: format!("{} in {}", harness.name, sessions::tilde(&folder)),
        focus: typed || spec.task.trim().is_empty(),
        typed,
    })
}

fn main() -> anyhow::Result<()> {
    cli::main()
}
