mod custom;
mod diagram;
mod engine;
mod logs;
mod menus;
mod netmap;
mod resources;
mod stats;
mod view;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
pub(crate) use engine::Engine;
use logs::LogView;
use menus::Choice;
use netmap::{Collector, Snapshot};
use ratatui::widgets::ListState;
pub(crate) use resources::Resource;
use resources::{Item, Kind};
use stats::{Sample, Stats};
use std::collections::HashMap;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use view::draw;
pub(crate) use view::{accent, muted, panel_block};

enum Step {
    Docker(Vec<String>),
    /// A custom command, run by `sh -c` against the same Docker context.
    Shell(String),
}

const CONFIRM_GUARD: Duration = Duration::from_millis(400);
/// How often the containers and their load are read while another screen shows.
const WATCH_BEAT: Duration = Duration::from_secs(6);

pub struct Operation {
    label: String,
    steps: Vec<Step>,
    /// Confirming hands the terminal to this shell step instead of running it
    /// in the background.
    attach: bool,
}

impl Operation {
    pub fn new(label: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            label: label.into(),
            steps: vec![Step::Docker(args)],
            attach: false,
        }
    }

    /// Several docker commands in order. Later ones still run when one fails.
    pub fn batch(label: impl Into<String>, steps: Vec<Vec<String>>) -> Self {
        Self {
            label: label.into(),
            steps: steps.into_iter().map(Step::Docker).collect(),
            attach: false,
        }
    }

    fn shell(label: impl Into<String>, script: String, attach: bool) -> Self {
        Self {
            label: label.into(),
            steps: vec![Step::Shell(script)],
            attach,
        }
    }

    /// What the confirm dialog shows: the label, then the commands.
    fn describe(&self) -> String {
        let commands: Vec<String> = self
            .steps
            .iter()
            .map(|step| match step {
                Step::Docker(args) => {
                    let args: Vec<&str> = args.iter().map(|arg| short_id(arg)).collect();
                    format!("docker {}", args.join(" "))
                }
                Step::Shell(script) => script.clone(),
            })
            .collect();
        format!("{}\n\n{}", self.label, commands.join("\n"))
    }

    fn perform(&self, engine: &Engine) -> Result<String> {
        let mut output = String::new();
        let mut errors = Vec::new();
        for step in &self.steps {
            let result = match step {
                Step::Docker(args) => engine.perform(args),
                Step::Shell(script) => engine.shell(script),
            };
            match result {
                Ok(text) => output.push_str(&text),
                Err(error) => errors.push(error.to_string()),
            }
        }
        if errors.is_empty() {
            Ok(output)
        } else {
            Err(anyhow::anyhow!(errors.join("\n")))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    Overview,
    Logs,
    Stats,
    Top,
    Env,
    Inspect,
}

impl Detail {
    fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Logs => "Live logs",
            Self::Stats => "Live stats",
            Self::Top => "Processes",
            Self::Env => "Environment",
            Self::Inspect => "Config",
        }
    }
}

#[derive(Clone, Debug)]
enum MapScope {
    All,
    /// A container, or every replica of a service, with a display name.
    Containers(Vec<String>, String),
    Network(String),
    Project(String),
}

impl MapScope {
    fn name(&self) -> &str {
        match self {
            Self::All => "All containers",
            Self::Containers(_, name) | Self::Network(name) | Self::Project(name) => name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemAction {
    Shell,
    Start,
    Up,
    Rebuild,
    Recreate,
    Pull,
    Restart,
    Pause,
    Unpause,
    Stop,
    Kill,
    Remove,
    Down,
    DownVolumes,
    /// Index into the loaded custom commands.
    Custom(usize),
}

impl ItemAction {
    fn label(self) -> &'static str {
        match self {
            Self::Shell => "Open shell",
            Self::Start => "Start",
            Self::Up => "Up",
            Self::Rebuild => "Rebuild and up",
            Self::Recreate => "Force recreate",
            Self::Pull => "Pull",
            Self::Restart => "Restart",
            Self::Pause => "Pause",
            Self::Unpause => "Unpause",
            Self::Stop => "Stop",
            Self::Kill => "Kill",
            Self::Remove => "Remove",
            Self::Down => "Down, remove containers",
            Self::DownVolumes => "Down, remove containers and volumes",
            Self::Custom(_) => "",
        }
    }

    /// Key that runs the action straight from the Actions menu.
    fn key(self) -> Option<char> {
        Some(match self {
            Self::Shell => 'e',
            Self::Start => 's',
            Self::Up => 'u',
            Self::Rebuild => 'b',
            Self::Recreate => 'c',
            Self::Pull => 'P',
            Self::Restart => 'r',
            Self::Pause => 'p',
            Self::Unpause => 'U',
            Self::Stop => 'x',
            Self::Kill => 'k',
            Self::Remove => 'd',
            Self::Down => 'D',
            Self::DownVolumes => 'V',
            Self::Custom(_) => return None,
        })
    }

    /// Asks first: anything that stops, replaces or deletes something.
    fn confirm(self) -> bool {
        !matches!(
            self,
            Self::Shell | Self::Start | Self::Pull | Self::Pause | Self::Unpause | Self::Custom(_)
        )
    }
}

enum Modal {
    None,
    Actions {
        items: Vec<ItemAction>,
        /// Menu key per item. A custom key that clashes with another item, or
        /// with q, is dropped rather than shadowed.
        keys: Vec<Option<char>>,
        selected: usize,
        target: Box<Item>,
    },
    Confirm(Operation),
    /// Prune or bulk actions.
    Menu {
        title: &'static str,
        choices: Vec<Choice>,
        selected: usize,
    },
    Help,
}

enum Message {
    List(Resource, Result<Vec<Item>>),
    Detail(u64, Result<String>),
    Operation(String, bool, Result<String>),
    Stats(Result<Vec<(String, Sample)>>),
    DiskUsage(Result<HashMap<String, String>>),
}

type MapThread = (Sender<()>, Receiver<Result<Snapshot>>, JoinHandle<()>);

#[derive(Default)]
struct Inventory {
    items: Vec<Item>,
    error: Option<String>,
    ready: bool,
    loading: bool,
    offset: usize,
}

/// The host and the outside world, as cable ends next to container ids.
pub const HOST_END: &str = netmap::HOST;
pub const EXTERNAL_END: &str = netmap::EXTERNAL;

/// One connection on the live map: `from` opened it to `to` (container ids,
/// or the host or outside world).
#[derive(Clone, Debug, PartialEq)]
pub struct Cable {
    pub from: String,
    pub to: String,
    /// What `to` listens on: `:5432`, or `sock` for a unix socket.
    pub port: String,
    /// Bytes a second, when the map can count them.
    pub rate: u64,
    /// Connections are open now.
    pub open: bool,
    /// Traffic moved in the last few seconds.
    pub busy: bool,
}

fn cable_of(link: &netmap::Link) -> Cable {
    Cable {
        from: link.key.from.clone(),
        to: link.key.to.clone(),
        port: match &link.key.target {
            netmap::Endpoint::Tcp(port) => format!(":{port}"),
            netmap::Endpoint::Unix(_) => "sock".into(),
        },
        rate: link.rate,
        open: link.open(),
        busy: link.rate > 0
            || link
                .activity
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3)),
    }
}

