//! The home board: everything running, agents and containers, most urgent
//! first. `Board::ingest*` turns feeds into lanes; `Board::draw` only reads
//! them and records click targets.

pub mod containers;
pub mod host;
pub mod journal;
pub mod model;
pub mod summary;

use crate::theme;
use containers::{Container, Verb};
use host::{Agent, AgentTarget, Labels, Machine};
use model::{Change, Observed, PaneKey, Segment, Status, Transition};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Paragraph};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Timeline windows, narrowest first. `+` zooms in, `-` zooms out.
pub const WINDOWS: [i64; 7] = [300, 900, 1800, 3600, 3 * 3600, 8 * 3600, 24 * 3600];
const DEFAULT_WINDOW: usize = 2;

/// Session key for container histories. Herdr sessions are socket paths, so
/// this never collides with one.
const DOCKER: &str = "docker";
/// A line of the lane list: a lane by index, or a section title.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Lane(usize),
    Section(String),
}

/// Session key prefix for agents on a saved SSH machine: `machine:<id>`.
const MACHINE: &str = "machine:";

fn machine_session(id: &str) -> String {
    format!("{MACHINE}{id}")
}

/// Agents on a saved SSH machine. No hook journals them here, so their
/// history is what this board saw while open.
#[derive(Default)]
struct Remote {
    label: String,
    agents: Option<Vec<Agent>>,
    /// Why the last poll failed. The last agents stay listed meanwhile.
    error: Option<String>,
    labels: Labels,
    observed: HashMap<String, Observed>,
    memory: Vec<Transition>,
}

/// Record every status change and closed pane in `agents` against `observed`.
fn observe(
    agents: &[Agent],
    session: &str,
    observed: &mut HashMap<String, Observed>,
    memory: &mut Vec<Transition>,
    now: i64,
) {
    let live: HashSet<&str> = agents.iter().map(|a| a.target.pane_id.as_str()).collect();
    observed.retain(|pane, _| {
        let keep = live.contains(pane.as_str());
        if !keep {
            memory.push(Transition {
                at: now,
                session: session.to_owned(),
                pane_id: pane.clone(),
                workspace_id: None,
                agent: None,
                change: Change::Closed,
            });
        }
        keep
    });
    for agent in agents {
        let keep = observed
            .get(&agent.target.pane_id)
            .is_some_and(|seen| seen.status == agent.status);
        if !keep {
            memory.push(Transition {
                at: now,
                session: session.to_owned(),
                pane_id: agent.target.pane_id.clone(),
                workspace_id: Some(agent.workspace_id.clone()),
                agent: agent.agent.clone(),
                change: Change::Status(agent.status),
            });
            observed.insert(
                agent.target.pane_id.clone(),
                Observed {
                    status: agent.status,
                    since: now,
                },
            );
        }
    }
}

/// Everything one herdr poll learned. `agents: None` means the server did not answer.
#[derive(Default)]
pub struct Feed {
    pub agents: Option<Vec<Agent>>,
    pub labels: Option<Labels>,
    pub transitions: Vec<Transition>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Container,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// Stable identity for selection; unique even when a pane id was reused.
    pub id: String,
    pub kind: Kind,
    pub session: String,
    /// Pane id for agents, container id for containers.
    pub pane_id: String,
    pub name: String,
    pub place: String,
    pub title: Option<String>,
    /// Containers: docker's own word for the state (`up`, `exited 1`, `paused`).
    pub state: Option<String>,
    /// Current status while the pane or container still exists.
    pub live: Option<Status>,
    /// Containers: when docker says the current state began. A restart
    /// between two polls never shows as a status change, so this beats the
    /// timeline for "up 2m".
    pub since: Option<i64>,
    pub segments: Vec<Segment>,
}

impl Lane {
    /// How long the current status has held (0 for lanes that are gone).
    pub fn current_for(&self, now: i64) -> i64 {
        let Some(status) = self.live else {
            return 0;
        };
        let segment = self
            .segments
            .last()
            .filter(|last| last.status == status)
            .map(|last| last.start);
        // The later start wins: docker's catches a restart the board missed,
        // the board's catches a status change docker doesn't time, such as a
        // running container turning unhealthy.
        match (self.since, segment) {
            (Some(since), Some(start)) => now - since.max(start),
            (Some(since), None) => now - since,
            (None, Some(start)) => now - start,
            (None, None) => 0,
        }
        .max(0)
    }

    fn last_activity(&self) -> i64 {
        self.segments.last().map_or(0, |segment| segment.end)
    }
}

/// Lanes for every live agent plus every journaled pane active since `from`,
/// most urgent first. Live agents belong to `session`.
pub fn build_lanes(
    transitions: &[Transition],
    agents: Option<&[Agent]>,
    session: &str,
    observed: &HashMap<String, Observed>,
    labels: &Labels,
    now: i64,
    from: i64,
) -> Vec<Lane> {
    let grouped = model::histories(transitions);
    let horizon = transitions.iter().map(|t| t.at).max().unwrap_or(now);
    let mut lanes = Vec::new();
    let mut used = HashSet::new();
    let no_labels = Labels::default();
    for agent in agents.unwrap_or_default() {
        let key = PaneKey::new(session, &agent.target.pane_id);
        let index = grouped.current.get(&key).copied();
        used.extend(index);
        let past = index.map_or(&[][..], |index| grouped.panes[index].1.as_slice());
        let live = observed
            .get(&agent.target.pane_id)
            .copied()
            .unwrap_or(Observed {
                status: agent.status,
                since: now,
            });
        lanes.push(Lane {
            id: format!("{}\u{0}{}", key.session, key.pane_id),
            kind: Kind::Agent,
            session: key.session,
            pane_id: key.pane_id,
            name: agent
                .agent
                .clone()
                .or_else(|| last_name(past))
                .unwrap_or_else(|| "agent".into()),
            place: labels.place(Some(&agent.workspace_id), agent.tab_id.as_deref()),
            title: agent.title.clone(),
            state: None,
            live: Some(agent.status),
            since: None,
            segments: model::segments(past, Some(live), now, horizon),
        });
    }
    for (index, (key, past)) in grouped.panes.iter().enumerate() {
        if used.contains(&index) || past.is_empty() {
            continue;
        }
        let segments = model::segments(past, None, now, horizon);
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            continue;
        };
        if last.end < from {
            continue;
        }
        lanes.push(Lane {
            id: format!("{}\u{0}{}\u{0}{}", key.session, key.pane_id, first.start),
            kind: Kind::Agent,
            session: key.session.clone(),
            pane_id: key.pane_id.clone(),
            name: last_name(past).unwrap_or_else(|| "agent".into()),
            // Labels come from the current server; another session's ids
            // would pick up the wrong names, so show those raw.
            place: if key.session == session {
                labels
            } else {
                &no_labels
            }
            .place(
                past.iter().rev().find_map(|t| t.workspace_id.as_deref()),
                None,
            ),
            title: None,
            state: None,
            live: None,
            since: None,
            segments,
        });
    }
    sort_lanes(&mut lanes, now);
    lanes
}

/// What the board saw of one container while it was open.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    observed: Observed,
    state: String,
    /// When the board itself saw the container change state.
    changed: Option<i64>,
}

/// Lanes for containers that are up, need you, or stopped inside the window,
/// plus removed containers whose history reaches into it.
pub fn build_container_lanes(
    history: &[Transition],
    containers: &[Container],
    seen: &HashMap<String, Seen>,
    now: i64,
    from: i64,
) -> Vec<Lane> {
    let grouped = model::histories(history);
    let mut lanes = Vec::new();
    let mut used = HashSet::new();
    for container in containers {
        let key = PaneKey::new(DOCKER, &container.id);
        let index = grouped.current.get(&key).copied();
        used.extend(index);
        let (status, label) = container.status(now);
        let seen = seen.get(&container.id);
        // Stopped containers are history: show them while the stop is in view.
        let recent = |at: Option<i64>| at.is_some_and(|at| at >= from);
        let visible = container.is_up()
            || status != Status::Idle
            || recent(container.since())
            || recent(seen.and_then(|seen| seen.changed));
        if !visible {
            continue;
        }
        let past = index.map_or(&[][..], |index| grouped.panes[index].1.as_slice());
        let live = seen.map_or(
            Observed {
                status,
                since: container.since().unwrap_or(now).min(now),
            },
            |seen| seen.observed,
        );
        lanes.push(Lane {
            id: format!("{DOCKER}\u{0}{}", container.id),
            kind: Kind::Container,
            session: DOCKER.into(),
            pane_id: container.id.clone(),
            name: container.name.clone(),
            place: container.place(),
            title: Some(container.image.clone()),
            state: Some(label),
            live: Some(status),
            since: container.since().filter(|at| *at <= now),
            segments: model::segments(past, Some(live), now, now),
        });
    }
    for (index, (key, past)) in grouped.panes.iter().enumerate() {
        if used.contains(&index) || past.is_empty() {
            continue;
        }
        let segments = model::segments(past, None, now, now);
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            continue;
        };
        if last.end < from {
            continue;
        }
        lanes.push(Lane {
            id: format!("{DOCKER}\u{0}{}\u{0}{}", key.pane_id, first.start),
            kind: Kind::Container,
            session: DOCKER.into(),
            pane_id: key.pane_id.clone(),
            name: last_name(past).unwrap_or_else(|| "container".into()),
            place: String::new(),
            title: None,
            state: Some("removed".into()),
            live: None,
            since: None,
            segments,
        });
    }
    sort_lanes(&mut lanes, now);
    lanes
}

