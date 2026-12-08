//! The grid: devices down the side, every port anyone has open across the
//! top. A lit cell is an open port, so one glance compares the whole network.

use crate::background::{Files, Follower};
use crate::model::{Depth, Device, Isolation, Port, Saved, Status};
use crate::network::Network;
use crate::nmap::Canceller;
use crate::reach::Reach;
use crate::scan::{self, Update};
use crate::store::{self, Entry, Store};
use crate::{ports, theme};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::prelude::*;
use ratatui::widgets::{Paragraph, Wrap};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::Ipv4Addr;
use std::process::Command;
use std::sync::mpsc::Sender;

/// Width of one port column: five digits and a gap.
const CELL: usize = 6;
const ADDRESS_WIDTH: usize = 15;
const TAG_WIDTH: usize = 22;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Clone, Copy, PartialEq)]
enum Action {
    ScanNetwork,
    RescanDevice,
    CycleDepth,
    Stop,
    Ping,
    OpenUrl,
    Networks,
    Terminal,
    Close,
}

/// What a click lands on.
#[derive(Clone, Copy)]
enum Target {
    Device(usize),
    Cell(usize, usize),
    Column(usize),
    Action(Action),
    /// A row of the networks list.
    Network(usize),
}

#[derive(Default)]
struct Hits(Vec<(Rect, Target)>);

impl Hits {
    fn add(&mut self, area: Rect, target: Target) {
        if !area.is_empty() {
            self.0.push((area, target));
        }
    }

    /// Later areas sit on top of earlier ones.
    fn at(&self, column: u16, row: u16) -> Option<Target> {
        self.0
            .iter()
            .rev()
            .find(|(area, _)| area.contains(Position::new(column, row)))
            .map(|(_, target)| *target)
    }
}

#[derive(PartialEq)]
enum Phase {
    Finding,
    Ports,
}

/// How to stop the scan that is running.
enum Handle {
    /// A scan on a thread of this process.
    Thread(Canceller),
    /// A scan in a background worker that outlives this process.
    Worker(Files),
}

struct Running {
    handle: Handle,
    depth: Depth,
    phase: Phase,
    done: usize,
    total: usize,
}

struct Notice {
    text: String,
    error: bool,
}

/// The list of saved scans, one per network, open over the grid.
struct Picker {
    entries: Vec<Entry>,
    row: usize,
}

/// The last port ping. The detail panel shows it while the cursor is on
/// that device and port.
struct Ping {
    address: Ipv4Addr,
    port: u16,
    /// `None` until the reply comes back.
    reach: Option<Reach>,
}

pub struct App {
    network: Option<Network>,
    devices: Vec<Device>,
    /// Every port open on at least one device, ascending.
    columns: Vec<u16>,
    row: usize,
    column: usize,
    row_offset: usize,
    column_offset: usize,
    depth: Depth,
    running: Option<Running>,
    finished_at: Option<i64>,
    notice: Option<Notice>,
    ping: Option<Ping>,
    hits: Hits,
    /// Saved scans, one per network.
    store: Option<Store>,
    /// Whether this process saves the scans it runs. A grid whose scans run
    /// in a background worker leaves saving to the worker.
    saves: bool,
    /// The network this Mac is on, when known. The grid may show another.
    here: Option<Network>,
    picker: Option<Picker>,
    updates: Sender<Update>,
    /// Set when scans run in a background worker instead of on a thread.
    background: Option<Files>,
    /// The log of the background scan on screen.
    follower: Option<Follower>,
    spinner: usize,
    now: i64,
}

impl App {
    pub fn new(saved: Saved, store: Option<Store>, updates: Sender<Update>) -> App {
        let mut app = App {
            network: saved.network,
            devices: saved.devices,
            columns: Vec::new(),
            row: 0,
            column: 0,
            row_offset: 0,
            column_offset: 0,
            depth: Depth::default(),
            running: None,
            finished_at: saved.finished_at,
            notice: None,
            ping: None,
            hits: Hits::default(),
            store,
            saves: true,
            here: None,
            picker: None,
            updates,
            background: None,
            follower: None,
            spinner: 0,
            now: 0,
        };
        app.refresh_columns();
        app
    }

    /// The network this Mac is on now, so the bar can say when the grid
    /// shows another one.
    pub fn set_here(&mut self, network: Option<Network>) {
        self.here = network;
    }

    /// Put a saved scan on screen in place of the one there.
    fn show(&mut self, saved: Saved) {
        self.network = saved.network;
        self.devices = saved.devices;
        self.finished_at = saved.finished_at;
        self.row = 0;
        self.column = 0;
        self.row_offset = 0;
        self.column_offset = 0;
        self.ping = None;
        self.refresh_columns();
    }

    pub fn set_depth(&mut self, depth: Depth) {
        self.depth = depth;
    }

    pub fn show_error(&mut self, text: String) {
        self.notice = Some(Notice { text, error: true });
    }

