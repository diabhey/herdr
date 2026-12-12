mod board;
mod boardroom;
mod building;
mod docker;
mod form;
mod gate;
mod host;
mod navigation;
mod office;
mod paths;
mod sessions;
mod sound;
mod theme;
mod workspace;

use board::host::{Agent, Labels, Machine};
use board::journal::{Journal, Sessions};
use board::trace::TraceUpdate;
use board::{Answer, Board, Feed, Outcome, Started, host as herdr};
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
use sessions::spend::{Account, Ledger, Prices, format_tokens, money};
use sessions::team::Team;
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

const HELP: &str = "argus, the office: every session on every floor, the server room and the board room

  argus [office]                 Open the building. Press l for the session list
  argus docker                   Open on the Server room screen (Docker)
  argus boardroom                Open on the Board room screen (dollars spent and made)
  argus spend [--days 1|7|30]    Print what sessions spent by floor, project, session and model
  argus building                 Print the building in force: floors, harnesses, the door's rule
  argus load <file>              Point the office at a building file. A running office follows.
  argus load --default           Go back to building.toml in the config folder, or the built-in building
  argus start --folder PATH [--harness ID] [--persona ID] [--task TEXT]
                                 Start a session on the folder's floor, as the office's launcher does
  argus gate                     Who is at the server-room door and who is inside
  argus gate grant|deny|forget <pane>   Answer the door from a shell
  argus gate log [N]             The last N docker calls sessions made (default 20)
  argus gate path                The folder to put first on PATH so a shell's docker asks at the door
  argus summary [--hours N]      Print which sessions worked and which waited (default 24h)
  argus sessions [--days N]      List Claude, Codex and Cursor sessions (default 3 days)
  argus digest <id>              Print a markdown hand-off for a session (id or its first characters)

Options:
  --journal PATH                 Session journal (default: $HERDR_PLUGIN_STATE_DIR/journal.jsonl)

Inside herdr: herdr plugin action invoke argus.office  (or argus.board, argus.docker)
Office keys: j/k select, [ ] floor, z open a floor, i or Enter inspect, n new session,
             tab next waiting, y/x answer the server-room door, d end, h transcripts,
             Shift+arrows walk freely, < and > take the stairs, L load a building file,
             ? every key, q back, Ctrl+C quit. 1, 2 and 3 switch screens:
             the office, the server room, the board room (b opens it too).";

/// Seconds between polls of the herdr server and the journal.
const HERDR_POLL: Duration = Duration::from_secs(1);
/// Labels change rarely; refresh them every this many polls.
const LABEL_EVERY: u32 = 5;
/// The spend ledger is written at most this often.
const LEDGER_SAVE: Duration = Duration::from_secs(20);
/// How often to look for new transcripts, and to read the open one's new lines.
const CATALOG_POLL: Duration = Duration::from_secs(5);
const TRACE_POLL: Duration = Duration::from_millis(700);
/// How often to look at which agents each session has started.
const TEAM_POLL: Duration = Duration::from_secs(2);
/// Saved SSH machines: how often to re-read the list, poll each machine's
/// sessions, retry an unreachable one, and refresh its workspace labels.
const MACHINES_EVERY: Duration = Duration::from_secs(10);
const REMOTE_POLL: Duration = Duration::from_secs(3);
const REMOTE_RETRY: Duration = Duration::from_secs(15);
const REMOTE_LABEL_EVERY: u32 = 10;
/// One office animation frame.
const OFFICE_FRAME: Duration = Duration::from_millis(90);
/// A grant or a record outlives its pane by at most this, in case the hook
/// that clears them missed the pane closing.
const ORPHAN_SECONDS: i64 = 120;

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

enum Mode {
    Ui(Screen),
    Summary {
        hours: i64,
    },
    Sessions {
        days: i64,
    },
    Spend(Period),
    Digest(String),
    Building,
    /// None: forget the pointer.
    Load(Option<String>),
    Start(Vec<String>),
    Gate(Vec<String>),
    Hook,
}

struct Args {
    popup: bool,
    mode: Mode,
    journal: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args {
        popup: false,
        mode: Mode::Ui(Screen::Office),
        journal: None,
    };
    let mut hours = 24;
    let mut days = None;
    let mut summary = false;
    let mut list = false;
    let mut spend = false;
    let mut digest = None;
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "board" | "office" => {
                args.popup = arg == "board";
                args.mode = Mode::Ui(Screen::Office);
            }
            "docker" => args.mode = Mode::Ui(Screen::Docker),
            "boardroom" => args.mode = Mode::Ui(Screen::Boardroom),
            "spend" => spend = true,
            // `argus docker map`: the map is already the Docker screen's first view.
            "map" => {}
            "summary" => summary = true,
            "sessions" => list = true,
            "building" => args.mode = Mode::Building,
            "hook" => args.mode = Mode::Hook,
            "load" => {
                let file = raw
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("load needs a file, or --default"))?;
                args.mode = Mode::Load((file != "--default").then_some(file));
            }
            "gate" => {
                args.mode = Mode::Gate(raw.collect());
                break;
            }
            "start" => {
                args.mode = Mode::Start(raw.collect());
                break;
            }
            "office-snapshot" => {
                let out = raw
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("office-snapshot needs an output file"))?;
                office::snapshot::write(Path::new(&out), raw.next().as_deref())?;
                return Ok(None);
            }
            "digest" => {
                digest = Some(
                    raw.next()
                        .ok_or_else(|| anyhow::anyhow!("digest needs a session id"))?,
                )
            }
            "--days" => {
                let value = raw.next().unwrap_or_default();
                days = Some(value.parse().ok().filter(|days| *days > 0).ok_or_else(|| {
                    anyhow::anyhow!("--days needs a positive number, got {value:?}")
                })?);
            }
            "--hours" => {
                let value = raw.next().unwrap_or_default();
                hours = value
                    .parse()
                    .ok()
                    .filter(|hours| *hours > 0)
                    .ok_or_else(|| {
                        anyhow::anyhow!("--hours needs a positive number, got {value:?}")
                    })?;
            }
            "--journal" => {
                args.journal = Some(
                    raw.next()
                        .map(PathBuf::from)
                        .ok_or_else(|| anyhow::anyhow!("--journal needs a path"))?,
                )
            }
            "-h" | "--help" | "help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("argus {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => anyhow::bail!("unknown argument {other:?}\n\n{HELP}"),
        }
    }
    if summary {
        args.mode = Mode::Summary { hours };
    }
    if list {
        args.mode = Mode::Sessions {
            days: days.unwrap_or(3),
        };
    }
    if spend {
        args.mode = Mode::Spend(match days {
            Some(1) => Period::Today,
            None | Some(7) => Period::Week,
            Some(30) => Period::Month,
            Some(other) => anyhow::bail!("spend covers 1, 7 or 30 days, not {other}"),
        });
    }
    if let Some(id) = digest {
        args.mode = Mode::Digest(id);
    }
    Ok(Some(args))
}

fn journal_path(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        std::env::var_os("HERDR_PLUGIN_STATE_DIR")
            .filter(|dir| !dir.is_empty())
            .map(|dir| PathBuf::from(dir).join("journal.jsonl"))
    })
}

fn main() -> anyhow::Result<()> {
    // The stand-in for a tool behind the server-room door. Everything after
    // the tool's name is the tool's own, so it never reaches the parser.
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some("gate-run") {
        std::process::exit(gate::run::main(raw.collect::<Vec<_>>().into_iter()));
    }
    let Some(args) = parse_args()? else {
        return Ok(());
    };
    let path = journal_path(args.journal);
    // Pane ids repeat across herdr servers, so history is keyed by the socket
    // of the server it came from.
    let screen = match args.mode {
        Mode::Summary { hours } => {
            let journal = path.map(|path| Journal::new(path, Sessions::All));
            return board::summary::print(
                journal.as_ref(),
                herdr::server_socket().unwrap_or_default(),
                hours,
                now(),
            );
        }
        Mode::Sessions { days } => return print_sessions(days),
        Mode::Spend(period) => return print_spend(period),
        Mode::Digest(id) => return print_digest(&id),
        Mode::Building => return print_building(),
        Mode::Load(file) => return load_building(file.as_deref()),
        Mode::Gate(words) => return gate_command(&words),
        Mode::Start(words) => return start_command(&words),
        Mode::Hook => {
            // A hook never fails loudly: herdr would log it on every event.
            let _ = hook();
            return Ok(());
        }
        Mode::Ui(screen) => screen,
    };
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "argus needs an interactive terminal. Use argus --help for usage."
    );
    let socket = herdr::server_socket();
    let sessions = socket.clone().map_or(Sessions::All, Sessions::Only);
    let journal = path.map(|path| Journal::new(path, sessions));
    run(screen, journal, socket.unwrap_or_default(), args.popup)
}

fn home() -> anyhow::Result<PathBuf> {
    dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))
}

