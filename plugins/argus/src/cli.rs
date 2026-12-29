use super::*;
use accounts::Signins;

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
  argus gate log [N]             The last N tool calls sessions made (default 20)
  argus gate path                The folder to put first on PATH so tools ask at the door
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

pub(super) fn main() -> anyhow::Result<()> {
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
    app::run(screen, journal, socket.unwrap_or_default(), args.popup)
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
pub(super) fn office_running(state_dir: &Path) -> bool {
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
    let signins = Signins::current(&state_dir, now());
    let placed = report::place(ledger.accounts(), &building, &signins);
    let unread: Vec<(usize, i64)> = sessions
        .iter()
        .filter(|session| {
            session.provider == sessions::Provider::Cursor
                && !placed
                    .iter()
                    .any(|entry| entry.account.path == session.path)
        })
        .map(|session| {
            (
                building.floor_of_session(session, &signins),
                session.modified,
            )
        })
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
    if report.unpriced_searches > 0 {
        println!("{} web searches lack a price", report.unpriced_searches);
    }
    if let Some(reminder) = &report.price_reminder {
        println!("{reminder}");
    }
    if let Some(limit) = building.budget_30d {
        println!(
            "30-day budget {} of {} {}",
            money(report.month),
            money(limit),
            if report.month >= limit {
                "(reached)"
            } else {
                ""
            }
        );
    }
    if report.unread > 0 {
        println!(
            "{} Cursor session(s) are not counted: no recorded usage.",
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
    let (mut building, trouble) = building::load(&paths::config_dir());
    building.note_signins(&Signins::current(&paths::state_dir(), now()));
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
        team: None,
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
            let (building, error) = building::load(&paths::config_dir());
            if let Some(error) = error {
                anyhow::bail!("{error}");
            }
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
            // Over ssh the session is on no floor here: the pane's folder
            // is this machine's and says nothing about it.
            let job = herdr::job(&pane.pane_id).ok();
            let far = job.as_ref().is_some_and(|job| job.ssh.is_some());
            let user = accounts::user();
            let home = data["agent"]
                .as_str()
                .and_then(sessions::Provider::from_agent)
                .zip(job)
                .and_then(|(provider, job)| job.home(provider, &user))
                .map(|(home, _)| home);
            let account = home.as_ref().and_then(|home| home.signed_in(&user));
            let floor = building.floor_for(home.as_ref(), account.as_deref(), pane.cwd.as_deref());
            let sound = match (status == "done", far) {
                (done, true) => building.sound_off_floor(done),
                (true, false) => building.done_sound(floor),
                (false, false) => building.request_sound(floor),
            };
            if let Some(sound) = sound {
                sound::play(sound);
            }
        }
        _ => {}
    }
    Ok(())
}