    /// The error from the last scan, if it couldn't run.
    pub fn error(&self) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|notice| notice.error)
            .map(|notice| notice.text.as_str())
    }

    /// Run scans in a background worker that keeps going after this process
    /// exits, and pick up the one already running, if any. The worker saves
    /// the scan, so this process no longer does.
    pub fn run_in_background(&mut self, files: Files) {
        self.saves = false;
        // Its log replays from `Began`, which marks the scan as running.
        self.follower = files.follow();
        self.background = Some(files);
    }

    /// Apply whatever the background worker has logged since the last call.
    /// Returns whether anything arrived.
    pub fn poll(&mut self) -> bool {
        let Some(follower) = &mut self.follower else {
            return false;
        };
        let read = follower.read();
        if follower.done() {
            self.follower = None;
        }
        match read {
            Ok(updates) if updates.is_empty() => false,
            Ok(updates) => {
                for update in updates {
                    self.receive(update);
                }
                true
            }
            Err(error) => {
                self.follower = None;
                self.running = None;
                self.show_error(format!("Lost track of the background scan: {error:#}"));
                true
            }
        }
    }

    pub fn start(&mut self, target: scan::Target) {
        if self.running.is_some() {
            return;
        }
        self.notice = None;
        let handle = match &self.background {
            Some(files) => match files.spawn(self.depth, target) {
                Ok(follower) => {
                    self.follower = Some(follower);
                    Handle::Worker(files.clone())
                }
                Err(error) => {
                    self.show_error(format!("Couldn't start the scan: {error:#}"));
                    return;
                }
            },
            None => Handle::Thread(scan::start(self.depth, target, self.updates.clone())),
        };
        self.begin(self.depth, target, handle);
    }

    fn begin(&mut self, depth: Depth, target: scan::Target, handle: Handle) {
        let (phase, total) = match target {
            scan::Target::Network => (Phase::Finding, 0),
            scan::Target::Device(address) => {
                if let Some(device) = self.device_mut(address) {
                    device.status = Status::Queued;
                }
                (Phase::Ports, 1)
            }
        };
        self.running = Some(Running {
            handle,
            depth,
            phase,
            done: 0,
            total,
        });
    }

    /// Stop the scan. It answers with `Update::Done`.
    pub fn stop(&mut self) {
        let outcome = match self.running.as_ref().map(|running| &running.handle) {
            Some(Handle::Thread(canceller)) => {
                canceller.stop();
                Ok(())
            }
            Some(Handle::Worker(files)) => files.request_stop(),
            None => Ok(()),
        };
        if let Err(error) = outcome {
            self.show_error(format!("Couldn't stop the scan: {error:#}"));
        }
    }

    /// Stop a scan running on a thread of this process, which is about to
    /// exit. A background scan keeps going.
    pub fn stop_threads(&mut self) {
        if let Some(Running {
            handle: Handle::Thread(canceller),
            ..
        }) = &self.running
        {
            canceller.stop();
        }
    }

    /// Advance the clock and the spinner. Returns whether a redraw is due.
    pub fn tick(&mut self, now: i64) -> bool {
        let minute_changed = now / 60 != self.now / 60;
        self.now = now;
        if self.running.is_some() {
            self.spinner = self.spinner.wrapping_add(1);
        }
        self.running.is_some() || minute_changed
    }

    pub fn receive(&mut self, update: Update) {
        match update {
            // A scan this process started is already running. Otherwise this
            // is a background scan that was running when the grid opened.
            Update::Began(depth, target) => {
                if self.running.is_none()
                    && let Some(files) = &self.background
                {
                    let handle = Handle::Worker(files.clone());
                    self.depth = depth;
                    self.notice = None;
                    self.begin(depth, target, handle);
                }
            }
            Update::Network(network) => {
                // A scan of another network than the one on screen starts from
                // that network's own last scan, never on top of this one.
                let same = self
                    .network
                    .as_ref()
                    .is_some_and(|shown| store::same_network(shown, &self.devices, &network));
                if !same {
                    let saved = self
                        .store
                        .as_ref()
                        .and_then(|store| store.find(&network))
                        .unwrap_or_default();
                    self.show(saved);
                }
                self.network = Some(network.clone());
                self.here = Some(network);
            }
            Update::Seen(found) => {
                let selected = self.devices.get(self.row).map(|device| device.address);
                // Keep the last results on screen until the rescan lands, but
                // only when the address still belongs to the same device.
                match self.device_mut(found.address) {
                    Some(device) if device.mac == found.mac => {
                        device.vendor = found.vendor;
                        device.status = Status::Queued;
                    }
                    Some(device) => *device = queued_device(found),
                    None => {
                        self.devices.push(queued_device(found));
                        self.devices.sort_by_key(|device| device.address);
                    }
                }
                self.select(selected);
                if let Some(running) = &mut self.running {
                    running.total += 1;
                }
                self.refresh_columns();
            }
            Update::Swept(present) => {
                let selected = self.devices.get(self.row).map(|device| device.address);
                self.devices
                    .retain(|device| present.contains(&device.address));
                self.select(selected);
                if let Some(running) = &mut self.running {
                    running.phase = Phase::Ports;
                }
                self.refresh_columns();
            }
            Update::Started(address) => {
                if let Some(device) = self.device_mut(address) {
                    device.status = Status::Scanning;
                }
            }
            Update::Ports(address, scan) => {
                let depth = self.running.as_ref().map(|running| running.depth);
                if let Some(device) = self.device_mut(address) {
                    if !scan.hostname.is_empty() {
                        device.hostname = scan.hostname;
                    }
                    device.ports = scan.ports;
                    device.unanswered = scan.unanswered;
                    device.scanned = depth;
                    device.answered = scan.answered;
                    device.status = Status::Identifying;
                }
                self.refresh_columns();
            }
            Update::Finished(address, result) => {
                if let Some(device) = self.device_mut(address) {
                    match result {
                        Ok(identified) => {
                            device.identify(identified);
                            device.status = Status::Settled;
                        }
                        Err(message) => device.status = Status::Failed(message),
                    }
                }
                if let Some(running) = &mut self.running {
                    running.done += 1;
                }
            }
            Update::Done { error, stopped } => {
                self.running = None;
                for device in &mut self.devices {
                    if matches!(
                        device.status,
                        Status::Queued | Status::Scanning | Status::Identifying
                    ) {
                        device.status = Status::Stopped;
                    }
                }
                self.notice = match error {
                    Some(text) => Some(Notice { text, error: true }),
                    None if stopped => Some(Notice {
                        text: "Scan stopped.".to_owned(),
                        error: false,
                    }),
                    None => {
                        self.finished_at = Some(self.now);
                        None
                    }
                };
                self.save();
            }
            Update::Pinged(address, port, reach) => {
                // A reply to an older ping than the one on screen is dropped.
                if let Some(ping) = &mut self.ping
                    && ping.address == address
                    && ping.port == port
                {
                    ping.reach = Some(reach);
                }
            }
        }
    }

    fn save(&mut self) {
        let Some(store) = self.store.as_ref().filter(|_| self.saves) else {
            return;
        };
        // A scan that couldn't find the network has nothing to save.
        if self.network.is_none() {
            return;
        }
        let saved = Saved {
            network: self.network.clone(),
            devices: self.devices.clone(),
            finished_at: self.finished_at,
        };
        if let Err(error) = store.save(&saved) {
            // A scan error is the more useful thing to show; don't replace it.
            if self.error().is_none() {
                self.show_error(format!("Couldn't save the scan: {error:#}"));
            }
        }
    }

    /// Put the cursor back on the device it was on after rows moved.
    fn select(&mut self, address: Option<Ipv4Addr>) {
        self.row = address
            .and_then(|address| {
                self.devices
                    .iter()
                    .position(|device| device.address == address)
            })
            .unwrap_or(self.row)
            .min(self.devices.len().saturating_sub(1));
    }

    fn device_mut(&mut self, address: Ipv4Addr) -> Option<&mut Device> {
        self.devices
            .iter_mut()
            .find(|device| device.address == address)
    }

    /// Rebuild the port columns, keeping the cursor on the port it was on.
    fn refresh_columns(&mut self) {
        let selected = self.columns.get(self.column).copied();
        self.columns = self
            .devices
            .iter()
            .flat_map(|device| device.ports.iter().map(|port| port.number))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.column = selected
            .and_then(|number| self.columns.iter().position(|column| *column == number))
            .unwrap_or(self.column)
            .min(self.columns.len().saturating_sub(1));
    }

    fn selected_port(&self) -> Option<(&Device, &Port)> {
        let device = self.devices.get(self.row)?;
        let port = device.port(*self.columns.get(self.column)?)?;
        Some((device, port))
    }

    /// The device and port number under the cursor, open or not.
    fn cursor(&self) -> Option<(Ipv4Addr, u16)> {
        let device = self.devices.get(self.row)?;
        Some((device.address, *self.columns.get(self.column)?))
    }

    /// The ping result to show beside this device's port, if it was pinged.
    fn ping_span(&self, device: &Device, number: u16) -> Option<Span<'static>> {
        let ping = self
            .ping
            .as_ref()
            .filter(|ping| ping.address == device.address && ping.port == number)?;
        Some(match &ping.reach {
            None => Span::styled("  Ping: waiting…", Style::new().fg(theme::SUBDUED)),
            Some(reach) => {
                let color = if reach.answered() {
                    theme::ACCENT
                } else {
                    theme::WARN
                };
                Span::styled(
                    format!("  Ping: {}", reach.describe()),
                    Style::new().fg(color),
                )
            }
        })
    }

    fn selected_url(&self) -> Option<String> {
        self.selected_port()
            .and_then(|(device, port)| ports::url(device.address, port))
    }

    // ── Input ────────────────────────────────────────────────────────────

    /// Returns true when the app should close.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        if self.picker.is_some() {
            self.picker_key(key.code);
            return false;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.perform(Action::Close),
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::Left | KeyCode::Char('h') => self.move_column(-1),
            KeyCode::Right | KeyCode::Char('l') => self.move_column(1),
            KeyCode::Char('s') => self.perform(Action::ScanNetwork),
            KeyCode::Char('r') => self.perform(Action::RescanDevice),
            KeyCode::Char('d') => self.perform(Action::CycleDepth),
            KeyCode::Char('x') => self.perform(Action::Stop),
            KeyCode::Char('p') => self.perform(Action::Ping),
            KeyCode::Char('o') | KeyCode::Enter => self.perform(Action::OpenUrl),
            KeyCode::Char('n') => self.perform(Action::Networks),
            KeyCode::Char('t') => self.perform(Action::Terminal),
            _ => false,
        }
    }

    fn picker_key(&mut self, code: KeyCode) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let last = picker.entries.len().saturating_sub(1);
        match code {
            KeyCode::Up | KeyCode::Char('k') => picker.row = picker.row.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => picker.row = (picker.row + 1).min(last),
            KeyCode::Enter | KeyCode::Char('o') => {
                let row = picker.row;
                self.open_network(row);
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('n') => self.picker = None,
            _ => {}
        }
    }

    fn open_networks(&mut self) {
        let Some(store) = &self.store else {
            self.show_error(
                "Scans are only kept per network inside herdr, or with --state-dir.".to_owned(),
            );
            return;
        };
        let entries = store.list();
        // Start on the network that's on screen.
        let row = entries
            .iter()
            .position(|entry| {
                let saved = &entry.saved;
                match (&saved.network, &self.network) {
                    (Some(saved_network), Some(shown)) => {
                        store::same_network(saved_network, &saved.devices, shown)
                    }
                    _ => false,
                }
            })
            .unwrap_or(0);
        self.picker = Some(Picker { entries, row });
    }

    /// Put a saved scan from the list on screen.
    fn open_network(&mut self, row: usize) {
        if self.running.is_some() {
            self.picker = None;
            self.notice = Some(Notice {
                text: "A scan is running. Let it finish or press x to stop it, then open another network.".to_owned(),
                error: false,
            });
            return;
        }
        let Some(picker) = self.picker.take() else {
            return;
        };
        if let Some(entry) = picker.entries.into_iter().nth(row) {
            self.notice = None;
            self.show(entry.saved);
        }
    }

    /// Whether the grid shows a network other than the one this Mac is on.
    fn elsewhere(&self) -> bool {
        match (&self.network, &self.here) {
            (Some(shown), Some(here)) => !store::same_network(shown, &self.devices, here),
            _ => false,
        }
    }

    /// Returns true when the app should close.
    pub fn mouse(&mut self, mouse: MouseEvent) -> bool {
        match mouse.kind {
            MouseEventKind::ScrollUp if self.picker.is_some() => {
                self.picker_key(KeyCode::Up);
                false
            }
            MouseEventKind::ScrollDown if self.picker.is_some() => {
                self.picker_key(KeyCode::Down);
                false
            }
            MouseEventKind::ScrollUp => self.move_row(-1),
            MouseEventKind::ScrollDown => self.move_row(1),
            MouseEventKind::Down(MouseButton::Left) => {
                match self.hits.at(mouse.column, mouse.row) {
                    Some(Target::Network(row)) => self.open_network(row),
                    Some(Target::Device(row)) => self.row = row,
                    Some(Target::Cell(row, column)) => (self.row, self.column) = (row, column),
                    Some(Target::Column(column)) => self.column = column,
                    Some(Target::Action(action)) => return self.perform(action),
                    None => {}
                }
                false
            }
            _ => false,
        }
    }

    fn move_row(&mut self, step: isize) -> bool {
        let last = self.devices.len().saturating_sub(1);
        self.row = self.row.saturating_add_signed(step).min(last);
        false
    }

    fn move_column(&mut self, step: isize) -> bool {
        let last = self.columns.len().saturating_sub(1);
        self.column = self.column.saturating_add_signed(step).min(last);
        false
    }

    fn perform(&mut self, action: Action) -> bool {
        match action {
            Action::Close if self.picker.is_some() => self.picker = None,
            Action::Close => return true,
            Action::ScanNetwork => self.start(scan::Target::Network),
            Action::RescanDevice => {
                if let Some(address) = self.devices.get(self.row).map(|device| device.address) {
                    self.start(scan::Target::Device(address));
                }
            }
            Action::CycleDepth if self.running.is_none() => self.depth = self.depth.next(),
            Action::CycleDepth => {}
            Action::Stop => self.stop(),
            Action::Networks => match &self.picker {
                Some(picker) => {
                    let row = picker.row;
                    self.open_network(row);
                }
                None => self.open_networks(),
            },
            Action::Ping => {
                if let Some((address, port)) = self.cursor() {
                    self.ping = Some(Ping {
                        address,
                        port,
                        reach: None,
                    });
                    scan::ping(address, port, self.updates.clone());
                }
            }
            Action::Terminal => match terminal_script() {
                Some(script) => match Command::new("sh")
                    .arg(&script)
                    .stdin(std::process::Stdio::null())
                    .output()
                {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => {
                        let reason = String::from_utf8_lossy(&output.stderr);
                        let reason = reason.lines().last().unwrap_or("no reason given").trim();
                        self.show_error(format!("Couldn't open a terminal: {reason}"));
                    }
                    Err(error) => self.show_error(format!("Couldn't open a terminal: {error}")),
                },
                None => self.show_error("A terminal beside sonar needs herdr.".to_owned()),
            },
            Action::OpenUrl => {
                if let Some(url) = self.selected_url() {
                    match Command::new("open").arg(&url).status() {
                        Ok(status) if status.success() => {}
                        Ok(status) => self
                            .show_error(format!("Couldn't open {url}: open exited with {status}.")),
                        Err(error) => self.show_error(format!("Couldn't open {url}: {error}")),
                    }
                }
            }
        }
        false
    }

    // ── Drawing ──────────────────────────────────────────────────────────

    pub fn draw(&mut self, frame: &mut Frame) {
        self.hits.0.clear();
        let [bar, status, grid, detail, actions] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(5),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.draw_bar(frame, bar);
        frame.render_widget(Paragraph::new(self.status_line()), status);
        if self.picker.is_some() {
            self.draw_picker(frame, grid.union(detail));
        } else {
            self.draw_grid(frame, grid);
            self.draw_detail(frame, detail);
        }
        self.draw_actions(frame, actions);
    }

    fn draw_bar(&self, frame: &mut Frame, area: Rect) {
        let mut left = Line::from(vec![
            Span::styled(" sonar ", theme::chip()),
            Span::raw("  "),
        ]);
        match &self.network {
            None => left.push_span(Span::raw("no network scanned yet")),
            Some(network) => {
                left.push_span(Span::styled(
                    store::name(network, &self.devices),
                    Style::new().add_modifier(Modifier::BOLD),
                ));
                left.push_span(Span::raw(format!(
                    "  {} on {}{}",
                    network.cidr(),
                    network.interface,
                    vpn_note(network)
                )));
            }
        }
        if self.elsewhere() {
            left.push_span(Span::styled(
                "   not the network you're on",
                Style::new().fg(theme::WARN),
            ));
        }
        // A reply settles it at once. Silence only counts when the scan is over.
        let isolation = Isolation::judge(&self.devices, self.network.as_ref())
            .filter(|verdict| self.running.is_none() || matches!(verdict, Isolation::Off { .. }));
        if let Some(isolation) = isolation {
            left.push_span(Span::styled(
                format!("   {}", isolation.describe()),
                Style::new().fg(theme::INFO),
            ));
        }
        let depth = format!("depth: {} ", self.depth.label());
        let fits = usize::from(area.width) > left.width() + depth.len() + 2;
        frame.render_widget(Paragraph::new(left), area);
        if fits {
            frame.render_widget(
                Paragraph::new(depth)
                    .style(Style::new().fg(theme::SUBDUED))
                    .right_aligned(),
                area,
            );
        }
    }

    /// Progress while scanning, otherwise the last notice or the totals.
    fn status_line(&self) -> Line<'static> {
        let accent = Style::new().fg(theme::ACCENT);
        let subdued = Style::new().fg(theme::SUBDUED);
        if let Some(running) = &self.running {
            let spinner = Span::styled(
                format!(" {} ", SPINNER[self.spinner % SPINNER.len()]),
                accent,
            );
            if running.phase == Phase::Finding {
                let network = self
                    .network
                    .as_ref()
                    .map_or_else(String::new, |network| format!(" on {}", network.cidr()));
                return Line::from(vec![
                    spinner,
                    Span::raw(format!(
                        "Finding devices{network}, {} so far",
                        running.total
                    )),
                ]);
            }
            const BAR: usize = 24;
            let filled = (running.done * BAR).checked_div(running.total).unwrap_or(0);
            // Once every device has had its first pass, only detection is left.
            let ports_known = !self
                .devices
                .iter()
                .any(|device| matches!(device.status, Status::Queued | Status::Scanning));
            let doing = if ports_known {
                "Identifying what runs on the open ports  ".to_owned()
            } else {
                format!("Checking {} ports  ", depth_phrase(running.depth))
            };
            return Line::from(vec![
                spinner,
                Span::raw(doing),
                Span::styled("█".repeat(filled), accent),
                Span::styled("░".repeat(BAR - filled), subdued),
                Span::raw(format!(
                    "  {} of {} done",
                    running.done,
                    count(running.total, "device")
                )),
            ]);
        }
        if let Some(notice) = &self.notice {
            let color = if notice.error {
                theme::DANGER
            } else {
                theme::INFO
            };
            return Line::styled(format!(" {}", notice.text), Style::new().fg(color));
        }
        if self.devices.is_empty() {
            return Line::default();
        }
        let open: usize = self.devices.iter().map(|device| device.ports.len()).sum();
        let review = self
            .devices
            .iter()
            .flat_map(|device| &device.ports)
            .filter(|port| ports::needs_review(port.number))
            .count();
        let mut spans = vec![Span::raw(format!(
            " {}, {}",
            count(self.devices.len(), "device"),
            count(open, "open port")
        ))];
        if review > 0 {
            spans.push(Span::styled(
                format!(", {review} worth a look"),
                Style::new().fg(theme::WARN),
            ));
        }
        if let Some(finished_at) = self.finished_at {
            spans.push(Span::styled(
                format!("   scanned {}", ago(self.now - finished_at)),
                subdued,
            ));
        }
        Line::from(spans)
    }

    fn draw_grid(&mut self, frame: &mut Frame, area: Rect) {
        let subdued = Style::new().fg(theme::SUBDUED);
        if self.devices.is_empty() {
            let prompt = if self.running.is_some() {
                ""
            } else {
                "No scan of this network yet. Press s to find every device on this Wi-Fi and the ports each one has open, or n for scans of other networks."
            };
            let inset = Rect::new(
                area.x + 1,
                area.y + 1,
                area.width.saturating_sub(2),
                area.height.saturating_sub(1),
            );
            frame.render_widget(Paragraph::new(prompt).wrap(Wrap { trim: true }), inset);
            return;
        }
        let [header, rows] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);

        // Columns left of the ports: marker, status, name, address, and on a
        // wide pane what the device is.
        let wide = area.width >= 96;
        let name_width = self
            .devices
            .iter()
            .map(|device| device.label().chars().count())
            .max()
            .unwrap_or(0)
            .clamp(12, 24);
        let left = 4 + name_width + 2 + ADDRESS_WIDTH + 2 + if wide { TAG_WIDTH + 2 } else { 0 };

        // Scroll just enough to keep the cursor's column and row in view.
        let visible = (usize::from(area.width).saturating_sub(left + 1) / CELL).max(1);
        self.column_offset = self
            .column_offset
            .clamp((self.column + 1).saturating_sub(visible), self.column)
            .min(self.columns.len().saturating_sub(visible));
        let height = usize::from(rows.height).max(1);
        self.row_offset = self
            .row_offset
            .clamp((self.row + 1).saturating_sub(height), self.row)
            .min(self.devices.len().saturating_sub(height));
        let cell_area = |index: usize, row: u16| {
            let x = left + (index - self.column_offset) * CELL;
            Rect::new(area.x + x as u16, row, CELL as u16, 1).intersection(area)
        };

        let more_left = if self.column_offset > 0 { "‹" } else { " " };
        let mut spans = vec![
            Span::raw(" ".repeat(left - 1)),
            Span::styled(more_left, subdued),
        ];
        for (index, number) in self
            .columns
            .iter()
            .enumerate()
            .skip(self.column_offset)
            .take(visible)
        {
            let style = if index == self.column {
                Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if ports::needs_review(*number) {
                Style::new().fg(theme::WARN)
            } else {
                subdued
            };
            spans.push(Span::styled(format!("{number:>5}"), style));
            spans.push(Span::raw(" "));
            self.hits
                .add(cell_area(index, header.y), Target::Column(index));
        }
        if self.column_offset + visible < self.columns.len() {
            spans.push(Span::styled("›", subdued));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), header);

        let spinner = SPINNER[self.spinner % SPINNER.len()];
        let shown = self
            .devices
            .iter()
            .enumerate()
            .skip(self.row_offset)
            .take(height);
        for (line, (index, device)) in shown.enumerate() {
            let row_area = Rect::new(rows.x, rows.y + line as u16, rows.width, 1);
            self.hits.add(row_area, Target::Device(index));
            let selected = index == self.row;
            let (status, status_style) = match &device.status {
                Status::Scanning => (spinner, Style::new().fg(theme::ACCENT)),
                Status::Identifying => (spinner, Style::new().fg(theme::INFO)),
                Status::Queued => ("…", subdued),
                Status::Failed(_) => ("!", Style::new().fg(theme::DANGER)),
                Status::Stopped => ("■", subdued),
                Status::Settled => (" ", subdued),
            };
            let name_style = match (selected, device.hostname.is_empty()) {
                (true, _) => Style::new().add_modifier(Modifier::BOLD),
                (false, true) => subdued,
                (false, false) => Style::new(),
            };
            let mut spans = vec![
                Span::styled(
                    if selected { "▸ " } else { "  " },
                    Style::new().fg(theme::ACCENT),
                ),
                Span::styled(format!("{status} "), status_style),
                Span::styled(pad(device.label(), name_width), name_style),
                Span::raw("  "),
                Span::styled(pad(&device.address.to_string(), ADDRESS_WIDTH), subdued),
                Span::raw("  "),
            ];
            if wide {
                let (tag, tag_style) = match device.role(self.network.as_ref()) {
                    Some(role) => (role, Style::new().fg(theme::INFO)),
                    None => (device.vendor.as_str(), subdued),
                };
                spans.push(Span::styled(pad(tag, TAG_WIDTH), tag_style));
                spans.push(Span::raw("  "));
            }
            for (column, number) in self
                .columns
                .iter()
                .enumerate()
                .skip(self.column_offset)
                .take(visible)
            {
                let (glyph, style) = match device.port(*number) {
                    Some(_) if ports::needs_review(*number) => ("●", Style::new().fg(theme::WARN)),
                    Some(_) => ("●", Style::new().fg(theme::ACCENT)),
                    // Not scanned yet: unknown, so leave the cell empty.
                    None if device.scanned.is_none() => (" ", subdued),
                    None => ("·", subdued),
                };
                let cursor = selected && column == self.column;
                let style = if cursor {
                    style.add_modifier(Modifier::REVERSED)
                } else {
                    style
                };
                spans.push(Span::raw("    "));
                spans.push(Span::styled(glyph, style));
                spans.push(Span::raw(" "));
                self.hits
                    .add(cell_area(column, row_area.y), Target::Cell(index, column));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), row_area);
        }
    }

    /// The selected device, and the port under the cursor on it.
    fn draw_detail(&self, frame: &mut Frame, area: Rect) {
        let subdued = Style::new().fg(theme::SUBDUED);
        let mut lines = vec![Line::styled("─".repeat(usize::from(area.width)), subdued)];
        if let Some(device) = self.devices.get(self.row) {
            let mut identity = vec![
                Span::styled(
                    format!(" {}", device.label()),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}  {}  {}", device.address, device.mac, device.vendor),
                    subdued,
                ),
            ];
            if let Some(role) = device.role(self.network.as_ref()) {
                identity.push(Span::styled(
                    format!("  {role}"),
                    Style::new().fg(theme::INFO),
                ));
            }
            lines.push(Line::from(identity));
            lines.push(device_summary(device));
            lines.extend(self.port_lines(device));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn port_lines(&self, device: &Device) -> Vec<Line<'static>> {
        let subdued = Style::new().fg(theme::SUBDUED);
        let Some(number) = self.columns.get(self.column).copied() else {
            return Vec::new();
        };
        let Some(port) = device.port(number) else {
            let text = if device.scanned.is_some() {
                format!(" Port {number} is closed or gave no reply on this device.")
            } else {
                format!(" Port {number} hasn't been scanned on this device.")
            };
            let mut spans = vec![Span::styled(text, subdued)];
            spans.extend(self.ping_span(device, number));
            return vec![Line::from(spans)];
        };
        let mut heading = vec![
            Span::styled(
                format!(" Port {number}"),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::styled("  open", Style::new().fg(theme::ACCENT)),
        ];
        if !port.service.is_empty() {
            heading.push(Span::raw(format!("  {}", port.service)));
        }
        if !port.detected.is_empty() {
            heading.push(Span::styled(format!("  {}", port.detected), subdued));
        }
        heading.extend(self.ping_span(device, number));
        let note = ports::note(number);
        let mut text = note.as_ref().map_or_else(
            || "No notes on this port.".to_owned(),
            |note| note.text.to_owned(),
        );
        if port.service == "tcpwrapped" {
            text.push_str(" It accepted the connection, then hung up without saying anything.");
        }
        let color = if note.is_some_and(|note| note.review) {
            Style::new().fg(theme::WARN)
        } else {
            Style::new()
        };
        vec![Line::from(heading), Line::styled(format!(" {text}"), color)]
    }

    fn draw_actions(&mut self, frame: &mut Frame, area: Rect) {
        let mut entries: Vec<(&str, String, Action)> = Vec::new();
        if self.picker.is_some() {
            entries.push(("Enter", "Open this scan".to_owned(), Action::Networks));
            entries.push(("Esc", "Back".to_owned(), Action::Close));
            return self.draw_buttons(frame, area, entries);
        }
        if self.running.is_some() {
            entries.push(("x", "Stop scan".to_owned(), Action::Stop));
        } else {
            entries.push(("s", "Scan network".to_owned(), Action::ScanNetwork));
            if !self.devices.is_empty() {
                entries.push(("r", "Rescan this device".to_owned(), Action::RescanDevice));
            }
            entries.push((
                "d",
                format!("Depth: {}", self.depth.label()),
                Action::CycleDepth,
            ));
        }
        if let Some((_, port)) = self.cursor() {
            entries.push(("p", format!("Ping port {port}"), Action::Ping));
        }
        if let Some(url) = self.selected_url() {
            entries.push(("o", format!("Open {url}"), Action::OpenUrl));
        }
        if self.store.is_some() {
            entries.push(("n", "Networks".to_owned(), Action::Networks));
        }
        if terminal_script().is_some() {
            entries.push(("t", "Terminal".to_owned(), Action::Terminal));
        }
        entries.push(("q", "Close".to_owned(), Action::Close));
        self.draw_buttons(frame, area, entries);
    }

    fn draw_buttons(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        entries: Vec<(&str, String, Action)>,
    ) {
        let mut x = area.x + 1;
        for (key, label, action) in entries {
            let line = Line::from(vec![
                Span::styled(
                    format!("[{key}]"),
                    Style::new().fg(theme::ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(" {label}")),
            ]);
            let width = line.width() as u16;
            if x + width > area.right() {
                break;
            }
            let button = Rect::new(x, area.y, width, 1);
            frame.render_widget(Paragraph::new(line), button);
            self.hits.add(button, Target::Action(action));
            x += width + 2;
        }
    }

    /// Every saved scan, one row per network, most recent first.
    fn draw_picker(&mut self, frame: &mut Frame, area: Rect) {
        let subdued = Style::new().fg(theme::SUBDUED);
        let Some(picker) = &self.picker else {
            return;
        };
        let mut lines = vec![Line::styled(
            " Saved scans, one per network. Each scan replaces the last one of the same network.",
            subdued,
        )];
        if picker.entries.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::raw(
                " Nothing saved yet. Scans are saved when they finish or stop.",
            ));
            frame.render_widget(Paragraph::new(lines), area);
            return;
        }
        lines.push(Line::raw(""));
        let names: Vec<String> = picker.entries.iter().map(Entry::name).collect();
        let name_width = names
            .iter()
            .map(|name| name.chars().count())
            .max()
            .unwrap_or(0)
            .clamp(12, 32);
        // Keep the selected row in view.
        let visible = usize::from(area.height).saturating_sub(lines.len()).max(1);
        let first = picker.row.saturating_sub(visible - 1);
        let mut hits = Vec::new();
        for (index, (entry, name)) in picker
            .entries
            .iter()
            .zip(&names)
            .enumerate()
            .skip(first)
            .take(visible)
        {
            let saved = &entry.saved;
            let Some(network) = &saved.network else {
                continue;
            };
            let selected = index == picker.row;
            let here = self
                .here
                .as_ref()
                .is_some_and(|here| store::same_network(network, &saved.devices, here));
            let open: usize = saved.devices.iter().map(|device| device.ports.len()).sum();
            let when = saved.finished_at.map_or_else(
                || "never finished".to_owned(),
                |at| format!("scanned {}", ago(self.now - at)),
            );
            let mut spans = vec![
                Span::styled(
                    if selected { " ▸ " } else { "   " },
                    Style::new().fg(theme::ACCENT),
                ),
                Span::styled(
                    pad(name, name_width),
                    if selected {
                        Style::new().add_modifier(Modifier::BOLD)
                    } else {
                        Style::new()
                    },
                ),
                Span::raw(format!("  {:<18}", network.cidr())),
                Span::raw(format!(
                    "{:<26}",
                    format!(
                        "{}, {}",
                        count(saved.devices.len(), "device"),
                        count(open, "open port")
                    )
                )),
                Span::styled(when, subdued),
            ];
            if here {
                spans.push(Span::styled(
                    "   you're on this one",
                    Style::new().fg(theme::INFO),
                ));
            }
            let row = area.y + lines.len() as u16;
            hits.push((
                Rect::new(area.x, row, area.width, 1),
                Target::Network(index),
            ));
            lines.push(Line::from(spans));
        }
        frame.render_widget(Paragraph::new(lines), area);
        for (rect, target) in hits {
            if rect.y < area.bottom() {
                self.hits.add(rect, target);
            }
        }
    }

    /// The scan as plain text, for `sonar scan`.
    pub fn report(&self) -> String {
        let mut text = String::new();
        if let Some(network) = &self.network {
            let _ = writeln!(
                text,
                "{} on {}{}, {}",
                network.cidr(),
                network.interface,
                vpn_note(network),
                count(self.devices.len(), "device")
            );
        }
        if let Some(isolation) = Isolation::judge(&self.devices, self.network.as_ref()) {
            let _ = writeln!(text, "{}", isolation.describe());
        }
        for device in &self.devices {
            let tag = device.role(self.network.as_ref()).unwrap_or(&device.vendor);
            let _ = writeln!(
                text,
                "\n{:<15}  {:<20}  {}  {}",
                device.address,
                device.label(),
                device.mac,
                tag
            );
            if let Status::Failed(message) = &device.status {
                let _ = writeln!(text, "  {message}");
            } else if device.ports.is_empty() {
                let _ = writeln!(text, "  no open ports");
            }
            for port in &device.ports {
                let about = if port.detected.is_empty() {
                    ports::note(port.number).map_or("", |note| note.text)
                } else {
                    &port.detected
                };
                let _ = writeln!(
                    text,
                    "  {:>5}  {:<16}  {}",
                    port.number, port.service, about
                );
            }
        }
        text
    }
}

