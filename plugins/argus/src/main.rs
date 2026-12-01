mod docker;
mod form;
mod host;
mod navigation;
mod theme;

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
use form::{Form, FormAction};
use navigation::{Hits, Target};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Paragraph};
use std::io::{stdout, IsTerminal, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

type Tui = Terminal<CrosstermBackend<Stdout>>;
const HELP: &str = "Argus — Docker workspace for herdr.

  argus [docker]       Open the Docker workspace (lists + live network map)
  argus docker map     Same; the map is the default view

Inside herdr: herdr plugin action invoke argus.docker";

struct Workspace {
    docker: docker::App,
    form: Option<Form>,
    hits: Hits,
}

impl Workspace {
    fn new() -> Self {
        Self {
            docker: docker::App::new(),
            form: None,
            hits: Hits::default(),
        }
    }

    fn draw(&mut self, frame: &mut Frame) {
        self.hits.clear();
        frame.render_widget(
            Block::new().style(Style::new().fg(theme::WORK_FG).bg(theme::WORK_BG)),
            frame.area(),
        );
        let [header, _, body] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(frame.area());
        let chrome = Style::new().bg(theme::WORK_PANEL);
        frame.render_widget(Block::new().style(chrome), header);
        let [brand, ribbon] =
            Layout::horizontal([Constraint::Length(16), Constraint::Min(0)]).areas(header);
        frame.render_widget(
            Paragraph::new("  argus docker").style(docker::accent()),
            brand,
        );
        if ribbon.width > 15 {
            frame.render_widget(
                Paragraph::new(format!("{}  ", self.docker.context()))
                    .style(docker::muted())
                    .right_aligned(),
                ribbon,
            );
        }
        docker::draw(frame, &mut self.docker, body, &mut self.hits);
        if let Some(form) = &self.form {
            self.hits.clear();
            form.draw(
                frame,
                body,
                self.docker.context(),
                self.docker.is_busy(),
                &mut self.hits,
            );
        }
    }

    fn handle(&mut self, term: &mut Tui, key: KeyEvent) -> anyhow::Result<bool> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(true);
        }
        let editing = self.form.is_some() || self.docker.is_editing();
        if let Some(form) = &mut self.form {
            match form.handle(key) {
                Some(FormAction::Close) => self.form = None,
                Some(FormAction::Run(operation)) if !self.docker.is_busy() => {
                    self.form = None;
                    self.docker.run(operation);
                }
                _ => {}
            }
        } else if key.code == KeyCode::Char('q') && !editing {
            return Ok(true);
        } else if let Some(kind) = self.docker.form_for_key(key.code) {
            self.form = Some(Form::new(kind));
        } else if let Some(mut shell) = self.docker.handle(key) {
            let result = suspend(term, || shell.status())?;
            self.docker.set_shell_result(result);
        }
        Ok(false)
    }

    fn mouse(&mut self, term: &mut Tui, mouse: MouseEvent) -> anyhow::Result<bool> {
        let target = self.hits.at(mouse.column, mouse.row);
        let key = match (mouse.kind, target) {
            (MouseEventKind::Down(MouseButton::Left), Some(target)) => match target {
                Target::Category(resource) => {
                    self.docker.open_category(resource);
                    None
                }
                Target::Item(resource, id, name) => {
                    self.docker.click_item(resource, &id, &name);
                    None
                }
                Target::View(view) => {
                    self.docker.choose_view(view);
                    None
                }
                Target::Action(index) => {
                    self.docker.select_action(index);
                    Some(KeyCode::Enter)
                }
                Target::Field(index) => {
                    if let Some(form) = &mut self.form {
                        form.select_field(index);
                    }
                    None
                }
                Target::Key(code) => Some(code),
                Target::Content => None,
            },
            (kind @ (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown), Some(target)) => {
                let delta = if kind == MouseEventKind::ScrollUp {
                    -1
                } else {
                    1
                };
                match target {
                    Target::Category(resource) | Target::Item(resource, ..) => {
                        self.docker.wheel(Some(resource), delta)
                    }
                    Target::Content => self.docker.wheel(None, delta * 3),
                    _ => {}
                }
                None
            }
            _ => None,
        };
        if let Some(code) = key {
            return self.handle(term, KeyEvent::new(code, KeyModifiers::NONE));
        }
        Ok(false)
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

fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap_or("")).collect();
    match args.as_slice() {
        [] | ["docker"] | ["docker", "map"] => {}
        ["--help" | "-h" | "help"] | ["docker", "--help" | "-h"] => {
            println!("{HELP}");
            return Ok(());
        }
        ["--version" | "-V"] => {
            println!("argus {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => anyhow::bail!("{HELP}"),
    }
    anyhow::ensure!(
        stdout().is_terminal() && std::io::stdin().is_terminal(),
        "Argus needs an interactive terminal. Use argus --help for usage."
    );
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = leave();
        hook(info);
    }));
    let result = (|| {
        enter()?;
        let mut term = Terminal::new(CrosstermBackend::new(stdout()))?;
        let mut workspace = Workspace::new();
        let mut redraw = true;
        loop {
            redraw |= workspace.docker.tick(true);
            if redraw {
                term.draw(|frame| workspace.draw(frame))?;
                redraw = false;
            }
            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if workspace.handle(&mut term, key)? {
                        break;
                    }
                    redraw = true;
                }
                Event::Mouse(mouse)
                    if matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::ScrollUp
                            | MouseEventKind::ScrollDown
                    ) =>
                {
                    if workspace.mouse(&mut term, mouse)? {
                        break;
                    }
                    redraw = true;
                }
                Event::Resize(..) => redraw = true,
                _ => {}
            }
        }
        Ok(())
    })();
    leave()?;
    result
}
