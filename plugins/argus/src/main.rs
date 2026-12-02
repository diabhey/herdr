mod board;
mod docker;
mod form;
mod host;
mod navigation;
mod theme;
mod workspace;

use board::containers::{self, Container, Poller};
use board::host::{Agent, Labels, Machine};
use board::journal::{Journal, Sessions};
use board::{host as herdr, Board, Feed, Outcome};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;
use std::collections::HashMap;
use std::io::{stdout, IsTerminal, Stdout};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use workspace::{Request, Workspace};

type Tui = Terminal<CrosstermBackend<Stdout>>;

const HELP: &str = "argus — everything running under herdr: agents and containers

  argus [board]                  Open the board: agents and containers, most urgent first
  argus docker                   Open on the Docker screen (lists, details, live network map)
  argus summary [--hours N]      Print who worked and who waited (default 24h)

Options:
  --journal PATH                 Agent journal (default: $HERDR_PLUGIN_STATE_DIR/journal.jsonl)

Inside herdr: herdr plugin action invoke argus.board  (or argus.docker)
Board keys: ↑/↓ select, Enter open, p pause, r resume/restart/start, d delete/stop/remove,
            n next waiting, D docker, +/- zoom, q close. 1 and 2 switch screens.";

/// Seconds between polls of the herdr server and the journal.
const HERDR_POLL: Duration = Duration::from_secs(1);
/// Labels change rarely; refresh them every this many polls.
const LABEL_EVERY: u32 = 5;
const DOCKER_POLL: Duration = Duration::from_secs(2);
/// Saved SSH machines: how often to re-read the list, poll each machine's
/// agents, retry an unreachable one, and refresh its workspace labels.
const MACHINES_EVERY: Duration = Duration::from_secs(10);
const REMOTE_POLL: Duration = Duration::from_secs(3);
const REMOTE_RETRY: Duration = Duration::from_secs(15);
const REMOTE_LABEL_EVERY: u32 = 10;
/// Back off while docker is down so a stopped daemon costs nothing.
const DOCKER_RETRY: Duration = Duration::from_secs(10);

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
    let mut summary = false;
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "board" => args.mode = Mode::Ui(Screen::Board),
            "docker" => args.mode = Mode::Ui(Screen::Docker),
            // `argus docker map`: the map is already the Docker screen's first view.
            "map" => {}
            "summary" => summary = true,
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

/// Background results. Pollers never block the UI on a subprocess.
enum Update {
    Herdr(Feed),
    Docker(Result<Vec<Container>, String>),
    /// A board action on a container finished; the text is its notice.
    Done(String),
    /// The enabled saved SSH machines.
    Machines(Vec<Machine>),
    /// One poll of a saved machine, by profile id.
    Remote(String, Result<(Vec<Agent>, Option<Labels>), String>),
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

/// Docker gets its own thread: a slow or dead daemon must not stall agents.
fn spawn_docker_poller(updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut poller = Poller::new();
        loop {
            let result = poller.poll().map_err(|err| format!("{err:#}"));
            let pause = if result.is_ok() {
                DOCKER_POLL
            } else {
                DOCKER_RETRY
            };
            if updates.send(Update::Docker(result)).is_err() {
                return;
            }
            std::thread::sleep(pause);
        }
    });
}

struct App {
    screen: Screen,
    board: Board,
    workspace: Workspace,
    /// A popup has no pane id of its own; it closes once you jump to an agent.
    popup: bool,
    tabs: Vec<(Rect, Screen)>,
    updates: Sender<Update>,
}

impl App {
    fn draw(&mut self, frame: &mut Frame) {
        let [bar, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(frame.area());
        self.draw_bar(frame, bar);
        match self.screen {
            Screen::Board => self.board.draw(frame, body),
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
            (Screen::Board, " 1 Running "),
            (Screen::Docker, " 2 Docker "),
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
                if key.code == KeyCode::Char('2') {
                    self.screen = Screen::Docker;
                    return Ok(false);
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
            Screen::Board => {
                let outcome = match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.board.click(mouse.column, mouse.row)
                    }
                    MouseEventKind::ScrollUp => {
                        self.board.wheel(-1);
                        Outcome::Stay
                    }
                    MouseEventKind::ScrollDown => {
                        self.board.wheel(1);
                        Outcome::Stay
                    }
                    _ => Outcome::Stay,
                };
                self.apply(outcome)
            }
            Screen::Docker => {
                let request = self.workspace.mouse(mouse);
                self.request(term, request)
            }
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
            Outcome::Delete(target) => {
                board.notice = Some(match herdr::delete(&target) {
                    Ok(()) => format!("Closed pane {}.", target.pane_id),
                    Err(err) => format!("Could not delete {}: {err:#}", target.pane_id),
                });
            }
            Outcome::Container(verb, target) => {
                board.notice = Some(format!("{} {}…", verb.label(), target.name));
                let updates = self.updates.clone();
                std::thread::spawn(move || {
                    let notice = match containers::perform(verb, &target.id) {
                        Ok(()) => format!("{} {}.", verb.done(), target.name),
                        Err(err) => format!(
                            "Could not {} {}: {}",
                            verb.label().to_lowercase(),
                            target.name,
                            format!("{err:#}").lines().next().unwrap_or_default()
                        ),
                    };
                    let _ = updates.send(Update::Done(notice));
                });
            }
            Outcome::Inspect(target) => {
                self.workspace.docker.show_container(&target.id);
                self.screen = Screen::Docker;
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
                Update::Herdr(feed) => self.board.ingest(feed, now()),
                Update::Docker(result) => self.board.ingest_containers(result, now()),
                Update::Done(notice) => self.board.notice = Some(notice),
                Update::Machines(machines) => self.board.set_machines(machines, now()),
                Update::Remote(id, result) => self.board.ingest_remote(&id, result, now()),
            }
        }
        changed
    }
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
    let mut app = App {
        screen,
        board: Board::new(journal.is_some(), session),
        workspace: Workspace::new(),
        popup: std::env::var_os("HERDR_PANE_ID").is_none(),
        tabs: Vec::new(),
        updates: sender.clone(),
    };
    spawn_herdr_poller(journal, sender.clone());
    spawn_machine_pollers(sender.clone());
    spawn_docker_poller(sender);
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
        loop {
            redraw |= app.receive(&updates);
            redraw |= app.workspace.docker.tick(app.screen == Screen::Docker);
            if now() != second {
                second = now();
                app.board.tick(second);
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
