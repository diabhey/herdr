mod board;
mod docker;
mod form;
mod host;
mod navigation;
mod office;
mod sessions;
mod theme;
mod workspace;

use board::host::{Agent, Labels, Machine};
use board::journal::{Journal, Sessions};
use board::trace::TraceUpdate;
use board::{Board, Feed, Outcome, host as herdr};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use office::{Ask as OfficeAsk, Office};
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;
use sessions::parse::Reader;
use sessions::{Catalog, Session};
use std::collections::HashMap;
use std::io::{IsTerminal, Stdout, stdout};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace::{Request, Workspace};

type Tui = Terminal<CrosstermBackend<Stdout>>;

const HELP: &str = "argus — everything running under herdr: coding agents and containers

  argus [office]                 Open the Office screen: the office room beside the agent board
  argus docker                   Open on the Docker screen (lists, details, live network map)
  argus summary [--hours N]      Print who worked and who waited (default 24h)
  argus sessions [--days N]      List Claude, Codex and Cursor sessions (default 3 days)
  argus digest <id>              Print a markdown hand-off for a session (id or its first characters)

Options:
  --journal PATH                 Agent journal (default: $HERDR_PLUGIN_STATE_DIR/journal.jsonl)

Inside herdr: herdr plugin action invoke argus.board  (or argus.docker)
Office keys: s shop, u growth, t trophies; click a person or desk to jump to that agent.
Board keys:  j/k select, Enter jump, p pause, r resume, d close, n next waiting,
             f filter, a agent, e expand, / search, S digest, J/K scroll, c closed panes,
             D docker, q close. 1 and 2 switch screens.";

/// Seconds between polls of the herdr server and the journal.
const HERDR_POLL: Duration = Duration::from_secs(1);
/// Labels change rarely; refresh them every this many polls.
const LABEL_EVERY: u32 = 5;
/// How often to look for new transcripts, and to read the open one's new lines.
const CATALOG_POLL: Duration = Duration::from_secs(5);
const TRACE_POLL: Duration = Duration::from_millis(700);
/// Saved SSH machines: how often to re-read the list, poll each machine's
/// agents, retry an unreachable one, and refresh its workspace labels.
const MACHINES_EVERY: Duration = Duration::from_secs(10);
const REMOTE_POLL: Duration = Duration::from_secs(3);
const REMOTE_RETRY: Duration = Duration::from_secs(15);
const REMOTE_LABEL_EVERY: u32 = 10;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Board,
    Docker,
}

enum Mode {
    Ui(Screen),
    Summary { hours: i64 },
    Sessions { days: i64 },
    Digest(String),
}

struct Args {
    mode: Mode,
    journal: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args {
        mode: Mode::Ui(Screen::Board),
        journal: None,
    };
    let mut hours = 24;
    let mut days = 3;
    let mut summary = false;
    let mut list = false;
    let mut digest = None;
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "board" | "office" => args.mode = Mode::Ui(Screen::Board),
            "docker" => args.mode = Mode::Ui(Screen::Docker),
            // `argus docker map`: the map is already the Docker screen's first view.
            "map" => {}
            "summary" => summary = true,
            "sessions" => list = true,
            "office-snapshot" => {
                let out = raw
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("office-snapshot needs an output file"))?;
                office::snapshot::write(std::path::Path::new(&out), raw.next().as_deref())?;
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
                days = value.parse().ok().filter(|days| *days > 0).ok_or_else(|| {
                    anyhow::anyhow!("--days needs a positive number, got {value:?}")
                })?;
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
        args.mode = Mode::Sessions { days };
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
    let Some(args) = parse_args()? else {
        return Ok(());
    };
    let path = journal_path(args.journal);
    // Pane ids repeat across sessions, so agent history is keyed by the socket
    // of the server it came from.
    let session = herdr::server_socket();
    let screen = match args.mode {
        Mode::Summary { hours } => {
            let journal = path.map(|path| Journal::new(path, Sessions::All));
            return board::summary::print(
                journal.as_ref(),
                session.unwrap_or_default(),
                hours,
                now(),
            );
        }
        Mode::Sessions { days } => return print_sessions(days),
        Mode::Digest(id) => return print_digest(&id),
        Mode::Ui(screen) => screen,
    };
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "argus needs an interactive terminal. Use argus --help for usage."
    );
    let sessions = session.clone().map_or(Sessions::All, Sessions::Only);
    let journal = path.map(|path| Journal::new(path, sessions));
    run(screen, journal, session.unwrap_or_default())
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

