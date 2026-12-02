mod board;
mod host;
mod journal;
mod model;

use board::{Board, Feed, Outcome};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use journal::{Journal, Sessions};
use ratatui::prelude::*;
use std::io::{stdout, IsTerminal};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HELP: &str = "pulse — agent flight recorder for herdr

  pulse                          Open the live board
  pulse summary [--hours N]      Print who worked and who waited (default 24h)

Options:
  --journal PATH                 Journal file (default: $HERDR_PLUGIN_STATE_DIR/journal.jsonl)

Inside herdr: herdr plugin action invoke pulse.board";

/// Seconds between polls of the server and the journal.
const POLL: Duration = Duration::from_secs(1);
/// Labels change rarely; refresh them every this many polls.
const LABEL_EVERY: u32 = 5;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

struct Args {
    summary: bool,
    hours: i64,
    journal: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args {
        summary: false,
        hours: 24,
        journal: None,
    };
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "board" => {}
            "summary" => args.summary = true,
            "--hours" => {
                let value = raw.next().unwrap_or_default();
                args.hours = value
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
                println!("pulse {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => anyhow::bail!("unknown argument {other:?}\n\n{HELP}"),
        }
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
    // Pane ids repeat across sessions, so everything is keyed by the socket of
    // the server it came from.
    let session = host::server_socket();
    if args.summary {
        let journal = path.map(|path| Journal::new(path, Sessions::All));
        return summary(journal.as_ref(), session.unwrap_or_default(), args.hours);
    }
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "pulse needs an interactive terminal. Use pulse --help for usage."
    );
    let sessions = session.clone().map_or(Sessions::All, Sessions::Only);
    let journal = path.map(|path| Journal::new(path, sessions));
    run_board(journal, session.unwrap_or_default())
}

/// Poll herdr and the journal on a background thread so the UI never waits
/// on a subprocess.
fn spawn_poller(journal: Option<Journal>) -> mpsc::Receiver<Feed> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut tick = 0u32;
        loop {
            let mut feed = Feed {
                transitions: journal.as_ref().map(Journal::load).unwrap_or_default(),
                ..Feed::default()
            };
            match host::agents() {
                Ok(agents) => feed.agents = Some(agents),
                Err(err) => feed.error = Some(format!("{err:#}")),
            }
            if tick.is_multiple_of(LABEL_EVERY) {
                feed.labels = host::labels().ok();
            }
            tick = tick.wrapping_add(1);
            if sender.send(feed).is_err() {
                return;
            }
            std::thread::sleep(POLL);
        }
    });
    receiver
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

fn enter() -> std::io::Result<()> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    execute!(stdout(), EnterAlternateScreen, EnableMouseCapture)
}

fn leave() -> std::io::Result<()> {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let screen = execute!(stdout(), DisableMouseCapture, LeaveAlternateScreen, Show);
    let raw = disable_raw_mode();
    screen.and(raw)
}

fn run_board(journal: Option<Journal>, session: String) -> anyhow::Result<()> {
    // A popup has no pane id of its own; it should close once you jump away.
    let popup = std::env::var_os("HERDR_PANE_ID").is_none();
    let mut board = Board::new(journal.is_some(), session);
    let feeds = spawn_poller(journal);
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
            while let Ok(feed) = feeds.try_recv() {
                board.ingest(feed, now());
                redraw = true;
            }
            if now() != second {
                second = now();
                board.tick(second);
                redraw = true;
            }
            if redraw {
                term.draw(|frame| board.draw(frame))?;
                redraw = false;
            }
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            let outcome = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        Outcome::Quit
                    } else {
                        board.key(key.code)
                    }
                }
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => board.click(mouse.column, mouse.row),
                    MouseEventKind::ScrollUp => {
                        board.wheel(-1);
                        Outcome::Stay
                    }
                    MouseEventKind::ScrollDown => {
                        board.wheel(1);
                        Outcome::Stay
                    }
                    _ => continue,
                },
                Event::Resize(..) => Outcome::Stay,
                _ => continue,
            };
            redraw = true;
            match outcome {
                Outcome::Stay => {}
                Outcome::Quit => return Ok(()),
                Outcome::Jump(pane_id) => match host::focus(&pane_id) {
                    Ok(()) if popup => return Ok(()),
                    Ok(()) => {}
                    Err(err) => board.notice = Some(format!("could not focus {pane_id}: {err:#}")),
                },
            }
        }
    })();
    leave()?;
    result
}