/// A device that just showed up, waiting for its first scan.
fn queued_device(found: scan::Found) -> Device {
    Device {
        address: found.address,
        mac: found.mac,
        vendor: found.vendor,
        hostname: String::new(),
        ports: Vec::new(),
        unanswered: None,
        scanned: None,
        answered: false,
        status: Status::Queued,
    }
}

fn device_summary(device: &Device) -> Line<'static> {
    let results = || match (device.scanned, &device.unanswered) {
        (None, _) => "Not scanned yet. Press r to scan it.".to_owned(),
        (Some(depth), unanswered) => {
            let rest = match unanswered {
                Some(rest) if rest.state == "filtered" => format!(
                    " {} others gave no reply, so a firewall is dropping them.",
                    thousands(rest.count)
                ),
                Some(rest) => format!(" {} others are {}.", thousands(rest.count), rest.state),
                None => String::new(),
            };
            format!(
                "{} found in {}.{rest}",
                count(device.ports.len(), "open port"),
                depth_phrase(depth)
            )
        }
    };
    match &device.status {
        Status::Scanning => Line::raw(" Checking its ports now."),
        Status::Identifying => Line::raw(format!(
            " {} Still identifying what runs on them.",
            results()
        )),
        Status::Queued => Line::raw(" Waiting for its turn."),
        Status::Failed(message) => {
            Line::styled(format!(" {message}"), Style::new().fg(theme::DANGER))
        }
        Status::Stopped => Line::raw(format!(
            " Scan stopped before this device finished. {}",
            results()
        )),
        Status::Settled => Line::raw(format!(" {}", results())),
    }
}