fn print_sessions(days: i64) -> anyhow::Result<()> {
    let sessions = Catalog::new(home()?).scan(now() - days * 86_400);
    for session in &sessions {
        println!(
            "{:<12} {}  {:>5} ago  {:<40}  {}",
            session.agent(),
            session.short_id(),
            board::model::format_short(now() - session.modified),
            sessions::truncate(&session.place(), 40),
            session
                .title
                .as_deref()
                .map(|t| sessions::first_line(t, 80))
                .unwrap_or_default()
        );
    }
    if sessions.is_empty() {
        println!("No sessions in the last {days} days.");
    }
    Ok(())
}

/// Whether an office is running: it keeps the spend ledger, so nothing else
/// writes it.
fn office_running(state_dir: &Path) -> bool {
    std::fs::read_to_string(state_dir.join("office.pid"))
        .ok()
        .and_then(|text| text.lines().next()?.trim().parse::<i32>().ok())
        // SAFETY: signal 0 only checks that the process exists.
        .is_some_and(|pid| pid != std::process::id() as i32 && unsafe { libc::kill(pid, 0) } == 0)
}

fn print_spend(period: Period) -> anyhow::Result<()> {
    let state_dir = paths::state_dir();
    let config_dir = paths::config_dir();
    let (building, trouble) = building::load(&config_dir);
    if let Some(warning) = &building.warning {
        eprintln!("{warning}");
    }
    let sessions = Catalog::new(home()?).scan(0);
    let mut ledger = Ledger::load(state_dir.join("spend.json"));
    if ledger.update(&sessions, &Prices::default(), now()) && !office_running(&state_dir) {
        std::fs::create_dir_all(&state_dir)?;
        ledger.save();
    }
    let placed = report::place(ledger.accounts(), &building);
    let unread: Vec<(usize, i64)> = sessions
        .iter()
        .filter(|session| session.provider == sessions::Provider::Cursor)
        .map(|session| (building.floor_of(session.cwd.as_deref()), session.modified))
        .collect();
    let prices = Prices::with(&building.prices);
    let income = boardroom::income::load(&config_dir);
    let report = report::report(
        &placed,
        &report::Query {
            building: &building,
            prices: &prices,
            income: &income,
            scope: None,
            period,
            unread: &unread,
            now: now(),
        },
    );
    println!(
        "{} · {} · usage at API list prices",
        building.name,
        period.label()
    );
    println!(
        "  today {} · 7 days {} · 30 days {}",
        money(report.today),
        money(report.week),
        money(report.month)
    );
    match (&report.made_trouble, report.made) {
        (Some(trouble), _) => println!("  made: {trouble}"),
        (None, Some(made)) => println!(
            "  made {} · net {}{}",
            money(made),
            if made >= report.total.cost { "+" } else { "-" },
            money((made - report.total.cost).abs())
        ),
        (None, None) => println!("  made: nothing recorded yet"),
    }
    if let Some(plans) = report.plans {
        println!("  plans cost {} a month", money(plans));
    }
    for (title, lines, limit) in [
        ("By floor", &report.floors, usize::MAX),
        ("By project", &report.projects, usize::MAX),
        ("By session", &report.sessions, 12),
        ("By model", &report.models, usize::MAX),
    ] {
        println!("\n{title}");
        for line in lines.iter().take(limit) {
            let amount = if line.cost <= 0.0 && line.unpriced > 0 {
                "no price".to_owned()
            } else {
                money(line.cost)
            };
            let detail = if line.detail.is_empty() {
                String::new()
            } else {
                format!("  ({})", line.detail)
            };
            println!(
                "  {amount:>10}  {:>6} tokens  {}{detail}",
                format_tokens(line.tokens),
                sessions::truncate(&line.name, 70)
            );
        }
        if lines.len() > limit {
            println!("  and {} more", lines.len() - limit);
        }
        if lines.is_empty() {
            println!("  nothing spent in {}", period.label());
        }
    }
    println!();
    for (model, tokens) in &report.unpriced {
        println!(
            "No price for {model}: {} tokens are not in the dollars. Add it under [[prices]] in the building file.",
            format_tokens(*tokens)
        );
    }
    if report.unread > 0 {
        println!(
            "{} Cursor session(s) are not counted: Cursor doesn't record usage.",
            report.unread
        );
    }
    println!("A subscription bills a flat fee; these dollars are what the usage costs on the API.");
    if let Some(trouble) = trouble {
        eprintln!("{trouble}");
    }
    Ok(())
}