/// A container as the server room draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Rack {
    pub id: String,
    pub name: String,
    pub project: String,
    /// Docker's state: running, exited, paused, restarting, created, dead.
    pub state: String,
    /// Percent of one CPU, once stats have come in.
    pub cpu: Option<f64>,
}

pub struct App {
    engine: Engine,
    resource: Resource,
    inventories: [Inventory; 5],
    category_focus: bool,
    list: ListState,
    next_list: Instant,
    detail: Detail,
    detail_version: u64,
    detail_loading: bool,
    detail_output: Option<Result<String>>,
    next_detail: Instant,
    scroll: u16,
    max_scroll: u16,
    filter: String,
    filtering: bool,
    map_scope: Option<MapScope>,
    map_details: bool,
    map_x: u16,
    map_max_x: u16,
    map: Option<Snapshot>,
    map_error: Option<String>,
    map_worker: Option<MapThread>,
    map_loading: bool,
    next_map: Instant,
    frame: Instant,
    modal: Modal,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    busy: Option<String>,
    operation_worker: Option<JoinHandle<()>>,
    notice: String,
    /// The live map's diagram: the office's server room.
    room: crate::office::server_room::ServerRoom,
    /// Container to select once the container list arrives (from the board).
    pending_focus: Option<String>,
    /// When the confirm dialog opened. Enter is ignored for a moment after,
    /// so the Enter that opened it, held down, can't also accept it.
    confirm_opened: Instant,
    stats: Stats,
    stats_loading: bool,
    next_stats: Instant,
    logs: LogView,
    disk_usage: Option<Result<HashMap<String, String>>>,
    custom: Vec<custom::Custom>,
}

impl App {
    pub fn new() -> Self {
        let now = Instant::now();
        let (tx, rx) = mpsc::channel();
        Self {
            engine: Engine::new(),
            resource: Resource::default(),
            inventories: Default::default(),
            category_focus: true,
            list: ListState::default(),
            next_list: now,
            detail: Detail::Overview,
            detail_version: 0,
            detail_loading: false,
            detail_output: None,
            next_detail: now,
            scroll: 0,
            max_scroll: 0,
            filter: String::new(),
            filtering: false,
            map_scope: Some(MapScope::All),
            map_details: false,
            map_x: 0,
            map_max_x: 0,
            map: None,
            map_worker: None,
            map_error: None,
            map_loading: false,
            next_map: now,
            frame: now,
            modal: Modal::None,
            tx,
            rx,
            busy: None,
            operation_worker: None,
            notice: String::new(),
            pending_focus: None,
            room: Default::default(),
            confirm_opened: now,
            stats: Stats::default(),
            stats_loading: false,
            next_stats: now,
            logs: LogView::default(),
            disk_usage: None,
            custom: Vec::new(),
        }
    }

    pub fn context(&self) -> &str {
        self.engine.label()
    }