/// ", behind the VPN on utun8" when a VPN owns the default route.
fn vpn_note(network: &Network) -> String {
    network.vpn.as_ref().map_or_else(String::new, |tunnel| {
        format!(", behind the VPN on {tunnel}")
    })
}

fn depth_phrase(depth: Depth) -> &'static str {
    match depth {
        Depth::Common => "the 100 most common",
        Depth::Top1000 => "the top 1,000",
        Depth::All => "all 65,535",
    }
}

/// "1 device", "8 devices".
fn count(number: usize, singular: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {singular}{plural}")
}

fn thousands(number: u32) -> String {
    if number >= 1000 {
        format!("{},{:03}", number / 1000, number % 1000)
    } else {
        number.to_string()
    }
}

fn ago(seconds: i64) -> String {
    match seconds {
        ..60 => "just now".to_owned(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

/// Fit text to exactly `width` columns, with an ellipsis when it's cut.
fn pad(text: &str, width: usize) -> String {
    if text.chars().count() > width {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        format!("{text:<width$}")
    }
}

/// The script that splits a terminal off sonar's pane. Only inside herdr,
/// which tells a plugin pane where its plugin lives.
fn terminal_script() -> Option<std::path::PathBuf> {
    let root = std::env::var_os("HERDR_PLUGIN_ROOT").filter(|root| !root.is_empty())?;
    std::env::var_os("HERDR_PANE_ID").filter(|id| !id.is_empty())?;
    Some(std::path::PathBuf::from(root).join("open-terminal.sh"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Unanswered;
    use crate::nmap::HostScan;
    use ratatui::backend::TestBackend;
    use std::net::Ipv4Addr;
    use std::sync::mpsc;

    fn port(number: u16, service: &str, detected: &str) -> Port {
        Port {
            number,
            service: service.to_owned(),
            detected: detected.to_owned(),
        }
    }

    fn device(last_octet: u8, mac: &str, vendor: &str, hostname: &str, ports: Vec<Port>) -> Device {
        Device {
            address: Ipv4Addr::new(192, 168, 50, last_octet),
            mac: mac.to_owned(),
            vendor: vendor.to_owned(),
            hostname: hostname.to_owned(),
            unanswered: Some(Unanswered {
                state: "filtered".to_owned(),
                count: 1000 - ports.len() as u32,
            }),
            ports,
            scanned: Some(Depth::Top1000),
            answered: false,
            status: Status::Settled,
        }
    }

    /// A home network: router, mesh node, an old box with telnet, phones, this Mac.
    fn sample() -> App {
        let saved = Saved {
            network: Some(Network {
                interface: "en0".to_owned(),
                base: Ipv4Addr::new(192, 168, 50, 0),
                prefix: 24,
                own_address: Ipv4Addr::new(192, 168, 50, 208),
                own_mac: None,
                gateway: Some(Ipv4Addr::new(192, 168, 50, 1)),
                vpn: None,
                gateway_mac: None,
                ssid: None,
            }),
            devices: vec![
                device(
                    1,
                    "7c:10:c9:8a:bb:01",
                    "ASUSTek Computer",
                    "ZenWiFi_XT8-AB01",
                    vec![
                        port(53, "domain", "Cloudflare public DNS"),
                        port(80, "http", ""),
                        port(8443, "ssl/https-alt", ""),
                        port(49152, "", ""),
                    ],
                ),
                device(
                    11,
                    "7c:10:c9:8a:bb:02",
                    "ASUSTek Computer",
                    "",
                    vec![port(80, "http", ""), port(8443, "ssl/https-alt", "")],
                ),
                device(32, "64:41:e6:aa:bb:05", "Unknown maker", "", vec![]),
                device(
                    40,
                    "00:11:32:aa:bb:cc",
                    "Synology",
                    "attic-nas",
                    vec![
                        port(23, "telnet", "BusyBox telnetd"),
                        port(80, "http", "nginx"),
                        port(445, "microsoft-ds", ""),
                    ],
                ),
                device(
                    208,
                    "3a:04:f4:aa:bb:06",
                    "Private Wi-Fi address",
                    "Mac",
                    vec![port(5000, "rtsp", ""), port(7000, "rtsp", "")],
                ),
                device(
                    227,
                    "ce:7f:6c:aa:bb:07",
                    "Private Wi-Fi address",
                    "iPhone",
                    vec![port(62078, "tcpwrapped", "")],
                ),
            ],
            finished_at: Some(1_000),
        };
        let (sender, _receiver) = mpsc::channel();
        let mut app = App::new(saved, None, sender);
        app.tick(1_000 + 200);
        app
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn grid_shows_every_device_against_every_open_port() {
        let mut app = sample();
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("192.168.50.0/24 on en0"), "{screen}");
        assert!(
            screen.contains("6 devices, 12 open ports, 1 worth a look"),
            "{screen}"
        );
        assert!(screen.contains("scanned 3m ago"), "{screen}");
        // The mesh node, the NAS and the iPhone have open ports; .32 is silent.
        assert!(
            screen.contains("Device isolation off: 3 of 4 answered this Mac"),
            "{screen}"
        );
        let header = screen.lines().nth(2).unwrap();
        let columns: Vec<&str> = header.split_whitespace().collect();
        assert_eq!(
            columns,
            [
                "23", "53", "80", "445", "5000", "7000", "8443", "49152", "62078"
            ]
        );
        // The router has 53, 80, 8443 and 49152 open and nothing else.
        let router = screen.lines().nth(3).unwrap();
        assert!(
            router.contains("ZenWiFi_XT8-AB01") && router.contains("Router"),
            "{router}"
        );
        let cells: String = router
            .chars()
            .filter(|glyph| matches!(glyph, '●' | '·'))
            .collect();
        assert_eq!(cells, "·●●···●●·");
    }

    #[test]
    fn detail_follows_the_cursor() {
        let mut app = sample();
        // attic-nas, port 23.
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains("Port 23  open  telnet  BusyBox telnetd"),
            "{screen}"
        );
        assert!(screen.contains("Sends everything unencrypted"), "{screen}");
        assert!(
            screen.contains("3 open ports found in the top 1,000. 997 others gave no reply"),
            "{screen}"
        );

        // One column right is 53, which the NAS doesn't have open.
        app.key(KeyEvent::from(KeyCode::Right));
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains("Port 53 is closed or gave no reply on this device."),
            "{screen}"
        );

        // Port 80 is a web page, so the action row offers to open it.
        app.key(KeyEvent::from(KeyCode::Right));
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains("[o] Open http://192.168.50.40:80"),
            "{screen}"
        );
    }

    #[test]
    fn narrow_panes_scroll_the_port_columns() {
        let mut app = sample();
        for _ in 0..8 {
            app.key(KeyEvent::from(KeyCode::Right));
        }
        let screen = render(&mut app, 60, 16);
        let header = screen.lines().nth(2).unwrap();
        assert!(header.contains('‹') && header.contains("62078"), "{header}");
        assert!(!header.contains(" 23 "), "{header}");
    }

    #[test]
    fn clicking_a_cell_moves_the_cursor_there() {
        let mut app = sample();
        let screen = render(&mut app, 130, 16);
        let row = 3 + 4; // header rows, then the fifth device: this Mac
        let line = screen.lines().nth(row).unwrap();
        let column = line.chars().position(|glyph| glyph == '●').unwrap() as u16;
        app.mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        });
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Port 5000  open  rtsp"), "{screen}");
        assert!(screen.contains("This Mac"), "{screen}");
    }

    #[test]
    fn a_rescan_keeps_old_results_until_new_ones_land() {
        let mut app = sample();
        app.running = Some(Running {
            handle: Handle::Thread(Canceller::default()),
            depth: Depth::Common,
            phase: Phase::Finding,
            done: 0,
            total: 0,
        });
        // The iPhone's address now belongs to a different device.
        app.receive(Update::Seen(scan::Found {
            address: Ipv4Addr::new(192, 168, 50, 1),
            mac: "7c:10:c9:8a:bb:01".to_owned(),
            vendor: "ASUSTek Computer".to_owned(),
        }));
        app.receive(Update::Seen(scan::Found {
            address: Ipv4Addr::new(192, 168, 50, 227),
            mac: "aa:bb:cc:00:11:22".to_owned(),
            vendor: "Unknown maker".to_owned(),
        }));
        // Devices not seen yet stay on screen while the sweep is still going.
        assert_eq!(app.devices.len(), 6);
        assert_eq!(app.running.as_ref().unwrap().total, 2);

        // The sweep ends without the NAS and the others, so they have left.
        app.receive(Update::Swept(vec![
            Ipv4Addr::new(192, 168, 50, 1),
            Ipv4Addr::new(192, 168, 50, 227),
        ]));
        assert_eq!(app.devices.len(), 2);
        assert_eq!(app.devices[0].ports.len(), 4);
        assert_eq!(app.devices[0].status, Status::Queued);
        assert!(app.devices[1].ports.is_empty() && app.devices[1].scanned.is_none());

        app.receive(Update::Ports(
            Ipv4Addr::new(192, 168, 50, 1),
            HostScan {
                hostname: String::new(),
                ports: vec![port(80, "http", "")],
                unanswered: None,
                answered: true,
            },
        ));
        assert_eq!(app.devices[0].hostname, "ZenWiFi_XT8-AB01");
        assert_eq!(app.devices[0].scanned, Some(Depth::Common));
        assert_eq!(app.columns, [80]);

        app.receive(Update::Done {
            error: None,
            stopped: false,
        });
        assert!(app.running.is_none());
        assert_eq!(app.devices[1].status, Status::Stopped);
    }

    #[test]
    fn devices_join_the_grid_one_at_a_time_as_they_show_up() {
        let (sender, _receiver) = mpsc::channel();
        let mut app = App::new(Saved::default(), None, sender);
        app.running = Some(Running {
            handle: Handle::Thread(Canceller::default()),
            depth: Depth::Common,
            phase: Phase::Finding,
            done: 0,
            total: 0,
        });
        let seen = |last_octet: u8| {
            Update::Seen(scan::Found {
                address: Ipv4Addr::new(192, 168, 50, last_octet),
                mac: format!("aa:bb:cc:00:00:{last_octet:02x}"),
                vendor: "Unknown maker".to_owned(),
            })
        };
        // They arrive out of order and land sorted by address.
        app.receive(seen(53));
        app.receive(seen(1));
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Finding devices, 2 so far"), "{screen}");
        // Queued rows carry the "…" mark; the detail panel's lines don't.
        let rows: Vec<&str> = screen
            .lines()
            .filter(|line| line.contains('…') && line.contains("192.168.50."))
            .collect();
        assert!(
            rows.len() == 2
                && rows[0].contains("192.168.50.1 ")
                && rows[1].contains("192.168.50.53"),
            "{screen}"
        );

        // The cursor stays on the first device seen as earlier addresses arrive.
        app.receive(seen(11));
        assert_eq!(
            app.devices[app.row].address,
            Ipv4Addr::new(192, 168, 50, 53)
        );

        // A device can finish while the sweep is still looking for others.
        app.receive(Update::Ports(
            Ipv4Addr::new(192, 168, 50, 1),
            HostScan {
                hostname: String::new(),
                ports: vec![port(80, "http", "")],
                unanswered: None,
                answered: true,
            },
        ));
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Finding devices, 3 so far"), "{screen}");
        assert_eq!(app.columns, [80]);
    }

    fn rescanning_the_router() -> (App, Ipv4Addr) {
        let mut app = sample();
        app.running = Some(Running {
            handle: Handle::Thread(Canceller::default()),
            depth: Depth::Common,
            phase: Phase::Ports,
            done: 0,
            total: 1,
        });
        let router = Ipv4Addr::new(192, 168, 50, 1);
        app.receive(Update::Started(router));
        app.receive(Update::Ports(
            router,
            HostScan {
                hostname: String::new(),
                ports: vec![port(80, "http", ""), port(9100, "jetdirect", "")],
                unanswered: None,
                answered: true,
            },
        ));
        (app, router)
    }

    #[test]
    fn open_ports_show_before_they_are_identified() {
        let (mut app, router) = rescanning_the_router();
        // The first pass is enough to light the cells and name the ports.
        assert_eq!(app.devices[0].status, Status::Identifying);
        assert_eq!(app.running.as_ref().unwrap().done, 0);
        // Columns are now 23, 80, 445, 5000, 7000, 8443, 9100, 62078.
        for _ in 0..6 {
            app.key(KeyEvent::from(KeyCode::Right));
        }
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Port 9100  open  jetdirect"), "{screen}");
        assert!(
            screen.contains(
                "2 open ports found in the 100 most common. Still identifying what runs on them."
            ),
            "{screen}"
        );
        assert!(
            screen.contains("Identifying what runs on the open ports"),
            "{screen}"
        );

        // The second pass names what it could and leaves the other port alone.
        app.receive(Update::Finished(
            router,
            Ok(vec![port(80, "http", "ASUS router httpd")]),
        ));
        assert_eq!(app.devices[0].status, Status::Settled);
        assert_eq!(app.running.as_ref().unwrap().done, 1);
        assert_eq!(
            app.devices[0].ports,
            vec![
                port(80, "http", "ASUS router httpd"),
                port(9100, "jetdirect", "")
            ]
        );
    }

    #[test]
    fn a_failed_second_pass_keeps_the_open_ports() {
        let (mut app, router) = rescanning_the_router();
        app.receive(Update::Finished(
            router,
            Err("Couldn't identify what runs on the open ports. nmap ran out of time.".to_owned()),
        ));
        assert_eq!(app.devices[0].ports.len(), 2);
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains("Couldn't identify what runs on the open ports."),
            "{screen}"
        );
        assert!(
            app.report()
                .contains("Couldn't identify what runs on the open ports."),
            "{}",
            app.report()
        );
        assert!(app.report().contains("9100  jetdirect"), "{}", app.report());
    }

    #[test]
    fn a_ping_result_shows_beside_the_port_it_was_for() {
        let mut app = sample();
        let router = Ipv4Addr::new(192, 168, 50, 1);
        // The router's row, port 53.
        app.key(KeyEvent::from(KeyCode::Right));
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("[p] Ping port 53"), "{screen}");

        app.ping = Some(Ping {
            address: router,
            port: 53,
            reach: None,
        });
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Ping: waiting…"), "{screen}");

        // A reply for a port that isn't the one being pinged changes nothing.
        app.receive(Update::Pinged(router, 80, Reach::Silent));
        let screen = render(&mut app, 130, 16);
        assert!(screen.contains("Ping: waiting…"), "{screen}");

        app.receive(Update::Pinged(
            router,
            53,
            Reach::Answered(std::time::Duration::from_millis(4)),
        ));
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains("Port 53  open  domain  Cloudflare public DNS  Ping: answered in 4 ms"),
            "{screen}"
        );

        // The result belongs to that cell, so it leaves with the cursor.
        app.key(KeyEvent::from(KeyCode::Right));
        let screen = render(&mut app, 130, 16);
        assert!(!screen.contains("Ping: answered"), "{screen}");
    }

    #[test]
    fn a_closed_port_can_be_pinged_too() {
        let mut app = sample();
        let router = Ipv4Addr::new(192, 168, 50, 1);
        // Port 23 is open on the NAS but not on the router.
        app.ping = Some(Ping {
            address: router,
            port: 23,
            reach: None,
        });
        app.receive(Update::Pinged(
            router,
            23,
            Reach::Refused(std::time::Duration::from_millis(2)),
        ));
        let screen = render(&mut app, 130, 16);
        assert!(
            screen.contains(
                "Port 23 is closed or gave no reply on this device.  Ping: refused in 2 ms, so nothing is listening"
            ),
            "{screen}"
        );
    }

    /// `cargo test --locked preview -- --ignored --nocapture` prints the grid with sample data.
    #[test]
    #[ignore]
    fn preview() {
        let mut app = sample();
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        app.key(KeyEvent::from(KeyCode::Down));
        println!("{}", render(&mut app, 130, 16));
    }

    fn scratch_store(name: &str) -> (std::path::PathBuf, Store) {
        let directory =
            std::env::temp_dir().join(format!("sonar-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let store = Store::open(&directory);
        (directory, store)
    }

    /// Same subnet and router address as the sample, different router.
    fn cafe() -> Network {
        let mut network = sample().network.unwrap();
        network.gateway_mac = Some("00:1a:2b:3c:4d:5e".to_owned());
        network.ssid = Some("Corner Cafe".to_owned());
        network
    }

    #[test]
    fn a_scan_on_another_network_starts_from_that_networks_scan() {
        let (directory, store) = scratch_store("switch");
        store
            .save(&Saved {
                network: Some(cafe()),
                devices: vec![device(1, "00:1a:2b:3c:4d:5e", "", "cafe-gw", vec![])],
                finished_at: Some(50),
            })
            .unwrap();
        let mut app = sample();
        app.store = Some(store);
        app.saves = false;
        app.start(scan::Target::Network);
        app.stop();
        app.receive(Update::Network(cafe()));
        // Home's six devices are gone: the cafe's one scan is on screen.
        let names: Vec<&str> = app.devices.iter().map(Device::label).collect();
        assert_eq!(names, ["cafe-gw"]);
        assert!(render(&mut app, 130, 16).contains("Corner Cafe"));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_networks_list_opens_another_networks_scan() {
        let (directory, store) = scratch_store("list");
        let mut home = sample();
        let home_saved = Saved {
            network: home.network.clone(),
            devices: home.devices.clone(),
            finished_at: Some(100),
        };
        store.save(&home_saved).unwrap();
        store
            .save(&Saved {
                network: Some(cafe()),
                devices: vec![device(1, "00:1a:2b:3c:4d:5e", "", "cafe-gw", vec![])],
                finished_at: Some(50),
            })
            .unwrap();
        home.store = Some(store);
        // Detection finds the router's MAC, which tells the two apart.
        let mut here = home.network.clone().unwrap();
        here.gateway_mac = Some("7c:10:c9:8a:bb:01".to_owned());
        home.set_here(Some(here));
        home.tick(200);

        home.key(KeyEvent::from(KeyCode::Char('n')));
        let list = render(&mut home, 130, 16);
        assert!(list.contains("Corner Cafe"), "{list}");
        assert!(list.contains("ZenWiFi_XT8-AB01"), "{list}");
        assert!(list.contains("you're on this one"), "{list}");
        // Home is most recent, so the cafe is the second row.
        home.key(KeyEvent::from(KeyCode::Down));
        home.key(KeyEvent::from(KeyCode::Enter));
        let grid = render(&mut home, 130, 16);
        assert!(grid.contains("cafe-gw"), "{grid}");
        assert!(grid.contains("not the network you're on"), "{grid}");
        let _ = std::fs::remove_dir_all(&directory);
    }
}
