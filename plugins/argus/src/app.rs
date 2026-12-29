use super::*;
use crate::board::tray;
use crate::pollers::*;
/// One office animation frame.
const OFFICE_FRAME: Duration = Duration::from_millis(90);
/// A grant or a record outlives its pane by at most this, in case the hook
/// that clears them missed the pane closing.
const ORPHAN_SECONDS: i64 = 120;

/// How the notice starts when a machine's terminal didn't open.
const NOT_OPENED: &str = "Could not open a terminal";

/// What the office shows of the server room.
pub struct ServerRoom<'a> {
    pub racks: &'a [docker::Rack],
    pub trouble: Option<&'a str>,
    pub context: &'a str,
}

/// The saved remote machines on one line: a light, the name, what it is
/// doing. Each one's columns come back with its key, since a click on a
/// machine opens a terminal on it.
fn machines_line(hosts: &[office::basement::Host]) -> (Line<'static>, Vec<(u16, u16, String)>) {
    let mut spans = vec![Span::styled(
        " remote machines  ",
        Style::new().fg(theme::SUBDUED),
    )];
    let mut spots = Vec::new();
    for host in hosts {
        let (note, _) = host.note();
        let from = Line::from(spans.clone()).width() as u16;
        let width = Line::raw(format!("● {} {note}", host.name)).width() as u16;
        spots.push((from, width, host.key.clone()));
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
    (Line::from(spans), spots)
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
        board.seat(office.seating());
        board.draw_strip(frame, strip);
        board.draw_talk(frame, area);
        board.draw_tray(frame, area);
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
    } else {
        office.hide();
    }
    board.seat(office.seating());
    board.draw(frame, right);
    board.draw_talk(frame, area);
    board.draw_tray(frame, area);
}

/// The keys that move you by foot while the building is on screen: the
/// stairs, a free walk with Shift held, and the server room's aisle, which
/// has no desks to step between. The board takes the other arrows.
pub(super) fn move_visitor(office: &mut Office, board: &mut Board, key: KeyEvent) -> bool {
    if board.busy() || office.seating().is_none() {
        return false;
    }
    if matches!(key.code, KeyCode::Char('<' | '>')) {
        office.take_stairs();
        board.notice = None;
        board.change_level(key.code == KeyCode::Char('>'));
        return true;
    }
    let (dx, dy) = match key.code {
        KeyCode::Left => (-1, 0),
        KeyCode::Right => (1, 0),
        KeyCode::Down => (0, 1),
        KeyCode::Up => (0, -1),
        _ => return false,
    };
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let aisle = dy == 0 && board.selected_level() == office::Level::ServerRoom;
    if !aisle && !shift {
        return false;
    }
    // On the way down to the server room there is no aisle to walk yet.
    if !shift && office.whereabouts() != Some(office::Level::ServerRoom) {
        return true;
    }
    // The server room has no desk to approach: what is selected there, the
    // room or a knock at its door, stays selected.
    let room = office::Level::ServerRoom;
    if let Some((level, desk)) = office.nudge(dx, dy)
        && (level != room || board.selected_level() != room)
    {
        board.notice = None;
        board.stand_on(level, desk);
    }
    true
}