/// Background results. Pollers never block the UI on a subprocess.
enum Update {
    Herdr(Feed),
    /// Transcripts on disk, newest first.
    Catalog(Vec<Session>),
    /// Tokens used today, and the daily budget when one is set.
    Energy(u64, Option<u64>),
    /// New lines of the open transcript.
    Trace(TraceUpdate),
    /// A background job finished; show this.
    Notice(String),
    /// The enabled saved SSH machines.
    Machines(Vec<Machine>),
    /// One poll of a saved machine, by profile id.
    Remote(String, Result<(Vec<Agent>, Option<Labels>), String>),
    /// The office's ◆ credits so far, and since when (unix ms).
    Credits(Result<(f64, i64), String>),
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

/// `daily_tokens` from `budget.toml` in the plugin config directory, if set.
fn daily_budget() -> Option<u64> {
    let dir = std::env::var_os("HERDR_PLUGIN_CONFIG_DIR").filter(|dir| !dir.is_empty())?;
    let text = std::fs::read_to_string(PathBuf::from(dir).join("budget.toml")).ok()?;
    let table: toml::Table = text.parse().ok()?;
    table
        .get("daily_tokens")?
        .as_integer()
        .and_then(|n| u64::try_from(n).ok())
        .filter(|n| *n > 0)
}

fn spawn_catalog_poller(updates: Sender<Update>) {
    std::thread::spawn(move || {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let mut catalog = Catalog::new(home);
        let mut meter = sessions::usage::Meter::default();
        loop {
            // Every session on disk: the list shows recent ones, cleanup needs all.
            let sessions = catalog.scan(0);
            let (_, midnight) = board::days::local_day(now());
            let used = meter.update(&sessions, midnight);
            if updates.send(Update::Catalog(sessions)).is_err()
                || updates.send(Update::Energy(used, daily_budget())).is_err()
            {
                return;
            }
            std::thread::sleep(CATALOG_POLL);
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

struct App {
    screen: Screen,
    board: Board,
    office: Office,
    /// The last workspace and tab labels, for naming people in the office.
    labels: Labels,
    /// Held while this argus runs the office; see `OfficeLock`.
    office_lock: Option<OfficeLock>,
    office_dir: PathBuf,
    /// Pay starts once the first agent list is in.
    office_seen_agents: bool,
    workspace: Workspace,
    /// A popup has no pane id of its own; it closes once you jump to an agent.
    popup: bool,
    tabs: Vec<(Rect, Screen)>,
    /// Asks the reader thread for a transcript, and what it was last asked.
    trace_requests: Sender<Option<Session>>,
    trace_path: Option<PathBuf>,
    updates: Sender<Update>,
}

impl App {
    fn draw(&mut self, frame: &mut Frame) {
        let [bar, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(frame.area());
        self.draw_bar(frame, bar);
        match self.screen {
            Screen::Board => {
                self.office.highlight = self.board.selected_pane().map(str::to_owned);
                if let Some(side) = self.office.draw(frame, body) {
                    self.board.draw(frame, side);
                }
            }
            Screen::Docker => self.workspace.draw(frame, body),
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
        put(frame, " argus ", theme::selected());
        put(frame, "  ", Style::new());
        for (screen, label) in [
            (Screen::Board, " 1 Office "),
            (Screen::Docker, " 2 Server room "),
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
            Screen::Board => {
                if self.office.wants_keys() {
                    self.office.key(key);
                    return Ok(false);
                }
                if key.code == KeyCode::Char('2') && !self.board.editing() {
                    self.screen = Screen::Docker;
                    return Ok(false);
                }
                if !self.board.busy() && self.office.hotkey(key.code) {
                    return Ok(false);
                }
                let before = self.board.selected_pane().map(str::to_owned);
                let outcome = self.board.key(key.code);
                let after = self.board.selected_pane().map(str::to_owned);
                if after != before
                    && let Some(pane) = after
                {
                    self.office.show_pane(&pane);
                }
                self.apply(outcome)
            }
            Screen::Docker => {
                let back = match key.code {
                    KeyCode::Char('1') => !self.workspace.editing(),
                    KeyCode::Esc => self.workspace.at_top(),
                    _ => false,
                };
                if back {
                    self.screen = Screen::Board;
                    return Ok(false);
                }
                let request = self.workspace.handle(key);
                self.request(term, request)
            }
        }
    }

    fn mouse(&mut self, term: &mut Tui, mouse: MouseEvent) -> anyhow::Result<bool> {
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let tab = self
                .tabs
                .iter()
                .find(|(rect, _)| rect.contains(Position::new(mouse.column, mouse.row)));
            if let Some(&(_, screen)) = tab {
                if screen == Screen::Board || !self.workspace.editing() {
                    self.screen = screen;
                }
                return Ok(false);
            }
        }
        match self.screen {
            Screen::Board
                if self.office.contains(mouse.column, mouse.row) || self.office.wants_keys() =>
            {
                let ask = self.office.mouse(mouse);
                self.ask(ask)
            }
            Screen::Board => {
                let outcome = match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.board.click(mouse.column, mouse.row)
                    }
                    MouseEventKind::ScrollUp => {
                        self.board.wheel(mouse.column, mouse.row, -1);
                        Outcome::Stay
                    }
                    MouseEventKind::ScrollDown => {
                        self.board.wheel(mouse.column, mouse.row, 1);
                        Outcome::Stay
                    }
                    _ => Outcome::Stay,
                };
                self.apply(outcome)
            }
            Screen::Docker
                if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                    && self.workspace.docker.room_click(mouse.column, mouse.row) =>
            {
                Ok(false)
            }
            Screen::Docker => {
                let request = self.workspace.mouse(mouse);
                self.request(term, request)
            }
        }
    }

    /// Carry out what a click in the office asked for.
    fn ask(&mut self, ask: OfficeAsk) -> anyhow::Result<bool> {
        match ask {
            OfficeAsk::Stay => Ok(false),
            OfficeAsk::Jump(pane) => match self.board.local_target(&pane) {
                Some(target) => self.apply(Outcome::Jump(target)),
                None => {
                    self.office.notify("That agent has just left.");
                    Ok(false)
                }
            },
            OfficeAsk::NewTab => {
                match herdr::new_tab() {
                    Ok(()) => self
                        .office
                        .notify("A new tab: start an agent there and it takes a desk."),
                    Err(err) => self.office.notify(format!("Could not open a tab: {err:#}")),
                }
                Ok(false)
            }
        }
    }

    /// Once a second: pay working agents, save now and then, and take over
    /// the office when the argus that ran it has gone.
    /// The launcher asks a running argus for a screen through a file, since
    /// it reuses this argus rather than starting another.
    fn take_screen_request(&mut self) -> bool {
        let path = self.office_dir.join("argus-screen");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let _ = std::fs::remove_file(&path);
        let screen = match text.trim() {
            "office" | "board" => Screen::Board,
            "docker" => Screen::Docker,
            _ => return false,
        };
        let changed = self.screen != screen;
        if screen == Screen::Board || !self.workspace.editing() {
            self.screen = screen;
        }
        changed
    }

    fn office_second(&mut self, saved: &mut Instant) {
        if self.office_lock.is_none() {
            if let Ok(Some(lock)) = OfficeLock::take(&self.office_dir) {
                if let Ok(engine) = office_engine(&self.office_dir) {
                    let credits = (
                        self.office.engine.credits_total,
                        self.office.engine.credits_since,
                    );
                    self.office.engine = engine;
                    (
                        self.office.engine.credits_total,
                        self.office.engine.credits_since,
                    ) = credits;
                    self.office.owner = true;
                    self.office_lock = Some(lock);
                    let agents = self.office.agents.clone();
                    self.office.set_agents(agents);
                }
            } else if let Ok(engine) = office_engine(&self.office_dir) {
                // Watching: follow what the other argus saved.
                let credits = (
                    self.office.engine.credits_total,
                    self.office.engine.credits_since,
                );
                self.office.engine = engine;
                (
                    self.office.engine.credits_total,
                    self.office.engine.credits_since,
                ) = credits;
            }
            return;
        }
        if self.office_seen_agents {
            self.office
                .engine
                .tick(&self.office.agents, office::engine::now_ms());
        }
        if self.office.engine.dirty() && saved.elapsed() >= OFFICE_SAVE {
            if let Err(err) = self.office.engine.save() {
                self.office
                    .notify(format!("Could not save the office: {err:#}"));
            }
            *saved = Instant::now();
        }
    }

    fn request(&mut self, term: &mut Tui, request: Request) -> anyhow::Result<bool> {
        match request {
            Request::Stay => Ok(false),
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
                            "Ended the agent in pane {}. Moving its session to the Trash…",
                            target.pane_id
                        ));
                        let sessions = vec![session];
                        board.forget(&sessions);
                        let updates = self.updates.clone();
                        std::thread::spawn(move || {
                            // Give the agent a moment to finish its last write.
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
                    if let Some(labels) = &feed.labels {
                        self.labels = labels.clone();
                    }
                    if let Some(agents) = &feed.agents {
                        self.office
                            .set_agents(office::agent::from_host(agents, &self.labels));
                        self.office_seen_agents = true;
                    }
                    self.board.ingest(feed, now())
                }
                Update::Credits(Ok((total, since))) => {
                    self.office.engine.credits_total = total;
                    self.office.engine.credits_since = Some(since);
                }
                Update::Credits(Err(err)) => self.office.notify(format!("Credits: {err}")),
                Update::Catalog(sessions) => self.board.set_catalog(sessions),
                Update::Energy(used, budget) => self.board.energy = Some((used, budget)),
                Update::Trace(update) => self.board.ingest_trace(update),
                Update::Notice(notice) => self.board.notice = Some(notice),
                Update::Machines(machines) => self.board.set_machines(machines, now()),
                Update::Remote(id, result) => self.board.ingest_remote(&id, result, now()),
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
    let dir = std::env::var_os("HERDR_PLUGIN_STATE_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("digests");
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

fn run(screen: Screen, journal: Option<Journal>, session: String) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    let days = journal
        .as_ref()
        .and_then(|journal| journal.path().parent())
        .map(|dir| dir.join("days.json"));
    let office_dir = std::env::var_os("HERDR_PLUGIN_STATE_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::state_dir().map(|dir| dir.join("argus")))
        .or_else(|| dirs::home_dir().map(|home| home.join(".local/state/argus")))
        .unwrap_or_else(std::env::temp_dir);
    let office_lock = OfficeLock::take(&office_dir)?;
    let mut engine = office_engine(&office_dir)?;
    let mut away = 0.0;
    if office_lock.is_some() {
        // Pay for the work done while no argus was open.
        if let Some(journal) = &journal {
            let now = office::engine::now_ms();
            let socket = std::env::var("HERDR_SOCKET_PATH").ok();
            let text = office::journal::read(journal.path());
            let seconds = office::journal::working_seconds(
                &text,
                socket.as_deref(),
                engine.state.last_tick / 1000,
                now / 1000,
            );
            away = engine.pay_offline(&seconds, now);
        }
    }
    let mut office = Office::new(engine, office_lock.is_some());
    if away >= 0.01 {
        office.notify(format!(
            "While argus was shut your agents earned {}.",
            office::catalog::money(away)
        ));
    }
    spawn_credit_counter(sender.clone(), office_dir.clone());
    let mut app = App {
        screen,
        board: Board::new(journal.is_some(), session),
        office,
        labels: Labels::default(),
        office_lock,
        office_dir,
        office_seen_agents: false,
        workspace: Workspace::new(),
        popup: std::env::var_os("HERDR_PANE_ID").is_none(),
        tabs: Vec::new(),
        trace_requests: spawn_trace_reader(sender.clone()),
        trace_path: None,
        updates: sender.clone(),
    };
    if let Some(days) = days {
        app.board.keep_days(days);
    }
    spawn_herdr_poller(journal, sender.clone());
    spawn_machine_pollers(sender.clone());
    spawn_catalog_poller(sender);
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
        let mut saved = Instant::now();
        catch_signals();
        loop {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            if Instant::now() >= next_frame {
                next_frame = Instant::now() + OFFICE_FRAME;
                match app.screen {
                    Screen::Board => app.office.frame(),
                    // The server room in the live map animates.
                    Screen::Docker => {}
                }
                redraw = true;
            }
            redraw |= app.receive(&updates);
            app.sync_trace();
            redraw |= app.workspace.docker.tick(app.screen == Screen::Docker);
            if now() != second {
                second = now();
                app.board.tick(second);
                app.office_second(&mut saved);
                if app.office_lock.is_some() {
                    redraw |= app.take_screen_request();
                }
                redraw |= app.screen == Screen::Board;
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
                // Moves and drags only matter while placing furniture.
                Event::Mouse(mouse)
                    if app.screen == Screen::Board
                        && app.office.wants_keys()
                        && matches!(
                            mouse.kind,
                            MouseEventKind::Moved
                                | MouseEventKind::Drag(MouseButton::Left)
                                | MouseEventKind::Up(MouseButton::Left)
                        ) =>
                {
                    app.office.mouse(mouse);
                    false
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
    if app.office_lock.is_some() {
        app.office.engine.save()?;
    }
    result
}

/// One office animation frame.
const OFFICE_FRAME: Duration = Duration::from_millis(90);
const OFFICE_SAVE: Duration = Duration::from_secs(10);
const CREDITS_POLL: Duration = Duration::from_secs(60);

fn office_engine(dir: &std::path::Path) -> anyhow::Result<office::engine::Engine> {
    office::engine::Engine::load(dir.join("office.json"))
}

/// Counts ◆ credits from the agents' usage logs, once a minute.
fn spawn_credit_counter(updates: Sender<Update>, dir: PathBuf) {
    std::thread::spawn(move || {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        loop {
            let now = office::engine::now_ms() as f64 / 1000.0;
            let result = office::credits::scan(&home, &dir.join("office-credits.json"), now)
                .map(|counter| (counter.total, (counter.started_at * 1000.0) as i64))
                .map_err(|err| format!("{err:#}"));
            if updates.send(Update::Credits(result)).is_err() {
                return;
            }
            std::thread::sleep(CREDITS_POLL);
        }
    });
}

/// Only one argus runs the office at a time, or agents would be paid twice.
/// Others show it and take over once that argus closes.
struct OfficeLock(PathBuf);

impl OfficeLock {
    fn take(dir: &std::path::Path) -> anyhow::Result<Option<OfficeLock>> {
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
        Ok(Some(OfficeLock(path)))
    }
}

impl Drop for OfficeLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Set when herdr closes the pane (SIGHUP) or argus is asked to stop, so the
/// office still saves on the way out.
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