fn sort_lanes(lanes: &mut [Lane], now: i64) {
    lanes.sort_by(|a, b| {
        model::urgency(a.live, a.current_for(now))
            .cmp(&model::urgency(b.live, b.current_for(now)))
            .then_with(|| b.last_activity().cmp(&a.last_activity()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn last_name(past: &[&Transition]) -> Option<String> {
    past.iter().rev().find_map(|t| t.agent.clone())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Lane(String),
    ZoomIn,
    ZoomOut,
    Open,
    /// A verb button; it does what pressing its key does.
    Key(char),
    Confirm,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Quit,
    Jump(AgentTarget),
    Pause(AgentTarget),
    Resume(AgentTarget),
    Delete(AgentTarget),
    Container(Verb, ContainerRef),
    /// Open the Docker screen on this container.
    Inspect(ContainerRef),
    Docker,
}

/// A destructive action waiting for `y`.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    Agent(AgentTarget),
    Container(Verb, ContainerRef),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum DockerState {
    /// No answer yet.
    #[default]
    Unknown,
    Ready,
    Unavailable(String),
}

pub struct Board {
    feed: Feed,
    /// Socket of the server this board watches; live agents belong to it.
    session: String,
    /// Changes this board saw itself, merged with the journal so the board
    /// still works when the hook lags or recording is off.
    memory: Vec<Transition>,
    history: Vec<Transition>,
    labels: Labels,
    observed: HashMap<String, Observed>,
    containers: Vec<Container>,
    docker: DockerState,
    /// Container history: what docker reported when first seen, then every
    /// change this board saw. Containers have no hook, so nothing is journaled.
    docker_memory: Vec<Transition>,
    docker_seen: HashMap<String, Seen>,
    /// Containers whose start and finish times are already in `docker_memory`.
    backfilled: HashSet<String>,
    lanes: Vec<Lane>,
    selected: Option<String>,
    /// Until the user picks a lane, the selection follows the most urgent one
    /// so Enter always opens whoever has waited longest.
    pinned: bool,
    pending: Option<Pending>,
    zoom: usize,
    scroll: usize,
    hits: Vec<(Rect, Hit)>,
    now: i64,
    recording: bool,
    pub notice: Option<String>,
    /// Saved SSH machines by profile id.
    remotes: BTreeMap<String, Remote>,
}

impl Board {
    pub fn new(recording: bool, session: String) -> Self {
        Self {
            feed: Feed::default(),
            session,
            memory: Vec::new(),
            history: Vec::new(),
            labels: Labels::default(),
            observed: HashMap::new(),
            containers: Vec::new(),
            docker: DockerState::Unknown,
            docker_memory: Vec::new(),
            docker_seen: HashMap::new(),
            backfilled: HashSet::new(),
            lanes: Vec::new(),
            selected: None,
            pinned: false,
            pending: None,
            zoom: DEFAULT_WINDOW,
            scroll: 0,
            hits: Vec::new(),
            now: 0,
            recording,
            notice: None,
            remotes: BTreeMap::new(),
        }
    }

    fn window(&self) -> i64 {
        WINDOWS[self.zoom]
    }

    fn cutoff(now: i64) -> i64 {
        // Nothing older than the widest window is ever drawn, so an open board
        // holds at most a day of its own observations.
        now - WINDOWS[WINDOWS.len() - 1]
    }

    pub fn ingest(&mut self, feed: Feed, now: i64) {
        if let Some(agents) = &feed.agents {
            observe(
                agents,
                &self.session,
                &mut self.observed,
                &mut self.memory,
                now,
            );
        }
        if let Some(labels) = &feed.labels {
            self.labels = labels.clone();
        }
        model::prune(&mut self.memory, Self::cutoff(now));
        self.feed = feed;
        let mut history = self.feed.transitions.clone();
        history.extend(self.memory.iter().cloned());
        // Stable: at equal times the journal stays ahead of what we observed.
        history.sort_by_key(|transition| transition.at);
        self.history = history;
        self.tick(now);
    }

    /// The saved machines to watch. Dropped machines lose their lanes.
    pub fn set_machines(&mut self, machines: Vec<Machine>, now: i64) {
        self.remotes
            .retain(|id, _| machines.iter().any(|machine| &machine.id == id));
        for machine in machines {
            self.remotes.entry(machine.id).or_default().label = machine.label;
        }
        self.tick(now);
    }

    /// The saved machine's label, or its id when it isn't known.
    pub fn machine_label(&self, id: &str) -> String {
        self.remotes
            .get(id)
            .map_or_else(|| id.to_owned(), |remote| remote.label.clone())
    }

    /// One poll of a saved machine: its agents and, now and then, its labels.
    pub fn ingest_remote(
        &mut self,
        id: &str,
        result: Result<(Vec<Agent>, Option<Labels>), String>,
        now: i64,
    ) {
        let Some(remote) = self.remotes.get_mut(id) else {
            return;
        };
        match result {
            Ok((agents, labels)) => {
                observe(
                    &agents,
                    &machine_session(id),
                    &mut remote.observed,
                    &mut remote.memory,
                    now,
                );
                remote.agents = Some(agents);
                remote.error = None;
                if let Some(labels) = labels {
                    remote.labels = labels;
                }
            }
            Err(error) => remote.error = Some(error),
        }
        model::prune(&mut remote.memory, Self::cutoff(now));
        self.tick(now);
    }

    pub fn ingest_containers(&mut self, result: Result<Vec<Container>, String>, now: i64) {
        let containers = match result {
            Ok(containers) => containers,
            Err(error) => {
                self.docker = DockerState::Unavailable(error);
                self.tick(now);
                return;
            }
        };
        self.docker = DockerState::Ready;
        let transition = |at, id: &str, name: &str, change| Transition {
            at,
            session: DOCKER.into(),
            pane_id: id.into(),
            workspace_id: None,
            agent: Some(name.into()),
            change,
        };
        let live: HashSet<&str> = containers.iter().map(|c| c.id.as_str()).collect();
        let memory = &mut self.docker_memory;
        self.docker_seen.retain(|id, _| {
            let keep = live.contains(id.as_str());
            if !keep {
                memory.push(transition(now, id, "", Change::Closed));
            }
            keep
        });
        self.backfilled.retain(|id| live.contains(id.as_str()));
        for container in &containers {
            let (status, _) = container.status(now);
            // Docker knows when the container started and stopped; give the
            // lane that history once, even though the board opened later.
            // A paused container ran until some unknown moment, so it gets no
            // backfill: its lane starts when the board first sees it.
            if container.state == "paused" {
                self.backfilled.insert(container.id.clone());
            }
            if !self.backfilled.contains(&container.id) {
                if let Some(started) = container.times.started {
                    self.backfilled.insert(container.id.clone());
                    self.docker_memory.push(transition(
                        started,
                        &container.id,
                        &container.name,
                        Change::Status(Status::Working),
                    ));
                    if let Some(finished) = container.times.finished.filter(|at| *at >= started) {
                        if !container.is_up() {
                            self.docker_memory.push(transition(
                                finished,
                                &container.id,
                                &container.name,
                                Change::Status(status),
                            ));
                        }
                    }
                }
            }
            let previous = self.docker_seen.get(&container.id);
            if previous.is_some_and(|seen| seen.observed.status == status) {
                if let Some(seen) = self.docker_seen.get_mut(&container.id) {
                    seen.state.clone_from(&container.state);
                }
                continue;
            }
            // A new docker state happened when docker says it did; a status
            // that changed with the state unchanged (a failure going stale)
            // changed now.
            let state_changed = previous.is_none_or(|seen| seen.state != container.state);
            let at = if state_changed {
                container
                    .since()
                    .filter(|at| {
                        *at <= now && previous.is_none_or(|seen| *at >= seen.observed.since)
                    })
                    .unwrap_or(now)
            } else {
                now
            };
            self.docker_memory.push(transition(
                at,
                &container.id,
                &container.name,
                Change::Status(status),
            ));
            let changed = previous.map(|_| now);
            self.docker_seen.insert(
                container.id.clone(),
                Seen {
                    observed: Observed { status, since: at },
                    state: container.state.clone(),
                    changed,
                },
            );
        }
        self.docker_memory.sort_by_key(|transition| transition.at);
        model::prune(&mut self.docker_memory, Self::cutoff(now));
        self.containers = containers;
        self.tick(now);
    }

    /// Rebuild lanes for the current clock.
    pub fn tick(&mut self, now: i64) {
        self.now = now;
        let from = now - self.window();
        let mut lanes = build_lanes(
            &self.history,
            self.feed.agents.as_deref(),
            &self.session,
            &self.observed,
            &self.labels,
            now,
            from,
        );
        for (id, remote) in &self.remotes {
            lanes.extend(build_lanes(
                &remote.memory,
                remote.agents.as_deref(),
                &machine_session(id),
                &remote.observed,
                &remote.labels,
                now,
                from,
            ));
        }
        lanes.extend(build_container_lanes(
            &self.docker_memory,
            &self.containers,
            &self.docker_seen,
            now,
            from,
        ));
        self.lanes = lanes;
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|id| self.lanes.iter().any(|lane| &lane.id == id));
        if !still_there || !self.pinned {
            self.selected = self.most_urgent().map(|lane| lane.id.clone());
        }
        let stale = match &self.pending {
            Some(Pending::Agent(target)) => self
                .selected_agent()
                .is_none_or(|agent| &agent.target != target),
            Some(Pending::Container(_, target)) => self
                .selected_container()
                .is_none_or(|container| container.id != target.id),
            None => false,
        };
        if stale {
            self.pending = None;
            self.notice = Some("Cancelled. The selection is no longer available.".into());
        }
    }

    /// The lane to start on: agents and containers compete on urgency, and
    /// agents win ties because they come first.
    fn most_urgent(&self) -> Option<&Lane> {
        self.lanes
            .iter()
            .min_by_key(|lane| model::urgency(lane.live, lane.current_for(self.now)))
    }

    fn selected_index(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        self.lanes.iter().position(|lane| &lane.id == id)
    }

    fn selected_lane(&self) -> Option<&Lane> {
        self.selected_index().map(|index| &self.lanes[index])
    }

    fn selected_agent(&self) -> Option<&Agent> {
        let lane = self.selected_lane()?;
        if lane.kind != Kind::Agent || lane.live.is_none() {
            return None;
        }
        let agents = match lane.session.strip_prefix(MACHINE) {
            Some(id) => self.remotes.get(id)?.agents.as_ref()?,
            None => self.feed.agents.as_ref()?,
        };
        agents
            .iter()
            .find(|agent| agent.target.pane_id == lane.pane_id)
    }

    fn selected_container(&self) -> Option<&Container> {
        let lane = self.selected_lane()?;
        if lane.kind != Kind::Container || lane.live.is_none() {
            return None;
        }
        self.containers
            .iter()
            .find(|container| container.id == lane.pane_id)
    }

    /// The verbs for the selected lane, keyed as they are in the action row.
    fn verbs(&self) -> Vec<(char, &'static str)> {
        if self.selected_agent().is_some() {
            return vec![('p', "Pause"), ('r', "Resume"), ('d', "Delete")];
        }
        self.selected_container()
            .map(|container| {
                Verb::available(container)
                    .into_iter()
                    .map(|(key, verb)| (key, verb.label()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `p`, `r` or `d` on the selected lane.
    fn verb(&mut self, key: char) -> Outcome {
        if let Some(agent) = self.selected_agent() {
            let target = agent.target.clone();
            self.pinned = true;
            return match key {
                'p' => Outcome::Pause(target),
                'r' => Outcome::Resume(target),
                'd' => {
                    self.pending = Some(Pending::Agent(target));
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            };
        }
        let Some(container) = self.selected_container() else {
            return Outcome::Stay;
        };
        let target = ContainerRef {
            id: container.id.clone(),
            name: container.name.clone(),
        };
        let Some((_, verb)) = Verb::available(container)
            .into_iter()
            .find(|(bound, _)| *bound == key)
        else {
            return Outcome::Stay;
        };
        self.pinned = true;
        if verb.destructive() {
            self.pending = Some(Pending::Container(verb, target));
            return Outcome::Stay;
        }
        Outcome::Container(verb, target)
    }

    fn confirm(&mut self) -> Outcome {
        match self.pending.take() {
            Some(Pending::Agent(target)) => Outcome::Delete(target),
            Some(Pending::Container(verb, target)) => Outcome::Container(verb, target),
            None => Outcome::Stay,
        }
    }

    fn select_offset(&mut self, delta: isize) {
        if self.lanes.is_empty() {
            return;
        }
        self.pinned = true;
        let current = self.selected_index().unwrap_or(0) as isize;
        let next = (current.saturating_add(delta)).clamp(0, self.lanes.len() as isize - 1) as usize;
        self.selected = Some(self.lanes[next].id.clone());
    }

    /// Cycle through lanes that are waiting on a human, in board order.
    fn next_waiting(&mut self) {
        let waiting: Vec<usize> = (0..self.lanes.len())
            .filter(|&i| self.lanes[i].live.is_some_and(Status::waiting))
            .collect();
        self.pinned = true;
        let current = self.selected_index();
        let next = waiting
            .iter()
            .find(|&&i| current.is_none_or(|current| i > current))
            .or(waiting.first());
        if let Some(&next) = next {
            self.selected = Some(self.lanes[next].id.clone());
        }
    }

    /// Enter: jump to an agent, or open a container in the Docker screen.
    fn open(&self) -> Outcome {
        match self.selected_lane() {
            Some(lane) if lane.live.is_none() => Outcome::Stay,
            Some(lane) if lane.kind == Kind::Agent => self
                .selected_agent()
                .map_or(Outcome::Stay, |agent| Outcome::Jump(agent.target.clone())),
            Some(lane) => Outcome::Inspect(ContainerRef {
                id: lane.pane_id.clone(),
                name: lane.name.clone(),
            }),
            None => Outcome::Stay,
        }
    }

    fn zoom_by(&mut self, delta: isize) {
        self.zoom = (self.zoom as isize + delta).clamp(0, WINDOWS.len() as isize - 1) as usize;
        self.tick(self.now);
    }

    pub fn key(&mut self, code: crossterm::event::KeyCode) -> Outcome {
        use crossterm::event::KeyCode;
        self.notice = None;
        if self.pending.is_some() {
            match code {
                KeyCode::Char('y') => return self.confirm(),
                KeyCode::Char('n' | 'q') | KeyCode::Esc => self.pending = None,
                _ => {}
            }
            return Outcome::Stay;
        }
        match code {
            KeyCode::Char('q') | KeyCode::Esc => return Outcome::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.select_offset(-1),
            KeyCode::Down | KeyCode::Char('j') => self.select_offset(1),
            KeyCode::Home | KeyCode::Char('g') => self.select_offset(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.select_offset(isize::MAX / 2),
            KeyCode::Char('n') | KeyCode::Tab => self.next_waiting(),
            KeyCode::Char('+') | KeyCode::Char('=') => self.zoom_by(-1),
            KeyCode::Char('-') | KeyCode::Char('_') => self.zoom_by(1),
            KeyCode::Enter | KeyCode::Char(' ') => return self.open(),
            KeyCode::Char('D') => return Outcome::Docker,
            KeyCode::Char(key @ ('p' | 'r' | 'd')) => return self.verb(key),
            KeyCode::Delete => return self.verb('d'),
            _ => {}
        }
        Outcome::Stay
    }

    pub fn click(&mut self, column: u16, row: u16) -> Outcome {
        self.notice = None;
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, hit)| hit.clone());
        match hit {
            Some(Hit::Confirm) => return self.confirm(),
            Some(Hit::Cancel) => self.pending = None,
            _ if self.pending.is_some() => {}
            Some(Hit::Key(key)) => return self.verb(key),
            Some(Hit::Open) => return self.open(),
            Some(Hit::Lane(id)) if self.selected.as_ref() == Some(&id) => return self.open(),
            Some(Hit::Lane(id)) => {
                self.pinned = true;
                self.selected = Some(id);
            }
            Some(Hit::ZoomIn) => self.zoom_by(-1),
            Some(Hit::ZoomOut) => self.zoom_by(1),
            None => {}
        }
        Outcome::Stay
    }

    pub fn wheel(&mut self, delta: isize) {
        if self.pending.is_none() {
            self.select_offset(delta);
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        frame.render_widget(Block::new().style(Style::new().bg(Color::Reset)), area);
        let [header, _, axis, body, detail, actions, totals, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_header(frame, header);
        if self.lanes.is_empty() {
            self.draw_empty(frame, body);
        } else {
            let columns = Columns::new(axis.width);
            self.draw_axis(frame, axis, &columns);
            self.draw_lanes(frame, body, &columns);
            if let Some(lane) = self.selected_lane().cloned() {
                self.draw_detail(frame, detail, &lane);
                if lane.live.is_some() {
                    self.draw_actions(frame, actions, lane.kind);
                }
            }
        }
        self.draw_totals(frame, totals);
        self.draw_keys(frame, keys);
    }

    /// Counts for both sections. `compact` drops the words for narrow panes.
    fn header(&self, compact: bool) -> Line<'static> {
        let count = |kind: Kind, pick: fn(Status) -> bool| {
            self.lanes
                .iter()
                .filter(|lane| lane.kind == kind && lane.live.is_some_and(pick))
                .count()
        };
        let urgent = color(Status::Blocked).add_modifier(Modifier::BOLD);
        let muted = Style::new().fg(MUTED);
        let word = |text: &'static str| if compact { "" } else { text };
        let agents = count(Kind::Agent, |_| true);
        let working = count(Kind::Agent, |s| s == Status::Working);
        let waiting = count(Kind::Agent, Status::waiting);
        let mut spans = vec![
            Span::styled(format!(" {agents} agents  "), Style::new().bold()),
            Span::styled(glyph(Status::Working), color(Status::Working)),
            Span::raw(format!(" {working}{}  ", word(" working"))),
        ];
        if waiting > 0 {
            spans.push(Span::styled(
                format!(
                    "{} {waiting}{}",
                    glyph(Status::Blocked),
                    word(" waiting on you")
                ),
                urgent,
            ));
        } else if !compact {
            spans.push(Span::styled("nobody waiting", muted));
        }
        let unreachable: Vec<&str> = self
            .remotes
            .values()
            .filter(|remote| remote.error.is_some())
            .map(|remote| remote.label.as_str())
            .collect();
        if !unreachable.is_empty() {
            spans.push(Span::styled(
                format!("  {} unreachable", unreachable.join(", ")),
                Style::new().fg(theme::WARN),
            ));
        }
        spans.push(Span::styled(
            if compact { "  │  " } else { "   │   " },
            muted,
        ));
        match &self.docker {
            DockerState::Unknown => spans.push(Span::styled("containers…", muted)),
            DockerState::Unavailable(_) => spans.push(Span::styled("docker unavailable", muted)),
            DockerState::Ready => {
                let running = self
                    .containers
                    .iter()
                    .filter(|c| c.state == "running")
                    .count();
                let trouble = count(Kind::Container, |s| s == Status::Blocked);
                spans.push(Span::styled(
                    format!("{} containers  ", self.containers.len()),
                    Style::new().bold(),
                ));
                spans.push(Span::styled(glyph(Status::Working), color(Status::Working)));
                spans.push(Span::raw(format!(" {running}{}", word(" running"))));
                if trouble > 0 {
                    spans.push(Span::styled(
                        format!(
                            "  {} {trouble}{}",
                            glyph(Status::Blocked),
                            word(" need you")
                        ),
                        urgent,
                    ));
                }
            }
        }
        Line::from(spans)
    }

    fn draw_header(&mut self, frame: &mut Frame, area: Rect) {
        let label = format!(" {} ", model::format_short(self.window()));
        let zoom = label.len() as u16 + 6;
        let fits = |line: &Line, extra: u16| line.width() as u16 + extra <= area.width;
        let full = self.header(false);
        let line = if fits(&full, zoom + 2) || fits(&full, 0) && !fits(&self.header(true), zoom + 2)
        {
            full
        } else {
            self.header(true)
        };
        // The zoom buttons go only where they cannot cover a count; +/- and
        // the axis labels still show and change the window.
        let show_zoom = fits(&line, zoom + 2);
        frame.render_widget(Paragraph::new(line), area);
        if show_zoom {
            let x = area.right() - zoom - 1;
            let minus = Rect::new(x, area.y, 3, 1);
            let plus = Rect::new(x + 3 + label.len() as u16, area.y, 3, 1);
            let button = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("[-]", button),
                    Span::styled(label, Style::new().bold()),
                    Span::styled("[+]", button),
                ])),
                Rect::new(x, area.y, zoom, 1),
            );
            self.hits.push((minus, Hit::ZoomOut));
            self.hits.push((plus, Hit::ZoomIn));
        }
    }

    fn draw_axis(&self, frame: &mut Frame, area: Rect, columns: &Columns) {
        let Some(track) = columns.track(area) else {
            return;
        };
        let width = track.width as usize;
        let mut ruler = vec![' '; width];
        let mut put = |at: usize, text: &str| {
            for (i, ch) in text.chars().enumerate() {
                if let Some(slot) = ruler.get_mut(at + i) {
                    *slot = ch;
                }
            }
        };
        let start = format!("-{}", model::format_short(self.window()));
        let half = self.window() / 2;
        // 5m halves to 2m30s; the short form would round it to a wrong "2m".
        let middle = if half < 3600 && half % 60 != 0 {
            format!("-{}", model::format_duration(half))
        } else {
            format!("-{}", model::format_short(half))
        };
        put(0, &start);
        if width > 24 {
            put(width / 2 - middle.len() / 2, &middle);
        }
        put(width.saturating_sub(3), "now");
        frame.render_widget(
            Paragraph::new(ruler.into_iter().collect::<String>()).style(Style::new().fg(MUTED)),
            track,
        );
        if columns.busy > 0 {
            let x = track.right() + 1;
            frame.render_widget(
                Paragraph::new("busy").style(Style::new().fg(MUTED)),
                Rect::new(x, area.y, columns.busy, 1),
            );
        }
    }

    /// Display rows in lane order: this server's agents, then a section per
    /// saved machine (shown even with no agents, so you can tell it's
    /// connected), then the containers.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.lanes.len() + self.remotes.len() + 1);
        let in_section = |session: &str| -> Vec<Row> {
            self.lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| lane.kind == Kind::Agent && lane.session == session)
                .map(|(index, _)| Row::Lane(index))
                .collect()
        };
        rows.extend(
            self.lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| lane.kind == Kind::Agent && !lane.session.starts_with(MACHINE))
                .map(|(index, _)| Row::Lane(index)),
        );
        for (id, remote) in &self.remotes {
            let lanes = in_section(&machine_session(id));
            let state = match (&remote.error, &remote.agents) {
                (Some(_), _) if lanes.is_empty() => " · unreachable",
                (Some(_), _) => " · unreachable, last known",
                (None, None) => " · connecting…",
                (None, Some(_)) if lanes.is_empty() => " · no agents",
                (None, Some(_)) => "",
            };
            rows.push(Row::Section(format!(" {}{state} ", remote.label)));
            rows.extend(lanes);
        }
        let containers: Vec<Row> = self
            .lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.kind == Kind::Container)
            .map(|(index, _)| Row::Lane(index))
            .collect();
        if !containers.is_empty() && !rows.is_empty() {
            rows.push(Row::Section(" containers ".into()));
        }
        rows.extend(containers);
        rows
    }

    fn draw_lanes(&mut self, frame: &mut Frame, area: Rect, columns: &Columns) {
        let height = area.height as usize;
        let rows = self.rows();
        let selected = self.selected_index().unwrap_or(0);
        let selected_row = rows
            .iter()
            .position(|row| *row == Row::Lane(selected))
            .unwrap_or(0);
        if selected_row < self.scroll {
            // Keep a section's title in view when its first lane is selected.
            self.scroll = selected_row.saturating_sub(usize::from(
                selected_row > 0 && matches!(rows[selected_row - 1], Row::Section(_)),
            ));
        } else if selected_row >= self.scroll + height {
            self.scroll = selected_row + 1 - height;
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(height));
        let from = self.now - self.window();
        for (line, row) in rows.iter().skip(self.scroll).take(height).enumerate() {
            let rect = Rect::new(area.x, area.y + line as u16, area.width, 1);
            let index = match row {
                Row::Lane(index) => *index,
                Row::Section(label) => {
                    let rule =
                        "─".repeat((area.width as usize).saturating_sub(label.chars().count() + 2));
                    frame.render_widget(
                        Paragraph::new(format!("──{label}{rule}")).style(Style::new().fg(MUTED)),
                        rect,
                    );
                    continue;
                }
            };
            let lane = &self.lanes[index];
            let is_selected = index == selected;
            let dim = lane.live.is_none();
            let mut spans = Vec::new();
            spans.push(Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::new().fg(ACCENT).bold(),
            ));
            let status = lane.live.unwrap_or(Status::Unknown);
            spans.push(Span::styled(format!("{} ", glyph(status)), color(status)));
            let name_style = if dim {
                Style::new().fg(MUTED)
            } else {
                Style::new().bold()
            };
            spans.push(Span::styled(fit(&lane.name, columns.name), name_style));
            if columns.place > 0 {
                spans.push(Span::styled(
                    fit(&lane.place, columns.place),
                    Style::new().fg(MUTED),
                ));
            }
            let word = match (&lane.state, lane.live) {
                (Some(state), _) => state.as_str(),
                (None, Some(status)) => status.label(),
                (None, None) => "closed",
            };
            let state = if lane.live.is_some() {
                format!("{word} {}", model::format_short(lane.current_for(self.now)))
            } else {
                word.to_string()
            };
            let state_style = match lane.live {
                Some(status) if status.waiting() => color(status).add_modifier(Modifier::BOLD),
                Some(_) => Style::new(),
                None => Style::new().fg(MUTED),
            };
            spans.push(Span::styled(fit(&state, columns.state), state_style));
            if let Some(track) = columns.track(rect) {
                let cells = model::buckets(&lane.segments, from, self.now, track.width as usize);
                for cell in cells {
                    spans.push(match cell {
                        Some(status) => Span::styled(cell_glyph(status).to_string(), color(status)),
                        None => Span::raw(" "),
                    });
                }
                if columns.busy > 0 {
                    let stats = model::lane_stats(&lane.segments, from, self.now);
                    let percent = stats.busy * 100 / self.window().max(1);
                    let label = if percent == 0 && stats.busy > 0 {
                        "<1%".to_string()
                    } else {
                        format!("{percent}%")
                    };
                    spans.push(Span::styled(
                        format!(" {label:>4}"),
                        Style::new().fg(if stats.busy > 0 { Color::Reset } else { MUTED }),
                    ));
                }
            }
            let mut line = Line::from(spans);
            if is_selected {
                line = line.patch_style(Style::new().add_modifier(Modifier::BOLD));
            }
            frame.render_widget(Paragraph::new(line), rect);
            self.hits.push((rect, Hit::Lane(lane.id.clone())));
        }
    }

    fn draw_detail(&self, frame: &mut Frame, area: Rect, lane: &Lane) {
        let warn = color(Status::Blocked).bold();
        match &self.pending {
            Some(Pending::Agent(_)) => {
                let prompt = format!(" Close pane {} and end {}?", lane.pane_id, lane.name);
                frame.render_widget(Paragraph::new(prompt).style(warn), area);
                return;
            }
            Some(Pending::Container(verb, target)) => {
                let prompt = format!(" {} container {}?", verb.label(), target.name);
                frame.render_widget(Paragraph::new(prompt).style(warn), area);
                return;
            }
            None => {}
        }
        let mut spans = vec![Span::styled(
            format!(" {} ", lane.name),
            Style::new().fg(ACCENT).bold(),
        )];
        match lane.kind {
            Kind::Agent => {
                spans.push(Span::styled(
                    format!("{}  {}", lane.place, lane.pane_id),
                    Style::new().fg(MUTED),
                ));
                if let Some(title) = &lane.title {
                    spans.push(Span::raw(format!("  \"{title}\"")));
                }
                let stats = model::lane_stats(&lane.segments, self.now - self.window(), self.now);
                spans.push(Span::styled(
                    format!(
                        "  busy {} · waited {} over {} handoff{}",
                        model::format_duration(stats.busy),
                        model::format_duration(stats.waited),
                        stats.handoffs,
                        if stats.handoffs == 1 { "" } else { "s" }
                    ),
                    Style::new().fg(MUTED),
                ));
            }
            Kind::Container => {
                let container = self.containers.iter().find(|c| c.id == lane.pane_id);
                if !lane.place.is_empty() {
                    spans.push(Span::styled(
                        format!("{}  ", lane.place),
                        Style::new().fg(MUTED),
                    ));
                }
                if let Some(image) = &lane.title {
                    spans.push(Span::raw(image.clone()));
                }
                if let Some(container) = container {
                    spans.push(Span::styled(
                        format!("  {}", container.summary),
                        Style::new().fg(MUTED),
                    ));
                    if container.times.restarts > 0 {
                        spans.push(Span::styled(
                            format!(" · {} restarts", container.times.restarts),
                            color(Status::Blocked),
                        ));
                    }
                }
            }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_actions(&mut self, frame: &mut Frame, area: Rect, kind: Kind) {
        let buttons: Vec<(String, Hit)> = if self.pending.is_some() {
            vec![
                ("[y] Yes".into(), Hit::Confirm),
                ("[n] Cancel".into(), Hit::Cancel),
            ]
        } else {
            let open = match kind {
                Kind::Agent => "[⏎] Jump",
                Kind::Container => "[⏎] Logs",
            };
            let mut buttons = vec![(open.to_string(), Hit::Open)];
            buttons.extend(
                self.verbs()
                    .into_iter()
                    .map(|(key, label)| (format!("[{key}] {label}"), Hit::Key(key))),
            );
            buttons
        };
        let mut x = area.x + 1;
        for (label, hit) in buttons {
            let width = Line::raw(label.as_str()).width() as u16;
            let button = Rect::new(x, area.y, width, 1).intersection(area);
            frame.render_widget(
                Paragraph::new(label).style(Style::new().fg(ACCENT).bold()),
                button,
            );
            if button.width == width && button.height != 0 {
                self.hits.push((button, hit));
            }
            x += width + 2;
        }
    }

    fn draw_totals(&self, frame: &mut Frame, area: Rect) {
        let from = self.now - self.window();
        let mut busy = 0;
        let mut waited = 0;
        let mut handoffs = 0;
        let mut longest: Option<(i64, &Lane)> = None;
        for lane in self.lanes.iter().filter(|lane| lane.kind == Kind::Agent) {
            let stats = model::lane_stats(&lane.segments, from, self.now);
            busy += stats.busy;
            waited += stats.waited;
            handoffs += stats.handoffs;
            if stats.longest_wait > longest.map_or(0, |(seconds, _)| seconds) {
                longest = Some((stats.longest_wait, lane));
            }
        }
        let parallel = busy as f64 / self.window().max(1) as f64;
        let mut spans = vec![
            Span::styled(
                format!(" last {} ", model::format_short(self.window())),
                Style::new().bold(),
            ),
            Span::raw(format!(
                " agents worked {} ({parallel:.1} at once)",
                model::format_duration(busy)
            )),
            Span::styled("  ·  ", Style::new().fg(MUTED)),
            Span::styled(
                format!("waited on you {}", model::format_duration(waited)),
                if waited > 0 {
                    color(Status::Blocked)
                } else {
                    Style::new()
                },
            ),
            Span::raw(format!(
                " over {handoffs} handoff{}",
                if handoffs == 1 { "" } else { "s" }
            )),
        ];
        if let Some((seconds, lane)) = longest {
            spans.push(Span::styled("  ·  ", Style::new().fg(MUTED)));
            spans.push(Span::raw(format!(
                "longest {} ({} {})",
                model::format_duration(seconds),
                lane.name,
                lane.place
            )));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn draw_keys(&self, frame: &mut Frame, area: Rect) {
        if self.pending.is_some() {
            return;
        }
        let line = if let Some(notice) = &self.notice {
            Line::styled(format!(" {notice}"), color(Status::Blocked))
        } else if let Some(error) = &self.feed.error {
            Line::styled(format!(" {error}"), color(Status::Blocked))
        } else {
            let key = Style::new().fg(ACCENT).bold();
            let text = Style::new().fg(MUTED);
            let mut spans = Vec::new();
            for (k, what) in [
                ("↑↓", "select"),
                ("⏎", "open"),
                ("n", "next waiting"),
                ("D", "docker"),
                ("+/-", "zoom"),
                ("q", "close"),
            ] {
                spans.push(Span::styled(format!(" {k} "), key));
                spans.push(Span::styled(format!("{what}  "), text));
            }
            spans.push(Span::styled(
                format!(
                    "{} working/up {} needs you {} done {} idle",
                    cell_glyph(Status::Working),
                    cell_glyph(Status::Blocked),
                    cell_glyph(Status::Done),
                    cell_glyph(Status::Idle)
                ),
                text,
            ));
            Line::from(spans)
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn draw_empty(&self, frame: &mut Frame, area: Rect) {
        let mut lines = vec![
            Line::from(""),
            Line::styled("Nothing running yet.", Style::new().bold()),
            Line::styled(
                "Start an agent in any pane or a container anywhere. Argus records agent status from now on.",
                Style::new().fg(MUTED),
            ),
        ];
        if !self.recording {
            lines.push(Line::styled(
                "Recording is off: HERDR_PLUGIN_STATE_DIR is unset, so only live state shows.",
                color(Status::Blocked),
            ));
        }
        frame.render_widget(Paragraph::new(lines).centered(), area);
    }
}

/// Column widths for one lane row.
struct Columns {
    name: usize,
    place: usize,
    state: usize,
    busy: u16,
}

impl Columns {
    const LEAD: u16 = 4; // selection marker + status glyph

    fn new(width: u16) -> Self {
        let wide = width >= 90;
        Self {
            name: if wide { 18 } else { 12 },
            place: if width >= 70 { 14 } else { 0 },
            state: 15,
            busy: if wide { 5 } else { 0 },
        }
    }

    fn track(&self, row: Rect) -> Option<Rect> {
        let lead = Self::LEAD + (self.name + self.place + self.state) as u16;
        let width = row.width.checked_sub(lead + self.busy + 1)?;
        (width >= 8).then(|| Rect::new(row.x + lead, row.y, width, 1))
    }
}

const ACCENT: Color = theme::ACCENT;
const MUTED: Color = theme::SUBDUED;

fn color(status: Status) -> Style {
    Style::new().fg(match status {
        Status::Working => Color::Green,
        Status::Blocked => Color::Red,
        Status::Done => Color::Blue,
        Status::Idle | Status::Unknown => MUTED,
    })
}

fn glyph(status: Status) -> &'static str {
    match status {
        Status::Working => "●",
        Status::Blocked => "◆",
        Status::Done => "✓",
        Status::Idle => "○",
        Status::Unknown => "·",
    }
}

/// Distinct textures as well as colors, so the timeline reads without color.
fn cell_glyph(status: Status) -> char {
    match status {
        Status::Working => '█',
        Status::Blocked => '▓',
        Status::Done => '▒',
        Status::Idle | Status::Unknown => '▁',
    }
}

/// Truncate or pad to exactly `width` columns, leaving one space of gutter.
fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let room = width - 1;
    let mut out: String = text.chars().take(room).collect();
    if text.chars().count() > room && room > 0 {
        out.pop();
        out.push('…');
    }
    format!("{out:<width$}")
}

#[cfg(test)]
mod tests {
    use super::containers::Times;
    use super::*;
    use crossterm::event::KeyCode;
    use ratatui::backend::TestBackend;

    fn agent(pane: &str, status: Status) -> Agent {
        Agent {
            target: AgentTarget {
                pane_id: pane.into(),
                terminal_id: format!("term-{pane}"),
                agent: Some("codex".into()),
                agent_session: None,
                machine: None,
            },
            workspace_id: "w1".into(),
            tab_id: Some("w1:t1".into()),
            agent: Some(format!("agent-{pane}")),
            status,
            title: None,
        }
    }

    fn container(
        id: &str,
        state: &str,
        started: i64,
        finished: Option<i64>,
        code: i64,
    ) -> Container {
        Container {
            id: id.into(),
            name: format!("{id}-1"),
            image: "img".into(),
            project: "shop".into(),
            service: id.into(),
            state: state.into(),
            summary: String::new(),
            times: Times {
                started: Some(started),
                finished,
                exit_code: code,
                ..Times::default()
            },
        }
    }

    const SESSION: &str = "/run/a.sock";

    fn change(at: i64, pane: &str, status: Option<Status>) -> Transition {
        Transition {
            at,
            session: SESSION.into(),
            pane_id: pane.into(),
            workspace_id: Some("w1".into()),
            agent: Some("claude".into()),
            change: status.map_or(Change::Closed, Change::Status),
        }
    }

    fn board() -> Board {
        Board::new(true, SESSION.into())
    }

    fn selected_pane(board: &Board) -> String {
        board
            .selected_lane()
            .map(|lane| lane.pane_id.clone())
            .unwrap_or_default()
    }

    fn labels() -> Labels {
        Labels {
            workspaces: [("w1".to_string(), "herdr".to_string())].into(),
            tabs: [("w1:t1".to_string(), "1".to_string())].into(),
        }
    }

    fn agents(agents: Vec<Agent>) -> Feed {
        Feed {
            agents: Some(agents),
            ..Feed::default()
        }
    }

    fn click(board: &mut Board, hit: Hit) -> Outcome {
        let mut term = Terminal::new(TestBackend::new(120, 14)).expect("test terminal");
        term.draw(|frame| board.draw(frame, frame.area()))
            .expect("draw board");
        let rect = board
            .hits
            .iter()
            .find(|(_, button)| *button == hit)
            .unwrap_or_else(|| panic!("visible button {hit:?}"))
            .0;
        board.click(rect.x, rect.y)
    }

    #[test]
    fn deletion_stays_on_the_confirmed_agent_across_reordering() {
        let mut board = board();
        let poll = |a, b| agents(vec![agent("a", a), agent("b", b)]);
        board.ingest(poll(Status::Blocked, Status::Working), 10);
        assert_eq!(board.key(KeyCode::Delete), Outcome::Stay);
        board.ingest(poll(Status::Working, Status::Blocked), 20);
        board.wheel(1);
        assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Char('p')), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Char('r')), Outcome::Stay);
        assert_eq!(
            board.key(KeyCode::Char('y')),
            Outcome::Delete(agent("a", Status::Working).target)
        );
        assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
    }

    #[test]
    fn delete_is_cancelled_when_the_target_changes_and_history_has_no_controls() {
        let mut board = board();
        board.ingest(agents(vec![agent("a", Status::Working)]), 10);
        board.key(KeyCode::Char('d'));
        let mut replacement = agent("a", Status::Working);
        replacement.target.terminal_id = "different".into();
        board.ingest(agents(vec![replacement]), 20);
        assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
        board.ingest(agents(vec![agent("a", Status::Working)]), 21);
        board.key(KeyCode::Char('d'));
        let mut new_session = agent("a", Status::Working);
        new_session.target.agent_session = Some(serde_json::json!({"kind": "id", "value": "new"}));
        board.ingest(agents(vec![new_session]), 22);
        assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
        board.key(KeyCode::Char('d'));
        board.ingest(agents(vec![]), 30);
        assert_eq!(selected_pane(&board), "a");
        assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Char('p')), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Char('r')), Outcome::Stay);
        board.key(KeyCode::Char('d'));
        assert!(board.pending.is_none());
    }

    #[test]
    fn shortcuts_and_mouse_controls_target_the_selected_live_agent() {
        let mut board = board();
        board.ingest(agents(vec![agent("a", Status::Working)]), 10);
        let target = agent("a", Status::Working).target;
        assert_eq!(
            click(&mut board, Hit::Key('p')),
            Outcome::Pause(target.clone())
        );
        assert_eq!(
            board.key(KeyCode::Char('p')),
            Outcome::Pause(target.clone())
        );
        assert_eq!(
            click(&mut board, Hit::Key('r')),
            Outcome::Resume(target.clone())
        );
        assert_eq!(
            board.key(KeyCode::Char('r')),
            Outcome::Resume(target.clone())
        );
        assert_eq!(
            click(&mut board, Hit::Open),
            Outcome::Jump(agent("a", Status::Working).target)
        );
        assert_eq!(click(&mut board, Hit::Key('d')), Outcome::Stay);
        assert_eq!(click(&mut board, Hit::Cancel), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Char('y')), Outcome::Stay);
        click(&mut board, Hit::Key('d'));
        assert_eq!(board.key(KeyCode::Esc), Outcome::Stay);
        click(&mut board, Hit::Key('d'));
        assert_eq!(click(&mut board, Hit::Confirm), Outcome::Delete(target));
    }

    #[test]
    fn container_verbs_follow_its_state_and_destructive_ones_confirm() {
        let mut board = board();
        board.ingest(agents(vec![]), 1000);
        board.ingest_containers(Ok(vec![container("api", "running", 100, None, 0)]), 1000);
        let target = ContainerRef {
            id: "api".into(),
            name: "api-1".into(),
        };
        assert_eq!(
            board.key(KeyCode::Char('p')),
            Outcome::Container(Verb::Pause, target.clone())
        );
        assert_eq!(
            click(&mut board, Hit::Key('r')),
            Outcome::Container(Verb::Restart, target.clone())
        );
        assert_eq!(board.key(KeyCode::Char('d')), Outcome::Stay);
        assert_eq!(
            board.key(KeyCode::Char('y')),
            Outcome::Container(Verb::Stop, target.clone())
        );
        assert_eq!(board.key(KeyCode::Enter), Outcome::Inspect(target.clone()));

        board.ingest_containers(Ok(vec![container("api", "paused", 100, None, 0)]), 1001);
        assert_eq!(board.key(KeyCode::Char('p')), Outcome::Stay);
        assert_eq!(
            board.key(KeyCode::Char('r')),
            Outcome::Container(Verb::Unpause, target.clone())
        );

        board.ingest_containers(
            Ok(vec![container("api", "exited", 100, Some(1002), 0)]),
            1002,
        );
        assert_eq!(
            board.key(KeyCode::Char('r')),
            Outcome::Container(Verb::Start, target.clone())
        );
        board.key(KeyCode::Char('d'));
        assert_eq!(
            click(&mut board, Hit::Confirm),
            Outcome::Container(Verb::Remove, target)
        );
    }

    #[test]
    fn a_failed_container_outranks_working_agents_and_keeps_its_history() {
        let mut board = board();
        board.ingest(agents(vec![agent("a", Status::Working)]), 1000);
        board.ingest_containers(
            Ok(vec![
                container("db", "running", 100, None, 0),
                container("api", "exited", 400, Some(900), 1),
            ]),
            1000,
        );
        assert_eq!(selected_pane(&board), "api");
        let api = board.selected_lane().expect("api lane").clone();
        assert_eq!(api.state.as_deref(), Some("exited 1"));
        assert_eq!(
            api.segments,
            [
                Segment {
                    start: 400,
                    end: 900,
                    status: Status::Working
                },
                Segment {
                    start: 900,
                    end: 1000,
                    status: Status::Blocked
                },
            ]
        );
        let kinds: Vec<_> = board
            .lanes
            .iter()
            .map(|lane| (lane.kind, lane.pane_id.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (Kind::Agent, "a"),
                (Kind::Container, "api"),
                (Kind::Container, "db")
            ]
        );
        assert_eq!(
            board.rows(),
            [
                Row::Lane(0),
                Row::Section(" containers ".into()),
                Row::Lane(1),
                Row::Lane(2)
            ]
        );
    }

    #[test]
    fn saved_machines_get_their_own_section_and_route_actions_there() {
        let mut board = board();
        board.ingest(agents(vec![agent("w1:p1", Status::Working)]), 1000);
        board.set_machines(
            vec![Machine {
                id: "m1".into(),
                label: "laptop".into(),
                enabled: true,
                ..Machine::default()
            }],
            1000,
        );
        let mut remote = agent("w1:p1", Status::Blocked);
        remote.target.machine = Some("m1".into());
        board.ingest_remote("m1", Ok((vec![remote.clone()], Some(labels()))), 1000);
        board.ingest_containers(Ok(vec![container("db", "running", 100, None, 0)]), 1000);

        let sessions: Vec<_> = board
            .lanes
            .iter()
            .map(|lane| lane.session.as_str())
            .collect();
        assert_eq!(sessions, [SESSION, "machine:m1", DOCKER]);
        assert_eq!(
            board.rows(),
            [
                Row::Lane(0),
                Row::Section(" laptop ".into()),
                Row::Lane(1),
                Row::Section(" containers ".into()),
                Row::Lane(2)
            ]
        );

        // The blocked remote agent is the most urgent; acting on it carries
        // the machine so herdr routes the call there.
        assert_eq!(
            board.selected_lane().map(|l| l.session.as_str()),
            Some("machine:m1")
        );
        assert_eq!(
            board.key(KeyCode::Char('p')),
            Outcome::Pause(remote.target.clone())
        );
        assert_eq!(
            board.key(KeyCode::Enter),
            Outcome::Jump(remote.target.clone())
        );

        // Unreachable keeps the last agents and says so.
        board.ingest_remote("m1", Err("ssh: timeout".into()), 1010);
        assert_eq!(
            board.rows()[1],
            Row::Section(" laptop · unreachable, last known ".into())
        );

        // Removing the machine drops its lanes.
        board.set_machines(Vec::new(), 1020);
        assert!(board
            .lanes
            .iter()
            .all(|lane| !lane.session.starts_with(MACHINE)));
    }

    #[test]
    fn a_machine_without_agents_still_shows_whether_it_is_connected() {
        let mut board = board();
        board.set_machines(
            vec![Machine {
                id: "m1".into(),
                label: "laptop".into(),
                enabled: true,
                ..Machine::default()
            }],
            1000,
        );
        assert_eq!(
            board.rows(),
            [Row::Section(" laptop · connecting… ".into())]
        );
        board.ingest_remote("m1", Ok((Vec::new(), None)), 1000);
        assert_eq!(board.rows(), [Row::Section(" laptop · no agents ".into())]);
        board.ingest_remote("m1", Err("refused".into()), 1010);
        assert_eq!(
            board.rows(),
            [Row::Section(" laptop · unreachable ".into())]
        );
    }

    #[test]
    fn a_restart_between_polls_resets_the_uptime() {
        let mut board = board();
        board.ingest_containers(Ok(vec![container("db", "running", 100, None, 0)]), 1000);
        let lane = board.selected_lane().expect("db lane").clone();
        assert_eq!(lane.current_for(1000), 900);
        // Restarted at 1500; the board never saw it stop.
        board.ingest_containers(Ok(vec![container("db", "running", 1500, None, 0)]), 1600);
        let lane = board.selected_lane().expect("db lane").clone();
        assert_eq!(lane.current_for(1600), 100);
    }

    #[test]
    fn turning_unhealthy_is_timed_from_when_the_board_saw_it() {
        let mut board = board();
        board.ingest_containers(Ok(vec![container("db", "running", 100, None, 0)]), 1000);
        let mut sick = container("db", "running", 100, None, 0);
        sick.summary = "Up 20 minutes (unhealthy)".into();
        board.ingest_containers(Ok(vec![sick]), 2000);
        let lane = board.selected_lane().expect("db lane").clone();
        assert_eq!(lane.state.as_deref(), Some("unhealthy"));
        assert_eq!(lane.current_for(2030), 30);
    }

    #[test]
    fn containers_stopped_before_the_window_are_hidden_and_removed_ones_linger() {
        let mut board = board();
        let now = 100_000;
        board.ingest_containers(
            Ok(vec![
                container("old", "exited", 10, Some(20), 0),
                container("web", "running", 50_000, None, 0),
                container("gone", "running", 90_000, None, 0),
            ]),
            now,
        );
        let ids = |board: &Board| -> Vec<String> {
            board
                .lanes
                .iter()
                .map(|lane| lane.pane_id.clone())
                .collect()
        };
        assert_eq!(ids(&board), ["web", "gone"]);
        board.ingest_containers(
            Ok(vec![
                container("old", "exited", 10, Some(20), 0),
                container("web", "running", 50_000, None, 0),
            ]),
            now + 10,
        );
        assert_eq!(ids(&board), ["web", "gone"]);
        let gone = board
            .lanes
            .iter()
            .find(|lane| lane.pane_id == "gone")
            .expect("removed lane");
        assert_eq!(gone.live, None);
        assert_eq!(gone.state.as_deref(), Some("removed"));
        board.key(KeyCode::End);
        assert_eq!(selected_pane(&board), "gone");
        assert_eq!(board.key(KeyCode::Char('d')), Outcome::Stay);
        assert_eq!(board.key(KeyCode::Enter), Outcome::Stay);
        assert!(board.pending.is_none());
    }

    #[test]
    fn a_stale_failure_settles_to_idle_without_rewriting_history() {
        let mut board = board();
        let finished = 1000;
        let failed = || vec![container("api", "exited", 500, Some(finished), 2)];
        board.ingest_containers(Ok(failed()), finished + 10);
        let later = finished + containers::FAILURE_FRESH + 5;
        board.ingest_containers(Ok(failed()), later);
        let lane = &board.lanes[0];
        assert_eq!(lane.live, Some(Status::Idle));
        assert_eq!(
            lane.segments
                .iter()
                .map(|s| (s.start, s.status))
                .collect::<Vec<_>>(),
            [
                (500, Status::Working),
                (finished, Status::Blocked),
                (later, Status::Idle)
            ]
        );
    }

    #[test]
    fn docker_errors_mark_the_section_unavailable() {
        let mut board = board();
        board.ingest_containers(Err("Cannot connect to the Docker daemon".into()), 10);
        assert!(matches!(board.docker, DockerState::Unavailable(_)));
        assert!(board.lanes.is_empty());
    }

    #[test]
    fn lanes_put_the_longest_wait_first_and_keep_recent_closed_panes() {
        let journal = [
            change(100, "p1", Some(Status::Blocked)),
            change(500, "p2", Some(Status::Blocked)),
            change(200, "p3", Some(Status::Working)),
            change(300, "gone", Some(Status::Working)),
            change(400, "gone", None),
            change(10, "ancient", Some(Status::Working)),
            change(20, "ancient", None),
        ];
        let agents = [
            agent("p2", Status::Blocked),
            agent("p3", Status::Working),
            agent("p1", Status::Blocked),
        ];
        let lanes = build_lanes(
            &journal,
            Some(&agents),
            SESSION,
            &HashMap::new(),
            &labels(),
            600,
            100,
        );
        let order: Vec<_> = lanes.iter().map(|lane| lane.pane_id.as_str()).collect();
        assert_eq!(order, ["p1", "p2", "p3", "gone"]);
        assert_eq!(lanes[0].place, "herdr/1");
        assert_eq!(lanes[0].current_for(600), 500);
        assert_eq!(lanes[3].live, None);
    }

    #[test]
    fn next_waiting_cycles_through_waiting_agents_only() {
        let mut board = board();
        board.ingest(
            agents(vec![
                agent("a", Status::Blocked),
                agent("b", Status::Done),
                agent("c", Status::Working),
            ]),
            1000,
        );
        let mut visited = Vec::new();
        for _ in 0..3 {
            board.next_waiting();
            visited.push(selected_pane(&board));
        }
        assert_eq!(visited, ["b", "a", "b"]);
    }

    #[test]
    fn observed_status_survives_polls_until_it_changes() {
        let mut board = board();
        let poll = |status| agents(vec![agent("a", status)]);
        board.ingest(poll(Status::Working), 100);
        board.ingest(poll(Status::Working), 160);
        assert_eq!(board.lanes[0].current_for(160), 60);
        board.ingest(poll(Status::Blocked), 170);
        assert_eq!(board.lanes[0].current_for(200), 30);
        assert_eq!(board.lanes[0].segments.len(), 2);
    }

    #[test]
    fn selection_follows_the_most_urgent_lane_until_the_user_picks() {
        let mut board = board();
        let poll = |a, b| agents(vec![agent("a", a), agent("b", b)]);
        board.ingest(poll(Status::Blocked, Status::Working), 100);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Working, Status::Blocked), 110);
        assert_eq!(selected_pane(&board), "b");
        board.key(KeyCode::Down);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Blocked, Status::Working), 120);
        assert_eq!(selected_pane(&board), "a");
        board.ingest(poll(Status::Working, Status::Blocked), 130);
        assert_eq!(selected_pane(&board), "a");
    }

    #[test]
    fn the_same_pane_id_in_another_session_is_a_separate_lane() {
        let elsewhere = |at, status| Transition {
            session: "/run/b.sock".into(),
            ..change(at, "p1", Some(status))
        };
        let journal = [
            change(50, "p1", Some(Status::Working)),
            elsewhere(100, Status::Blocked),
            elsewhere(150, Status::Working),
        ];
        let agents = [agent("p1", Status::Working)];
        let lanes = build_lanes(
            &journal,
            Some(&agents),
            SESSION,
            &HashMap::new(),
            &labels(),
            200,
            0,
        );
        let summary: Vec<_> = lanes
            .iter()
            .map(|lane| (lane.session.as_str(), lane.live, lane.segments.len()))
            .collect();
        assert_eq!(
            summary,
            [
                (SESSION, Some(Status::Working), 1),
                ("/run/b.sock", None, 1),
            ]
        );
        assert_eq!(lanes[0].segments[0].start, 50);
    }

    #[test]
    fn an_open_board_forgets_observations_older_than_a_day() {
        let mut board = board();
        let day = WINDOWS[WINDOWS.len() - 1];
        for step in 0..200 {
            let status = if step % 2 == 0 {
                Status::Working
            } else {
                Status::Blocked
            };
            board.ingest(agents(vec![agent("a", status)]), step * day / 50);
        }
        // One day is 50 steps, plus the state carried across the cutoff.
        assert!(
            board.memory.len() <= 52,
            "memory grew to {}",
            board.memory.len()
        );
    }

    #[test]
    fn fit_pads_and_truncates() {
        assert_eq!(fit("claude", 8), "claude  ");
        assert_eq!(fit("claude-code", 8), "claude… ");
        assert_eq!(fit("x", 0), "");
    }
}