struct App {
    machines: Vec<Machine>,
    containers: HashMap<String, String>,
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
    /// Where each saved machine is on the Server room screen's first line.
    machine_spots: Vec<(Rect, String)>,
    /// What came of the last click on one, when it didn't open.
    strip_note: Option<String>,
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
    sidebar_cents: Option<(u64, u64)>,
    /// The last failure to write that figure, so it is only said once.
    sidebar_trouble: Option<String>,
    /// When to read the screen of the session being answered again.
    question_due: Option<Instant>,
    /// The screen of the session on the tray's card is being read, and when
    /// it was last asked for.
    tray_reading: bool,
    tray_read: Option<Instant>,
    /// When to read it again after a button sent a key to it.
    tray_due: Option<Instant>,
    /// Review teams: those at work and the last few that are over.
    reviews: Vec<reviews::Run>,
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
        self.room.invalidate();
        self.books_day = sessions::local_day(now).0;
        let books = self
            .read
            .then(|| report::summary(&self.placed, &self.board.building, &self.prices, now));
        // The pinned office is the one that tells herdr's sidebar.
        if let Some(books) = &books
            && self.pin.is_some()
        {
            let cents = |amount: f64| (amount * 100.0).round() as u64;
            let totals = (cents(books.today), cents(books.week));
            if self.sidebar_cents != Some(totals) {
                match write_sidebar_figure(&self.state_dir, books.today, books.week) {
                    Ok(()) => {
                        self.sidebar_cents = Some(totals);
                        self.sidebar_trouble = None;
                    }
                    Err(error) => {
                        // Said once: this runs again every few seconds.
                        let trouble = format!("Could not save sidebar spend. {error}");
                        if self.sidebar_trouble.as_ref() != Some(&trouble) {
                            self.board.notice = Some(trouble.clone());
                            self.sidebar_trouble = Some(trouble);
                        }
                    }
                }
            }
        }
        if let Some(limit) = self.board.building.budget_30d
            && let Some(summary) = &books
            && summary.month >= limit
            && self.board.books().is_none_or(|old| old.month < limit)
        {
            self.board.notice = Some(format!(
                "30-day budget reached. {} spent of {}.",
                money(summary.month),
                money(limit)
            ));
        }
        self.board.set_books(books);
        self.unread = self.board.unread();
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
                    Constraint::Length(if hosts.is_empty() { 0 } else { 2 }),
                    Constraint::Min(0),
                ])
                .areas(body);
                self.machine_spots.clear();
                if !hosts.is_empty() {
                    let mut line = String::from(
                        " click a machine for a terminal on it  R check remote Docker  ",
                    );
                    for machine in &self.machines {
                        if let Some(counts) = self.containers.get(&machine.id) {
                            line.push_str(&format!("{} {counts}  ", machine.label));
                        }
                    }
                    // Last, so a long reason pushes nothing else off the line.
                    if let Some(note) = &self.strip_note {
                        line.push_str(note);
                    }
                    let (names, spots) = machines_line(&hosts);
                    self.machine_spots = spots
                        .into_iter()
                        .map(|(from, width, key)| {
                            let spot = Rect::new(machines.x + from, machines.y, width, 1);
                            (spot.intersection(machines), key)
                        })
                        .collect();
                    frame.render_widget(Paragraph::new(vec![names, Line::raw(line)]), machines);
                }
                self.workspace.draw(frame, docker);
            }
            Screen::Boardroom => {
                let view = boardroom::View {
                    name: &self.board.building.name,
                    home: self.board.home,
                    live: self.board.anyone_working(),
                    reading: !self.read,
                };
                self.room.draw(frame, body, &view);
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
                // A question with choices is read off the session's screen.
                if self.board.choosing().is_some() && self.question_due.is_none() {
                    self.question_due = Some(Instant::now());
                }
                self.apply(outcome)
            }
            Screen::Docker => {
                // What the last click came to has been read by now.
                self.strip_note = None;
                if key.code == KeyCode::Char('R')
                    && self.workspace.at_top()
                    && !self.workspace.editing()
                {
                    for machine in &self.machines {
                        if self
                            .containers
                            .get(&machine.id)
                            .is_some_and(|s| s == "checking")
                        {
                            continue;
                        }
                        self.containers
                            .insert(machine.id.clone(), "checking".into());
                        let updates = self.updates.clone();
                        let machine = machine.clone();
                        std::thread::spawn(move || {
                            let counts = machine
                                .docker_counts()
                                .unwrap_or_else(|_| "unavailable".into());
                            let _ = updates.send(Update::Containers(machine, counts));
                        });
                    }
                    return Ok(false);
                }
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
                    boardroom::Step::Record => {
                        let floor = self
                            .room
                            .scope
                            .and_then(|index| self.board.building.floors.get(index))
                            .map(|floor| floor.id.as_str());
                        let amount = self.room.amount.as_deref().unwrap_or_default();
                        match boardroom::income::record(
                            &self.config_dir,
                            &sessions::local_day(now()).0,
                            floor,
                            amount,
                        ) {
                            Ok(()) => {
                                self.room.amount = None;
                                self.room.feedback = Some(" Income saved".into());
                                self.income = boardroom::income::load(&self.config_dir);
                                self.refresh_books();
                            }
                            Err(error) => self.room.feedback = Some(error.to_string()),
                        }
                    }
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
                // The card lies over the building: a click on it is the
                // card's, and the wheel over it scrolls nothing.
                if self.board.over_tray(column, row) {
                    if !down {
                        return Ok(false);
                    }
                    let outcome = self.board.click(column, row);
                    if self.board.tray_unread() {
                        self.read_tray_screen();
                    }
                    // "Other keys" starts an answer: its question is read
                    // off the session's screen at once.
                    if self.board.choosing().is_some() && self.question_due.is_none() {
                        self.question_due = Some(Instant::now());
                    }
                    return self.apply(outcome);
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
            Screen::Docker
                if down
                    && !self.workspace.editing()
                    && let Some((_, key)) = self
                        .machine_spots
                        .iter()
                        .find(|(spot, _)| spot.contains(Position::new(column, row)))
                        .cloned() =>
            {
                // The office's notice isn't on this screen, so what went
                // wrong is said on the line that was clicked, and the office
                // keeps the notice it had.
                let held = self.board.notice.take();
                let outcome = self.board.terminal_on(&key);
                let closing = self.apply(outcome)?;
                self.strip_note = self
                    .board
                    .notice
                    .take()
                    .filter(|notice| notice.starts_with(NOT_OPENED));
                self.board.notice = held;
                Ok(closing)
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
            Hit::Terminal(level) => {
                let outcome = self.board.terminal_at(level);
                return self.apply(outcome);
            }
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
            Ok(mut launcher) => {
                launcher.runs_reviews = self.pin.is_some();
                self.launcher = Some(launcher);
            }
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
        if self.board.building_trouble.is_some() {
            self.launcher = None;
            return;
        }
        if let Err(error) = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|argus| {
                self.door
                    .install(&building.server_room.tools, &argus, &self.config_dir)
            })
        {
            self.board.notice = Some(format!("Cannot set up the server room. {error:#}"));
            return;
        }
        if let Some(team) = request.team {
            return self.start_review(request, team);
        }
        let state_dir = self.state_dir.clone();
        let updates = self.updates.clone();
        std::thread::spawn(move || {
            let result =
                begin(&request, &building, &shims, &state_dir).map_err(|err| format!("{err:#}"));
            let _ = updates.send(Update::Started(result));
        });
    }

    /// Start a review by a team: its reviewers now, one after another so
    /// they land in the same space, and its lead when they have reported.
    fn start_review(&mut self, request: office::launch::Request, team: usize) {
        let building = self.board.building.clone();
        let (Some(team), Some(floor), Some(harness)) = (
            building.teams.get(team).cloned(),
            building.floors.get(request.floor),
            building.harnesses.get(request.harness),
        ) else {
            self.board.notice = Some("That team, floor or harness is gone.".into());
            return;
        };
        if self.pin.is_none() {
            self.board.notice = Some(
                "Start a review team from the office itself, not the popup: the office is what starts the lead."
                    .into(),
            );
            return;
        }
        let at = now();
        let run = reviews::Run::new(
            format!("{at}-{}", self.reviews.len()),
            &team,
            &request.folder.to_string_lossy(),
            &floor.id,
            &harness.id,
            &request.task,
            &self.socket,
            at,
        );
        self.board.notice = Some(format!(
            "Starting the {} of {}…",
            run.title.to_lowercase(),
            run.subject
        ));
        let id = run.id.clone();
        self.reviews.push(run);
        reviews::save(&self.state_dir, &self.reviews);
        let (shims, state_dir, updates) = (
            self.door.bin(),
            self.state_dir.clone(),
            self.updates.clone(),
        );
        std::thread::spawn(move || {
            for role in &team.reviewers {
                let task = team.brief(role, &request.task);
                let spec = Spec {
                    floor: request.floor,
                    folder: &request.folder,
                    harness: request.harness,
                    persona: Some(&team.charter),
                    tab: Some(&role.id),
                    task: &task,
                };
                let result = begin_with(&spec, &building, &shims, &state_dir)
                    .map_err(|err| format!("{err:#}"));
                let update = Update::Member {
                    run: id.clone(),
                    role: role.id.clone(),
                    result,
                };
                if updates.send(update).is_err() {
                    return;
                }
            }
        });
    }

    /// Start a review's lead, with the reports it is to merge as its task.
    fn start_lead(&mut self, id: &str, task: String) {
        let building = self.board.building.clone();
        let Some(run) = self.reviews.iter_mut().find(|run| run.id == id) else {
            return;
        };
        // The building may have changed since the review began.
        let team = building.team(&run.team).cloned().or_else(|| {
            building::defaults::teams()
                .into_iter()
                .find(|team| team.id == run.team)
        });
        let floor = building
            .floors
            .iter()
            .position(|floor| floor.id == run.floor);
        let harness = building
            .harnesses
            .iter()
            .position(|harness| harness.id == run.harness);
        let (Some(team), Some(floor), Some(harness)) = (team, floor, harness) else {
            // The next look ends the run and says this.
            run.failed(
                "lead",
                "Its team, floor or harness left the building file.".into(),
                now(),
            );
            reviews::save(&self.state_dir, &self.reviews);
            return;
        };
        let (folder, id) = (PathBuf::from(&run.folder), id.to_owned());
        let (shims, state_dir, updates) = (
            self.door.bin(),
            self.state_dir.clone(),
            self.updates.clone(),
        );
        std::thread::spawn(move || {
            let spec = Spec {
                floor,
                folder: &folder,
                harness,
                persona: Some(&team.charter),
                tab: Some("lead"),
                task: &task,
            };
            let result =
                begin_with(&spec, &building, &shims, &state_dir).map_err(|err| format!("{err:#}"));
            let _ = updates.send(Update::Member {
                run: id,
                role: "lead".into(),
                result,
            });
        });
    }

    /// Keep a review's merged report where it can be found again.
    fn keep_report(&mut self, id: &str, report: &str, at: i64) {
        let Some(run) = self.reviews.iter().find(|run| run.id == id) else {
            return;
        };
        let path = reviews::report_path(&self.state_dir, run, &sessions::local_day(at).0);
        let text = format!("# {}\n\n{}\n\n{report}\n", run.name(), run.task);
        // Findings are for the owner's eyes: the folder and the file both.
        let folder = |dir: &Path| {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
        };
        let written = path
            .parent()
            .map_or(Ok(()), folder)
            .and_then(|()| reviews::write_private(&path, &text));
        if let Err(error) = written {
            self.board.notice = Some(format!(
                "{} is ready, but its report could not be saved. {error}",
                run.name()
            ));
        }
    }

    /// Look at the review teams at work and do what follows: say how far
    /// along they are, start a lead, keep a finished report. Only the
    /// pinned office does this, so a lead is started once.
    fn step_reviews(&mut self, at: i64) {
        // Another office is running them: show what it wrote down. An
        // office that takes over then starts from the record as it stands,
        // and can't start a lead the first one already started.
        if self.pin.is_none() {
            self.reviews = reviews::load(&self.state_dir);
        }
        if self.pin.is_some() {
            // A building file that doesn't load stops new sessions, and a
            // lead is one: it waits, with its task on record.
            let held = self.board.building_trouble.is_some();
            let mut todo = Vec::new();
            let mut leads = Vec::new();
            let mut changed = false;
            for run in &mut self.reviews {
                if !run.active() || run.socket != self.socket {
                    continue;
                }
                let before = run.clone();
                let board = &self.board;
                let mut effects = run.step(at, &mut |member| see(board, member));
                if run.lead_waits() {
                    if !held {
                        leads.extend(run.take_lead(at).map(|task| (run.id.clone(), task)));
                    } else if run.hold_lead() {
                        effects.push(reviews::Effect::Say(format!(
                            "{}: the reviewers are done. The lead starts when the building file loads again.",
                            run.name()
                        )));
                    }
                }
                changed |= *run != before;
                todo.push((run.id.clone(), effects));
            }
            // On record before anything starts: a lead that is being
            // started is never due a second time.
            if changed {
                reviews::save(&self.state_dir, &self.reviews);
            }
            for (id, task) in leads {
                self.start_lead(&id, task);
            }
            for (id, effects) in todo {
                for effect in effects {
                    match effect {
                        reviews::Effect::Say(text) => self.board.notice = Some(text),
                        reviews::Effect::Save(report) => self.keep_report(&id, &report, at),
                    }
                }
            }
        }
        // A reviewer whose turn ended is looked at here before anyone is
        // asked about it: with a report it is the lead's, and without one
        // `stop` says so and it waits on you like any session.
        self.board.set_reviewing(
            self.reviews
                .iter()
                .filter(|run| run.socket == self.socket)
                .flat_map(|run| &run.reviewers)
                .filter(|member| match member.state {
                    reviews::State::Reported => true,
                    reviews::State::Starting | reviews::State::AtWork => member.stop.is_none(),
                    reviews::State::Gone => false,
                })
                .filter_map(|member| Some((member.pane.clone()?, member.terminal.clone())))
                .collect(),
        );
        self.board.set_reviews(
            self.reviews
                .iter()
                .filter(|run| run.socket == self.socket)
                .filter_map(reviews::Run::progress)
                .collect(),
        );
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

    /// Read what the session being answered shows, when it asks for a choice.
    /// Returns whether there was a screen to read.
    fn read_question(&mut self) -> bool {
        self.question_due = None;
        let Some(target) = self.board.choosing().cloned() else {
            return false;
        };
        let lines = match herdr::screen(&target) {
            Ok(screen) => herdr::question_lines(&screen, 12),
            Err(error) => vec![format!("Its screen can't be read. {error:#}")],
        };
        self.board.set_question(lines);
        true
    }

    /// Read the screen of the session on the tray's card, off this thread:
    /// the card is up for as long as something waits, and the office must
    /// not stall on a subprocess that long.
    fn read_tray_screen(&mut self) {
        // A read that has not come back in half a minute is lost: herdr
        // hung, and the card must not go unread for good.
        let lost = self
            .tray_read
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(30));
        if (self.tray_reading && !lost) || self.screen != Screen::Office || !self.board.tray_drawn()
        {
            return;
        }
        let Some((item, target)) = self.board.tray_screen() else {
            return;
        };
        self.tray_reading = true;
        self.tray_read = Some(Instant::now());
        let updates = self.updates.clone();
        std::thread::spawn(move || {
            let lines = match herdr::screen(&target) {
                Ok(screen) => tray::block(&screen, tray::QUESTION_LINES),
                Err(error) => vec![format!("Its screen can't be read. {error:#}")],
            };
            let _ = updates.send(Update::Question { item, lines });
        });
    }

    /// Once a second: the door, the building file, and what the pollers need.
    fn second(&mut self, now: i64) {
        self.board.tick(now);
        self.read_question();
        // A question nobody has read yet is read now. One on show is read
        // again every other second, in case the session moved on by itself.
        if self.board.tray_unread()
            || self
                .tray_read
                .is_none_or(|at| at.elapsed() >= Duration::from_millis(1900))
        {
            self.read_tray_screen();
        }
        self.step_reviews(now);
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
        let was_pinned = self.pin.is_some();
        if !self.popup && !was_pinned {
            // The pinned argus closed: this one takes over.
            self.pin = Pin::take(&self.state_dir).ok().flatten();
        }
        self.keeps_ledger
            .store(self.pin.is_some(), Ordering::Relaxed);
        // Money made is a file you edit: look at it now and then. A new day
        // moves every total.
        let mut stale =
            sessions::local_day(now).0 != self.books_day || (!was_pinned && self.pin.is_some());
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
        self.room.amount = None;
        self.room.feedback = None;
        self.room.scope = None;
        self.room.invalidate();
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
                self.board.set_building(building, None);
                self.replace_accounts();
            }
        }
    }

    /// Put every account on its floor again.
    fn replace_accounts(&mut self) {
        let accounts = std::mem::take(&mut self.placed)
            .into_iter()
            .map(|placed| placed.account)
            .collect();
        self.placed = report::place(accounts, &self.board.building, self.board.signins());
        self.refresh_books();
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
            Outcome::Jump(target) => {
                if let Some(id) = &target.machine {
                    let Some(machine) = self.machines.iter().find(|machine| machine.id == *id)
                    else {
                        board.notice = Some("Machine no longer available.".into());
                        return Ok(false);
                    };
                    // Its terminal gets a tab of its own, so the office stays
                    // where it is and the tab closes like any other.
                    let opened = machine
                        .attach_line(&target)
                        .and_then(|line| herdr::open_tab(&machine.label, &line));
                    match opened {
                        Ok(_) if self.popup => return Ok(true),
                        Ok(_) => {
                            board.notice =
                                Some(format!("Opened it in a new tab, {}.", machine.label));
                        }
                        Err(error) => {
                            board.notice =
                                Some(format!("Could not open it on {}. {error:#}", machine.label));
                        }
                    }
                } else {
                    match herdr::focus(&target) {
                        Ok(()) if self.popup => return Ok(true),
                        Ok(()) => {}
                        Err(error) => {
                            board.notice =
                                Some(format!("Could not focus {}. {error:#}", target.pane_id))
                        }
                    }
                }
            }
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
            Outcome::End {
                target,
                name,
                session,
            } => {
                board.notice = Some(format!("Ending {name}…"));
                let updates = self.updates.clone();
                std::thread::spawn(move || end_outside(&target, &name, session, &updates));
            }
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
            Outcome::Terminal {
                machine,
                destination,
            } => {
                let opened =
                    herdr::ssh_line(&destination).and_then(|line| herdr::open_tab(&machine, &line));
                match opened {
                    Ok(_) if self.popup => return Ok(true),
                    Ok(_) => board.notice = Some(format!("Opened a terminal on {machine}.")),
                    Err(error) => {
                        board.notice = Some(format!("{NOT_OPENED} on {machine}. {error:#}"));
                    }
                }
            }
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
            Outcome::Say { target, name, text } => {
                board.notice = Some(match herdr::say(&target, &text) {
                    Ok(()) => format!("Sent to {name}."),
                    Err(error) => format!("Not sent to {name}. {error:#}"),
                });
            }
            Outcome::Press(target, key) => match herdr::press(&target, &key) {
                // Its screen changes in a moment: look again then.
                Ok(()) => self.question_due = Some(Instant::now() + Duration::from_millis(300)),
                Err(error) => {
                    board.end_talk();
                    board.notice = Some(format!("Not sent. {error:#}"));
                }
            },
            Outcome::Choose {
                item,
                target,
                choice,
                seen,
            } => {
                // The card may be a second behind the session. The key only
                // goes out if the screen still asks the same question.
                let screen =
                    herdr::screen(&target).map(|screen| tray::block(&screen, tray::QUESTION_LINES));
                match screen {
                    Ok(lines) if tray::still_asks(&seen, &lines, &choice) => {
                        match herdr::press(&target, &choice.key) {
                            // Its screen changes in a moment: look again then.
                            Ok(()) => {
                                self.tray_due = Some(Instant::now() + Duration::from_millis(300));
                            }
                            Err(error) => {
                                board.tray_unsent();
                                board.notice = Some(format!("Not sent. {error:#}"));
                            }
                        }
                    }
                    Ok(lines) => {
                        board.tray_unsent();
                        board.set_tray_question(item, lines);
                        board.notice =
                            Some("Its question changed, so nothing was sent. Look again.".into());
                    }
                    Err(error) => {
                        board.tray_unsent();
                        board.notice = Some(format!("Not sent. {error:#}"));
                    }
                }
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
                    let signins = feed.signins.is_some();
                    self.board.ingest(feed, now());
                    // Somebody else signed in: their floor pays from now on.
                    if signins {
                        self.replace_accounts();
                    }
                    // A session just started takes the selection once herdr sees it.
                    if let Some(pane) = &self.arriving
                        && self.board.select_pane(pane)
                    {
                        self.arriving = None;
                    }
                }
                Update::Trashed(session) => self.board.forget(&[*session]),
                Update::Catalog(sessions) => {
                    self.board.set_catalog(sessions);
                    let unread = self.board.unread();
                    if self.unread != unread {
                        self.room.invalidate();
                        self.unread = unread;
                    }
                }
                Update::Spend(accounts) => {
                    self.placed =
                        report::place(accounts, &self.board.building, self.board.signins());
                    self.read = true;
                    self.refresh_books();
                }
                Update::Teams(teams) => self.board.set_teams(teams),
                Update::Trace(update) => self.board.ingest_trace(update),
                Update::Notice(notice) => self.board.notice = Some(notice),
                Update::Question { item, lines } => {
                    self.tray_reading = false;
                    self.board.set_tray_question(item, lines);
                }
                Update::Machines(machines) => {
                    self.containers.retain(|id, _| {
                        machines
                            .iter()
                            .any(|machine| &machine.id == id && self.machines.contains(machine))
                    });
                    self.machines.clone_from(&machines);
                    self.board.set_machines(machines, now());
                }
                Update::Containers(machine, counts) => {
                    if self.machines.contains(&machine) {
                        self.containers.insert(machine.id, counts);
                    }
                }
                Update::Remote(id, result) => self.board.ingest_remote(&id, result, now()),
                Update::Started(Err(why)) => {
                    self.board.notice = Some(format!("Could not start the session. {why}"));
                }
                Update::Member { run, role, result } => {
                    let Some(review) = self.reviews.iter_mut().find(|review| review.id == run)
                    else {
                        continue;
                    };
                    let name = review.name();
                    match result {
                        Ok(begun) => {
                            self.started
                                .insert(gate::key(&self.socket, &begun.pane_id), begun.started);
                            save_started(&self.state_dir, &self.started);
                            self.board.set_started(self.started.clone());
                            review.seated(&role, begun.pane_id, begun.terminal_id, now());
                            // The last reviewer is in: say the team is at work.
                            let seated = review.reviewers.iter().all(|member| {
                                member.pane.is_some() || member.state == reviews::State::Gone
                            });
                            if role != "lead" && seated {
                                self.board.notice = Some(format!(
                                    "{name}: {} reviewers at work. The lead starts when they are done.",
                                    reviews::count(review.reviewers.len())
                                ));
                            }
                        }
                        Err(why) => {
                            let said = format!("Could not start {role}. {why}");
                            self.board.notice = Some(format!("{name}: {said}"));
                            review.failed(&role, said, now());
                        }
                    }
                    reviews::save(&self.state_dir, &self.reviews);
                    changed = true;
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

/// What the office sees of a review team's member. Its turn being over is
/// not enough to call it done: only a report with its findings line is. A
/// turn that ended on a question, an interruption or an error leaves the
/// session waiting at its desk, where you can answer it.
fn see(board: &Board, member: &reviews::Member) -> reviews::Seen {
    use board::Desk;
    use board::model::Status;
    use reviews::{Seen, Stop};
    let Some(pane) = member.pane.as_deref() else {
        return Seen::Missing;
    };
    let (status, session) = match board.at_desk(pane, member.terminal.as_deref()) {
        Desk::Unknown => return Seen::Unknown,
        Desk::Empty => return Seen::Missing,
        Desk::There(status, session) => (status, session),
    };
    if !matches!(status, Status::Done | Status::Idle) {
        return Seen::Busy;
    }
    let Some(session) = session else {
        return Seen::Stopped {
            size: 0,
            why: Stop::NoTranscript,
        };
    };
    let stopped = Seen::Stopped {
        size: session.size,
        why: Stop::NoFindings,
    };
    // A transcript that held no report and hasn't grown still holds none,
    // so a session that waits on an answer is read once, not every second.
    if session.size == member.checked {
        return stopped;
    }
    match sessions::catalog::said(session.provider, &session.path) {
        Some(said) if reviews::is_report(&said) => Seen::Reported(said),
        _ => stopped,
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

/// Preserve old game saves before atomically publishing the usage totals.
fn write_sidebar_figure(state_dir: &Path, today: f64, week: f64) -> std::io::Result<()> {
    let path = state_dir.join("office.json");
    if path.try_exists()? {
        let contents = std::fs::read(&path)?;
        // An empty or cut-off file is no game save: it is replaced.
        let is_game_save = serde_json::from_slice::<serde_json::Value>(&contents)
            .is_ok_and(|old| old.get("spent_today").is_none());
        if is_game_save {
            let backup = state_dir.join("office-game-save.json");
            // A previous attempt may have saved the game but failed to publish the totals.
            if let Err(error) = std::fs::hard_link(&path, &backup)
                && (error.kind() != std::io::ErrorKind::AlreadyExists
                    || std::fs::read(&backup)? != contents)
            {
                return Err(error);
            }
        }
    }
    // `cash` is for herdr clients from before the sidebar read `spent_today`:
    // they show it as the office figure. Drop it once none are in use.
    let figure = serde_json::json!({
        "version": 2,
        "spent_today": today,
        "spent_week": week,
        "cash": today,
    });
    let tmp = state_dir.join(format!("office.json.tmp{}", std::process::id()));
    std::fs::write(&tmp, figure.to_string())?;
    std::fs::rename(tmp, path)
}

/// End a session outside herdr, then move its transcript to the Trash when
/// given, and say how it went.
fn end_outside(
    target: &herdr::AgentTarget,
    name: &str,
    session: Option<Box<Session>>,
    updates: &Sender<Update>,
) {
    let ended = match outside::end(target) {
        Ok(outside::Ended::Now) => format!("Ended {name}."),
        Ok(outside::Ended::Before) => format!("{name} had already ended."),
        Err(err) => {
            let failed = format!("Could not end {name}: {err:#}.");
            let _ = updates.send(Update::Notice(failed));
            return;
        }
    };
    let rest = match session {
        None => "Its terminal is still open.".into(),
        Some(session) if outside::open_elsewhere(&accounts::user(), target, &session.id) => {
            "Its transcript stays, because another session has it open.".into()
        }
        Some(session) => {
            let moved = trash_sessions(std::slice::from_ref(&*session));
            let _ = updates.send(Update::Trashed(session));
            moved
        }
    };
    let _ = updates.send(Update::Notice(format!("{ended} {rest}")));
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

pub(super) fn run(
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
    let runs = reviews::load(&state_dir);
    let mut board = Board::new(journal.is_some(), socket.clone(), building.clone());
    board.home = !popup && std::env::var_os("HERDR_PANE_ID").is_some();
    board.building_trouble = trouble.clone();
    board.notice = trouble.or_else(|| building.warning.clone());
    board.set_started(started.clone());
    let watched = Arc::new(Mutex::new(Vec::new()));
    let keeps_ledger = Arc::new(AtomicBool::new(pin.is_some()));
    let income = boardroom::income::load(&config_dir);
    let ledger_dir = state_dir.clone();
    let signins_dir = state_dir.clone();
    let mut app = App {
        machines: Vec::new(),
        containers: HashMap::new(),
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
        machine_spots: Vec::new(),
        strip_note: None,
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
        sidebar_trouble: None,
        question_due: None,
        tray_reading: false,
        tray_read: None,
        tray_due: None,
        reviews: runs,
        quit: false,
    };
    app.refresh_books();
    app.install_door(&building);
    spawn_herdr_poller(journal, signins_dir, keeps_ledger.clone(), sender.clone());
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
        let _settle = stop::Settle;
        let mut redraw = true;
        let mut second = now();
        let mut next_frame = Instant::now();
        stop::watch();
        loop {
            if stop::requested() || app.quit {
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
            if app.question_due.is_some_and(|due| Instant::now() >= due) {
                redraw |= app.read_question();
            }
            if app.tray_due.is_some_and(|due| Instant::now() >= due) {
                app.tray_due = None;
                app.read_tray_screen();
            }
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
                if app.screen == Screen::Boardroom {
                    app.room.prepare(&boardroom::Books {
                        placed: &app.placed,
                        building: &app.board.building,
                        prices: &app.prices,
                        income: &app.income,
                        unread: &app.unread,
                        now: second,
                    });
                }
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
    let left = leave();
    // What went wrong because the terminal is gone is no trouble to report:
    // there is nobody to read it.
    if stop::terminal_gone() {
        return Ok(());
    }
    left?;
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
        write_sidebar_figure(&dir, 12.4, 84.1).expect("first write");
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect("read");
        // The game's save is kept under another name.
        assert_eq!(read("office-game-save.json"), save);
        let figure: serde_json::Value = serde_json::from_str(&read("office.json")).expect("json");
        // An older herdr client reads the same figure under the old name.
        assert_eq!(figure["cash"], 12.4);
        assert_eq!(figure["spent_today"], 12.4);
        assert_eq!(figure["spent_week"], 84.1);
        // Writing again replaces the figure and leaves the save alone.
        write_sidebar_figure(&dir, 13.0, 85.0).expect("update");
        assert_eq!(read("office-game-save.json"), save);
        let figure: serde_json::Value = serde_json::from_str(&read("office.json")).expect("json");
        assert_eq!(figure["spent_today"], 13.0);
        assert_eq!(figure["spent_week"], 85.0);
        let another = r#"{"version":1,"cash":3.50}"#;
        std::fs::write(dir.join("office.json"), another).expect("another save");
        assert!(write_sidebar_figure(&dir, 13.0, 90.0).is_err());
        assert_eq!(read("office-game-save.json"), save);
        assert_eq!(read("office.json"), another);
        // A cut-off file is no save to keep: the figure replaces it.
        std::fs::write(dir.join("office.json"), "{\"spent_to").expect("cut-off file");
        write_sidebar_figure(&dir, 14.0, 91.0).expect("replace a cut-off file");
        let figure: serde_json::Value = serde_json::from_str(&read("office.json")).expect("json");
        assert_eq!(figure["spent_today"], 14.0);
        assert_eq!(read("office-game-save.json"), save);
        // The office key leaves the pane and tab it was pressed in.
        assert_eq!(return_target(&dir), None);
        std::fs::write(dir.join("return-to"), "w3:p1\nw3:t2\n").expect("write");
        assert_eq!(return_target(&dir), Some(("w3:p1".into(), "w3:t2".into())));
        std::fs::write(dir.join("return-to"), "\n").expect("write");
        assert_eq!(return_target(&dir), None);
        // Without an office running, nothing else keeps the ledger.
        assert!(!cli::office_running(&dir));
        std::fs::write(dir.join("office.pid"), format!("{}\n", std::process::id())).expect("write");
        assert!(
            !cli::office_running(&dir),
            "this process is not another office"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn each_machine_on_the_server_room_line_is_where_its_name_is() {
        let host = |key: &str, name: &str, sessions| office::basement::Host {
            key: key.into(),
            name: name.into(),
            reachable: Some(true),
            sessions,
            ..Default::default()
        };
        let (line, spots) = machines_line(&[host("m1", "studio", 0), host("m2", "render", 2)]);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        let keys: Vec<&str> = spots.iter().map(|(_, _, key)| key.as_str()).collect();
        assert_eq!(keys, ["m1", "m2"]);
        // A click lands on a machine anywhere from its light to its note.
        let shown: Vec<String> = spots
            .iter()
            .map(|(from, width, _)| {
                text.chars()
                    .skip(usize::from(*from))
                    .take(usize::from(*width))
                    .collect()
            })
            .collect();
        assert_eq!(shown, ["● studio no sessions", "● render 2 sessions"]);
    }
}