    pub fn status(&self) -> &str {
        self.busy.as_deref().unwrap_or(&self.notice)
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn form_for_key(&self, key: KeyCode) -> Option<crate::form::FormKind> {
        use crate::form::FormKind;
        if self.is_editing() || self.is_busy() {
            return None;
        }
        match (self.resource, key) {
            (Resource::Containers, KeyCode::Char('n')) => Some(FormKind::Container),
            (Resource::Compose, KeyCode::Char('n')) => Some(FormKind::Compose),
            (Resource::Images, KeyCode::Char('p')) => Some(FormKind::Pull),
            (Resource::Volumes, KeyCode::Char('n')) => Some(FormKind::Volume),
            (Resource::Networks, KeyCode::Char('n')) => Some(FormKind::Network),
            _ => None,
        }
    }

    fn apply_focus(&mut self) {
        let Some(id) = self.pending_focus.as_deref() else {
            return;
        };
        if self.resource != Resource::Containers {
            self.pending_focus = None;
            return;
        }
        let Some(index) = self.visible_items().position(|item| item.id == id) else {
            return;
        };
        self.pending_focus = None;
        self.category_focus = false;
        self.map_scope = None;
        self.list.select(Some(index));
        self.detail = Detail::Logs;
        self.reset_detail();
    }

    /// Nothing left for Esc to close: no modal, filter, map or open list.
    pub fn at_top(&self) -> bool {
        !self.is_editing() && self.map_scope.is_none() && self.category_focus
    }

    fn ask(&mut self, operation: Operation) {
        self.confirm_opened = Instant::now();
        self.modal = Modal::Confirm(operation);
    }

    pub fn is_editing(&self) -> bool {
        self.filtering || self.logs.searching || !matches!(self.modal, Modal::None)
    }

    pub fn run(&mut self, operation: Operation) {
        if self.is_busy() {
            return;
        }
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        self.busy = Some(format!("{}…", operation.label));
        self.notice.clear();
        let show_output = operation
            .steps
            .iter()
            .any(|step| matches!(step, Step::Shell(_)));
        self.operation_worker = Some(thread::spawn(move || {
            let result = operation.perform(&engine);
            let _ = tx.send(Message::Operation(operation.label, show_output, result));
        }));
    }

    /// Every container as a rack, with its load when stats have come in.
    /// This is what the office's basement shows from every screen.
    pub fn racks(&self) -> Vec<Rack> {
        self.inventories[Resource::Containers as usize]
            .items
            .iter()
            .map(|item| Rack {
                id: item.id.clone(),
                name: item.name.clone(),
                project: item.project.clone(),
                state: item.state.clone(),
                cpu: self
                    .stats
                    .latest([item.id.as_str()])
                    .map(|sample| sample.cpu),
            })
            .collect()
    }

    /// Why the containers can't be listed, when they can't. An engine that
    /// doesn't answer is not the same as an engine with nothing running.
    pub fn trouble(&self) -> Option<&str> {
        self.inventories[Resource::Containers as usize]
            .error
            .as_deref()
            .map(|error| error.lines().next().unwrap_or(error))
    }

    pub fn tick(&mut self, visible: bool) -> bool {
        let now = Instant::now();
        let mut changed = false;
        // Off screen the server room is still watched, at a slower beat.
        let beat = if visible {
            Duration::from_secs(2)
        } else {
            WATCH_BEAT
        };
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Message::List(resource, result) => {
                    let old = self.identity();
                    let inventory = &mut self.inventories[resource as usize];
                    inventory.loading = false;
                    inventory.ready = true;
                    match result {
                        Ok(items) => {
                            inventory.items = items;
                            inventory.error = None;
                            changed = true;
                            if resource != self.resource {
                                continue;
                            }
                            let restored = old.as_ref().and_then(|(id, name)| {
                                self.visible_items()
                                    .position(|item| &item.id == id && &item.name == name)
                            });
                            let count = self.visible_items().count();
                            self.list.select(if count == 0 {
                                None
                            } else {
                                Some(restored.unwrap_or_else(|| {
                                    self.list.selected().unwrap_or(0).min(count - 1)
                                }))
                            });
                            if self.identity() != old {
                                self.reset_detail();
                            }
                            self.apply_focus();
                        }
                        Err(error) => {
                            inventory.error = Some(error.to_string());
                            if resource == self.resource {
                                self.detail_output = None;
                            }
                        }
                    }
                }
                Message::Detail(version, output) => {
                    self.detail_loading = false;
                    if version == self.detail_version {
                        self.detail_output = Some(output);
                        self.next_detail = now + Duration::from_secs(2);
                    }
                }
                Message::Operation(label, show_output, result) => {
                    if let Some(worker) = self.operation_worker.take() {
                        let _ = worker.join();
                    }
                    self.busy = None;
                    self.notice = match result {
                        Ok(output) if show_output && !output.trim().is_empty() => {
                            let lines: Vec<&str> = output.trim_end().lines().collect();
                            let tail = lines[lines.len().saturating_sub(3)..].join("\n");
                            format!("{label} complete\n{tail}")
                        }
                        Ok(_) => format!("{label} complete"),
                        Err(error) => format!("{label} failed\n{error}"),
                    };
                    self.next_list = now;
                    self.next_detail = now;
                    self.next_map = now;
                }
                Message::Stats(result) => {
                    self.stats_loading = false;
                    self.next_stats = now + beat;
                    if let Ok(samples) = result {
                        self.stats.record(samples, now);
                    }
                }
                Message::DiskUsage(result) => self.disk_usage = Some(result),
            }
            changed = true;
        }

        if let Some((_, rx, _)) = &self.map_worker
            && let Ok(result) = rx.try_recv()
        {
            self.map_loading = false;
            self.next_map = now + Duration::from_secs(1);
            match result {
                Ok(snapshot) => {
                    self.map = Some(snapshot);
                    self.map_error = None;
                }
                Err(error) => self.map_error = Some(error.to_string()),
            }
            changed = true;
        }