fn print_digest(id: &str) -> anyhow::Result<()> {
    let sessions = Catalog::new(home()?).scan(0);
    let matches: Vec<&Session> = sessions.iter().filter(|s| s.id.starts_with(id)).collect();
    let session = match matches.as_slice() {
        [one] => (*one).clone(),
        [] => anyhow::bail!("no session id starts with {id:?}. argus sessions lists them."),
        many => anyhow::bail!(
            "{} sessions start with {id:?}; give more of the id: {}",
            many.len(),
            many.iter()
                .map(|s| s.short_id())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let mut reader = Reader::new(session.clone());
    let events = reader.poll()?;
    print!(
        "{}",
        sessions::digest::render(&session, &reader.meta, &events)
    );
    Ok(())
}

fn print_building() -> anyhow::Result<()> {
    let (building, trouble) = building::load(&paths::config_dir());
    print!("{}", building::describe(&building));
    if let Some(trouble) = trouble {
        anyhow::bail!("{trouble}\nThe building above is the built-in one.");
    }
    Ok(())
}

fn load_building(file: Option<&str>) -> anyhow::Result<()> {
    let config_dir = paths::config_dir();
    match file {
        Some(file) => {
            let building = building::point_at(&config_dir, &paths::expand(file))?;
            print!("{}", building::describe(&building));
            println!("Loaded. A running office picks it up within a couple of seconds.");
        }
        None => {
            building::forget_pointer(&config_dir)?;
            let (building, trouble) = building::load(&config_dir);
            print!("{}", building::describe(&building));
            if let Some(trouble) = trouble {
                anyhow::bail!("{trouble}");
            }
        }
    }
    Ok(())
}

/// `argus start …`: start a session from a shell, the way the office's
/// launcher does. The folder decides the floor, and the floor decides which
/// harnesses may start.
fn start_command(words: &[String]) -> anyhow::Result<()> {
    use anyhow::Context;
    let (mut folder, mut harness, mut persona, mut task) = (None, None, None, String::new());
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let mut value = || {
            words
                .next()
                .cloned()
                .with_context(|| format!("{word} needs a value"))
        };
        match word.as_str() {
            "--folder" => folder = Some(value()?),
            "--harness" => harness = Some(value()?),
            "--persona" => persona = Some(value()?),
            "--task" => task = value()?,
            other => anyhow::bail!(
                "unknown option {other:?}: use --folder, --harness, --persona and --task"
            ),
        }
    }
    let (config_dir, state_dir) = (paths::config_dir(), paths::state_dir());
    let (building, trouble) = building::load(&config_dir);
    if let Some(warning) = &building.warning {
        eprintln!("{warning}");
    }
    if let Some(trouble) = trouble {
        anyhow::bail!("{trouble}\nNothing starts until the building file reads.");
    }
    let folder = folder.context("which folder? pass --folder PATH")?;
    let folder = std::fs::canonicalize(paths::expand(&folder))
        .with_context(|| format!("{folder} is not a folder"))?;
    anyhow::ensure!(folder.is_dir(), "{} is not a folder", folder.display());
    let floor = building.floor_of(Some(&folder.to_string_lossy()));
    let spec = &building.floors[floor];
    let offered = || {
        building
            .harnesses_on(floor)
            .iter()
            .map(|harness| harness.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let harness = match harness {
        Some(id) => spec
            .harnesses
            .iter()
            .copied()
            .find(|index| building.harnesses[*index].id == id)
            .with_context(|| format!("{} can't start {id:?}. It has: {}", spec.name, offered()))?,
        None => *spec
            .harnesses
            .first()
            .with_context(|| format!("No harness can start on {}.", spec.name))?,
    };
    let persona = match persona {
        Some(id) => Some(
            building
                .personas
                .iter()
                .position(|persona| persona.id == id)
                .with_context(|| {
                    format!(
                        "no persona {id:?}. There are: {}",
                        building
                            .personas
                            .iter()
                            .map(|persona| persona.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?,
        ),
        None => None,
    };
    let door = Door::new(&state_dir);
    door.install(
        &building.server_room.tools,
        &std::env::current_exe()?,
        &config_dir,
    )?;
    let request = office::launch::Request {
        floor,
        folder,
        harness,
        persona,
        task,
    };
    let begun = begin(&request, &building, &door.bin(), &state_dir)?;
    let mut started = load_started(&state_dir);
    started.insert(
        gate::key(&herdr::server_socket().unwrap_or_default(), &begun.pane_id),
        begun.started,
    );
    save_started(&state_dir, &started);
    println!(
        "Started {} on {} {}, pane {}.",
        begun.label,
        Building::level(floor),
        spec.name,
        begun.pane_id
    );
    if begun.typed {
        println!("This harness can't take a task at launch. Type it in the session.");
    }
    Ok(())
}

/// `argus gate …`: the server-room door from a shell.
fn gate_command(words: &[String]) -> anyhow::Result<()> {
    let door = Door::new(&paths::state_dir());
    let socket = || herdr::server_socket().unwrap_or_default();
    let pane = |words: &[String]| {
        words
            .get(1)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("which pane? `argus gate` lists who is waiting"))
    };
    match words.first().map(String::as_str) {
        None | Some("list") => {
            let snapshot = door.snapshot(now());
            if snapshot == gate::Snapshot::default() {
                println!("Nobody is at the server-room door, and nobody is inside.");
            }
            for request in &snapshot.requests {
                println!(
                    "waiting {:>5}  {:<10} {}  ({})",
                    board::model::format_short(now() - request.at),
                    request.pane,
                    request.command,
                    sessions::tilde(&request.cwd)
                );
            }
            for grant in &snapshot.grants {
                let until = if grant.until == 0 {
                    "until it ends".to_owned()
                } else {
                    format!(
                        "for {} more",
                        board::model::format_short(grant.until - now())
                    )
                };
                println!("inside         {:<10} {until}", grant.pane);
            }
            for refusal in &snapshot.denied {
                println!("refused        {}", refusal.pane);
            }
        }
        Some("grant") => {
            let (building, _) = building::load(&paths::config_dir());
            let pane = pane(words)?;
            door.grant(&socket(), &pane, building.server_room.grant_minutes, now())?;
            println!("Let {pane} in.");
        }
        Some("deny") => {
            let pane = pane(words)?;
            door.deny(&socket(), &pane, now())?;
            println!("Refused {pane}.");
        }
        Some("forget") => {
            let pane = pane(words)?;
            door.forget(&socket(), &pane);
            println!("{pane} starts over: it asks again next time.");
        }
        Some("log") => {
            let count = words
                .get(1)
                .and_then(|count| count.parse().ok())
                .unwrap_or(20);
            for entry in door.recent(count) {
                println!(
                    "{}  {:<8} {:<6} {:<10} {}",
                    sessions::clock(entry.t),
                    entry.decision,
                    entry.class,
                    entry.pane,
                    entry.command
                );
            }
        }
        Some("path") => println!("{}", door.bin().display()),
        Some("install") => {
            let (building, _) = building::load(&paths::config_dir());
            door.install(
                &building.server_room.tools,
                &std::env::current_exe()?,
                &paths::config_dir(),
            )?;
            println!("{}", door.bin().display());
        }
        Some(other) => anyhow::bail!(
            "unknown gate command {other:?}: use list, grant, deny, forget, log, path or install"
        ),
    }
    Ok(())
}

/// `argus hook`: what runs on a herdr event, after the journal line is
/// written. A session that is done or waiting plays its floor's sound; a pane
/// that closed gives up its place at the server-room door.
fn hook() -> anyhow::Result<()> {
    let raw = std::env::var("HERDR_PLUGIN_EVENT_JSON")?;
    let value: serde_json::Value = serde_json::from_str(&raw)?;
    let data = &value["data"];
    let Some(pane) = data["pane_id"].as_str() else {
        return Ok(());
    };
    let socket = std::env::var("HERDR_SOCKET_PATH").unwrap_or_default();
    let state_dir = paths::state_dir();
    match value["event"].as_str() {
        Some("pane_closed") => {
            Door::new(&state_dir).forget(&socket, pane);
            let mut started = load_started(&state_dir);
            if started.remove(&gate::key(&socket, pane)).is_some() {
                save_started(&state_dir, &started);
            }
        }
        Some("pane_agent_status_changed") => {
            let status = data["agent_status"].as_str().unwrap_or_default();
            if !matches!(status, "done" | "blocked") {
                return Ok(());
            }
            let (building, _) = building::load(&paths::config_dir());
            if !building.has_sounds() {
                return Ok(());
            }
            let pane = herdr::pane(pane)?;
            // Nothing to announce to someone already looking at it.
            if pane.focused {
                return Ok(());
            }
            let floor = building.floor_of(pane.cwd.as_deref());
            let sound = if status == "done" {
                building.done_sound(floor)
            } else {
                building.request_sound(floor)
            };
            if let Some(sound) = sound {
                sound::play(sound);
            }
        }
        _ => {}
    }
    Ok(())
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
    started: Started,
    /// What to say: the harness and the folder.
    label: String,
    /// The task has to be typed in the session, so go there.
    focus: bool,
    typed: bool,
}

/// Start a session: a new pane in the folder, running the harness.
fn begin(
    request: &office::launch::Request,
    building: &Building,
    shims: &Path,
    state_dir: &Path,
) -> anyhow::Result<Begun> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    let floor = building
        .floors
        .get(request.floor)
        .context("That floor is gone.")?;
    let harness = building
        .harnesses
        .get(request.harness)
        .context("That harness is gone.")?;
    let persona = request
        .persona
        .and_then(|index| building.personas.get(index));
    let order = building::launch::Order {
        floor,
        harness,
        persona,
        task: &request.task,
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
    std::fs::write(&script, order.script())?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;

    let folder = request.folder.to_string_lossy().into_owned();
    let tab_label = persona.map(|persona| persona.name.to_lowercase());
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
    let mut tokens = vec![("floor", floor.name.as_str())];
    if let Some(persona) = persona {
        tokens.push(("persona", persona.name.as_str()));
    }
    herdr::tag(&opened.pane_id, &tokens);
    let typed = order.task_is_typed();
    Ok(Begun {
        pane_id: opened.pane_id,
        tab_id: opened.tab_id,
        started: Started {
            floor: floor.id.clone(),
            harness: harness.id.clone(),
            persona: persona.map(|persona| persona.id.clone()),
            at: now(),
        },
        label: format!("{} in {}", harness.name, sessions::tilde(&folder)),
        focus: typed || request.task.trim().is_empty(),
        typed,
    })
}

/// Background results. Pollers never block the UI on a subprocess.
enum Update {
    Herdr(Feed),
    /// Transcripts on disk, newest first.
    Catalog(Vec<Session>),
    /// Every session's tokens by day, read from the transcripts.
    Spend(Vec<Account>),
    /// The agents each watched session has started, by transcript.
    Teams(HashMap<PathBuf, Team>),
    /// New lines of the open transcript.
    Trace(TraceUpdate),
    /// A background job finished; show this.
    Notice(String),
    /// The enabled saved SSH machines.
    Machines(Vec<Machine>),
    /// One poll of a saved machine, by profile id.
    Remote(String, Result<(Vec<Agent>, Option<Labels>), String>),
    /// A session the launcher asked for has started, or couldn't.
    Started(Result<Begun, String>),
}

/// Watches `herdr machine list` and runs one poller per enabled machine, so a
/// slow SSH link holds up only its own machine.
fn spawn_machine_pollers(updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut running: HashMap<String, Arc<AtomicBool>> = HashMap::new();
        loop {
            // An older herdr without `machine list` just means no machines.
            let machines = herdr::machines().unwrap_or_default();
            running.retain(|id, stop| {
                let keep = machines.iter().any(|machine| &machine.id == id);
                if !keep {
                    stop.store(true, Ordering::Relaxed);
                }
                keep
            });
            for machine in &machines {
                running.entry(machine.id.clone()).or_insert_with(|| {
                    let stop = Arc::new(AtomicBool::new(false));
                    spawn_remote_poller(machine.id.clone(), stop.clone(), updates.clone());
                    stop
                });
            }
            if updates.send(Update::Machines(machines)).is_err() {
                for stop in running.values() {
                    stop.store(true, Ordering::Relaxed);
                }
                return;
            }
            std::thread::sleep(MACHINES_EVERY);
        }
    });
}

fn spawn_remote_poller(id: String, stop: Arc<AtomicBool>, updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut since_labels = REMOTE_LABEL_EVERY;
        while !stop.load(Ordering::Relaxed) {
            let result = herdr::agents(Some(&id))
                .map(|agents| {
                    let labels = (since_labels >= REMOTE_LABEL_EVERY)
                        .then(|| herdr::labels(Some(&id)).ok())
                        .flatten();
                    since_labels = if labels.is_some() {
                        0
                    } else {
                        since_labels + 1
                    };
                    (agents, labels)
                })
                .map_err(|err| {
                    format!("{err:#}")
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                });
            let pause = if result.is_ok() {
                REMOTE_POLL
            } else {
                REMOTE_RETRY
            };
            if stop.load(Ordering::Relaxed)
                || updates.send(Update::Remote(id.clone(), result)).is_err()
            {
                return;
            }
            std::thread::sleep(pause);
        }
    });
}

fn spawn_herdr_poller(journal: Option<Journal>, updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut tick = 0u32;
        loop {
            let mut feed = Feed {
                transitions: journal.as_ref().map(Journal::load).unwrap_or_default(),
                ..Feed::default()
            };
            match herdr::agents(None) {
                Ok(agents) => feed.agents = Some(agents),
                Err(err) => feed.error = Some(format!("{err:#}")),
            }
            if tick.is_multiple_of(LABEL_EVERY) {
                feed.labels = herdr::labels(None).ok();
            }
            tick = tick.wrapping_add(1);
            if updates.send(Update::Herdr(feed)).is_err() {
                return;
            }
            std::thread::sleep(HERDR_POLL);
        }
    });
}

