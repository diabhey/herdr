mod app;
mod background;
mod model;
mod network;
mod nmap;
mod ports;
mod reach;
mod scan;
mod store;
mod theme;
mod workspace;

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
use store::Store;

const HELP: &str = "sonar: port scanner for the Wi-Fi you're on

  sonar                          Open the grid: devices down the side, ports across the top
  sonar scan                     Scan once and print the results as text
  sonar workspace --root DIR     Make DIR/<router name> for the network this Mac is
                                 on, link its saved scan in, and print the path

Scans started from the grid run in the background and keep going after it
closes. Open the grid again to watch one or press x to stop it.

Options:
  --depth common|top1000|all     Ports to check on each device (default: top1000)
  --state-dir DIR                Where scans are saved, one per network
                                 (default: $HERDR_PLUGIN_STATE_DIR)

Inside herdr: herdr plugin action invoke sonar.scan
Keys: ↑/↓ device, ←/→ port, s scan network, r rescan device, d depth, x stop scan,
      p ping port, o open in browser, n networks, t terminal beside the grid, q close.";

/// How often the spinner turns while a scan runs.
const SPIN: Duration = Duration::from_millis(100);

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

struct Args {
    print: bool,
    /// `sonar worker`: the background half of a scan the grid started.
    worker: bool,
    device: Option<std::net::Ipv4Addr>,
    /// `sonar workspace --root DIR`.
    workspace: bool,
    workspace_root: Option<PathBuf>,
    depth: Depth,
    state: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args {
        print: false,
        worker: false,
        device: None,
        workspace: false,
        workspace_root: None,
        depth: Depth::default(),
        state: None,
    };
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "scan" => args.print = true,
            "worker" => args.worker = true,
            "workspace" => args.workspace = true,
            "--root" => {
                args.workspace_root = Some(
                    raw.next()
                        .map(PathBuf::from)
                        .ok_or_else(|| anyhow::anyhow!("--root needs a directory"))?,
                )
            }
            "--device" => {
                let value = raw.next().unwrap_or_default();
                args.device = Some(value.parse().map_err(|_| {
                    anyhow::anyhow!("--device needs an IPv4 address, got {value:?}")
                })?);
            }
            "--depth" => {
                let value = raw.next().unwrap_or_default();
                args.depth = Depth::parse(&value).ok_or_else(|| {
                    anyhow::anyhow!("--depth needs common, top1000 or all, got {value:?}")
                })?;
            }
            "--state-dir" => {
                args.state = Some(
                    raw.next()
                        .map(PathBuf::from)
                        .ok_or_else(|| anyhow::anyhow!("--state-dir needs a directory"))?,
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

fn state_directory(explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        std::env::var_os("HERDR_PLUGIN_STATE_DIR")
            .filter(|directory| !directory.is_empty())
            .map(PathBuf::from)
    })
}

fn main() -> anyhow::Result<()> {
    let Some(args) = parse_args()? else {
        return Ok(());
    };
    let directory = state_directory(args.state);
    if args.worker {
        let directory =
            directory.ok_or_else(|| anyhow::anyhow!("sonar worker needs --state-dir"))?;
        let target = args
            .device
            .map_or(scan::Target::Network, scan::Target::Device);
        return background::work(args.depth, target, &background::Files::new(&directory));
    }
    if args.workspace {
        let root = args
            .workspace_root
            .ok_or_else(|| anyhow::anyhow!("sonar workspace needs --root DIR"))?;
        let store = directory.as_deref().map(Store::open);
        println!("{}", workspace::prepare(&root, store.as_ref())?.display());
        return Ok(());
    }
    if args.print {
        return print_scan(args.depth, directory);
    }
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "sonar needs an interactive terminal. Use sonar --help for usage."
    );
    run(args.depth, directory)
}

/// `sonar scan`: one network scan, progress on stderr, results on stdout.
fn print_scan(depth: Depth, directory: Option<PathBuf>) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    // The scan's network update loads that network's last scan.
    let store = directory.as_deref().map(Store::open);
    let mut app = App::new(Saved::default(), store, sender);
    app.set_depth(depth);
    app.tick(now());
    app.start(scan::Target::Network);
    loop {
        let update = updates.recv()?;
        match &update {
            Update::Seen(found) => eprintln!("found   {:<15}  {}", found.address, found.vendor),
            Update::Swept(present) => {
                eprintln!("sweep   done, {} devices on the network", present.len())
            }
            Update::Ports(address, scan) => {
                eprintln!("ports   {address:<15}  {} open", scan.ports.len())
            }
            Update::Finished(address, Ok(_)) => eprintln!("done    {address}"),
            Update::Finished(address, Err(message)) => {
                eprintln!("failed  {address:<15}  {message}")
            }
            _ => {}
        }
        let done = matches!(update, Update::Done { .. });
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

fn run(depth: Depth, directory: Option<PathBuf>) -> anyhow::Result<()> {
    let (sender, updates) = mpsc::channel();
    let store = directory.as_deref().map(Store::open);
    // Show the last scan of the network this Mac is on. Offline, show the
    // most recent scan of any network.
    let here = network::detect().ok();
    let saved = match (&store, &here) {
        (Some(store), Some(here)) => store.find(here).unwrap_or_else(|| Saved {
            network: Some(here.clone()),
            ..Saved::default()
        }),
        (Some(store), None) => store.latest().unwrap_or_default(),
        (None, here) => Saved {
            network: here.clone(),
            ..Saved::default()
        },
    };
    let mut app = App::new(saved, store, sender);
    app.set_depth(depth);
    app.set_here(here);
    // With somewhere to keep it, a scan runs in a worker that outlives the pane.
    if let Some(directory) = directory {
        app.run_in_background(background::Files::new(&directory));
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
            redraw |= app.poll();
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
    // herdr expects a pane to take its child processes with it. A background
    // scan isn't one: it runs in a session of its own and saves when done.
    app.stop_threads();
    leave()?;
    result
}