        if !visible {
            // The office's basement needs the containers and their load.
            if !self.stats_loading && self.next_stats <= now {
                self.stats_loading = true;
                let engine = self.engine.clone();
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let _ = tx.send(Message::Stats(stats::poll(&engine)));
                });
            }
            if self.next_list <= now && !self.inventories[Resource::Containers as usize].loading {
                self.next_list = now + WATCH_BEAT;
                self.request_list(Resource::Containers);
            }
            return changed;
        }
        if !self.stats_loading && self.next_stats <= now {
            self.stats_loading = true;
            let engine = self.engine.clone();
            let tx = self.tx.clone();
            thread::spawn(move || {
                let _ = tx.send(Message::Stats(stats::poll(&engine)));
            });
        }
        if self.next_list <= now {
            self.next_list = now + Duration::from_secs(3);
            for resource in Resource::ALL {
                if !self.inventories[resource as usize].loading {
                    self.request_list(resource);
                }
            }
        }
        if self.map_scope.is_some() {
            if !self.map_loading && self.next_map <= now {
                self.request_map();
            }
            if now.duration_since(self.frame) >= Duration::from_millis(250) {
                self.frame = now;
                changed = true;
            }
        } else if !self.detail_loading && self.next_detail <= now {
            self.request_detail();
        }
        changed
    }

    fn request_list(&mut self, resource: Resource) {
        self.inventories[resource as usize].loading = true;
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Message::List(resource, resources::list(&engine, resource)));
        });
    }

    fn request_detail(&mut self) {
        // Stats draw from the background poller, not a detail request.
        if matches!(self.detail, Detail::Overview | Detail::Stats)
            || self.inventory().error.is_some()
        {
            return;
        }
        let frozen = matches!(self.detail, Detail::Inspect | Detail::Env)
            || (self.detail == Detail::Logs && !self.logs.follow);
        if frozen && matches!(self.detail_output, Some(Ok(_))) {
            return;
        }
        let Some(item) = self.selected().cloned() else {
            return;
        };
        self.detail_loading = true;
        let detail = self.detail;
        let version = self.detail_version;
        let log_args = self.logs.args();
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let output = detail_output(&engine, &item, detail, &log_args);
            let _ = tx.send(Message::Detail(version, output));
        });
    }

    fn request_map(&mut self) {
        let (tx, _, _) = self.map_worker.get_or_insert_with(|| {
            let (work_tx, work_rx) = mpsc::channel();
            let (result_tx, result_rx) = mpsc::channel();
            let mut collector = Collector::new(self.engine.clone());
            let thread = thread::spawn(move || {
                while work_rx.recv().is_ok() {
                    if result_tx.send(collector.sample()).is_err() {
                        break;
                    }
                }
            });
            (work_tx, result_rx, thread)
        });
        self.map_loading = tx.send(()).is_ok();
    }

    fn inventory(&self) -> &Inventory {
        &self.inventories[self.resource as usize]
    }

    fn identity(&self) -> Option<(String, String)> {
        self.selected()
            .map(|item| (item.id.clone(), item.name.clone()))
    }

    fn visible_items(&self) -> impl Iterator<Item = &Item> {
        let needle = self.filter.to_lowercase();
        self.inventory().items.iter().filter(move |item| {
            needle.is_empty()
                || [&item.name, &item.summary, &item.project]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&needle))
        })
    }

    fn selected(&self) -> Option<&Item> {
        self.visible_items().nth(self.list.selected()?)
    }

    fn reset_detail(&mut self) {
        self.detail_version += 1;
        self.detail_output = None;
        self.next_detail = Instant::now();
        self.scroll = if self.detail == Detail::Logs {
            u16::MAX
        } else {
            0
        };
    }

    fn open_map(&mut self, scope: MapScope) {
        self.map_scope = Some(scope);
        self.category_focus = false;
        self.map_details = false;
        self.map_x = 0;
        self.next_map = Instant::now();
        self.scroll = 0;
    }

    pub fn set_shell_result(&mut self, result: std::io::Result<std::process::ExitStatus>) {
        self.notice = match result {
            Ok(status) if status.success() => String::new(),
            Ok(status) => format!("Container shell exited with {status}"),
            Err(error) => format!("Could not open container shell. {error}"),
        };
        self.next_list = Instant::now();
    }

    pub fn handle(&mut self, key: KeyEvent) -> Option<Command> {
        if self.logs.searching {
            match key.code {
                KeyCode::Enter => self.logs.searching = false,
                KeyCode::Esc => {
                    self.logs.searching = false;
                    self.logs.search.clear();
                }
                KeyCode::Backspace => {
                    self.logs.search.pop();
                }
                KeyCode::Char(c)
                    if key.modifiers.is_empty()
                        || key
                            .modifiers
                            .contains(crossterm::event::KeyModifiers::SHIFT) =>
                {
                    self.logs.search.push(c)
                }
                _ => return None,
            }
            self.scroll = u16::MAX;
            return None;
        }
        if self.filtering {
            match key.code {
                KeyCode::Enter => self.filtering = false,
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c)
                    if key.modifiers.is_empty()
                        || key
                            .modifiers
                            .contains(crossterm::event::KeyModifiers::SHIFT) =>
                {
                    self.filter.push(c)
                }
                _ => return None,
            }
            let first = self.visible_items().next().map(|_| 0);
            self.list.select(first);
            self.reset_detail();
            return None;
        }

        match &mut self.modal {
            Modal::Confirm(_) => {
                // A held Enter that opened this dialog must not also accept
                // it. Terminals without key-event reporting send repeats as
                // plain presses, so time is the only reliable signal.
                let fresh = self.confirm_opened.elapsed() < CONFIRM_GUARD;
                if key.kind == KeyEventKind::Repeat || (fresh && key.code == KeyCode::Enter) {
                    return None;
                }
                if matches!(key.code, KeyCode::Enter | KeyCode::Char('y')) {
                    if let Modal::Confirm(operation) =
                        std::mem::replace(&mut self.modal, Modal::None)
                    {
                        if operation.attach
                            && let Some(Step::Shell(script)) = operation.steps.first()
                        {
                            return Some(self.engine.shell_command(script));
                        }
                        self.run(operation);
                    }
                } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n' | 'q')) {
                    self.modal = Modal::None;
                }
                return None;
            }
            Modal::Actions {
                items,
                keys,
                selected,
                target,
            } => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    self.modal = Modal::None;
                    return None;
                }
                let chosen = match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        None
                    }
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(items.len() - 1);
                        None
                    }
                    KeyCode::Enter => Some(items[*selected]),
                    KeyCode::Char(c) => keys
                        .iter()
                        .position(|key| *key == Some(c))
                        .map(|index| items[index]),
                    _ => None,
                };
                if let Some(action) = chosen {
                    let target = (**target).clone();
                    self.modal = Modal::None;
                    return self.act(action, Some(target));
                }
                return None;
            }
            Modal::Menu {
                choices, selected, ..
            } => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    self.modal = Modal::None;
                    return None;
                }
                let chosen = match key.code {
                    KeyCode::Up => {
                        *selected = selected.saturating_sub(1);
                        None
                    }
                    KeyCode::Down => {
                        *selected = (*selected + 1).min(choices.len().saturating_sub(1));
                        None
                    }
                    KeyCode::Enter => Some(*selected),
                    KeyCode::Char(c) => choices.iter().position(|choice| choice.key == c),
                    _ => None,
                };
                if let Some(index) = chosen
                    && let Modal::Menu { mut choices, .. } =
                        std::mem::replace(&mut self.modal, Modal::None)
                    && index < choices.len()
                {
                    self.ask(choices.swap_remove(index).operation);
                }
                return None;
            }
            Modal::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('q' | '?') | KeyCode::Enter
                ) {
                    self.modal = Modal::None;
                }
                return None;
            }
            Modal::None => {}
        }

        if self.category_focus {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.change_resource(-1);
                    return None;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.change_resource(1);
                    return None;
                }
                KeyCode::Enter => {
                    self.open_category(self.resource);
                    self.category_focus = false;
                    return None;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Char('X') => {
                self.open_prune();
                return None;
            }
            KeyCode::Char('b') => {
                self.open_bulk();
                return None;
            }
            _ => {}
        }

        if self.map_scope.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('m') => {
                    self.map_scope = None;
                    self.reset_detail();
                }
                KeyCode::Char('a') => self.open_map(MapScope::All),
                KeyCode::Char('v') => {
                    self.map_details = !self.map_details;
                    self.scroll = 0;
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    self.map_x = self.map_x.min(self.map_max_x).saturating_sub(8)
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    self.map_x = self.map_x.saturating_add(8).min(self.map_max_x)
                }
                KeyCode::Char('r') => self.next_map = Instant::now(),
                KeyCode::Enter | KeyCode::Char('o') => self.show_actions(),
                KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
                KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
                KeyCode::PageUp => self.scroll_by(-12),
                KeyCode::PageDown => self.scroll_by(12),
                KeyCode::Home => self.scroll = 0,
                KeyCode::End => self.scroll = self.max_scroll,
                KeyCode::Char('?') => self.modal = Modal::Help,
                _ => {}
            }
            return None;
        }

        if self.detail == Detail::Logs && !self.category_focus {
            let handled = match key.code {
                KeyCode::Char('f') => {
                    self.logs.follow = !self.logs.follow;
                    self.next_detail = Instant::now();
                    if self.logs.follow {
                        self.scroll = u16::MAX;
                    }
                    true
                }
                KeyCode::Char('T') => {
                    self.logs.timestamps = !self.logs.timestamps;
                    self.reset_detail();
                    true
                }
                KeyCode::Char('w') => {
                    self.logs.wrap = !self.logs.wrap;
                    true
                }
                KeyCode::Char(c @ ('+' | '=' | '-')) => {
                    self.logs.widen(if c == '-' { -1 } else { 1 });
                    self.reset_detail();
                    true
                }
                KeyCode::Char('F') => {
                    self.logs.searching = true;
                    true
                }
                KeyCode::Esc if !self.logs.search.is_empty() => {
                    self.logs.search.clear();
                    true
                }
                KeyCode::Char('S') => {
                    self.save_logs();
                    true
                }
                _ => false,
            };
            if handled {
                return None;
            }
        }

        match key.code {
            KeyCode::Left | KeyCode::Char('h' | '[') => self.change_resource(-1),
            KeyCode::Right | KeyCode::Char('l' | ']') => self.change_resource(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageDown => self.scroll_by(10),
            KeyCode::PageUp => self.scroll_by(-10),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = u16::MAX,
            KeyCode::Char('/') => {
                self.category_focus = false;
                self.filtering = true;
            }
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                let first = self.visible_items().next().map(|_| 0);
                self.list.select(first);
                self.reset_detail();
            }
            KeyCode::Enter | KeyCode::Char('o') => self.show_actions(),
            KeyCode::Char('m') => self.open_map(MapScope::All),
            KeyCode::Char('M') => {
                if let Some(scope) = self.selection_scope() {
                    self.open_map(scope);
                }
            }
            KeyCode::Char('g')
                if matches!(self.resource, Resource::Containers | Resource::Compose) =>
            {
                self.set_detail(Detail::Logs)
            }
            KeyCode::Char('s')
                if matches!(self.resource, Resource::Containers | Resource::Compose) =>
            {
                self.set_detail(Detail::Stats)
            }
            KeyCode::Char('t')
                if matches!(self.resource, Resource::Containers | Resource::Compose) =>
            {
                self.set_detail(Detail::Top)
            }
            KeyCode::Char('E') if self.resource == Resource::Containers => {
                self.set_detail(Detail::Env)
            }
            KeyCode::Char('i') => self.set_detail(Detail::Inspect),
            KeyCode::Char('e')
                if matches!(self.resource, Resource::Containers | Resource::Compose) =>
            {
                return self.act(ItemAction::Shell, None);
            }
            KeyCode::Char('r') => {
                self.next_list = Instant::now();
                self.reset_detail();
            }
            KeyCode::Esc => {
                self.category_focus = true;
                self.notice.clear();
                self.set_detail(Detail::Overview);
            }
            KeyCode::Char('?') => self.modal = Modal::Help,
            _ => {}
        }
        None
    }

    fn change_resource(&mut self, delta: isize) {
        self.open_category(self.resource.change(delta));
    }

    pub fn open_category(&mut self, resource: Resource) {
        self.map_scope = None;
        self.category_focus = true;
        self.filtering = false;
        self.reset_inventory(resource);
    }

    /// The map scope for the current selection, when its resource type has one.
    fn selection_scope(&self) -> Option<MapScope> {
        let item = self.selected()?;
        match self.resource {
            Resource::Containers => Some(MapScope::Containers(
                vec![item.id.clone()],
                item.name.clone(),
            )),
            Resource::Networks => Some(MapScope::Network(item.name.clone())),
            // A service maps as its own containers, a project as all of its.
            Resource::Compose if item.kind == Kind::Service => Some(MapScope::Containers(
                item.containers.iter().map(|(id, _)| id.clone()).collect(),
                format!("{}/{}", item.project, item.name),
            )),
            Resource::Compose => Some(MapScope::Project(item.project.clone())),
            Resource::Images | Resource::Volumes => None,
        }
    }

    /// The container selected in the list, when the list shows containers.
    pub fn selected_container(&self) -> Option<&str> {
        (self.resource == Resource::Containers)
            .then(|| self.selected())
            .flatten()
            .map(|item| item.id.as_str())
    }

    /// A click on a rack in the server room selects its container. Returns
    /// whether the click landed on one.
    pub fn room_click(&mut self, column: u16, row: u16) -> bool {
        if self.map_scope.is_none() || self.map_details {
            return false;
        }
        match self.room.click(column, row) {
            Some((id, name)) => {
                // Selecting it would narrow the map to it; the room stays whole.
                let (scope, details, pan) = (self.map_scope.clone(), self.map_details, self.map_x);
                self.focus_container(&id, &name);
                (self.map_scope, self.map_details, self.map_x) = (scope, details, pan);
                true
            }
            None => false,
        }
    }

    /// Select a container from the server room.
    pub fn focus_container(&mut self, id: &str, name: &str) {
        self.click_item(Resource::Containers, id, name);
    }

    pub fn click_item(&mut self, resource: Resource, id: &str, name: &str) {
        let on_map = self.map_scope.is_some();
        if self.resource != resource {
            self.open_category(resource);
        }
        let index = self
            .visible_items()
            .position(|item| item.id == id && item.name == name);
        if let Some(index) = index {
            self.category_focus = false;
            self.filtering = false;
            self.map_scope = None;
            self.list.select(Some(index));
            self.reset_detail();
            // Stay on the map, focused on what was clicked, when it can be mapped.
            if on_map && let Some(scope) = self.selection_scope() {
                let (details, pan) = (self.map_details, self.map_x);
                self.open_map(scope);
                (self.map_details, self.map_x) = (details, pan);
            }
        }
    }

    pub fn choose_view(&mut self, view: char) {
        self.filtering = false;
        self.category_focus = false;
        if view == 'm' {
            let scope = self.selection_scope().unwrap_or(MapScope::All);
            self.open_map(scope);
            return;
        }
        self.map_scope = None;
        self.detail = match view {
            'g' => Detail::Logs,
            's' => Detail::Stats,
            't' => Detail::Top,
            'i' => Detail::Inspect,
            'E' => Detail::Env,
            _ => Detail::Overview,
        };
        self.reset_detail();
    }

    pub fn select_action(&mut self, index: usize) {
        match &mut self.modal {
            Modal::Actions {
                items, selected, ..
            } if index < items.len() => *selected = index,
            Modal::Menu {
                choices, selected, ..
            } if index < choices.len() => *selected = index,
            _ => {}
        }
    }

    fn open_prune(&mut self) {
        if self.is_busy() || self.inventory().error.is_some() {
            return;
        }
        self.disk_usage = None;
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Message::DiskUsage(menus::disk_usage(&engine)));
        });
        self.modal = Modal::Menu {
            title: "Prune",
            choices: menus::prune(),
            selected: 0,
        };
    }

    fn open_bulk(&mut self) {
        if self.is_busy() || self.inventory().error.is_some() {
            return;
        }
        let items: Vec<&Item> = self.visible_items().collect();
        let choices = menus::bulk(self.resource, &items, !self.filter.is_empty());
        if choices.is_empty() {
            self.notice = format!("Nothing listed to act on in {}", self.resource.label());
            return;
        }
        self.modal = Modal::Menu {
            title: "Bulk actions",
            choices,
            selected: 0,
        };
    }

    fn save_logs(&mut self) {
        let Some(Ok(output)) = &self.detail_output else {
            self.notice = "No logs loaded to save".into();
            return;
        };
        let lines = self.logs.filter(output);
        let name = self
            .selected()
            .map(|item| item.id.clone())
            .unwrap_or_default();
        let name = name.replace('/', "-");
        let mut text = lines.join("\n");
        text.push('\n');
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        self.notice = match logs::save(&logs::save_dir(), &name, &text, now) {
            Ok(path) => format!("Saved {} lines to {}", lines.len(), path.display()),
            Err(error) => format!("Saving logs failed\n{error:#}"),
        };
    }

    pub fn wheel(&mut self, resource: Option<Resource>, delta: i16) {
        if self.is_editing() {
            return;
        }
        if let Some(resource) = resource {
            let category = &mut self.inventories[resource as usize];
            category.offset = category
                .offset
                .saturating_add_signed(delta as isize)
                .min(category.items.len().saturating_sub(1));
            if resource == self.resource {
                self.move_selection(delta as isize);
            }
        } else if self.map_scope.is_some() && !self.map_details {
            // The live map's server room scrolls on its own.
            self.room.wheel(i32::from(delta.signum()));
        } else {
            self.scroll_by(delta);
        }
    }

    fn reset_inventory(&mut self, resource: Resource) {
        self.resource = resource;
        self.filter.clear();
        let count = self.inventory().items.len();
        self.list
            .select((count > 0).then(|| self.inventory().offset.min(count - 1)));
        self.detail = Detail::Overview;
        self.reset_detail();
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.visible_items().count();
        if len == 0 {
            return;
        }
        let next = self
            .list
            .selected()
            .unwrap_or(0)
            .saturating_add_signed(delta)
            .min(len - 1);
        if self.list.selected() != Some(next) {
            self.list.select(Some(next));
            self.reset_detail();
        }
    }

    fn scroll_by(&mut self, delta: i16) {
        self.scroll = self
            .scroll
            .min(self.max_scroll)
            .saturating_add_signed(delta)
            .min(self.max_scroll);
    }

    fn set_detail(&mut self, detail: Detail) {
        self.detail = if self.detail == detail {
            Detail::Overview
        } else {
            detail
        };
        self.reset_detail();
    }

    fn show_actions(&mut self) {
        if self.is_busy() || self.inventory().error.is_some() {
            return;
        }
        let Some(item) = self.selected().cloned() else {
            return;
        };
        let mut items = builtin_actions(&item);
        if matches!(item.kind, Kind::Project | Kind::Service) && !item.has_compose_files() {
            items.clear();
            self.notice = "Compose did not report config files for this project".into();
        }
        match custom::load() {
            Ok(commands) => self.custom = commands,
            Err(error) => {
                self.custom.clear();
                self.notice = format!("Custom commands failed to load\n{error:#}");
            }
        }
        items.extend(
            self.custom
                .iter()
                .enumerate()
                .filter(|(_, command)| command.applies_to(item.kind))
                .map(|(index, _)| ItemAction::Custom(index)),
        );
        if items.is_empty() {
            return;
        }
        let keys = menu_keys(&self.custom, &items);
        self.modal = Modal::Actions {
            items,
            keys,
            selected: 0,
            target: Box::new(item),
        };
    }

    fn action_label(&self, action: ItemAction) -> String {
        match action {
            ItemAction::Custom(index) => self
                .custom
                .get(index)
                .map(|command| command.name.clone())
                .unwrap_or_default(),
            action => action.label().into(),
        }
    }

    fn act(&mut self, action: ItemAction, target: Option<Item>) -> Option<Command> {
        if self.is_busy() || self.inventory().error.is_some() {
            return None;
        }
        let item = match &target {
            Some(target) => self
                .inventory()
                .items
                .iter()
                .find(|item| item.id == target.id && item.name == target.name)?,
            None => self.selected()?,
        };
        use ItemAction::*;
        if let Custom(index) = action {
            let command = self.custom.get(index)?;
            let script = command.script(item, self.engine.label());
            if command.attach && !command.confirm {
                return Some(self.engine.shell_command(&script));
            }
            let operation = Operation::shell(
                format!("{} {}", command.name, item.name),
                script,
                command.attach,
            );
            if command.confirm {
                self.ask(operation);
            } else {
                self.run(operation);
            }
            return None;
        }
        if action == Shell {
            return match item.kind {
                Kind::Container if item.is_running() => {
                    Some(self.engine.command(&["exec", "-it", &item.id, "/bin/sh"]))
                }
                Kind::Service if item.is_running() => {
                    let mut args = item.compose_args();
                    args.extend(["exec".into(), item.service.clone(), "/bin/sh".into()]);
                    Some(self.engine.command(&args))
                }
                _ => None,
            };
        }
        let args = action_args(item, action)?;
        let label = match item.kind {
            Kind::Service => format!("{} {}/{}", action.label(), item.project, item.name),
            _ => format!("{} {}", action.label(), item.name),
        };
        let operation = Operation::new(label, args);
        if action.confirm() {
            self.ask(operation);
        } else {
            self.run(operation);
        }
        None
    }
}