/// Finds the transcripts and keeps the spend ledger from them. `keeps` says
/// whether this argus is the one that writes the ledger to disk.
fn spawn_catalog_poller(updates: Sender<Update>, state_dir: PathBuf, keeps: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let mut catalog = Catalog::new(home);
        let mut ledger = Ledger::load(state_dir.join("spend.json"));
        // Which rate a call is billed at is a fact about the model, so the
        // built-in list decides it; dollars are worked out when they are shown.
        let prices = Prices::default();
        let (mut sent, mut unsaved) = (false, false);
        let mut saved = Instant::now() - LEDGER_SAVE;
        loop {
            // Every session on disk: the list shows recent ones, cleanup needs all.
            let sessions = catalog.scan(0);
            if updates.send(Update::Catalog(sessions.clone())).is_err() {
                return;
            }
            // The first pass reads two months of transcripts; later ones only
            // what was appended.
            let changed = ledger.update(&sessions, &prices, now());
            unsaved |= changed;
            if (changed || !sent) && updates.send(Update::Spend(ledger.accounts())).is_err() {
                return;
            }
            sent = true;
            if unsaved && keeps.load(Ordering::Relaxed) && saved.elapsed() >= LEDGER_SAVE {
                ledger.save();
                saved = Instant::now();
                unsaved = false;
            }
            std::thread::sleep(CATALOG_POLL);
        }
    });
}

/// Reads which agents each live session has started. `watched` is the
/// transcripts to look beside; the app keeps it current.
fn spawn_team_poller(updates: Sender<Update>, watched: Arc<Mutex<Vec<Session>>>) {
    std::thread::spawn(move || {
        let mut scanner = sessions::team::Scanner::default();
        let mut last: Option<HashMap<PathBuf, Team>> = None;
        loop {
            let sessions = watched.lock().map(|list| list.clone()).unwrap_or_default();
            scanner.keep(&sessions);
            let teams: HashMap<PathBuf, Team> = sessions
                .iter()
                .map(|session| (session.path.clone(), scanner.scan(session, now())))
                .filter(|(_, team)| !team.members.is_empty())
                .collect();
            if last.as_ref() != Some(&teams) {
                last = Some(teams.clone());
                if updates.send(Update::Teams(teams)).is_err() {
                    return;
                }
            }
            std::thread::sleep(TEAM_POLL);
        }
    });
}

/// Follows whichever transcript the board has open. Requests replace the
/// current one; between requests it reads whatever was appended.
fn spawn_trace_reader(updates: Sender<Update>) -> Sender<Option<Session>> {
    let (requests, incoming) = mpsc::channel::<Option<Session>>();
    std::thread::spawn(move || {
        let mut reader: Option<Reader> = None;
        let mut fresh = false;
        loop {
            match incoming.recv_timeout(TRACE_POLL) {
                Ok(mut request) => {
                    // Only the newest request matters after fast scrolling.
                    while let Ok(newer) = incoming.try_recv() {
                        request = newer;
                    }
                    reader = request.map(Reader::new);
                    fresh = true;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let Some(reader) = reader.as_mut() else {
                continue;
            };
            let (events, error) = match reader.poll() {
                Ok(events) => (events, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };
            if !fresh && events.is_empty() && error.is_none() {
                continue;
            }
            let update = TraceUpdate {
                path: reader.session.path.clone(),
                reset: fresh,
                meta: reader.meta.clone(),
                events,
                error,
            };
            fresh = false;
            if updates.send(Update::Trace(update)).is_err() {
                return;
            }
        }
    });
    requests
}

/// What the office shows of the server room.
pub struct ServerRoom<'a> {
    pub racks: &'a [docker::Rack],
    pub trouble: Option<&'a str>,
    pub context: &'a str,
}

/// The saved remote machines on one line: a light, the name, what it is doing.
fn machines_line(hosts: &[office::basement::Host]) -> Line<'static> {
    let mut spans = vec![Span::styled(
        " remote machines  ",
        Style::new().fg(theme::SUBDUED),
    )];
    for host in hosts {
        let (note, _) = host.note();
        let light = match host.reachable {
            Some(true) if host.waiting > 0 => theme::WARN,
            Some(true) => theme::ACCENT,
            Some(false) => theme::DANGER,
            None => theme::SUBDUED,
        };
        spans.push(Span::styled("● ", Style::new().fg(light)));
        spans.push(Span::styled(
            host.name.clone(),
            Style::new().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {note}   "),
            Style::new().fg(if host.reachable == Some(false) {
                theme::DANGER
            } else {
                theme::SUBDUED
            }),
        ));
    }
    Line::from(spans)
}

/// The building picture, from what the board knows.
fn draw_building(
    frame: &mut Frame,
    area: Rect,
    office: &mut Office,
    board: &Board,
    room: &ServerRoom,
    made: &str,
    now: i64,
) {
    let sessions = board.occupants();
    let strays: Vec<(String, String)> = board
        .strays()
        .into_iter()
        .map(|(_, request)| {
            let folder = Path::new(&request.cwd).file_name().map_or_else(
                || request.pane.clone(),
                |name| name.to_string_lossy().into_owned(),
            );
            (folder, request.command.clone())
        })
        .collect();
    let under = board.underground_levels();
    let hosts = board.hosts();
    let scene = Scene {
        building: &board.building,
        sessions: &sessions,
        selected: board.selected_pane(),
        level: board.selected_level(),
        zoom: board.zoom(),
        racks: room.racks,
        hosts: &hosts,
        under: &under,
        docker_trouble: room.trouble,
        docker_context: room.context,
        strays: &strays,
        books: board.books(),
        made,
        can_start: board.building_trouble.is_none(),
        now,
    };
    let view = office.compute_view(area, &scene);
    office.draw(frame, &scene, &view);
}

/// The office screen: the building on the left, the session list on the
/// right. With transcripts showing, the list takes the wider side.
pub fn draw_office(
    frame: &mut Frame,
    area: Rect,
    office: &mut Office,
    board: &mut Board,
    room: &ServerRoom,
    made: &str,
    now: i64,
) {
    let width = area.width;
    // The building is the list: it fills the office over three lines for the
    // counts, the selection and the keys. `l` brings the list back.
    if !board.shows_list()
        && width >= office::floor::MIN_WIDTH as u16
        && area.height > board::STRIP_ROWS + 8
    {
        let [picture, strip] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(board::STRIP_ROWS)])
                .areas(area);
        draw_building(frame, picture, office, board, room, made, now);
        board.draw_strip(frame, strip);
        return;
    }
    let side = if board.shows_transcripts() {
        (width * 3 / 5).max(60)
    } else {
        (width * 2 / 5).clamp(46, 96)
    };
    // A pane too narrow for the picture is all list.
    let picture = width.saturating_sub(side + 1);
    let picture = if picture < office::floor::MIN_WIDTH as u16 {
        0
    } else {
        picture
    };
    let [left, _, right] = Layout::horizontal([
        Constraint::Length(picture),
        Constraint::Length(u16::from(picture > 0)),
        Constraint::Min(0),
    ])
    .areas(area);
    if picture > 0 {
        draw_building(frame, left, office, board, room, made, now);
    }
    board.draw(frame, right);
}

fn move_visitor(office: &mut Office, board: &mut Board, key: KeyEvent) -> bool {
    if board.busy() || board.shows_list() {
        return false;
    }
    if matches!(key.code, KeyCode::Char('<' | '>')) {
        office.take_stairs();
        board.key(if key.code == KeyCode::Char('>') {
            KeyCode::Up
        } else {
            KeyCode::Down
        });
        return true;
    }
    if !key.modifiers.contains(KeyModifiers::SHIFT) {
        return false;
    }
    let (dx, dy) = match key.code {
        KeyCode::Left => (-1, 0),
        KeyCode::Right => (1, 0),
        KeyCode::Down => (0, 1),
        KeyCode::Up => (0, -1),
        _ => return false,
    };
    if let Some((level, desk)) = office.nudge(dx, dy) {
        board.notice = None;
        board.stand_on(level, desk);
    }
    true
}