/// Text report over every session in the journal. Live agents belong to
/// `session`, the server the herdr CLI reaches from here.
fn summary(journal: Option<&Journal>, session: String, hours: i64) -> anyhow::Result<()> {
    let Some(journal) = journal else {
        anyhow::bail!(
            "no journal: HERDR_PLUGIN_STATE_DIR is unset. Run from the pulse plugin or pass --journal PATH"
        );
    };
    let now = now();
    let from = now - hours * 3600;
    let transitions = journal.load();
    let agents = host::agents().ok();
    let labels = host::labels().unwrap_or_default();
    let observed = agents
        .iter()
        .flatten()
        .map(|agent| {
            (
                agent.pane_id.clone(),
                model::Observed {
                    status: agent.status,
                    since: now,
                },
            )
        })
        .collect();
    let lanes = board::build_lanes(
        &transitions,
        agents.as_deref(),
        &session,
        &observed,
        &labels,
        now,
        from,
    );
    let mut total = model::LaneStats::default();
    let mut rows = Vec::new();
    for lane in &lanes {
        let stats = model::lane_stats(&lane.segments, from, now);
        total.busy += stats.busy;
        total.waited += stats.waited;
        total.handoffs += stats.handoffs;
        if stats.longest_wait > total.longest_wait {
            total.longest_wait = stats.longest_wait;
        }
        if stats.busy > 0 || stats.waited > 0 || lane.live.is_some() {
            rows.push((lane, stats));
        }
    }
    rows.sort_by_key(|(_, stats)| -(stats.busy + stats.waited));
    println!(
        "pulse · last {} · {} agents",
        model::format_short(hours * 3600),
        rows.len()
    );
    println!(
        "  worked        {:>8}   {:.1} agents at once on average",
        model::format_duration(total.busy),
        total.busy as f64 / (hours * 3600) as f64
    );
    println!(
        "  waited on you {:>8}   over {} handoffs, longest {}",
        model::format_duration(total.waited),
        total.handoffs,
        model::format_duration(total.longest_wait)
    );
    if !rows.is_empty() {
        println!();
    }
    let sessions: std::collections::HashSet<&str> =
        rows.iter().map(|(lane, _)| lane.session.as_str()).collect();
    let placed: Vec<_> = rows
        .into_iter()
        .map(|(lane, stats)| {
            // With one session the column is noise; with several it is the
            // only way to tell two `w1:p1` agents apart.
            let place = if sessions.len() > 1 {
                format!("{}:{}", host::session_label(&lane.session), lane.place)
            } else {
                lane.place.clone()
            };
            (lane, stats, place)
        })
        .collect();
    let name_width = placed
        .iter()
        .map(|(lane, ..)| lane.agent.chars().count())
        .max()
        .unwrap_or(0);
    let place_width = placed
        .iter()
        .map(|(.., place)| place.chars().count())
        .max()
        .unwrap_or(0);
    for (lane, stats, place) in placed {
        let state = lane.live.map_or("closed", model::Status::label);
        println!(
            "  {:<name_width$}  {:<place_width$}  {:<8} worked {:>7}  waited {:>7}  ({} handoff{})",
            lane.agent,
            place,
            state,
            model::format_duration(stats.busy),
            model::format_duration(stats.waited),
            stats.handoffs,
            if stats.handoffs == 1 { "" } else { "s" }
        );
    }
    if transitions.is_empty() {
        println!("\n  journal {} is empty so far", journal.path().display());
    }
    Ok(())
}
