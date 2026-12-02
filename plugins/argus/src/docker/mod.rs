mod diagram;
mod engine;
mod netmap;
mod resources;
mod view;

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};
pub(crate) use engine::{json_lines, Engine};
use netmap::{Collector, Snapshot};
use ratatui::widgets::ListState;
use resources::Item;
pub(crate) use resources::Resource;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use view::draw;
pub(crate) use view::{accent, muted, panel_block};

pub struct Operation {
    label: String,
    args: Vec<String>,
}

impl Operation {
    pub fn new(label: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            label: label.into(),
            args,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    Overview,
    Logs,
    Stats,
    Env,
    Inspect,
}

impl Detail {
    fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Logs => "Live logs",
            Self::Stats => "Live stats",
            Self::Env => "Environment",
            Self::Inspect => "Config",
        }
    }
}

#[derive(Clone, Debug)]
enum MapScope {
    All,
    Container(String, String),
    Network(String),
    Project(String),
}

impl MapScope {
    fn name(&self) -> &str {
        match self {
            Self::All => "All containers",
            Self::Container(_, name) | Self::Network(name) | Self::Project(name) => name,
        }
    }
}

#[derive(Clone, Copy)]
enum ItemAction {
    Start,
    Stop,
    Restart,
    Remove,
    Shell,
    Pull,
    Up,
    Down,
}

impl ItemAction {
    fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Remove => "Remove",
            Self::Shell => "Open shell",
            Self::Pull => "Pull this tag",
            Self::Up => "Up / recreate",
            Self::Down => "Down / remove containers",
        }
    }
}

enum Modal {
    None,
    Actions {
        items: Vec<ItemAction>,
        selected: usize,
        target: Item,
    },
    Confirm(Operation),
    Help,
}

enum Message {
    List(Resource, Result<Vec<Item>>),
    Detail(u64, Result<String>),
    Operation(String, Result<String>),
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
    /// Container to select once the container list arrives (from the board).
    pending_focus: Option<String>,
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

    /// Open the container's live logs, selecting it as soon as the list has it.
    pub fn show_container(&mut self, id: &str) {
        self.modal = Modal::None;
        self.filter.clear();
        self.open_category(Resource::Containers);
        self.pending_focus = Some(id.to_owned());
        self.apply_focus();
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

    pub fn is_editing(&self) -> bool {
        self.filtering || !matches!(self.modal, Modal::None)
    }

    pub fn run(&mut self, operation: Operation) {
        if self.is_busy() {
            return;
        }
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        self.busy = Some(format!("{}…", operation.label));
        self.notice.clear();
        self.operation_worker = Some(thread::spawn(move || {
            let result = engine.perform(&operation.args);
            let _ = tx.send(Message::Operation(operation.label, result));
        }));
    }

    pub fn tick(&mut self, visible: bool) -> bool {
        let now = Instant::now();
        let mut changed = false;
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
                Message::Operation(label, result) => {
                    if let Some(worker) = self.operation_worker.take() {
                        let _ = worker.join();
                    }
                    self.busy = None;
                    self.notice = match result {
                        Ok(_) => format!("{label} complete"),
                        Err(error) => format!("{label} failed\n{error}"),
                    };
                    self.next_list = now;
                    self.next_detail = now;
                    self.next_map = now;
                }
            }
            changed = true;
        }