struct App {
    screen: Screen,
    board: Board,
    office: Office,
    workspace: Workspace,
    launcher: Option<Launcher>,
    door: Door,
    watch: building::Watch,
    config_dir: PathBuf,
    state_dir: PathBuf,
    /// The herdr server this office watches.
    socket: String,
    /// Held while this argus is the pinned one; see `Pin`.
    pin: Option<Pin>,
    /// The board entrypoint closes once you inspect a session.
    popup: bool,
    tabs: Vec<(Rect, Screen)>,
    /// Asks the reader thread for a transcript, and what it was last asked.
    trace_requests: Sender<Option<Session>>,
    trace_path: Option<PathBuf>,
    updates: Sender<Update>,
    /// The transcripts the team poller looks beside.
    watched: Arc<Mutex<Vec<Session>>>,
    /// Sessions the office started, by door key.
    started: HashMap<String, Started>,
    /// The pane of a session just started: selected once it shows up.
    arriving: Option<String>,
    /// Each container's name and state at the last look, to say when one stops.
    racks_seen: HashMap<String, (String, String)>,
    racks: Vec<docker::Rack>,
    /// The board room, and the books it and the office read.
    room: boardroom::Room,
    /// Every session's tokens, each on its floor. Empty until `read`.
    placed: Vec<Placed>,
    /// The transcripts have been read once.
    read: bool,
    prices: Prices,
    income: Income,
    /// Sessions whose harness records no usage: floor and last write.
    unread: Vec<(usize, i64)>,
    /// What the office's board room says about money made.
    made: String,
    /// The local day the books were last added up on.
    books_day: String,
    /// Whether this argus writes the spend ledger: the pinned one does.
    keeps_ledger: Arc<AtomicBool>,
    /// Today's spend as herdr's sidebar was last told it, in cents.
    sidebar_cents: Option<u64>,
    quit: bool,
}

impl App {
    /// Switch screens. The board room's bars grow in each time it is opened.
    fn show(&mut self, screen: Screen) {
        if screen == Screen::Boardroom && self.screen != screen {
            self.room.open();
        }
        self.screen = screen;
    }

    /// Add the books up again: the accounts, the prices, the building or the
    /// day changed.
    fn refresh_books(&mut self) {
        let now = now();
        self.books_day = sessions::local_day(now).0;
        self.unread = self.board.unread();
        let books = self
            .read
            .then(|| report::summary(&self.placed, &self.board.building, &self.prices, now));
        // The pinned office is the one that tells herdr's sidebar.
        if let Some(books) = &books
            && self.pin.is_some()
        {
            let cents = (books.today * 100.0).round() as u64;
            if self.sidebar_cents != Some(cents) {
                self.sidebar_cents = Some(cents);
                write_sidebar_figure(&self.state_dir, books.today, books.week);
            }
        }
        self.board.set_books(books);
        self.made = match (&self.income.trouble, &self.income.entries) {
            (Some(trouble), _) => trouble.clone(),
            (None, entries) if entries.is_empty() => "made: nothing recorded yet".into(),
            (None, _) => {
                let since = &report::Calendar::new(now, 30).names[29];
                let made = self.income.made(None, since).unwrap_or(0.0);
                format!("made {} in 30 days", money(made))
            }
        };
    }