/// Full 64-character container ids shortened the way `docker ps` shows them.
fn short_id(arg: &str) -> &str {
    if arg.len() == 64 && arg.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        &arg[..12]
    } else {
        arg
    }
}

/// `docker top` pads every column to 20 characters. Size them to fit, keeping
/// the last column (the command line) whole.
fn compact_table(output: &str) -> String {
    let mut lines = output.lines();
    let Some(header) = lines.next() else {
        return String::new();
    };
    let columns = header.split_whitespace().count();
    if columns < 2 {
        return output.to_owned();
    }
    let rows: Vec<Vec<&str>> = std::iter::once(header)
        .chain(lines)
        .map(|line| {
            let mut cells = Vec::new();
            let mut rest = line.trim_start();
            while cells.len() + 1 < columns {
                let Some(end) = rest.find(char::is_whitespace) else {
                    break;
                };
                cells.push(&rest[..end]);
                rest = rest[end..].trim_start();
            }
            cells.push(rest.trim_end());
            cells
        })
        .collect();
    let mut widths = vec![0; columns];
    for row in &rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let last = row.len().saturating_sub(1);
            row.iter()
                .enumerate()
                .map(|(index, cell)| {
                    if index == last {
                        (*cell).to_owned()
                    } else {
                        format!("{cell:<width$}", width = widths[index])
                    }
                })
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Menu keys for one Actions menu. Built-in keys win; a custom key that
/// repeats one already in the menu, or is q (close), gets no key.
fn menu_keys(custom: &[custom::Custom], items: &[ItemAction]) -> Vec<Option<char>> {
    let mut taken: Vec<char> = vec!['q'];
    taken.extend(items.iter().filter_map(|action| action.key()));
    items
        .iter()
        .map(|action| match action {
            ItemAction::Custom(index) => {
                let key = custom.get(*index).and_then(|command| command.key)?;
                if taken.contains(&key) {
                    None
                } else {
                    taken.push(key);
                    Some(key)
                }
            }
            action => action.key(),
        })
        .collect()
}

fn builtin_actions(item: &Item) -> Vec<ItemAction> {
    use ItemAction::*;
    let state = item.state.as_str();
    match item.kind {
        Kind::Container => match state {
            "running" => vec![Shell, Restart, Pause, Stop, Kill],
            "paused" => vec![Unpause, Stop, Kill],
            "restarting" => vec![Stop, Kill],
            "created" | "exited" | "dead" => vec![Start, Remove],
            _ => vec![Stop],
        },
        Kind::Service => match state {
            "running" => vec![Shell, Restart, Rebuild, Recreate, Pull, Pause, Stop, Kill],
            "paused" => vec![Unpause, Stop, Kill],
            _ => vec![Start, Up, Rebuild, Recreate, Pull, Remove],
        },
        Kind::Project => vec![
            Up,
            Rebuild,
            Recreate,
            Pull,
            Restart,
            Pause,
            Unpause,
            Stop,
            Down,
            DownVolumes,
        ],
        Kind::Image if item.name != item.id => vec![Pull, Remove],
        Kind::Image | Kind::Volume | Kind::Network => vec![Remove],
    }
}

/// The docker command for a built-in action, or None when it doesn't apply.
fn action_args(item: &Item, action: ItemAction) -> Option<Vec<String>> {
    use ItemAction::*;
    let owned = |args: &[&str]| -> Vec<String> { args.iter().map(|&arg| arg.into()).collect() };
    Some(match item.kind {
        Kind::Project | Kind::Service => {
            let mut args = item.compose_args();
            args.extend(owned(match action {
                Up => &["up", "--detach"],
                Rebuild => &["up", "--detach", "--build"],
                Recreate => &["up", "--detach", "--force-recreate"],
                Pull => &["pull"],
                Start => &["start"],
                Restart => &["restart"],
                Pause => &["pause"],
                Unpause => &["unpause"],
                Stop => &["stop"],
                Kill => &["kill"],
                Remove if item.kind == Kind::Service => &["rm", "--stop", "--force"],
                Down if item.kind == Kind::Project => &["down"],
                DownVolumes if item.kind == Kind::Project => &["down", "--volumes"],
                _ => return None,
            }));
            if item.kind == Kind::Service {
                args.push(item.service.clone());
            }
            args
        }
        Kind::Container => {
            let verb = match action {
                Start => "start",
                Restart => "restart",
                Pause => "pause",
                Unpause => "unpause",
                Stop => "stop",
                Kill => "kill",
                Remove => "rm",
                _ => return None,
            };
            owned(&["container", verb, &item.id])
        }
        Kind::Image => match action {
            Pull => owned(&["image", "pull", &item.name]),
            Remove => owned(&["image", "rm", item.image_ref()]),
            _ => return None,
        },
        Kind::Volume if action == Remove => owned(&["volume", "rm", &item.id]),
        Kind::Network if action == Remove => owned(&["network", "rm", &item.id]),
        Kind::Volume | Kind::Network => return None,
    })
}

impl Drop for App {
    fn drop(&mut self) {
        self.engine.stop();
        if let Some(worker) = self.operation_worker.take() {
            let _ = worker.join();
        }
        if let Some((tx, rx, thread)) = self.map_worker.take() {
            drop(tx);
            drop(rx);
            let _ = thread.join();
        }
    }
}

fn detail_output(
    engine: &Engine,
    item: &Item,
    detail: Detail,
    log_args: &[String],
) -> Result<String> {
    use serde_json::Value;
    let compose = |subcommand: &[&str]| -> Result<Vec<String>> {
        anyhow::ensure!(
            item.has_compose_files(),
            "Compose did not report config files for this project"
        );
        let mut args = item.compose_args();
        args.extend(subcommand.iter().map(|&arg| arg.to_owned()));
        Ok(args)
    };
    let output = match (detail, item.kind) {
        (Detail::Logs, Kind::Container) => {
            let mut args = vec!["logs".to_owned()];
            args.extend(log_args.iter().cloned());
            args.push(item.id.clone());
            engine.logs(&args)?
        }
        (Detail::Logs, Kind::Project | Kind::Service) => {
            let mut args = compose(&["logs", "--no-color"])?;
            args.extend(log_args.iter().cloned());
            if item.kind == Kind::Service {
                args.push(item.service.clone());
            }
            engine.logs(&args)?
        }
        (Detail::Top, Kind::Container | Kind::Project | Kind::Service) => {
            let mut sections = Vec::new();
            for (id, name) in &item.containers {
                let section = match engine.read(&["top", id.as_str()]) {
                    Ok(output) => compact_table(output.trim_end()),
                    Err(error) => error.to_string(),
                };
                if item.containers.len() > 1 {
                    sections.push(format!("── {name} ──\n{section}"));
                } else {
                    sections.push(section);
                }
            }
            if sections.is_empty() {
                "No containers".into()
            } else {
                sections.join("\n\n")
            }
        }
        (Detail::Env, Kind::Container) => {
            let output = engine.read(&[
                "container",
                "inspect",
                "--format",
                "{{json .Config.Env}}",
                &item.id,
            ])?;
            let values: Option<Vec<String>> = serde_json::from_str(&output)?;
            values.unwrap_or_default().join("\n")
        }
        (Detail::Inspect, Kind::Project | Kind::Service) => {
            let mut args = compose(&["ps", "--all", "--format", "json"])?;
            if item.kind == Kind::Service {
                args.push(item.service.clone());
            }
            let output = engine.read(&args)?;
            let records = serde_json::from_str::<Vec<Value>>(&output)
                .or_else(|_| engine::json_lines(&output))?;
            serde_json::to_string_pretty(&records)?
        }
        (Detail::Inspect, kind) => {
            let noun = match kind {
                Kind::Container => "container",
                Kind::Image => "image",
                Kind::Volume => "volume",
                Kind::Network => "network",
                Kind::Project | Kind::Service => unreachable!("handled above"),
            };
            let output = engine.read(&[noun, "inspect", "--format", "{{json .}}", &item.id])?;
            let mut value: Value = serde_json::from_str(&output)?;
            if let Some(config) = value.get_mut("Config").and_then(Value::as_object_mut) {
                config.remove("Env");
            }
            serde_json::to_string_pretty(&value)?
        }
        _ => String::new(),
    };
    Ok(engine::display_text(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(state: &str) -> Item {
        let mut item = resources::tests_support::container("web", "shop", "web", state);
        item.config_files = "/src/compose.yaml".into();
        item
    }

    #[test]
    fn container_actions_follow_its_state() {
        use ItemAction::*;
        assert_eq!(
            builtin_actions(&container("running")),
            [Shell, Restart, Pause, Stop, Kill]
        );
        assert_eq!(builtin_actions(&container("paused")), [Unpause, Stop, Kill]);
        assert_eq!(builtin_actions(&container("exited")), [Start, Remove]);
        assert_eq!(
            action_args(&container("running"), Kill),
            Some(vec!["container".into(), "kill".into(), "id-web".into()])
        );
        assert_eq!(action_args(&container("running"), Down), None);
    }

    #[test]
    fn service_actions_target_the_service_in_its_project() {
        let mut service = container("running");
        service.kind = Kind::Service;
        service.project = "shop".into();
        let args = action_args(&service, ItemAction::Rebuild).expect("applies");
        assert_eq!(
            args,
            [
                "compose",
                "--project-name",
                "shop",
                "--file",
                "/src/compose.yaml",
                "up",
                "--detach",
                "--build",
                "web"
            ]
        );
        assert_eq!(action_args(&service, ItemAction::Down), None);
    }

    #[test]
    fn menu_keys_are_unique_per_menu() {
        let items = [
            container("running"),
            container("paused"),
            container("exited"),
            Item {
                kind: Kind::Project,
                ..container("running")
            },
            Item {
                kind: Kind::Service,
                ..container("exited")
            },
        ];
        for item in &items {
            let keys: Vec<_> = builtin_actions(item)
                .into_iter()
                .filter_map(ItemAction::key)
                .collect();
            let mut unique = keys.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(keys.len(), unique.len(), "{:?}", item.kind);
        }
    }

    #[test]
    fn top_output_is_compacted_without_splitting_the_command() {
        let output = "UID                 PID                 CMD\nroot                1                   nginx: master process\nnginx               22                  nginx: worker";
        assert_eq!(
            compact_table(output),
            "UID    PID  CMD\nroot   1    nginx: master process\nnginx  22   nginx: worker"
        );
    }

    #[test]
    fn custom_keys_never_shadow_built_ins_or_close() {
        let command = |key| custom::Custom {
            name: "x".into(),
            on: "containers".into(),
            command: "true".into(),
            attach: false,
            confirm: false,
            key: Some(key),
        };
        let custom = [command('r'), command('q'), command('z'), command('z')];
        let items = [
            ItemAction::Restart,
            ItemAction::Custom(0),
            ItemAction::Custom(1),
            ItemAction::Custom(2),
            ItemAction::Custom(3),
        ];
        assert_eq!(
            menu_keys(&custom, &items),
            [Some('r'), None, None, Some('z'), None]
        );
    }

    #[test]
    fn confirm_shortens_container_ids() {
        let id = "a".repeat(64);
        let operation = Operation::new("Stop", vec!["container".into(), "stop".into(), id]);
        assert_eq!(
            operation.describe(),
            "Stop\n\ndocker container stop aaaaaaaaaaaa"
        );
    }

    #[test]
    fn confirm_shows_every_command_in_a_batch() {
        let operation = Operation::batch("x", vec![vec!["a".into()], vec!["b".into()]]);
        assert_eq!(operation.describe(), "x\n\ndocker a\ndocker b");
    }
}