        if let Some((_, rx, _)) = &self.map_worker {
            if let Ok(result) = rx.try_recv() {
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
        }

        if !visible {
            return changed;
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
        if self.detail == Detail::Overview || self.inventory().error.is_some() {
            return;
        }
        if matches!(self.detail_output, Some(Ok(_)))
            && matches!(self.detail, Detail::Inspect | Detail::Env)
        {
            return;
        }
        let Some(item) = self.selected().cloned() else {
            return;
        };
        self.detail_loading = true;
        let resource = self.resource;
        let detail = self.detail;
        let version = self.detail_version;
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let output = detail_output(&engine, resource, &item, detail);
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
                if matches!(key.code, KeyCode::Enter | KeyCode::Char('y')) {
                    if let Modal::Confirm(operation) =
                        std::mem::replace(&mut self.modal, Modal::None)
                    {
                        self.run(operation);
                    }
                } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n' | 'q')) {
                    self.modal = Modal::None;
                }
                return None;
            }
            Modal::Actions {
                items,
                selected,
                target,
            } => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.modal = Modal::None,
                    KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        *selected = (*selected + 1).min(items.len() - 1)
                    }
                    KeyCode::Enter => {
                        let action = items[*selected];
                        let target = target.clone();
                        self.modal = Modal::None;
                        return self.act(action, Some(target));
                    }
                    _ => {}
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
            KeyCode::Char('s') if self.resource == Resource::Containers => {
                self.set_detail(Detail::Stats)
            }
            KeyCode::Char('E') if self.resource == Resource::Containers => {
                self.set_detail(Detail::Env)
            }
            KeyCode::Char('i') => self.set_detail(Detail::Inspect),
            KeyCode::Char('e') if self.resource == Resource::Containers => {
                return self.act(ItemAction::Shell, None)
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
            Resource::Containers => Some(MapScope::Container(item.id.clone(), item.name.clone())),
            Resource::Networks => Some(MapScope::Network(item.name.clone())),
            Resource::Compose => Some(MapScope::Project(item.name.clone())),
            Resource::Images | Resource::Volumes => None,
        }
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
            if on_map {
                if let Some(scope) = self.selection_scope() {
                    let (details, pan) = (self.map_details, self.map_x);
                    self.open_map(scope);
                    (self.map_details, self.map_x) = (details, pan);
                }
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
            'i' => Detail::Inspect,
            'E' => Detail::Env,
            _ => Detail::Overview,
        };
        self.reset_detail();
    }

    pub fn select_action(&mut self, index: usize) {
        if let Modal::Actions {
            items, selected, ..
        } = &mut self.modal
        {
            if index < items.len() {
                *selected = index;
            }
        }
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
        let Some(item) = self.selected() else { return };
        use ItemAction::*;
        let items = match self.resource {
            Resource::Containers if item.state == "running" => vec![Shell, Restart, Stop],
            Resource::Containers
                if matches!(item.state.as_str(), "created" | "exited" | "dead") =>
            {
                vec![Start, Remove]
            }
            Resource::Containers => vec![Stop],
            Resource::Compose if item.has_compose_files() => vec![Up, Stop, Restart, Down],
            Resource::Compose => {
                self.notice = "Compose did not report config files for this project".into();
                return;
            }
            Resource::Images if item.name != item.id => vec![Pull, Remove],
            Resource::Images | Resource::Volumes | Resource::Networks => vec![Remove],
        };
        self.modal = Modal::Actions {
            items,
            selected: 0,
            target: item.clone(),
        };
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
        if matches!(action, Shell) {
            return (item.state == "running")
                .then(|| self.engine.command(&["exec", "-it", &item.id, "/bin/sh"]));
        }
        let args: Vec<String> = match (self.resource, action) {
            (Resource::Compose, action) => {
                let mut args = item.compose_args();
                args.extend(
                    match action {
                        Up => &["up", "-d"][..],
                        Down => &["down"],
                        Stop => &["stop"],
                        Restart => &["restart"],
                        _ => return None,
                    }
                    .iter()
                    .map(|arg| (*arg).into()),
                );
                args
            }
            (Resource::Containers, action) => vec![
                "container".into(),
                match action {
                    Start => "start",
                    Stop => "stop",
                    Restart => "restart",
                    Remove => "rm",
                    _ => return None,
                }
                .into(),
                item.id.clone(),
            ],
            (Resource::Images, Pull) => vec!["image".into(), "pull".into(), item.name.clone()],
            (Resource::Images, Remove) => {
                vec!["image".into(), "rm".into(), item.image_ref().into()]
            }
            (Resource::Volumes, Remove) => vec!["volume".into(), "rm".into(), item.id.clone()],
            (Resource::Networks, Remove) => vec!["network".into(), "rm".into(), item.id.clone()],
            _ => return None,
        };
        let operation = Operation::new(format!("{} {}", action.label(), item.name), args);
        if matches!(action, Remove | Down | Stop | Restart | Up) {
            self.modal = Modal::Confirm(operation);
        } else {
            self.run(operation);
        }
        None
    }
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
    resource: Resource,
    item: &Item,
    detail: Detail,
) -> Result<String> {
    use serde_json::Value;
    let output = match (detail, resource) {
        (Detail::Logs, Resource::Containers) => engine.logs(&[
            "logs".into(),
            "--tail".into(),
            "300".into(),
            "--timestamps".into(),
            item.id.clone(),
        ])?,
        (Detail::Logs, Resource::Compose) => {
            anyhow::ensure!(
                item.has_compose_files(),
                "Compose did not report config files for this project"
            );
            let mut args = item.compose_args();
            args.extend(["logs", "--no-color", "--tail", "100"].map(str::to_owned));
            engine.logs(&args)?
        }
        (Detail::Env, Resource::Containers) => {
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
        (Detail::Stats, Resource::Containers) => {
            let output = engine.read(&["stats", "--no-stream", "--format", "json", &item.id])?;
            let mut lines = Vec::new();
            for stat in engine::json_lines::<Value>(&output)? {
                for (field, label) in [
                    ("CPUPerc", "CPU"),
                    ("MemUsage", "Memory"),
                    ("MemPerc", "Memory %"),
                    ("NetIO", "Network I/O"),
                    ("BlockIO", "Block I/O"),
                    ("PIDs", "Processes"),
                ] {
                    if let Some(value) = stat[field].as_str() {
                        lines.push(format!("{label:<13} {value}"));
                    }
                }
            }
            lines.join("\n")
        }
        (Detail::Inspect, Resource::Compose) => {
            anyhow::ensure!(
                item.has_compose_files(),
                "Compose did not report config files for this project"
            );
            let mut args = item.compose_args();
            args.extend(["ps", "--all", "--format", "json"].map(str::to_owned));
            let output = engine.read(&args)?;
            let records = serde_json::from_str::<Vec<Value>>(&output)
                .or_else(|_| engine::json_lines(&output))?;
            serde_json::to_string_pretty(&records)?
        }
        (Detail::Inspect, resource) => {
            let noun = match resource {
                Resource::Containers => "container",
                Resource::Images => "image",
                Resource::Volumes => "volume",
                Resource::Networks => "network",
                Resource::Compose => unreachable!(),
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