    fn draw(&mut self, frame: &mut Frame) {
        let [bar, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(frame.area());
        self.draw_bar(frame, bar);
        match self.screen {
            Screen::Office => {
                let room = ServerRoom {
                    racks: &self.racks,
                    trouble: self.workspace.docker.trouble(),
                    context: self.workspace.docker.context(),
                };
                draw_office(
                    frame,
                    body,
                    &mut self.office,
                    &mut self.board,
                    &room,
                    &self.made,
                    now(),
                );
                if let Some(launcher) = &mut self.launcher {
                    launcher.draw(frame, body);
                }
            }
            Screen::Docker => {
                // Remote machines head the server room; Docker has the rest.
                let hosts = self.board.hosts();
                let [machines, docker] = Layout::vertical([
                    Constraint::Length(u16::from(!hosts.is_empty())),
                    Constraint::Min(0),
                ])
                .areas(body);
                if !hosts.is_empty() {
                    frame.render_widget(Paragraph::new(machines_line(&hosts)), machines);
                }
                self.workspace.draw(frame, docker);
            }
            Screen::Boardroom => {
                let books = boardroom::Books {
                    placed: &self.placed,
                    building: &self.board.building,
                    prices: &self.prices,
                    income: &self.income,
                    unread: &self.unread,
                    live: self.board.anyone_working(),
                    reading: !self.read,
                    now: now(),
                };
                self.room.draw(frame, body, &books);
            }
        }
    }

    /// Brand, one tab per screen (click or press its number), docker context.
    fn draw_bar(&mut self, frame: &mut Frame, area: Rect) {
        self.tabs.clear();
        let mut x = area.x;
        let mut put = |frame: &mut Frame, text: &str, style: Style| {
            let width = Line::raw(text).width() as u16;
            let rect = Rect::new(x, area.y, width, 1).intersection(area);
            frame.render_widget(Paragraph::new(text.to_string()).style(style), rect);
            x += width;
            rect
        };
        put(
            frame,
            if self.popup {
                " argus · quick peek "
            } else {
                " argus "
            },
            theme::selected(),
        );
        put(frame, "  ", Style::new());
        for (screen, label) in [
            (Screen::Office, " 1 Office "),
            (Screen::Docker, " 2 Server room "),
            (Screen::Boardroom, " 3 Board room "),
        ] {
            let style = if screen == self.screen {
                Style::new()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::new().fg(theme::SUBDUED)
            };
            let rect = put(frame, label, style);
            self.tabs.push((rect, screen));
            put(frame, " ", Style::new());
        }
        let context = format!("docker: {}  ", self.workspace.docker.context());
        if area.width > x - area.x + context.len() as u16 + 2 {
            frame.render_widget(
                Paragraph::new(context)
                    .style(Style::new().fg(theme::SUBDUED))
                    .right_aligned(),
                area,
            );
        }
    }

    /// Returns true when the app should exit.
    fn key(&mut self, term: &mut Tui, key: KeyEvent) -> anyhow::Result<bool> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(true);
        }
        match self.screen {
            Screen::Office => {
                if let Some(launcher) = &mut self.launcher {
                    match launcher.key(key) {
                        Step::Stay => {}
                        Step::Cancel => self.launcher = None,
                        Step::Start(request) => {
                            self.launcher = None;
                            self.start(request);
                        }
                    }
                    return Ok(false);
                }
                if !self.board.editing() {
                    match key.code {
                        KeyCode::Char('2') => {
                            self.show(Screen::Docker);
                            return Ok(false);
                        }
                        // `b` is free while nothing is waiting for an answer.
                        KeyCode::Char('3') => {
                            self.show(Screen::Boardroom);
                            return Ok(false);
                        }
                        KeyCode::Char('b') if !self.board.busy() => {
                            self.show(Screen::Boardroom);
                            return Ok(false);
                        }
                        _ => {}
                    }
                }
                if self.board.home
                    && !self.board.busy()
                    && (key.code == KeyCode::Char('q')
                        || (key.code == KeyCode::Esc && self.board.at_rest()))
                {
                    if !self.board.at_rest() {
                        self.board.key(KeyCode::Esc);
                    } else if return_target(&self.state_dir)
                        .is_none_or(|(pane, tab)| herdr::focus_pane(&pane, &tab).is_err())
                    {
                        self.board.notice =
                            Some("No previous terminal. Ctrl+C closes the office.".into());
                    }
                    return Ok(false);
                }
                if move_visitor(&mut self.office, &mut self.board, key) {
                    return Ok(false);
                }
                // Without a transcript to scroll, the page keys scroll the office.
                if !self.board.busy() && !self.board.shows_transcripts() {
                    match key.code {
                        KeyCode::PageDown => {
                            self.office.page(1);
                            return Ok(false);
                        }
                        KeyCode::PageUp => {
                            self.office.page(-1);
                            return Ok(false);
                        }
                        _ => {}
                    }
                }
                let outcome = self.board.key(key.code);
                self.apply(outcome)
            }
            Screen::Docker => {
                let back = match key.code {
                    KeyCode::Char('1') => !self.workspace.editing(),
                    KeyCode::Esc => self.workspace.at_top(),
                    _ => false,
                };
                if back {
                    self.screen = Screen::Office;
                    return Ok(false);
                }
                if key.code == KeyCode::Char('3') && !self.workspace.editing() {
                    self.show(Screen::Boardroom);
                    return Ok(false);
                }
                let request = self.workspace.handle(key);
                self.request(term, request)
            }
            Screen::Boardroom => {
                let floors = self.board.building.floors.len();
                match self.room.key(key.code, floors) {
                    boardroom::Step::Stay => {}
                    boardroom::Step::Office => self.screen = Screen::Office,
                    boardroom::Step::Docker => self.screen = Screen::Docker,
                    boardroom::Step::Quit if self.board.home => self.show(Screen::Office),
                    boardroom::Step::Quit => return Ok(true),
                }
                Ok(false)
            }
        }
    }

    fn paste(&mut self, text: &str) {
        if self.screen != Screen::Office {
            return;
        }
        match &mut self.launcher {
            Some(launcher) => launcher.paste(text),
            None => self.board.paste(text),
        }
    }

    fn mouse(&mut self, term: &mut Tui, mouse: MouseEvent) -> anyhow::Result<bool> {
        let (column, row) = (mouse.column, mouse.row);
        let down = mouse.kind == MouseEventKind::Down(MouseButton::Left);
        let wheel = match mouse.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => 0,
        };
        if down && self.launcher.is_none() {
            let tab = self
                .tabs
                .iter()
                .find(|(rect, _)| rect.contains(Position::new(column, row)));
            if let Some(&(_, screen)) = tab {
                if screen == Screen::Office || !self.workspace.editing() {
                    self.show(screen);
                }
                return Ok(false);
            }
        }
        match self.screen {
            Screen::Office => {
                if let Some(launcher) = &mut self.launcher {
                    if down {
                        launcher.click(column, row);
                    } else if wheel != 0 {
                        launcher.wheel(wheel);
                    }
                    return Ok(false);
                }
                if self.office.contains(column, row) {
                    if wheel != 0 {
                        self.office.wheel(wheel as i32);
                        return Ok(false);
                    }
                    return match self.office.hit(column, row) {
                        Some(hit) if down => self.click_office(hit),
                        _ => Ok(false),
                    };
                }
                let outcome = if down {
                    self.board.click(column, row)
                } else {
                    self.board.wheel(column, row, wheel);
                    Outcome::Stay
                };
                self.apply(outcome)
            }
            Screen::Docker if down && self.workspace.docker.room_click(column, row) => Ok(false),
            Screen::Docker => {
                let request = self.workspace.mouse(mouse);
                self.request(term, request)
            }
            Screen::Boardroom => {
                if down {
                    self.room.click(column, row);
                }
                Ok(false)
            }
        }
    }

    /// A click in the building: a desk selects its session and a second click
    /// inspects it; a floor selects and a second click opens it.
    fn click_office(&mut self, hit: Hit) -> anyhow::Result<bool> {
        match hit {
            // A second click is Enter: inspect it, here or on its machine.
            Hit::Session(pane) if self.board.selected_pane() == Some(pane.as_str()) => {
                let outcome = self.board.key(KeyCode::Enter);
                return self.apply(outcome);
            }
            Hit::Session(pane) => {
                self.board.select_pane(&pane);
            }
            Hit::NewSession(floor) => self.open_launcher(floor),
            Hit::Floor(floor) if self.board.floor_is_selected(floor) => {
                let zoom = (self.board.zoom() != Some(floor)).then_some(floor);
                self.board.set_zoom(zoom);
            }
            Hit::Floor(floor) => self.board.select_floor(floor),
            Hit::Basement => self.screen = Screen::Docker,
            Hit::Boardroom => self.show(Screen::Boardroom),
        }
        Ok(false)
    }

    fn open_launcher(&mut self, floor: usize) {
        // On a building file that doesn't read, nothing starts: the built-in
        // floors could put a session under the wrong account.
        if let Some(trouble) = &self.board.building_trouble {
            self.board.notice = Some(format!(
                "Nothing can start until the building file reads. {trouble}"
            ));
            return;
        }
        let (live, recent) = self.board.folders_in_use();
        let folders = office::launch::folders(&self.board.building, floor, &live, &recent);
        let prefer = self.board.selected_kind();
        match Launcher::new(&self.board.building, floor, folders, prefer.as_deref()) {
            Ok(launcher) => self.launcher = Some(launcher),
            Err(why) => self.board.notice = Some(why),
        }
    }

    /// Start the session the dialog asked for, off the UI thread.
    fn start(&mut self, request: office::launch::Request) {
        self.board.notice = Some(format!(
            "Starting a session in {}…",
            sessions::tilde(&request.folder.to_string_lossy())
        ));
        let building = self.board.building.clone();
        let shims = self.door.bin();
        let state_dir = self.state_dir.clone();
        let updates = self.updates.clone();
        std::thread::spawn(move || {
            let result =
                begin(&request, &building, &shims, &state_dir).map_err(|err| format!("{err:#}"));
            let _ = updates.send(Update::Started(result));
        });
    }

    /// The launcher asks a running argus for a screen through a file, since
    /// it reuses this argus rather than starting another.
    fn take_screen_request(&mut self) -> bool {
        let path = self.state_dir.join("argus-screen");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let _ = std::fs::remove_file(&path);
        let screen = match text.trim() {
            "office" | "board" => Screen::Office,
            "docker" => Screen::Docker,
            "boardroom" => Screen::Boardroom,
            _ => return false,
        };
        let changed = self.screen != screen;
        if screen == Screen::Office || !self.workspace.editing() {
            self.show(screen);
        }
        changed
    }

    /// Once a second: the door, the building file, and what the pollers need.
    fn second(&mut self, now: i64) {
        self.board.tick(now);
        self.board.set_door(self.door.snapshot(now));
        if now % 2 == 0
            && let Some((building, trouble)) = self.watch.poll()
        {
            self.rebuild(building, trouble);
        }
        if let Ok(mut watched) = self.watched.lock() {
            *watched = self.board.watched();
        }
        self.clear_orphans(now);
        if !self.popup && self.pin.is_none() {
            // The pinned argus closed: this one takes over.
            self.pin = Pin::take(&self.state_dir).ok().flatten();
        }
        self.keeps_ledger
            .store(self.pin.is_some(), Ordering::Relaxed);
        // Money made is a file you edit: look at it now and then. A new day
        // moves every total.
        let mut stale = sessions::local_day(now).0 != self.books_day;
        if now % 5 == 0 {
            let income = boardroom::income::load(&self.config_dir);
            stale |= income != self.income;
            self.income = income;
        }
        if stale {
            self.refresh_books();
        }
        self.watch_racks();
    }

    /// The building file changed. A file that doesn't read keeps the building
    /// that was in force, and says so.
    fn rebuild(&mut self, building: Building, trouble: Option<String>) {
        self.launcher = None;
        match trouble {
            Some(trouble) => {
                self.board.notice = Some(trouble.clone());
                self.board.building_trouble = Some(trouble);
            }
            None => {
                self.install_door(&building);
                self.board.notice = Some(building.warning.clone().unwrap_or_else(|| {
                    format!(
                        "Loaded {}: {} floor{}.",
                        building.name,
                        building.floors.len(),
                        if building.floors.len() == 1 { "" } else { "s" }
                    )
                }));
                // Floors and prices may have moved: put every account on its
                // floor again and price it with the new list.
                self.prices = Prices::with(&building.prices);
                let accounts = std::mem::take(&mut self.placed)
                    .into_iter()
                    .map(|placed| placed.account)
                    .collect();
                self.placed = report::place(accounts, &building);
                self.board.set_building(building, None);
                self.refresh_books();
            }
        }
    }

    fn install_door(&mut self, building: &Building) {
        let installed = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|argus| {
                self.door
                    .install(&building.server_room.tools, &argus, &self.config_dir)
            });
        if let Err(error) = installed {
            self.board.notice = Some(format!("The server-room door is not set up: {error:#}"));
        }
    }

    /// A grant, a refusal or a record whose pane is gone is cleared, so a
    /// later session that gets the same pane id starts with a clean slate.
    /// The hook does this when a pane closes; this covers a hook that missed.
    fn clear_orphans(&mut self, now: i64) {
        let Some(live) = self.board.live_panes() else {
            return;
        };
        let door = self.door.snapshot(now);
        let stale = |socket: &str, pane: &str, at: i64| {
            socket == self.socket && !live.contains(pane) && now - at > ORPHAN_SECONDS
        };
        for grant in &door.grants {
            if stale(&grant.socket, &grant.pane, grant.at) {
                self.door.forget(&grant.socket, &grant.pane);
            }
        }
        for refusal in &door.denied {
            if stale(&refusal.socket, &refusal.pane, refusal.at) {
                self.door.forget(&refusal.socket, &refusal.pane);
            }
        }
        let before = self.started.len();
        let socket = &self.socket;
        self.started.retain(|key, started| {
            now - started.at <= ORPHAN_SECONDS
                || live.iter().any(|pane| &gate::key(socket, pane) == key)
        });
        if self.started.len() != before {
            save_started(&self.state_dir, &self.started);
            self.board.set_started(self.started.clone());
        }
    }

    /// The server room is watched from every screen: a container that stops
    /// running is said in the office.
    fn watch_racks(&mut self) {
        self.racks = self.workspace.docker.racks();
        if self.workspace.docker.trouble().is_some() {
            return;
        }
        let mut stopped = Vec::new();
        let seen: HashMap<String, (String, String)> = self
            .racks
            .iter()
            .map(|rack| (rack.id.clone(), (rack.name.clone(), rack.state.clone())))
            .collect();
        for (id, (name, state)) in &seen {
            if let Some((_, before)) = self.racks_seen.get(id)
                && before == "running"
                && state != "running"
            {
                stopped.push(format!("{name} is {state}"));
            }
        }
        for (id, (name, before)) in &self.racks_seen {
            if before == "running" && !seen.contains_key(id) {
                stopped.push(format!("{name} is gone"));
            }
        }
        self.racks_seen = seen;
        if !stopped.is_empty() && self.screen == Screen::Office {
            self.board.notice = Some(format!("Server room: {}.", stopped.join(", ")));
        }
    }

    fn request(&mut self, term: &mut Tui, request: Request) -> anyhow::Result<bool> {
        match request {
            Request::Stay => Ok(false),
            Request::Quit if self.board.home => {
                self.show(Screen::Office);
                Ok(false)
            }
            Request::Quit => Ok(true),
            Request::Shell(mut shell) => {
                let result = suspend(term, || shell.status())?;
                self.workspace.docker.set_shell_result(result);
                Ok(false)
            }
        }
    }

    fn apply(&mut self, outcome: Outcome) -> anyhow::Result<bool> {
        let board = &mut self.board;
        match outcome {
            Outcome::Stay => {}
            Outcome::Quit => return Ok(true),
            Outcome::Jump(target) => match (herdr::focus(&target), &target.machine) {
                // Focusing a pane on another machine doesn't switch this
                // client to it, so say where it is and stay open.
                (Ok(()), Some(machine)) => {
                    board.notice = Some(format!(
                        "Focused {} on {}. Pick {} in the herdr sidebar to see it.",
                        target.pane_id,
                        board.machine_label(machine),
                        board.machine_label(machine)
                    ))
                }
                (Ok(()), None) if self.popup => return Ok(true),
                (Ok(()), None) => {}
                (Err(err), _) => {
                    board.notice = Some(format!("Could not focus {}: {err:#}", target.pane_id))
                }
            },
            Outcome::Pause(target) => {
                let pane_id = &target.pane_id;
                board.notice = Some(match herdr::pause(&target) {
                    Ok(()) => format!("Sent Ctrl+Z to {pane_id}. Press r to resume."),
                    Err(err) => format!("Could not pause {pane_id}: {err:#}"),
                });
            }
            Outcome::Resume(target) => {
                let pane_id = &target.pane_id;
                board.notice = Some(match herdr::resume(&target) {
                    Ok(()) => format!("Resumed {pane_id}."),
                    Err(err) => format!("Could not resume {pane_id}: {err:#}"),
                });
            }
            Outcome::Delete(target, session) => match herdr::delete(&target) {
                Ok(()) => match session {
                    Some(session) => {
                        board.notice = Some(format!(
                            "Ended the session in pane {}. Moving its transcript to the Trash…",
                            target.pane_id
                        ));
                        let sessions = vec![*session];
                        board.forget(&sessions);
                        let updates = self.updates.clone();
                        std::thread::spawn(move || {
                            // Give the harness a moment to finish its last write.
                            std::thread::sleep(Duration::from_millis(500));
                            let _ = updates.send(Update::Notice(trash_sessions(&sessions)));
                        });
                    }
                    None => board.notice = Some(format!("Closed pane {}.", target.pane_id)),
                },
                Err(err) => {
                    board.notice =
                        Some(format!("Could not close pane {}: {err:#}", target.pane_id));
                }
            },
            Outcome::Digest { name, text } => board.notice = Some(save_digest(&name, &text)),
            Outcome::Trash(sessions) => {
                board.notice = Some(format!(
                    "Moving {} to the Trash…",
                    sessions::plural(sessions.len())
                ));
                board.forget(&sessions);
                let updates = self.updates.clone();
                std::thread::spawn(move || {
                    let _ = updates.send(Update::Notice(trash_sessions(&sessions)));
                });
            }
            Outcome::Docker => self.screen = Screen::Docker,
            Outcome::Launch(floor) => self.open_launcher(floor),
            Outcome::Door(answer) => {
                let now = now();
                let minutes = board.building.server_room.grant_minutes;
                let (socket, pane) = match &answer {
                    Answer::LetIn { socket, pane }
                    | Answer::Refuse { socket, pane }
                    | Answer::StartOver { socket, pane } => (socket, pane),
                };
                let who = board.name_of(socket, pane);
                let (result, said) = match &answer {
                    Answer::LetIn { .. } => (
                        self.door.grant(socket, pane, minutes, now),
                        if minutes == 0 {
                            format!("Let {who} into the server room until it ends.")
                        } else {
                            format!("Let {who} into the server room for {minutes} minutes.")
                        },
                    ),
                    Answer::Refuse { .. } => (
                        self.door.deny(socket, pane, now),
                        format!("Refused {who}. x again lets it ask once more."),
                    ),
                    Answer::StartOver { .. } => {
                        self.door.forget(socket, pane);
                        (Ok(()), format!("{who} asks again next time."))
                    }
                };
                board.notice = Some(match result {
                    Ok(()) => said,
                    Err(error) => format!("The door did not take that: {error}"),
                });
                board.set_door(self.door.snapshot(now));
            }
            Outcome::Load(path) => {
                match building::point_at(&self.config_dir, &paths::expand(&path)) {
                    // The watch sees the new pointer and loads it.
                    Ok(_) => {}
                    Err(error) => board.notice = Some(format!("Not loaded. {error:#}")),
                }
            }
        }
        Ok(false)
    }

    /// Drain background results. Returns whether anything changed.
    fn receive(&mut self, updates: &Receiver<Update>) -> bool {
        let mut changed = false;
        while let Ok(update) = updates.try_recv() {
            changed = true;
            match update {
                Update::Herdr(feed) => {
                    self.board.ingest(feed, now());
                    // A session just started takes the selection once herdr sees it.
                    if let Some(pane) = &self.arriving
                        && self.board.select_pane(pane)
                    {
                        self.arriving = None;
                    }
                }
                Update::Catalog(sessions) => {
                    self.board.set_catalog(sessions);
                    self.unread = self.board.unread();
                }
                Update::Spend(accounts) => {
                    self.placed = report::place(accounts, &self.board.building);
                    self.read = true;
                    self.refresh_books();
                }
                Update::Teams(teams) => self.board.set_teams(teams),
                Update::Trace(update) => self.board.ingest_trace(update),
                Update::Notice(notice) => self.board.notice = Some(notice),
                Update::Machines(machines) => self.board.set_machines(machines, now()),
                Update::Remote(id, result) => self.board.ingest_remote(&id, result, now()),
                Update::Started(Err(why)) => {
                    self.board.notice = Some(format!("Could not start the session. {why}"));
                }
                Update::Started(Ok(begun)) => {
                    self.started
                        .insert(gate::key(&self.socket, &begun.pane_id), begun.started);
                    save_started(&self.state_dir, &self.started);
                    self.board.set_started(self.started.clone());
                    self.board.notice = Some(if begun.typed {
                        format!("Started {}. Type the task there.", begun.label)
                    } else {
                        format!("Started {}.", begun.label)
                    });
                    self.arriving = Some(begun.pane_id);
                    if begun.focus && herdr::focus_tab(&begun.tab_id).is_ok() && self.popup {
                        self.quit = true;
                    }
                }
            }
        }
        changed
    }

    /// Point the reader thread at whatever the board has open.
    fn sync_trace(&mut self) {
        let wanted = self.board.trace.path().cloned();
        if wanted != self.trace_path {
            self.trace_path = wanted;
            let _ = self.trace_requests.send(self.board.trace.session.clone());
        }
    }
}

