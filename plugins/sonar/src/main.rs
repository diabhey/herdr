mod app;
mod model;
mod network;
mod nmap;
mod ports;
mod reach;
mod scan;
mod theme;

use app::App;
use model::{Depth, Saved};
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, KeyboardEnhancementFlags,
    MouseButton, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::prelude::*;
use scan::Update;
use std::io::{IsTerminal, stdout};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HELP: &str = "sonar: port scanner for the Wi-Fi you're on

  sonar                          Open the grid: devices down the side, ports across the top
  sonar scan                     Scan once and print the results as text

Options:
  --depth common|top1000|all     Ports to check on each device (default: top1000)
  --state PATH                   Saved scan (default: $HERDR_PLUGIN_STATE_DIR/last-scan.json)

Inside herdr: herdr plugin action invoke sonar.scan
Keys: ↑/↓ device, ←/→ port, s scan network, r rescan device, d depth, x stop scan,
      p ping port, o open in browser, q close.";

/// How often the spinner turns while a scan runs.
const SPIN: Duration = Duration::from_millis(100);

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

struct Args {
    print: bool,
    depth: Depth,
    state: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args {
        print: false,
        depth: Depth::default(),
        state: None,
    };
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "scan" => args.print = true,
            "--depth" => {
                let value = raw.next().unwrap_or_default();
                args.depth = Depth::parse(&value).ok_or_else(|| {
                    anyhow::anyhow!("--depth needs common, top1000 or all, got {value:?}")
                })?;
            }
            "--state" => {
                args.state = Some(
                    raw.next()
                        .map(PathBuf::from)
                        .ok_or_else(|| anyhow::anyhow!("--state needs a path"))?,
                )
            }
            "-h" | "--help" | "help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("sonar {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            other => anyhow::bail!("unknown argument {other:?}\n\n{HELP}"),
        }
    }
    Ok(Some(args))
}

fn state_path(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        std::env::var_os("HERDR_PLUGIN_STATE_DIR")
            .filter(|directory| !directory.is_empty())
            .map(|directory| PathBuf::from(directory).join("last-scan.json"))
    })
}

fn main() -> anyhow::Result<()> {
    let Some(args) = parse_args()? else {
        return Ok(());
    };
    let path = state_path(args.state);
    if args.print {
        return print_scan(args.depth, path);
    }
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "sonar needs an interactive terminal. Use sonar --help for usage."
    );
    run(args.depth, path)
}

/// `sonar scan`: one network scan, progress on stderr, results on stdout.
fn print_scan(depth: Depth, path: Option<PathBuf>) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    let saved = path
        .as_deref()
        .map(Saved::load)
        .transpose()?
        .unwrap_or_default();
    let mut app = App::new(saved, path, sender);
    app.set_depth(depth);
    app.tick(now());
    app.start(scan::Target::Network);
    loop {
        let update = updates.recv()?;
        match &update {
            Update::Found(found) => eprintln!("found {} devices, checking ports", found.len()),
            Update::Ports(address, scan) => {
                eprintln!("  {address}: {} open", scan.ports.len())
            }
            Update::Finished(address, Err(message)) => eprintln!("  {address}: {message}"),
            _ => {}
        }
        let done = matches!(update, Update::Done(_));
        app.tick(now());
        app.receive(update);
        if done {
            break;
        }
    }
    if let Some(error) = app.error() {
        anyhow::bail!("{error}");
    }
    print!("{}", app.report());
    Ok(())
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

fn run(depth: Depth, path: Option<PathBuf>) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    // An unreadable saved scan shouldn't keep the scanner from opening.
    let (saved, load_error) = match path.as_deref().map(Saved::load).transpose() {
        Ok(saved) => (saved.unwrap_or_default(), None),
        Err(error) => (
            Saved::default(),
            Some(format!("Couldn't load the last scan: {error:#}")),
        ),
    };
    let mut app = App::new(saved, path, sender);
    app.set_depth(depth);
    if let Some(error) = load_error {
        app.show_error(error);
    }
    app.tick(now());

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = leave();
        hook(info);
    }));
    let result = (|| -> anyhow::Result<()> {
        enter()?;
        let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
        let mut redraw = true;
        let mut last_spin = Instant::now();
        loop {
            while let Ok(update) = updates.try_recv() {
                app.receive(update);
                redraw = true;
            }
            if last_spin.elapsed() >= SPIN {
                last_spin = Instant::now();
                redraw |= app.tick(now());
            }
            if redraw {
                terminal.draw(|frame| app.draw(frame))?;
                redraw = false;
            }
            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            let quit = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Mouse(mouse)
                    if matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::ScrollUp
                            | MouseEventKind::ScrollDown
                    ) =>
                {
                    app.mouse(mouse)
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
    // herdr expects a pane to take its child processes with it.
    app.stop();
    leave()?;
    result
}