#[cfg(test)]
mod preview {
    use super::containers::Times;
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    #[ignore = "prints the board for a visual check"]
    fn print_board() {
        const WIDTH: u16 = 130;
        let now = 100_000;
        let mut board = Board::new(true, "/s".into());
        let agent = |pane: &str, name: &str, status| Agent {
            target: AgentTarget {
                pane_id: pane.into(),
                terminal_id: "t".into(),
                agent: None,
                agent_session: None,
                machine: None,
            },
            workspace_id: "w1".into(),
            tab_id: Some("w1:t1".into()),
            agent: Some(name.into()),
            status,
            title: Some("review auth diff".into()),
        };
        let journal = vec![
            Transition {
                at: now - 1500,
                session: "/s".into(),
                pane_id: "w1:p1".into(),
                workspace_id: Some("w1".into()),
                agent: Some("reviewer".into()),
                change: Change::Status(Status::Working),
            },
            Transition {
                at: now - 41,
                session: "/s".into(),
                pane_id: "w1:p1".into(),
                workspace_id: Some("w1".into()),
                agent: Some("reviewer".into()),
                change: Change::Status(Status::Blocked),
            },
            Transition {
                at: now - 1700,
                session: "/s".into(),
                pane_id: "w1:p2".into(),
                workspace_id: Some("w1".into()),
                agent: Some("claude".into()),
                change: Change::Status(Status::Working),
            },
        ];
        board.ingest(
            Feed {
                agents: Some(vec![
                    agent("w1:p1", "reviewer", Status::Blocked),
                    agent("w1:p2", "claude", Status::Working),
                    agent("w1:p3", "codex", Status::Idle),
                ]),
                labels: Some(Labels {
                    workspaces: [("w1".into(), "herdr".into())].into(),
                    tabs: [("w1:t1".into(), "1".into())].into(),
                }),
                transitions: journal,
                error: None,
            },
            now,
        );
        board.set_machines(
            vec![Machine {
                id: "m1".into(),
                label: "laptop".into(),
                enabled: true,
                ..Machine::default()
            }],
            now - 600,
        );
        board.ingest_remote(
            "m1",
            Ok((
                vec![
                    agent("w1:p1", "builder", Status::Working),
                    agent("w1:p2", "tests", Status::Done),
                ],
                Some(Labels {
                    workspaces: [("w1".into(), "api".into())].into(),
                    tabs: Default::default(),
                }),
            )),
            now - 600,
        );
        board.ingest_remote(
            "m1",
            Ok((
                vec![
                    agent("w1:p1", "builder", Status::Working),
                    agent("w1:p2", "tests", Status::Done),
                ],
                None,
            )),
            now,
        );
        let c = |id: &str,
                 state: &str,
                 summary: &str,
                 started: i64,
                 finished: Option<i64>,
                 code: i64,
                 restarts: i64| Container {
            id: id.into(),
            name: format!("shop-{id}-1"),
            image: format!("shop/{id}:dev"),
            project: "shop".into(),
            service: id.into(),
            state: state.into(),
            summary: summary.into(),
            times: Times {
                started: Some(started),
                finished,
                exit_code: code,
                oom: false,
                restarts,
            },
        };
        board.ingest_containers(
            Ok(vec![
                c(
                    "api",
                    "restarting",
                    "Restarting (1) 3 seconds ago",
                    now - 20,
                    Some(now - 3),
                    1,
                    4,
                ),
                c(
                    "db",
                    "running",
                    "Up 2 hours (healthy)",
                    now - 7200,
                    None,
                    0,
                    0,
                ),
                c(
                    "cache",
                    "paused",
                    "Up 40 minutes (Paused)",
                    now - 2400,
                    None,
                    0,
                    0,
                ),
                c(
                    "worker",
                    "exited",
                    "Exited (0) 12 minutes ago",
                    now - 1600,
                    Some(now - 720),
                    0,
                    0,
                ),
                c(
                    "migrate",
                    "exited",
                    "Exited (1) 5 minutes ago",
                    now - 400,
                    Some(now - 300),
                    1,
                    0,
                ),
            ]),
            now,
        );
        let mut term = Terminal::new(TestBackend::new(WIDTH, 18)).expect("terminal");
        term.draw(|frame| board.draw(frame, frame.area()))
            .expect("draw");
        let buffer = term.backend().buffer();
        for y in 0..buffer.area.height {
            let line: String = (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect();
            println!("{}", line.trim_end());
        }
    }
}