/// The pane and tab the office key was last pressed in, written by
/// `open-pane.sh`. None when the office was never opened from a terminal.
fn return_target(state_dir: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(state_dir.join("return-to")).ok()?;
    let mut lines = text.lines().map(str::trim);
    let pane = lines.next().filter(|pane| !pane.is_empty())?;
    Some((pane.to_owned(), lines.next().unwrap_or_default().to_owned()))
}

/// herdr's sidebar has a row for the office with a dollar figure it reads from
/// `office.json` in the plugin state folder (`cash`). It is what the sessions
/// spent today. A save left by the idle game argus used to be is kept beside
/// it under another name, never overwritten.
fn write_sidebar_figure(state_dir: &Path, today: f64, week: f64) {
    let path = state_dir.join("office.json");
    if let Ok(text) = std::fs::read_to_string(&path)
        && !text.contains("\"spent_today\"")
    {
        let _ = std::fs::rename(&path, state_dir.join("office-game-save.json"));
    }
    let figure = serde_json::json!({
        "version": 2,
        "cash": today,
        "spent_today": today,
        "spent_week": week,
    });
    let tmp = state_dir.join(format!("office.json.tmp{}", std::process::id()));
    if std::fs::write(&tmp, figure.to_string()).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

/// Move sessions to the Trash and say how it went.
fn trash_sessions(sessions: &[Session]) -> String {
    let (Some(home), Some(bin)) = (dirs::home_dir(), sessions::trash::trash_dir()) else {
        return "No home directory, so there is no Trash to move sessions to.".into();
    };
    let mut moved = 0;
    let mut freed = 0;
    let mut failed = Vec::new();
    for session in sessions {
        match sessions::trash::trash(session, &home, &bin) {
            Ok(()) => {
                moved += 1;
                freed += session.size;
            }
            Err(err) => failed.push(format!("{}: {err}", session.short_id())),
        }
    }
    let mut notice = format!(
        "Moved {} ({}) to the Trash.",
        sessions::plural(moved),
        sessions::trash::format_size(freed)
    );
    if let Some(first) = failed.first() {
        notice.push_str(&format!(
            " {} failed, first {first}",
            sessions::plural(failed.len())
        ));
    }
    notice
}

/// Write a digest under the plugin state directory and copy it to the
/// clipboard when there is one. Returns the notice to show.
fn save_digest(name: &str, text: &str) -> String {
    let dir = paths::state_dir().join("digests");
    let path = dir.join(format!("{name}.md"));
    let saved = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text));
    if let Err(err) = saved {
        return format!("Could not save the digest: {err}");
    }
    let copied = copy_to_clipboard(text);
    format!(
        "Saved digest to {}{}",
        sessions::tilde(&path.to_string_lossy()),
        if copied { " and copied it." } else { "." }
    )
}

fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    for (program, args) in [
        ("pbcopy", &[][..]),
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
    ] {
        let Ok(mut child) = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let wrote = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
        return child.wait().is_ok_and(|status| status.success()) && wrote;
    }
    false
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

fn enter() -> std::io::Result<()> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    execute!(
        stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
}

fn leave() -> std::io::Result<()> {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let screen = execute!(
        stdout(),
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let raw = disable_raw_mode();
    screen.and(raw)
}

fn suspend<T>(term: &mut Tui, run: impl FnOnce() -> T) -> anyhow::Result<T> {
    leave()?;
    let result = run();
    enter()?;
    term.clear()?;
    Ok(result)
}

fn run(
    screen: Screen,
    journal: Option<Journal>,
    socket: String,
    popup: bool,
) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    let state_dir = paths::state_dir();
    let config_dir = paths::config_dir();
    std::fs::create_dir_all(&state_dir)?;
    let pin = if popup { None } else { Pin::take(&state_dir)? };
    let (watch, building, trouble) = building::Watch::new(config_dir.clone());
    let started = load_started(&state_dir);
    let mut board = Board::new(journal.is_some(), socket.clone(), building.clone());
    board.home = !popup && std::env::var_os("HERDR_PANE_ID").is_some();
    board.building_trouble = trouble.clone();
    board.notice = trouble.or_else(|| building.warning.clone());
    board.set_started(started.clone());
    let watched = Arc::new(Mutex::new(Vec::new()));
    let keeps_ledger = Arc::new(AtomicBool::new(pin.is_some()));
    let income = boardroom::income::load(&config_dir);
    let ledger_dir = state_dir.clone();
    let mut app = App {
        screen,
        board,
        office: Office::default(),
        workspace: Workspace::new(),
        launcher: None,
        door: Door::new(&state_dir),
        watch,
        config_dir,
        state_dir,
        socket,
        pin,
        popup,
        tabs: Vec::new(),
        trace_requests: spawn_trace_reader(sender.clone()),
        trace_path: None,
        updates: sender.clone(),
        watched: watched.clone(),
        started,
        arriving: None,
        racks_seen: HashMap::new(),
        racks: Vec::new(),
        room: boardroom::Room::default(),
        placed: Vec::new(),
        read: false,
        prices: Prices::with(&building.prices),
        income,
        unread: Vec::new(),
        made: String::new(),
        books_day: String::new(),
        keeps_ledger: keeps_ledger.clone(),
        sidebar_cents: None,
        quit: false,
    };
    app.refresh_books();
    app.install_door(&building);
    spawn_herdr_poller(journal, sender.clone());
    spawn_machine_pollers(sender.clone());
    spawn_team_poller(sender.clone(), watched);
    spawn_catalog_poller(sender, ledger_dir, keeps_ledger);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = leave();
        hook(info);
    }));
    let result = (|| -> anyhow::Result<()> {
        enter()?;
        let mut term = Terminal::new(CrosstermBackend::new(stdout()))?;
        let mut redraw = true;
        let mut second = now();
        let mut next_frame = Instant::now();
        catch_signals();
        loop {
            if STOP.load(Ordering::Relaxed) || app.quit {
                break;
            }
            let instant = Instant::now();
            // Keep the 90 ms clock independent of input and redraws. After
            // sleep, discard old ticks instead of replaying the entire night.
            if instant.saturating_duration_since(next_frame) > Duration::from_secs(2) {
                next_frame = instant;
            }
            while instant >= next_frame {
                next_frame += OFFICE_FRAME;
                match app.screen {
                    Screen::Office => {
                        app.office.tick();
                        redraw = true;
                    }
                    Screen::Boardroom => redraw |= app.room.tick(),
                    Screen::Docker => {}
                }
            }
            redraw |= app.receive(&updates);
            app.sync_trace();
            redraw |= app.workspace.docker.tick(app.screen == Screen::Docker);
            if now() != second {
                second = now();
                app.second(second);
                if app.pin.is_some() {
                    redraw |= app.take_screen_request();
                }
                redraw |= app.screen != Screen::Docker;
            }
            if redraw {
                term.draw(|frame| app.draw(frame))?;
                redraw = false;
            }
            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            let quit = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(&mut term, key)?,
                Event::Paste(text) => {
                    app.paste(&text);
                    false
                }
                Event::Mouse(mouse)
                    if matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::ScrollUp
                            | MouseEventKind::ScrollDown
                    ) =>
                {
                    app.mouse(&mut term, mouse)?
                }
                Event::Resize(..) => false,
                _ => continue,
            };
            if quit {
                break;
            }
            redraw = true;
        }
        Ok(())
    })();
    leave()?;
    result
}

/// Only one argus is the pinned one: the launcher brings it back instead of
/// opening another. The file names its process and its pane.
struct Pin(PathBuf);

impl Pin {
    fn take(dir: &Path) -> anyhow::Result<Option<Pin>> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("office.pid");
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some(Ok(pid)) = text.lines().next().map(|line| line.trim().parse::<i32>())
            && pid != std::process::id() as i32
            // SAFETY: signal 0 only checks that the process exists.
            && unsafe { libc::kill(pid, 0) } == 0
        {
            return Ok(None);
        }
        // The pane id lets the launcher bring this argus back instead of
        // opening another one.
        let pane = std::env::var("HERDR_PANE_ID").unwrap_or_default();
        std::fs::write(&path, format!("{}\n{pane}\n", std::process::id()))?;
        Ok(Some(Pin(path)))
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Set when herdr closes the pane (SIGHUP) or argus is asked to stop, so the
/// terminal is put back on the way out.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn catch_signals() {
    for signal in [libc::SIGHUP, libc::SIGTERM] {
        // SAFETY: the handler only stores to an atomic.
        unsafe {
            libc::signal(signal, on_signal as *const () as libc::sighandler_t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebar_figure_is_todays_spend_and_an_old_game_save_is_kept() {
        let dir = std::env::temp_dir().join(format!("argus-sidebar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let save = r#"{"version":1,"cash":6.02,"desks":[1,2]}"#;
        std::fs::write(dir.join("office.json"), save).expect("write");
        write_sidebar_figure(&dir, 12.4, 84.1);
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect("read");
        // The game's save is kept under another name.
        assert_eq!(read("office-game-save.json"), save);
        let figure: serde_json::Value = serde_json::from_str(&read("office.json")).expect("json");
        assert_eq!(figure["cash"], 12.4);
        assert_eq!(figure["spent_today"], 12.4);
        assert_eq!(figure["spent_week"], 84.1);
        // Writing again replaces the figure and leaves the save alone.
        write_sidebar_figure(&dir, 13.0, 85.0);
        assert_eq!(read("office-game-save.json"), save);
        let figure: serde_json::Value = serde_json::from_str(&read("office.json")).expect("json");
        assert_eq!(figure["cash"], 13.0);
        // The office key leaves the pane and tab it was pressed in.
        assert_eq!(return_target(&dir), None);
        std::fs::write(dir.join("return-to"), "w3:p1\nw3:t2\n").expect("write");
        assert_eq!(return_target(&dir), Some(("w3:p1".into(), "w3:t2".into())));
        std::fs::write(dir.join("return-to"), "\n").expect("write");
        assert_eq!(return_target(&dir), None);
        // Without an office running, nothing else keeps the ledger.
        assert!(!office_running(&dir));
        std::fs::write(dir.join("office.pid"), format!("{}\n", std::process::id())).expect("write");
        assert!(!office_running(&dir), "this process is not another office");
        let _ = std::fs::remove_dir_all(dir);
    }
}
