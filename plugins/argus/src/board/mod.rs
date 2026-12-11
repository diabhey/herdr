//! The Agents screen: every coding agent on the left, the selected one's
//! session transcript on the right. `Board::ingest*` turns feeds into lanes;
//! `view.rs` only reads them and records click targets.

pub mod days;
pub mod host;
pub mod journal;
pub mod model;
pub mod summary;
pub mod trace;
mod view;

use crate::sessions::{self, Provider, Session};
use host::{Agent, AgentTarget, Labels, Machine};
use model::{Change, Observed, PaneKey, Segment, Status, Transition};
use ratatui::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use trace::{Filter, Trace, TraceUpdate};

/// Windows sync can cover, narrowest first. `+` zooms in, `-` out.
pub const WINDOWS: [i64; 7] = [300, 900, 1800, 3600, 3 * 3600, 8 * 3600, 24 * 3600];
const DEFAULT_WINDOW: usize = 2;
/// Past sessions listed under the live agents.
const RECENT_SECONDS: i64 = 3 * 24 * 3600;
const RECENT_MAX: usize = 8;
/// With `h`, every session on disk, up to this many.
const HISTORY_MAX: usize = 1000;
/// Ages offered by the cleanup chooser, in days.
pub const CLEANUP_DAYS: [i64; 3] = [7, 30, 90];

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
            let first_seen = !observed.contains_key(&agent.target.pane_id);
            observed.insert(
                agent.target.pane_id.clone(),
                Observed {
                    status: agent.status,
                    since: now,
                    first_seen,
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

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// Stable identity for selection; unique even when a pane id was reused.
    pub id: String,
    pub session: String,
    pub pane_id: String,
    pub name: String,
    pub place: String,
    pub title: Option<String>,
    /// The tab's name, when someone gave it one.
    pub tab: Option<String>,
    /// Current status while the pane still exists.
    pub live: Option<Status>,
    /// Whether the journal says when the current status began.
    pub since_known: bool,
    pub segments: Vec<Segment>,
}

impl Lane {
    /// How long the current status has held (0 for lanes that are gone).
    pub fn current_for(&self, now: i64) -> i64 {
        let Some(status) = self.live else {
            return 0;
        };
        self.segments
            .last()
            .filter(|last| last.status == status)
            .map_or(0, |last| (now - last.start).max(0))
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
                first_seen: true,
            });
        let segments = model::segments(past, Some(live), now, horizon);
        // Without a journaled start, the status began some time before argus
        // first saw it; how long it has held is unknown.
        let since_known =
            !live.first_seen || segments.last().is_some_and(|last| last.start < live.since);
        lanes.push(Lane {
            id: format!("{}\u{0}{}", key.session, key.pane_id),
            session: key.session,
            pane_id: key.pane_id,
            name: agent
                .agent
                .clone()
                .or_else(|| last_name(past))
                .unwrap_or_else(|| "agent".into()),
            place: labels.place(Some(&agent.workspace_id), agent.tab_id.as_deref()),
            title: agent.title.clone(),
            tab: agent
                .tab_id
                .as_deref()
                .and_then(|id| labels.tabs.get(id))
                .filter(|label| is_named(label))
                .cloned(),
            live: Some(agent.status),
            since_known,
            segments,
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
            tab: None,
            live: None,
            since_known: true,
            segments,
        });
    }
    sort_lanes(&mut lanes, now);
    lanes
}

/// Herdr labels an unnamed tab with its number; only a name says anything.
fn is_named(label: &str) -> bool {
    !label.trim().is_empty() && !label.trim().chars().all(|c| c.is_ascii_digit())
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

/// What a click landed on.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Pick(Selected),
    Open,
    /// A button that does what pressing its key does.
    Key(char),
    Confirm,
    /// End the agent and trash its session too.
    ConfirmWithSession,
    Cancel,
    Trace,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Quit,
    Jump(AgentTarget),
    Pause(AgentTarget),
    Resume(AgentTarget),
    /// Close the agent's pane, and move its session to the Trash when given.
    Delete(AgentTarget, Option<Session>),
    Docker,
    /// Save this markdown digest; the name is a file stem.
    Digest {
        name: String,
        text: String,
    },
    /// Move these sessions' transcripts to the Trash.
    Trash(Vec<Session>),
}

/// Something waiting for `y`, or for a choice.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    /// Ending an agent. `session` is its transcript, offered for the Trash too.
    Close {
        target: AgentTarget,
        session: Option<Session>,
    },
    Trash(Session),
    /// Picking how old a session must be to clean it up.
    Choose,
    Cleanup {
        days: i64,
        sessions: Vec<Session>,
    },
}

/// The list's selection: a lane, or a past session with no pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    Lane(String),
    Past(PathBuf),
}

/// One row group of the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Section(String),
    Lane(usize),
    Past(usize),
}

/// How much of the session history the board shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionsView {
    /// Live agents only.
    Hidden,
    /// Live agents, the last few days' sessions and the transcript.
    Recent,
    /// Every session on disk.
    All,
}

impl SessionsView {
    fn next(self) -> Self {
        match self {
            Self::Hidden => Self::Recent,
            Self::Recent => Self::All,
            Self::All => Self::Hidden,
        }
    }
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
    lanes: Vec<Lane>,
    /// How quickly you answered blocked agents over the activity window,
    /// closed panes included.
    sync: Option<f64>,
    /// Each day's sync score, saved beside the journal. None when not recording.
    days: Option<days::Days>,
    /// Days in a row you kept in sync, today included once it qualifies.
    streak: usize,
    /// Tokens your agents used today, and the daily budget when one is set.
    pub energy: Option<(u64, Option<u64>)>,
    selected: Option<Selected>,
    /// Until the user picks, the selection follows the most urgent lane so
    /// Enter always opens whoever has waited longest.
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
    show_closed: bool,
    /// Whether past sessions and the transcript show. Off by default: the
    /// board is the live agents.
    sessions: SessionsView,
    /// Show every key in the footer, not just the essentials.
    show_keys: bool,
    /// Transcripts on disk, newest first.
    catalog: Vec<Session>,
    pub trace: Trace,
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
            lanes: Vec::new(),
            sync: None,
            days: None,
            streak: 0,
            energy: None,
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
            show_closed: false,
            sessions: SessionsView::Hidden,
            show_keys: false,
            catalog: Vec::new(),
            trace: Trace::default(),
        }
    }

    /// Keep each day's sync score in `path` and count a streak from it.
    pub fn keep_days(&mut self, path: PathBuf) {
        self.days = Some(days::Days::load(path));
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

    pub fn set_catalog(&mut self, mut catalog: Vec<Session>) {
        catalog.sort_by_key(|session| std::cmp::Reverse(session.modified));
        self.catalog = catalog;
        self.tick(self.now);
    }

    pub fn ingest_trace(&mut self, update: TraceUpdate) {
        self.trace.ingest(update);
    }

    pub fn tick(&mut self, now: i64) {
        self.now = now;
        let from = now - self.window();
        let (today, midnight) = days::local_day(now);
        // Today's score needs every pane active since midnight, even ones the
        // window would leave out.
        let reach = from.min(midnight);
        let mut lanes = build_lanes(
            &self.history,
            self.feed.agents.as_deref(),
            &self.session,
            &self.observed,
            &self.labels,
            now,
            reach,
        );
        for (id, remote) in &self.remotes {
            lanes.extend(build_lanes(
                &remote.memory,
                remote.agents.as_deref(),
                &machine_session(id),
                &remote.observed,
                &remote.labels,
                now,
                reach,
            ));
        }
        let segments = || lanes.iter().map(|lane| lane.segments.as_slice());
        self.sync = model::sync(segments(), from, now);
        if let (Some(days), Some(score)) = (&mut self.days, model::sync(segments(), midnight, now))
        {
            days.record(&today, score);
        }
        self.streak = self
            .days
            .as_ref()
            .map_or(0, |days| days::streak(&days.scores, &today));
        lanes.retain(|lane| {
            lane.live.is_some() || (self.show_closed && lane.last_activity() >= from)
        });
        self.lanes = lanes;
        let entries = self.entries();
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|selected| entries.iter().any(|entry| self.entry_is(entry, selected)));
        if !still_there || !self.pinned {
            self.selected = self
                .most_urgent()
                .map(|lane| Selected::Lane(lane.id.clone()))
                .or_else(|| entries.iter().find_map(|entry| self.selection_of(entry)));
        }
        if let Some(Pending::Close { target, .. }) = &self.pending
            && self
                .selected_agent()
                .is_none_or(|agent| &agent.target != target)
        {
            self.pending = None;
            self.notice = Some("Cancelled. The selection is no longer available.".into());
        }
        let wanted = self.wanted_session();
        self.trace.open(wanted);
    }

    fn most_urgent(&self) -> Option<&Lane> {
        self.lanes
            .iter()
            .min_by_key(|lane| model::urgency(lane.live, lane.current_for(self.now)))
    }

    /// The list, top to bottom: this machine's agents, each saved machine with
    /// agents, closed panes when shown, then recent sessions with no pane.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = Vec::new();
        let local = |lane: &Lane| !lane.session.starts_with(MACHINE);
        entries.extend(
            self.lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| local(lane) && lane.live.is_some())
                .map(|(index, _)| Entry::Lane(index)),
        );
        for (id, remote) in &self.remotes {
            let session = machine_session(id);
            let lanes: Vec<Entry> = self
                .lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| lane.session == session && lane.live.is_some())
                .map(|(index, _)| Entry::Lane(index))
                .collect();
            // A machine with nothing running stays out of the way.
            if lanes.is_empty() {
                continue;
            }
            let state = if remote.error.is_some() {
                " · unreachable, last known"
            } else {
                ""
            };
            entries.push(Entry::Section(format!("{}{state}", remote.label)));
            entries.extend(lanes);
        }
        let closed: Vec<Entry> = self
            .lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.live.is_none())
            .map(|(index, _)| Entry::Lane(index))
            .collect();
        if !closed.is_empty() {
            entries.push(Entry::Section("closed panes".into()));
            entries.extend(closed);
        }
        let linked = self.linked();
        let (since, max, title) = match self.sessions {
            SessionsView::Hidden => return entries,
            SessionsView::All => (i64::MIN, HISTORY_MAX, "all sessions"),
            SessionsView::Recent => (self.now - RECENT_SECONDS, RECENT_MAX, "recent sessions"),
        };
        let past: Vec<Entry> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, session)| session.modified >= since && !linked.contains(&session.path))
            .take(max)
            .map(|(index, _)| Entry::Past(index))
            .collect();
        if !past.is_empty() {
            entries.push(Entry::Section(title.into()));
            entries.extend(past);
        }
        entries
    }

    /// Transcripts an open pane is writing. Cleanup never touches these.
    fn linked(&self) -> HashSet<PathBuf> {
        self.lanes
            .iter()
            .filter_map(|lane| self.session_for(lane))
            .map(|session| session.path.clone())
            .collect()
    }

    /// Sessions last written more than `days` ago, with no open pane.
    pub fn cleanup_candidates(&self, days: i64) -> Vec<Session> {
        let linked = self.linked();
        let cutoff = self.now - days * 86_400;
        self.catalog
            .iter()
            .filter(|session| session.modified < cutoff && !linked.contains(&session.path))
            .cloned()
            .collect()
    }

    /// Drop trashed sessions now rather than at the next scan.
    pub fn forget(&mut self, sessions: &[Session]) {
        self.catalog
            .retain(|kept| sessions.iter().all(|gone| gone.path != kept.path));
        self.tick(self.now);
    }

    fn selection_of(&self, entry: &Entry) -> Option<Selected> {
        match entry {
            Entry::Lane(index) => Some(Selected::Lane(self.lanes[*index].id.clone())),
            Entry::Past(index) => Some(Selected::Past(self.catalog[*index].path.clone())),
            Entry::Section(_) => None,
        }
    }

    fn entry_is(&self, entry: &Entry, selected: &Selected) -> bool {
        self.selection_of(entry).as_ref() == Some(selected)
    }

    fn selected_lane(&self) -> Option<&Lane> {
        match &self.selected {
            Some(Selected::Lane(id)) => self.lanes.iter().find(|lane| &lane.id == id),
            _ => None,
        }
    }

    fn selected_past(&self) -> Option<&Session> {
        match &self.selected {
            Some(Selected::Past(path)) => self.catalog.iter().find(|s| &s.path == path),
            _ => None,
        }
    }

    fn agent_of(&self, lane: &Lane) -> Option<&Agent> {
        lane.live?;
        let agents = match lane.session.strip_prefix(MACHINE) {
            Some(id) => self.remotes.get(id)?.agents.as_ref()?,
            None => self.feed.agents.as_ref()?,
        };
        agents
            .iter()
            .find(|agent| agent.target.pane_id == lane.pane_id)
    }

    /// The local pane the selection is on, for the office to light its desk.
    pub fn selected_pane(&self) -> Option<&str> {
        let lane = self.selected_lane()?;
        (lane.live.is_some() && !lane.session.starts_with(MACHINE)).then_some(lane.pane_id.as_str())
    }

    /// The target to focus for a live local pane, if the board knows it.
    pub fn local_target(&self, pane_id: &str) -> Option<host::AgentTarget> {
        self.feed
            .agents
            .as_ref()?
            .iter()
            .find(|agent| agent.target.pane_id == pane_id)
            .map(|agent| agent.target.clone())
    }

    /// A question or a search has the keys.
    pub fn busy(&self) -> bool {
        self.editing() || self.pending.is_some()
    }

    fn selected_agent(&self) -> Option<&Agent> {
        self.agent_of(self.selected_lane()?)
    }

    /// The transcript behind a live local lane, when argus can read it.
    pub fn session_for(&self, lane: &Lane) -> Option<&Session> {
        if lane.session.starts_with(MACHINE) {
            return None;
        }
        let agent = self.agent_of(lane)?;
        let provider = provider_of(agent)?;
        let reported = agent
            .target
            .agent_session
            .as_ref()
            .filter(|value| value["kind"] == "id")
            .and_then(|value| value["value"].as_str());
        sessions::locate(&self.catalog, provider, reported, agent.cwd.as_deref())
    }

    /// The session the trace should show for the current selection.
    fn wanted_session(&self) -> Option<Session> {
        if self.sessions == SessionsView::Hidden {
            return None;
        }
        match &self.selected {
            Some(Selected::Past(_)) => self.selected_past().cloned(),
            Some(Selected::Lane(_)) => self
                .selected_lane()
                .and_then(|lane| self.session_for(lane))
                .cloned(),
            None => None,
        }
    }

    /// Typing goes to the trace search, not to shortcuts.
    pub fn editing(&self) -> bool {
        self.trace.searching
    }

    fn verb(&mut self, key: char) -> Outcome {
        if let Some(session) = self.selected_past().cloned() {
            if key == 'd' {
                self.pending = Some(Pending::Trash(session));
            }
            return Outcome::Stay;
        }
        let Some(agent) = self.selected_agent() else {
            return Outcome::Stay;
        };
        let target = agent.target.clone();
        let session = self
            .selected_lane()
            .and_then(|lane| self.session_for(lane))
            .cloned();
        self.pinned = true;
        match key {
            'p' => Outcome::Pause(target),
            'r' => Outcome::Resume(target),
            'd' => {
                self.pending = Some(Pending::Close { target, session });
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }

    /// `t` while ending an agent: end it and trash its session too.
    fn confirm_with_session(&mut self) -> Outcome {
        match self.pending.take() {
            Some(Pending::Close {
                target,
                session: Some(session),
            }) => Outcome::Delete(target, Some(session)),
            other => {
                self.pending = other;
                Outcome::Stay
            }
        }
    }

    fn confirm(&mut self) -> Outcome {
        match self.pending.take() {
            Some(Pending::Close { target, .. }) => Outcome::Delete(target, None),
            Some(Pending::Trash(session)) => Outcome::Trash(vec![session]),
            Some(Pending::Cleanup { sessions, .. }) => Outcome::Trash(sessions),
            Some(Pending::Choose) => {
                self.pending = Some(Pending::Choose);
                Outcome::Stay
            }
            None => Outcome::Stay,
        }
    }

    /// `1` `2` `3` in the cleanup chooser.
    fn choose(&mut self, index: usize) {
        let Some(&days) = CLEANUP_DAYS.get(index) else {
            return;
        };
        let sessions = self.cleanup_candidates(days);
        self.pending = if sessions.is_empty() {
            self.notice = Some(format!("No sessions older than {days} days."));
            None
        } else {
            Some(Pending::Cleanup { days, sessions })
        };
    }

    fn select_offset(&mut self, delta: isize) {
        let selectable: Vec<Selected> = self
            .entries()
            .iter()
            .filter_map(|entry| self.selection_of(entry))
            .collect();
        if selectable.is_empty() {
            return;
        }
        self.pinned = true;
        let current = self
            .selected
            .as_ref()
            .and_then(|selected| selectable.iter().position(|s| s == selected))
            .unwrap_or(0) as isize;
        let next = current
            .saturating_add(delta)
            .clamp(0, selectable.len() as isize - 1) as usize;
        self.select(selectable[next].clone());
    }

    fn select(&mut self, selected: Selected) {
        self.selected = Some(selected);
        self.pinned = true;
        let wanted = self.wanted_session();
        self.trace.open(wanted);
    }

    /// Cycle through lanes that are waiting on a human, in list order.
    fn next_waiting(&mut self) {
        let waiting: Vec<Selected> = self
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Lane(index) if self.lanes[*index].live.is_some_and(Status::waiting) => {
                    self.selection_of(entry)
                }
                _ => None,
            })
            .collect();
        let entries: Vec<Selected> = self
            .entries()
            .iter()
            .filter_map(|entry| self.selection_of(entry))
            .collect();
        let current = self
            .selected
            .as_ref()
            .and_then(|selected| entries.iter().position(|s| s == selected));
        let position = |s: &Selected| entries.iter().position(|e| e == s);
        let next = waiting
            .iter()
            .find(|s| current.is_none_or(|current| position(s).is_some_and(|p| p > current)))
            .or(waiting.first())
            .cloned();
        if let Some(next) = next {
            self.select(next);
        }
    }

    /// Enter: jump to a live agent's pane.
    fn open(&mut self) -> Outcome {
        if let Some(agent) = self.selected_agent() {
            return Outcome::Jump(agent.target.clone());
        }
        if self.selected_past().is_some() {
            self.notice =
                Some("No pane for this session. S saves a digest to pick it up elsewhere.".into());
        }
        Outcome::Stay
    }

    fn digest(&mut self) -> Outcome {
        let Some(session) = self.trace.session.clone() else {
            self.notice = Some("Nothing to digest: select an agent with a transcript.".into());
            return Outcome::Stay;
        };
        if !self.trace.loaded {
            self.notice = Some("Still reading the transcript.".into());
            return Outcome::Stay;
        }
        Outcome::Digest {
            name: format!("{}-{}", session.provider.label(), session.short_id()),
            text: sessions::digest::render(&session, &self.trace.meta, &self.trace.events),
        }
    }

    fn zoom_by(&mut self, delta: isize) {
        self.zoom = (self.zoom as isize + delta).clamp(0, WINDOWS.len() as isize - 1) as usize;
        self.tick(self.now);
    }

    pub fn key(&mut self, code: crossterm::event::KeyCode) -> Outcome {
        use crossterm::event::KeyCode;
        self.notice = None;
        if self.trace.searching {
            match code {
                KeyCode::Enter => self.trace.searching = false,
                KeyCode::Esc => {
                    self.trace.searching = false;
                    self.trace.search.clear();
                }
                KeyCode::Backspace => {
                    self.trace.search.pop();
                }
                KeyCode::Char(c) => self.trace.search.push(c),
                _ => {}
            }
            self.trace.scroll = 0;
            return Outcome::Stay;
        }
        if self.pending == Some(Pending::Choose) {
            match code {
                KeyCode::Char(digit @ '1'..='9') => self.choose(digit as usize - '1' as usize),
                KeyCode::Char('n' | 'q') | KeyCode::Esc => self.pending = None,
                _ => {}
            }
            return Outcome::Stay;
        }
        if self.pending.is_some() {
            match code {
                KeyCode::Char('y') => return self.confirm(),
                KeyCode::Char('t') => return self.confirm_with_session(),
                KeyCode::Char('n' | 'q') | KeyCode::Esc => self.pending = None,
                _ => {}
            }
            return Outcome::Stay;
        }
        let page = 20;
        match code {
            KeyCode::Esc if !self.trace.search.is_empty() => self.trace.search.clear(),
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
            KeyCode::Char('c') => {
                self.show_closed = !self.show_closed;
                self.tick(self.now);
            }
            KeyCode::Char('h') => {
                self.sessions = self.sessions.next();
                self.tick(self.now);
            }
            KeyCode::Char('?') => self.show_keys = !self.show_keys,
            KeyCode::Char('X') => self.pending = Some(Pending::Choose),
            KeyCode::Char('f') => {
                self.trace.filter = self.trace.filter.next();
                self.trace.scroll = 0;
            }
            KeyCode::Char('a') => self.trace.cycle_actor(),
            KeyCode::Char('e') => self.trace.expanded = !self.trace.expanded,
            KeyCode::Char('/') => self.trace.searching = true,
            KeyCode::Char('S') => return self.digest(),
            KeyCode::Char('K') => self.trace.scroll_by(1),
            KeyCode::Char('J') => self.trace.scroll_by(-1),
            KeyCode::PageUp => self.trace.scroll_by(page),
            KeyCode::PageDown => self.trace.scroll_by(-page),
            KeyCode::Char('F') => self.trace.scroll = 0,
            _ => {}
        }
        Outcome::Stay
    }

    pub fn click(&mut self, column: u16, row: u16) -> Outcome {
        use crossterm::event::KeyCode;
        self.notice = None;
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, hit)| hit.clone());
        match hit {
            Some(Hit::Confirm) => return self.confirm(),
            Some(Hit::ConfirmWithSession) => return self.confirm_with_session(),
            Some(Hit::Cancel) => self.pending = None,
            Some(Hit::Key(key)) if self.pending == Some(Pending::Choose) => {
                return self.key(KeyCode::Char(key));
            }
            _ if self.pending.is_some() => {}
            Some(Hit::Key(key)) if matches!(key, 'p' | 'r' | 'd') => return self.verb(key),
            Some(Hit::Key(key)) => return self.key(KeyCode::Char(key)),
            Some(Hit::Open) => return self.open(),
            Some(Hit::Pick(selected)) if self.selected.as_ref() == Some(&selected) => {
                return self.open();
            }
            Some(Hit::Pick(selected)) => self.select(selected),
            Some(Hit::Trace) | None => {}
        }
        Outcome::Stay
    }

    /// The wheel scrolls whatever it is over: the trace, or the list.
    pub fn wheel(&mut self, column: u16, row: u16, delta: isize) {
        if self.pending.is_some() {
            return;
        }
        let over_trace = self
            .hits
            .iter()
            .any(|(rect, hit)| *hit == Hit::Trace && rect.contains(Position::new(column, row)));
        if over_trace {
            self.trace.scroll_by(-delta * 3);
        } else {
            self.select_offset(delta);
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        view::draw(self, frame, area);
    }
}

/// The transcript format behind a herdr agent, by its detected kind first.
fn provider_of(agent: &Agent) -> Option<Provider> {
    agent
        .target
        .agent
        .as_deref()
        .and_then(Provider::from_agent)
        .or_else(|| agent.agent.as_deref().and_then(Provider::from_agent))
}

/// Terminal titles carry spinners and status glyphs before the words.
pub fn clean_title(title: &str) -> String {
    title
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim()
        .to_owned()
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
mod tests;
