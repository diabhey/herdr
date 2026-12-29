//! The session list beside the office: every session, floor by floor, with
//! the selected one's agents or transcript. `Board::ingest*` turns feeds into
//! lanes; `view.rs` only reads them and records click targets.
//!
//! A lane is one session: a harness running in a herdr pane.

pub mod host;
pub mod journal;
pub mod model;
mod navigation;
use navigation::Way;
pub mod summary;
pub mod trace;
pub mod tray;
mod tray_view;
mod view;
pub use view::STRIP_ROWS;

use crate::accounts::{Home, Signins};
use crate::boardroom::report::Summary;
use crate::building::Building;
use crate::gate::{self, Standing};
use crate::office::session::{Door, Occupant, Status as DeskStatus};
use crate::office::{Level, Seating, Under};
use crate::sessions::team::Team;
use crate::sessions::{self, Provider, Session};
use host::{Agent, AgentTarget, Labels, Machine};
use model::{Change, Observed, PaneKey, Segment, Status, Transition};
use ratatui::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use trace::{Filter, Trace, TraceUpdate};

/// How far back the board remembers a pane that closed.
const MEMORY: i64 = 24 * 3600;
/// Past sessions listed under the live ones.
const RECENT_SECONDS: i64 = 3 * 24 * 3600;
const RECENT_MAX: usize = 8;
/// With `h`, every session on disk, up to this many.
const HISTORY_MAX: usize = 1000;
/// Ages offered by the cleanup chooser, in days.
pub const CLEANUP_DAYS: [i64; 3] = [7, 30, 90];

/// Session key prefix for sessions on a saved SSH machine: `machine:<id>`.
const MACHINE: &str = "machine:";

fn machine_session(id: &str) -> String {
    format!("{MACHINE}{id}")
}

/// Level key prefix for a host reached over ssh that is no saved machine:
/// `ssh:<host>`.
const SSH: &str = "ssh:";

/// Session key for sessions in terminals herdr doesn't have. It sorts after
/// every pane's id, so their desks come last on a floor and the others stay
/// where they are.
const OUTSIDE: &str = "~outside";
/// A Codex turn that is open and has written nothing for this long was cut
/// off, not at work.
const TURN_LOST: i64 = 15 * 60;

/// Sessions running outside herdr. No hook journals them, so their history
/// is what this board saw while open.
#[derive(Default)]
struct Outside {
    agents: Vec<Agent>,
    observed: HashMap<String, Observed>,
    memory: Vec<Transition>,
}

/// Sessions on a saved SSH machine. No hook journals them here, so their
/// history is what this board saw while open.
#[derive(Default)]
struct Remote {
    label: String,
    /// The SSH target it was saved with.
    target: String,
    agents: Option<Vec<Agent>>,
    /// Why the last poll failed. The last sessions stay listed meanwhile.
    error: Option<String>,
    labels: Labels,
    observed: HashMap<String, Observed>,
    memory: Vec<Transition>,
}

impl Remote {
    /// Whether the host typed after `ssh` is this machine: the host it was
    /// saved with, or its label.
    fn is(&self, typed: &str) -> bool {
        self.label.eq_ignore_ascii_case(typed)
            || host::ssh_hostname(&self.target)
                .is_some_and(|target| target.eq_ignore_ascii_case(typed))
    }

    /// Its sessions are the last ones seen: its herdr stopped answering.
    fn stale(&self) -> bool {
        self.error.is_some()
            && self
                .agents
                .as_ref()
                .is_some_and(|agents| !agents.is_empty())
    }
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
    /// The sessions outside herdr. None: not looked at this time.
    pub outside: Option<Vec<Agent>>,
    /// Who is signed in where, when that changed.
    pub signins: Option<Signins>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// Stable identity for selection; unique even when a pane id was reused.
    pub id: String,
    /// The herdr server the pane is on: its socket, or `machine:<id>`.
    pub session: String,
    pub pane_id: String,
    pub name: String,
    pub place: String,
    pub title: Option<String>,
    /// The tab's name, when someone gave it one.
    pub tab: Option<String>,
    /// The workspace's label.
    pub workspace: Option<String>,
    /// The pane's folder.
    pub cwd: Option<String>,
    /// The harness herdr detected: claude, codex, …
    pub kind: Option<String>,
    /// The host the session runs on, when its pane is an SSH connection to
    /// it. The pane is here. The folder, the transcript and the spend are
    /// there.
    pub ssh: Option<String>,
    /// The terminal it is in, when that is not in herdr. It can be seen here
    /// and not steered.
    pub outside: Option<String>,
    /// The account it is signed in to, when that can be told.
    pub account: Option<String>,
    /// The floor it is on. None on another machine, or once the pane closed.
    pub floor: Option<usize>,
    /// The level under the server room it is on when it runs on another
    /// machine: a saved machine's id, or `ssh:<host>`.
    pub under: Option<String>,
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

    /// The short name under the session's desk: where it works, then what its
    /// tab is called when someone named the tab. `shop · reviewer`.
    pub fn desk_name(&self) -> String {
        // Over ssh the workspace, the tab and the folder are this machine's
        // and say nothing about the session. What the far side put in the
        // terminal's title does.
        if self.ssh.is_some() {
            return self
                .title
                .as_deref()
                .map(clean_title)
                .filter(|title| !title.is_empty())
                .or_else(|| self.kind.clone())
                .unwrap_or_else(|| self.name.clone());
        }
        let place = self
            .workspace
            .clone()
            .filter(|label| is_named(label))
            .or_else(|| {
                self.cwd.as_deref().and_then(|cwd| {
                    std::path::Path::new(cwd)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
            });
        match (place, &self.tab) {
            (Some(place), Some(tab)) if tab != &place => format!("{place} · {tab}"),
            (Some(place), _) => place,
            (None, Some(tab)) => tab.clone(),
            (None, None) => self.pane_id.clone(),
        }
    }
}

/// Lanes for every live session plus every journaled pane active since `from`,
/// most urgent first. Live sessions belong to `session`.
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
                .unwrap_or_else(|| "session".into()),
            place: labels.place(Some(&agent.workspace_id), agent.tab_id.as_deref()),
            title: agent.title.clone(),
            tab: agent
                .tab_id
                .as_deref()
                .and_then(|id| labels.tabs.get(id))
                .filter(|label| is_named(label))
                .cloned(),
            workspace: labels.workspaces.get(&agent.workspace_id).cloned(),
            cwd: agent.cwd.clone(),
            kind: agent.target.agent.clone().or_else(|| agent.agent.clone()),
            ssh: agent.ssh.clone(),
            outside: agent.outside.clone(),
            account: None,
            floor: None,
            under: None,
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
            name: last_name(past).unwrap_or_else(|| "session".into()),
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
            workspace: None,
            cwd: None,
            kind: None,
            ssh: None,
            outside: None,
            account: None,
            floor: None,
            under: None,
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

/// A session the office started: which harness and persona it was given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub floor: String,
    pub harness: String,
    #[serde(default)]
    pub persona: Option<String>,
    pub at: i64,
}

/// What a click landed on.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Pick(Selected),
    Open,
    /// A button that does what pressing its key does.
    Key(char),
    Confirm,
    /// End the session and trash its transcript too.
    ConfirmWithSession,
    Cancel,
    Trace,
    /// A button on the tray's card.
    Tray(tray::Act),
}

/// An answer at the server-room door, for one pane of one herdr server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    LetIn {
        socket: String,
        pane: String,
    },
    Refuse {
        socket: String,
        pane: String,
    },
    /// Take back whatever was answered: the session asks again next time.
    StartOver {
        socket: String,
        pane: String,
    },
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Quit,
    /// Inspect: go to the session's terminal.
    Jump(AgentTarget),
    Pause(AgentTarget),
    Resume(AgentTarget),
    /// Close the session's pane, and move its transcript to the Trash when given.
    Delete(AgentTarget, Option<Box<Session>>),
    /// The same for a session outside herdr, which has no pane: end its
    /// program.
    End {
        target: AgentTarget,
        /// The name under its desk.
        name: String,
        session: Option<Box<Session>>,
    },
    Docker,
    /// Open a terminal on a saved machine, in a tab of its own.
    Terminal {
        /// What the machine is called.
        machine: String,
        /// What `ssh` is given to reach it.
        destination: String,
    },
    /// Save this markdown digest; the name is a file stem.
    Digest {
        name: String,
        text: String,
    },
    /// Move these sessions' transcripts to the Trash.
    Trash(Vec<Session>),
    /// Open the new-session dialog for this floor.
    Launch(usize),
    Door(Answer),
    /// Point the office at this building file.
    Load(String),
    /// Send this text to a session as if typed in its terminal.
    Say {
        target: AgentTarget,
        name: String,
        text: String,
    },
    /// Press this key in a session's terminal.
    Press(AgentTarget, String),
    /// Pick a numbered answer on a session's screen, if the screen still
    /// offers what the card showed when the button was pressed.
    Choose {
        /// The tray item the answer is for.
        item: String,
        target: AgentTarget,
        choice: tray::Choice,
        seen: Vec<String>,
    },
}

/// Something waiting for `y`, or for a choice.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    /// Ending a session. `session` is its transcript, offered for the Trash too.
    Close {
        target: AgentTarget,
        /// The name under its desk.
        name: String,
        /// The terminal it is in, for one outside herdr.
        outside: Option<String>,
        session: Option<Session>,
    },
    Trash(Session),
    /// Picking how old a session must be to clean it up.
    Choose,
    Cleanup {
        days: i64,
        sessions: Vec<Session>,
    },
    /// Typing the path of a building file to load.
    Load(String),
    /// Answering a session from the office.
    Talk(Talk),
}

/// A message to a session, written in the office with what it said in view.
#[derive(Clone, Debug, PartialEq)]
pub struct Talk {
    pub target: AgentTarget,
    /// The name under its desk.
    pub name: String,
    /// It shows a question with choices: keys go straight to it.
    pub choosing: bool,
    /// What it said last, or what its screen shows.
    pub lines: Vec<String>,
    pub text: String,
}

/// The list's selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    Floor(usize),
    /// The server room itself: where you stand after riding down to it.
    ServerRoom,
    Machine(String),
    Lane(String),
    /// A request at the door from a pane that isn't a session here, by its key.
    Knock(String),
    Past(PathBuf),
}

/// One row of the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Floor(usize),
    Section(String),
    Lane(usize),
    /// Index into the door's requests.
    Knock(usize),
    Past(usize),
}

/// How much of the session history the board shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionsView {
    /// Live sessions only.
    Hidden,
    /// Live sessions, the last few days' sessions and the transcript.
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

/// What the office can say about a desk when asked who sits there.
#[derive(Debug)]
pub enum Desk<'a> {
    /// herdr didn't answer, which says nothing about who is there.
    Unknown,
    /// No session there, or another one than was asked about.
    Empty,
    /// A session, and its transcript when herdr names it.
    There(Status, Option<&'a Session>),
}

pub struct Board {
    feed: Feed,
    /// Socket of the server this board watches; live sessions belong to it.
    session: String,
    /// Changes this board saw itself, merged with the journal so the board
    /// still works when the hook lags or recording is off.
    memory: Vec<Transition>,
    history: Vec<Transition>,
    labels: Labels,
    observed: HashMap<String, Observed>,
    lanes: Vec<Lane>,
    machine_levels: BTreeMap<String, usize>,
    pub building: Building,
    pub home: bool,
    /// What is wrong with the building file. While set, nothing can start.
    pub building_trouble: Option<String>,
    /// The floor opened to fill the office.
    zoom: Option<usize>,
    selected: Option<Selected>,
    /// Until the user picks, the selection follows the most urgent session so
    /// Enter always opens whoever has waited longest.
    pinned: bool,
    pending: Option<Pending>,
    scroll: usize,
    hits: Vec<(Rect, Hit)>,
    now: i64,
    recording: bool,
    pub notice: Option<String>,
    /// Saved SSH machines by profile id.
    remotes: BTreeMap<String, Remote>,
    /// Sessions in terminals herdr doesn't have.
    outside: Outside,
    /// Who is signed in where.
    signins: Signins,
    show_closed: bool,
    /// Whether past sessions and the transcript show. Off by default: the
    /// board is the live sessions.
    sessions: SessionsView,
    /// Show every key in the footer, not just the essentials.
    show_keys: bool,
    /// Show the session list beside the building. Off by default: the
    /// building is the list.
    show_list: bool,
    /// How the building on screen seats the sessions. None while it is off
    /// screen: the arrows then move through the list.
    seating: Option<Seating>,
    /// The column you left your last desk in, kept while you pass through
    /// levels without desks, so down to the server room and up again ends
    /// where it began.
    column: Option<usize>,
    /// Transcripts on disk, newest first.
    catalog: Vec<Session>,
    /// Review teams at work, as the header says them.
    reviews: Vec<String>,
    pub trace: Trace,
    /// The agents each session has started, by transcript.
    teams: HashMap<PathBuf, Team>,
    /// What was spent, once the transcripts have been read.
    books: Option<Summary>,
    /// Who is at the server-room door, who is inside and who was refused.
    door: gate::Snapshot,
    /// Sessions the office started, by door key.
    started: HashMap<String, Started>,
    /// What is waiting on you, and the card that shows it.
    tray: tray::Tray,
    /// Reviewers of a review team whose finished turn does not wait on
    /// you: pane and terminal. Their report was taken, or the office has
    /// yet to look at how their turn ended.
    reviewing: Vec<(String, Option<String>)>,
}

impl Board {
    pub fn new(recording: bool, session: String, building: Building) -> Self {
        Self {
            feed: Feed::default(),
            session,
            memory: Vec::new(),
            history: Vec::new(),
            labels: Labels::default(),
            observed: HashMap::new(),
            lanes: Vec::new(),
            machine_levels: BTreeMap::new(),
            building,
            home: false,
            building_trouble: None,
            zoom: None,
            selected: None,
            pinned: false,
            pending: None,
            scroll: 0,
            hits: Vec::new(),
            now: 0,
            recording,
            notice: None,
            remotes: BTreeMap::new(),
            outside: Outside::default(),
            signins: Signins::default(),
            show_closed: false,
            sessions: SessionsView::Hidden,
            show_keys: false,
            show_list: false,
            seating: None,
            column: None,
            catalog: Vec::new(),
            reviews: Vec::new(),
            trace: Trace::default(),
            teams: HashMap::new(),
            books: None,
            door: gate::Snapshot::default(),
            started: HashMap::new(),
            tray: tray::Tray::default(),
            reviewing: Vec::new(),
        }
    }

    fn cutoff(now: i64) -> i64 {
        // Nothing older than a day is ever drawn, so an open board holds at
        // most a day of its own observations.
        now - MEMORY
    }

    pub fn ingest(&mut self, mut feed: Feed, now: i64) {
        if let Some(signins) = feed.signins.take() {
            self.building.note_signins(&signins);
            self.signins = signins;
        }
        if let Some(agents) = feed.outside.take() {
            self.outside.agents = agents;
        }
        self.observe_outside(now);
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

    /// Take in what the sessions outside herdr are doing. Claude Code says so
    /// itself. A Codex session's transcript does.
    fn observe_outside(&mut self, now: i64) {
        for agent in &mut self.outside.agents {
            if agent.home.as_ref().map(|home| home.provider) != Some(Provider::Codex) {
                continue;
            }
            let session =
                sessions::locate(&self.catalog, Provider::Codex, None, agent.cwd.as_deref());
            let at_work = session.is_some_and(|session| {
                session.at_work == Some(true) && now - session.modified < TURN_LOST
            });
            agent.status = if at_work {
                Status::Working
            } else {
                Status::Idle
            };
        }
        observe(
            &self.outside.agents,
            OUTSIDE,
            &mut self.outside.observed,
            &mut self.outside.memory,
            now,
        );
        model::prune(&mut self.outside.memory, Self::cutoff(now));
    }

    pub fn signins(&self) -> &Signins {
        &self.signins
    }

    /// The sign-in folder a live session runs on: the one its harness was
    /// started with, else the one its own transcript is in, when the session
    /// said which that is. Accounts can share a folder of transcripts, so the
    /// transcript comes second.
    fn home_of(&self, lane: &Lane) -> Option<Home> {
        let agent = self.agent_of(lane)?;
        if agent.home_is_sure {
            return agent.home.clone();
        }
        provider_of(agent)
            .zip(reported(agent))
            .and_then(|(provider, id)| {
                self.catalog
                    .iter()
                    .find(|session| session.provider == provider && session.id == id)
                    .and_then(|session| Home::of_transcript(provider, &session.path))
            })
            .or_else(|| agent.home.clone())
    }

    /// A new building: floors may have moved, so the zoom and a floor
    /// selection start over.
    pub fn set_building(&mut self, building: Building, trouble: Option<String>) {
        let floors = building.floors.len();
        self.building = building;
        self.building.note_signins(&self.signins);
        self.building_trouble = trouble;
        if self.zoom.is_some_and(|floor| floor >= floors) {
            self.zoom = None;
        }
        if matches!(self.selected, Some(Selected::Floor(floor)) if floor >= floors) {
            self.selected = None;
        }
        self.tick(self.now);
    }

    /// The saved machines to watch. Dropped machines lose their lanes.
    pub fn set_machines(&mut self, machines: Vec<Machine>, now: i64) {
        self.remotes
            .retain(|id, _| machines.iter().any(|machine| &machine.id == id));
        for machine in machines {
            let remote = self.remotes.entry(machine.id).or_default();
            remote.label = machine.label;
            remote.target = machine.target;
        }
        self.tick(now);
    }

    /// What a level under the server room is called: the saved machine's
    /// label, or the host for one reached over ssh that isn't saved.
    pub fn machine_label(&self, key: &str) -> String {
        match self.remotes.get(key) {
            Some(remote) => remote.label.clone(),
            None => key.strip_prefix(SSH).unwrap_or(key).to_owned(),
        }
    }

    /// The level a session over ssh to `host` is on: the saved machine that
    /// host is, or one of the host's own. A host is the same host in any case.
    fn level_key(&self, host: &str) -> String {
        self.remotes
            .iter()
            .find(|(_, remote)| remote.is(host))
            .map_or_else(
                || format!("{SSH}{}", host.to_ascii_lowercase()),
                |(id, _)| id.clone(),
            )
    }

    /// One poll of a saved machine: its sessions and, now and then, its labels.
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

    pub fn set_teams(&mut self, teams: HashMap<PathBuf, Team>) {
        self.teams = teams;
    }

    pub fn set_books(&mut self, books: Option<Summary>) {
        self.books = books;
    }

    pub fn books(&self) -> Option<&Summary> {
        self.books.as_ref()
    }

    /// What a transcript spent today and over the days kept. None when the
    /// transcripts aren't read yet, or it is one whose harness records no usage.
    pub fn spent_by(&self, session: &Session) -> Option<(f64, f64)> {
        if session.provider == Provider::Cursor
            && !self.books.as_ref()?.sessions.contains_key(&session.path)
        {
            return None;
        }
        let books = self.books.as_ref()?;
        Some(
            books
                .sessions
                .get(&session.path)
                .copied()
                .unwrap_or((0.0, 0.0)),
        )
    }

    /// Sessions whose harness records no usage, so the books can say they
    /// are left out: each one's floor and last write.
    pub fn unread(&self) -> Vec<(usize, i64)> {
        self.catalog
            .iter()
            .filter(|session| {
                session.provider == Provider::Cursor && self.spent_by(session).is_none()
            })
            .map(|session| {
                (
                    self.building.floor_of_session(session, &self.signins),
                    session.modified,
                )
            })
            .collect()
    }

    /// Saved remote machines as the server room shows them, by name.
    pub fn hosts(&self) -> Vec<crate::office::basement::Host> {
        self.remotes
            .iter()
            .map(|(id, remote)| {
                let agents = remote.agents.as_deref().unwrap_or_default();
                // Sessions run there over ssh from a pane here count too.
                let linked: Vec<Status> = self
                    .lanes
                    .iter()
                    .filter(|lane| lane.ssh.is_some() && lane.under.as_deref() == Some(id))
                    .filter_map(|lane| lane.live)
                    .collect();
                let count = |status: Status| {
                    agents.iter().filter(|a| a.status == status).count()
                        + linked.iter().filter(|live| **live == status).count()
                };
                crate::office::basement::Host {
                    key: id.clone(),
                    name: remote.label.clone(),
                    reachable: match (&remote.error, &remote.agents) {
                        (Some(_), _) => Some(false),
                        (None, Some(_)) => Some(true),
                        (None, None) => None,
                    },
                    sessions: agents.len() + linked.len(),
                    working: count(Status::Working),
                    waiting: count(Status::Blocked),
                }
            })
            .collect()
    }

    /// A local session is working, so money is being spent now.
    pub fn anyone_working(&self) -> bool {
        self.lanes
            .iter()
            .any(|lane| lane.floor.is_some() && lane.live == Some(Status::Working))
    }

    pub fn set_door(&mut self, door: gate::Snapshot) {
        if self.door != door {
            self.door = door;
            self.tick(self.now);
        }
    }

    pub fn set_reviewing(&mut self, reviewing: Vec<(String, Option<String>)>) {
        if self.reviewing != reviewing {
            self.reviewing = reviewing;
            self.sync_tray();
        }
    }

    pub fn set_started(&mut self, started: HashMap<String, Started>) {
        self.started = started;
    }

    pub fn ingest_trace(&mut self, update: TraceUpdate) {
        self.trace.ingest(update);
    }

    /// What to call the session in a pane: its desk's name, or the pane's id
    /// when it isn't a session on this board.
    pub fn name_of(&self, socket: &str, pane: &str) -> String {
        self.lanes
            .iter()
            .find(|lane| lane.live.is_some() && lane.session == socket && lane.pane_id == pane)
            .map_or_else(|| pane.to_owned(), Lane::desk_name)
    }

    /// Where a lane stands at the server-room door.
    fn standing(&self, lane: &Lane) -> Standing {
        // The door keeps its book by pane, so a pane that runs ssh has a
        // standing like any other pane here: something on this machine asked
        // from it, or was let in before the connection was made.
        if lane.live.is_none() || lane.session.starts_with(MACHINE) || lane.outside.is_some() {
            return Standing::None;
        }
        self.door.standing(&lane.session, &lane.pane_id)
    }

    /// Triage order: sessions waiting on you first, longest wait first. A
    /// knock at the server-room door waits on you like a question does.
    fn rank(&self, lane: &Lane) -> (u8, i64) {
        match self.standing(lane) {
            Standing::Asking(request) => (0, -(self.now - request.at).max(0)),
            _ => model::urgency(lane.live, lane.current_for(self.now)),
        }
    }

    pub fn tick(&mut self, now: i64) {
        self.now = now;
        let from = Self::cutoff(now);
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
        lanes.extend(build_lanes(
            &self.outside.memory,
            Some(&self.outside.agents),
            OUTSIDE,
            &self.outside.observed,
            &Labels::default(),
            now,
            from,
        ));
        lanes.retain(|lane| lane.live.is_some() || self.show_closed);
        for lane in &mut lanes {
            if let Some(id) = lane.session.strip_prefix(MACHINE) {
                // A closed pane keeps the level of the machine it was on.
                lane.under = Some(id.to_owned());
            } else if lane.live.is_some() {
                match lane.ssh.as_deref() {
                    // Over ssh the pane's folder is this machine's, and no
                    // floor of this building is where the session works.
                    Some(host) => lane.under = Some(self.level_key(host)),
                    None => {
                        let home = self.home_of(lane);
                        let account = home.as_ref().and_then(|home| self.signins.now(home));
                        lane.floor = Some(self.building.floor_for(
                            home.as_ref(),
                            account,
                            lane.cwd.as_deref(),
                        ));
                        lane.account = account.map(str::to_owned);
                    }
                }
            }
        }
        // A level under the server room for each saved machine, and for any
        // other host with a live session, in the order of their keys, so a
        // level's number is its place in the map. A saved machine with
        // nothing running keeps its level: that is where its terminals open.
        let occupied: BTreeSet<&str> = lanes
            .iter()
            .filter(|lane| lane.live.is_some())
            .filter_map(|lane| lane.under.as_deref())
            .chain(self.remotes.keys().map(String::as_str))
            .collect();
        self.machine_levels = occupied
            .into_iter()
            .enumerate()
            .map(|(index, key)| (key.to_owned(), index))
            .collect();
        self.lanes = lanes;
        let mut order: Vec<usize> = (0..self.lanes.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (&self.lanes[*a], &self.lanes[*b]);
            self.rank(a)
                .cmp(&self.rank(b))
                .then_with(|| b.last_activity().cmp(&a.last_activity()))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.lanes = order
            .into_iter()
            .map(|index| self.lanes[index].clone())
            .collect();
        let entries = self.entries();
        // The server room is a place to stand, not a row of the list.
        let still_there = self.selected.as_ref().is_some_and(|selected| {
            *selected == Selected::ServerRoom
                || matches!(selected, Selected::Machine(id) if self.machine_levels.contains_key(id))
                || entries.iter().any(|entry| self.entry_is(entry, selected))
        });
        if !still_there || !self.pinned {
            self.selected = self
                .most_urgent(&entries)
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
        // A message stays with its session whatever the selection does. It
        // ends when the session goes, or stops asking for a choice.
        let over = match &self.pending {
            Some(Pending::Talk(talk)) => {
                let lane = self.lanes.iter().find(|lane| {
                    self.agent_of(lane)
                        .is_some_and(|agent| agent.target == talk.target)
                });
                match lane {
                    None => Some(format!("{} is gone.", talk.name)),
                    Some(lane) if talk.choosing && lane.live != Some(Status::Blocked) => {
                        Some(format!("{} carried on.", talk.name))
                    }
                    Some(_) => None,
                }
            }
            _ => None,
        };
        if let Some(notice) = over {
            self.pending = None;
            self.notice = Some(notice);
        }
        let wanted = self.wanted_session();
        self.trace.open(wanted);
        self.sync_tray();
    }

    /// The listed session that most needs you, if any is listed.
    fn most_urgent(&self, entries: &[Entry]) -> Option<Selected> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Lane(index) if self.lanes[*index].live.is_some() => Some(*index),
                _ => None,
            })
            .min_by_key(|index| self.rank(&self.lanes[*index]))
            .map(|index| Selected::Lane(self.lanes[index].id.clone()))
    }

    /// Requests at the door from panes that aren't sessions on this board.
    pub fn strays(&self) -> Vec<(usize, &gate::Request)> {
        self.door
            .requests
            .iter()
            .enumerate()
            .filter(|(_, request)| {
                !self.lanes.iter().any(|lane| {
                    lane.live.is_some()
                        && lane.session == request.socket
                        && lane.pane_id == request.pane
                })
            })
            .collect()
    }

    /// The list, top to bottom: each floor with its sessions, the top floor
    /// first; then knocks at the door from elsewhere, each saved machine with
    /// sessions, closed panes when shown, then past sessions.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = Vec::new();
        let floors: Vec<usize> = match self.zoom {
            Some(floor) => vec![floor],
            None => (0..self.building.floors.len()).rev().collect(),
        };
        for floor in floors {
            entries.push(Entry::Floor(floor));
            entries.extend(
                self.lanes
                    .iter()
                    .enumerate()
                    .filter(|(_, lane)| lane.floor == Some(floor))
                    .map(|(index, _)| Entry::Lane(index)),
            );
        }
        let strays = self.strays();
        if !strays.is_empty() {
            entries.push(Entry::Section("at the server-room door".into()));
            entries.extend(strays.into_iter().map(|(index, _)| Entry::Knock(index)));
        }
        // A machine with nothing running has a level and no section here.
        for key in self.machine_levels.keys() {
            let lanes: Vec<Entry> = self
                .lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| lane.live.is_some() && lane.under.as_deref() == Some(key))
                .map(|(index, _)| Entry::Lane(index))
                .collect();
            if lanes.is_empty() {
                continue;
            }
            let title = match self.remotes.get(key) {
                Some(remote) if remote.stale() => {
                    format!("{} · unreachable, last known", remote.label)
                }
                Some(remote) => remote.label.clone(),
                None => format!("{} · over ssh", self.machine_label(key)),
            };
            entries.push(Entry::Section(title));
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
            // With a floor open, its own past sessions.
            .filter(|(_, session)| {
                self.zoom.is_none_or(|floor| {
                    self.building.floor_of_session(session, &self.signins) == floor
                })
            })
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

    /// The transcripts of live sessions here, for the poller that reads
    /// which agents each has started.
    pub fn watched(&self) -> Vec<Session> {
        self.lanes
            .iter()
            .filter(|lane| lane.live.is_some())
            .filter_map(|lane| self.session_for(lane))
            .cloned()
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
            Entry::Floor(floor) => Some(Selected::Floor(*floor)),
            Entry::Lane(index) => Some(Selected::Lane(self.lanes[*index].id.clone())),
            Entry::Knock(index) => {
                let request = self.door.requests.get(*index)?;
                Some(Selected::Knock(gate::key(&request.socket, &request.pane)))
            }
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

    fn selected_knock(&self) -> Option<&gate::Request> {
        match &self.selected {
            Some(Selected::Knock(key)) => self
                .door
                .requests
                .iter()
                .find(|request| &gate::key(&request.socket, &request.pane) == key),
            _ => None,
        }
    }

    fn agent_of(&self, lane: &Lane) -> Option<&Agent> {
        lane.live?;
        let agents = match lane.session.strip_prefix(MACHINE) {
            Some(id) => self.remotes.get(id)?.agents.as_ref()?,
            None if lane.outside.is_some() => &self.outside.agents,
            None => self.feed.agents.as_ref()?,
        };
        agents
            .iter()
            .find(|agent| agent.target.pane_id == lane.pane_id)
    }

    /// The local pane the selection is on, for the office to light its desk.
    pub fn selected_pane(&self) -> Option<&str> {
        let lane = self.selected_lane()?;
        lane.live.is_some().then(|| Self::desk_key(lane))
    }

    pub fn zoom(&self) -> Option<usize> {
        self.zoom
    }

    /// Whether past sessions and the transcript are showing.
    pub fn shows_transcripts(&self) -> bool {
        self.sessions != SessionsView::Hidden
    }

    /// Whether the list has a side of the office: when asked for, and while
    /// transcripts or past sessions show, since they live there.
    pub fn shows_list(&self) -> bool {
        self.show_list || self.shows_transcripts() || matches!(self.pending, Some(Pending::Choose))
    }

    /// Told each frame how the building on screen seats the sessions, or
    /// None when it is off screen.
    pub fn seat(&mut self, seating: Option<&Seating>) {
        if self.seating.as_ref() != seating {
            self.seating = seating.cloned();
        }
    }

    /// The board under a building that fills the office.
    pub fn draw_strip(&mut self, frame: &mut Frame, area: Rect) {
        view::draw_strip(self, frame, area);
    }

    /// What the session being answered said, over the bottom of the office.
    pub fn draw_talk(&self, frame: &mut Frame, area: Rect) {
        view::draw_talk(self, frame, area);
    }

    /// The tray's card, over the top right of the office.
    pub fn draw_tray(&mut self, frame: &mut Frame, area: Rect) {
        tray_view::draw(self, frame, area);
    }

    pub fn floor_is_selected(&self, floor: usize) -> bool {
        self.selected == Some(Selected::Floor(floor))
    }

    /// The panes with a live session on this server. None when the server
    /// didn't answer, which says nothing about who is gone.
    pub fn live_panes(&self) -> Option<HashSet<String>> {
        self.feed.agents.as_ref().map(|agents| {
            agents
                .iter()
                .map(|agent| agent.target.pane_id.clone())
                .collect()
        })
    }

    /// Open a floor to fill the office, or go back to the whole building.
    pub fn set_zoom(&mut self, zoom: Option<usize>) {
        self.zoom = zoom.filter(|floor| *floor < self.building.floors.len());
        self.scroll = 0;
        self.tick(self.now);
    }

    /// Select the session in `pane`, as a click on its desk does.
    pub fn select_pane(&mut self, pane: &str) -> bool {
        let id = self
            .lanes
            .iter()
            .find(|lane| lane.live.is_some() && Self::desk_key(lane) == pane)
            .map(|lane| lane.id.clone());
        match id {
            Some(id) => {
                self.select(Selected::Lane(id));
                true
            }
            None => false,
        }
    }

    pub fn select_floor(&mut self, floor: usize) {
        if floor < self.building.floors.len() {
            self.select(Selected::Floor(floor));
        }
    }

    /// Nothing is open that Esc would close first: no question, search, text
    /// field, card or opened floor. Esc here leaves the office.
    pub fn at_rest(&self) -> bool {
        !self.busy() && self.trace.search.is_empty() && self.zoom.is_none() && !self.tray_drawn()
    }

    /// A question or a text field has the keys.
    pub fn busy(&self) -> bool {
        self.editing() || self.pending.is_some()
    }

    fn selected_agent(&self) -> Option<&Agent> {
        self.agent_of(self.selected_lane()?)
    }

    /// The transcript behind a live local lane, when argus can read it.
    pub fn session_for(&self, lane: &Lane) -> Option<&Session> {
        // Over ssh the transcript is on the far side. The newest one in the
        // pane's own folder is some other session's.
        if lane.session.starts_with(MACHINE) || lane.ssh.is_some() {
            return None;
        }
        let agent = self.agent_of(lane)?;
        let provider = provider_of(agent)?;
        let id = reported(agent);
        // Its own file says which it is, for certain. Another one from the
        // same folder is another session.
        if lane.outside.is_some() && id.is_some() {
            return self
                .catalog
                .iter()
                .find(|session| session.provider == provider && Some(session.id.as_str()) == id);
        }
        sessions::locate(&self.catalog, provider, id, agent.cwd.as_deref())
    }

    /// The command that goes on with a session outside herdr in a pane.
    /// Claude Code finds it by its id, in the config folder it was kept in.
    /// In parts that each fit the narrow list beside the building.
    fn resume_command(&self, lane: &Lane) -> Vec<String> {
        let id = self.agent_of(lane).and_then(reported);
        let (Some(id), Some(home), Some(_)) = (id, self.home_of(lane), &lane.outside) else {
            return Vec::new();
        };
        if home.provider != Provider::Claude {
            return Vec::new();
        }
        let resume = format!("claude --resume {id}");
        if home == Home::usual(Provider::Claude, &crate::accounts::user()) {
            return vec![resume];
        }
        // `command` skips a shell function that picks the account itself.
        let dir = sessions::tilde(&home.dir.display().to_string());
        vec![
            format!("CLAUDE_CONFIG_DIR={dir} \\"),
            format!("command {resume}"),
        ]
    }

    /// The agents a lane's session has started.
    pub fn team_for(&self, lane: &Lane) -> Option<&Team> {
        self.teams.get(&self.session_for(lane)?.path)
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
            _ => None,
        }
    }

    /// Typing goes to a text field, not to shortcuts.
    pub fn editing(&self) -> bool {
        self.trace.searching || matches!(self.pending, Some(Pending::Load(_) | Pending::Talk(_)))
    }

    /// The session being answered, when its question is one of choices: the
    /// app reads its screen for it.
    pub fn choosing(&self) -> Option<&AgentTarget> {
        match &self.pending {
            Some(Pending::Talk(talk)) if talk.choosing => Some(&talk.target),
            _ => None,
        }
    }

    /// Stop answering, when the session can't be reached.
    pub fn end_talk(&mut self) {
        if matches!(self.pending, Some(Pending::Talk(_))) {
            self.pending = None;
        }
    }

    /// What the screen of the session being answered shows now.
    pub fn set_question(&mut self, lines: Vec<String>) {
        if let Some(Pending::Talk(talk)) = &mut self.pending {
            talk.lines = lines;
        }
    }

    /// Start a message to the selected session.
    fn talk(&mut self) {
        let Some(lane) = self.selected_lane() else {
            self.notice = Some("Select a session to message it.".into());
            return;
        };
        if lane.session.starts_with(MACHINE) {
            self.notice =
                Some("Messages go to sessions on this machine. Enter attaches to this one.".into());
            return;
        }
        if let Some(why) = self.out_of_reach(lane) {
            self.notice = Some(why);
            return;
        }
        let Some(agent) = self.agent_of(lane) else {
            self.notice = Some("That session's pane is closed.".into());
            return;
        };
        // Blocked is a question with choices on its screen. Anything else
        // takes a line of text.
        let choosing = lane.live == Some(Status::Blocked);
        let lines = if choosing {
            Vec::new()
        } else {
            self.session_for(lane)
                .and_then(|session| session.last_reply.as_deref())
                .map(|reply| reply.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        };
        self.pending = Some(Pending::Talk(Talk {
            target: agent.target.clone(),
            name: lane.desk_name(),
            choosing,
            lines,
            text: String::new(),
        }));
    }

    /// Text pasted while a field is open.
    pub fn paste(&mut self, text: &str) {
        let line = text.lines().next().unwrap_or_default().trim();
        if let Some(Pending::Load(path)) = &mut self.pending {
            path.push_str(line);
        } else if let Some(Pending::Talk(talk)) = &mut self.pending {
            if !talk.choosing {
                // A pasted answer keeps its words; its line breaks become spaces.
                let pasted: Vec<&str> = text.lines().map(str::trim).collect();
                talk.text.push_str(pasted.join(" ").trim());
            }
        } else if self.trace.searching {
            self.trace.search.push_str(line);
        }
    }

    // ---------- what the office draws ----------

    /// Every local live session as the office seats it.
    pub fn occupants(&self) -> Vec<Occupant> {
        self.lanes
            .iter()
            .filter_map(|lane| {
                let level = self.level_of(lane)?;
                let status = match lane.live? {
                    Status::Working => DeskStatus::Working,
                    Status::Blocked => DeskStatus::Blocked,
                    Status::Done => DeskStatus::Done,
                    Status::Idle | Status::Unknown => DeskStatus::Idle,
                };
                let team = self.team_for(lane);
                let session = self.session_for(lane);
                Some(Occupant {
                    pane_id: Self::desk_key(lane).to_owned(),
                    name: lane.desk_name(),
                    kind: lane.kind.clone().unwrap_or_else(|| lane.name.clone()),
                    status,
                    held: lane.since_known.then(|| lane.current_for(self.now)),
                    level,
                    ask: session.and_then(|session| session.last_prompt.clone()),
                    team: team.map_or_else(Vec::new, |team| team.at_work().cloned().collect()),
                    finished: team.map_or(0, Team::finished),
                    door: match self.standing(lane) {
                        Standing::None => Door::Outside,
                        Standing::Asking(request) => Door::Asking {
                            command: request.command,
                            since: request.at,
                        },
                        Standing::Granted(_) => Door::Inside,
                        Standing::Denied => Door::Refused,
                    },
                    evidence: session
                        .map(|session| session.evidence.clone())
                        .unwrap_or_default(),
                    outside: lane.outside.clone(),
                })
            })
            .collect()
    }

    /// The persona a lane's session was started as, by name.
    fn persona_of(&self, lane: &Lane) -> Option<String> {
        // What was started in this pane earlier is not what runs over ssh now.
        if lane.ssh.is_some() {
            return None;
        }
        let started = self.started.get(&gate::key(&lane.session, &lane.pane_id))?;
        let id = started.persona.as_deref()?;
        // A member of a review team was started with the team's charter.
        Some(
            self.building
                .persona(id)
                .map(|persona| persona.name.clone())
                .or_else(|| self.building.team(id).map(|team| team.title.clone()))
                .unwrap_or_else(|| id.to_owned()),
        )
    }

    /// Who is at a desk on this machine, by pane: what the session there is
    /// doing, and its transcript when herdr says which one it writes. A
    /// transcript guessed from the folder would not do: a team shares one
    /// folder. `terminal` is the terminal that was started there: a later
    /// session that was given the same pane id is somebody else, and the
    /// desk counts as empty.
    pub fn at_desk(&self, pane_id: &str, terminal: Option<&str>) -> Desk<'_> {
        // No answer from herdr is not an empty desk.
        if self.feed.agents.is_none() {
            return Desk::Unknown;
        }
        self.session_at(pane_id, terminal)
            .map_or(Desk::Empty, |(status, session)| {
                Desk::There(status, session)
            })
    }

    fn session_at(
        &self,
        pane_id: &str,
        terminal: Option<&str>,
    ) -> Option<(Status, Option<&Session>)> {
        let lane = self
            .lanes
            .iter()
            .find(|lane| lane.session == self.session && lane.pane_id == pane_id)?;
        let status = lane.live?;
        let agent = self.agent_of(lane)?;
        if terminal.is_some_and(|terminal| agent.target.terminal_id != terminal) {
            return None;
        }
        let session = provider_of(agent).and_then(|provider| {
            let id = reported(agent)?;
            self.catalog
                .iter()
                .find(|session| session.provider == provider && session.id == id)
        });
        Some((status, session))
    }

    /// The review teams at work, for the header: `security review of storefront 2/3`.
    pub fn set_reviews(&mut self, reviews: Vec<String>) {
        self.reviews = reviews;
    }

    /// Folders the new-session dialog offers first: the selected session's,
    /// then the other live ones; then where sessions recently ran.
    pub fn folders_in_use(&self) -> (Vec<String>, Vec<String>) {
        let selected = self.selected_lane().and_then(|lane| lane.cwd.clone());
        let live = selected
            .into_iter()
            .chain(
                self.lanes
                    .iter()
                    .filter(|lane| lane.live.is_some() && lane.floor.is_some())
                    .filter_map(|lane| lane.cwd.clone()),
            )
            .collect();
        let recent = self
            .catalog
            .iter()
            .filter_map(|session| session.cwd.clone())
            .collect();
        (live, recent)
    }

    /// The harness kind of the selected session, to start the dialog on.
    pub fn selected_kind(&self) -> Option<String> {
        self.selected_lane().and_then(|lane| lane.kind.clone())
    }

    // ---------- keys ----------

    /// Whether `d` ends this live session. Not Codex outside herdr: its work
    /// can go on without the program in the terminal.
    fn can_end(&self, lane: &Lane) -> bool {
        self.agent_of(lane).is_some_and(|agent| {
            lane.outside.is_none() || provider_of(agent) == Some(Provider::Claude)
        })
    }

    /// Why a session can't be steered from here, for one outside herdr.
    fn out_of_reach(&self, lane: &Lane) -> Option<String> {
        let terminal = lane.outside.as_ref()?;
        let or = if self.can_end(lane) {
            ", or press d to end it"
        } else {
            ""
        };
        Some(format!(
            "{} is in {terminal}, outside herdr. Go to it there{or}.",
            lane.desk_name()
        ))
    }

    fn verb(&mut self, key: char) -> Outcome {
        if let Some(session) = self.selected_past().cloned() {
            if key == 'd' {
                self.pending = Some(Pending::Trash(session));
            }
            return Outcome::Stay;
        }
        let Some(lane) = self.selected_lane() else {
            return Outcome::Stay;
        };
        // Suspending and resuming are keys in its terminal. Ending it isn't.
        if !(key == 'd' && self.can_end(lane))
            && let Some(why) = self.out_of_reach(lane)
        {
            self.notice = Some(why);
            return Outcome::Stay;
        }
        let Some(agent) = self.agent_of(lane) else {
            return Outcome::Stay;
        };
        // Ctrl+Z would go through to the far shell, and whether fg is safe
        // there can't be checked from here.
        if matches!(key, 'p' | 'r') && agent.ssh.is_some() {
            self.notice = Some("Over ssh. Suspend and resume it in its terminal.".into());
            return Outcome::Stay;
        }
        let target = agent.target.clone();
        let (name, outside) = (lane.desk_name(), lane.outside.clone());
        let session = self.session_for(lane).cloned();
        self.pinned = true;
        match key {
            'p' => Outcome::Pause(target),
            'r' => Outcome::Resume(target),
            'd' => {
                self.pending = Some(Pending::Close {
                    target,
                    name,
                    outside,
                    session,
                });
                Outcome::Stay
            }
            _ => Outcome::Stay,
        }
    }

    /// `t` while ending a session: end it and trash its transcript too.
    fn confirm_with_session(&mut self) -> Outcome {
        match self.pending.take() {
            Some(Pending::Close {
                target,
                name,
                outside,
                session: Some(session),
            }) => ending(target, name, outside, Some(Box::new(session))),
            other => {
                self.pending = other;
                Outcome::Stay
            }
        }
    }

    fn confirm(&mut self) -> Outcome {
        match self.pending.take() {
            Some(Pending::Close {
                target,
                name,
                outside,
                ..
            }) => ending(target, name, outside, None),
            Some(Pending::Trash(session)) => Outcome::Trash(vec![session]),
            Some(Pending::Cleanup { sessions, .. }) => Outcome::Trash(sessions),
            Some(keep @ (Pending::Choose | Pending::Load(_) | Pending::Talk(_))) => {
                self.pending = Some(keep);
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

    fn selectable(&self) -> Vec<Selected> {
        self.entries()
            .iter()
            .filter_map(|entry| self.selection_of(entry))
            .collect()
    }

    fn select_offset(&mut self, delta: isize) {
        let selectable = self.selectable();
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
        self.column = None;
        self.selected = Some(selected);
        self.pinned = true;
        let wanted = self.wanted_session();
        self.trace.open(wanted);
    }

    /// Cycle through sessions that are waiting on a human, in list order.
    fn next_waiting(&mut self) {
        let waiting: Vec<Selected> = self
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Lane(index) => {
                    let lane = &self.lanes[*index];
                    (lane.live.is_some_and(Status::waiting)
                        || matches!(self.standing(lane), Standing::Asking(_)))
                    .then(|| self.selection_of(entry))
                    .flatten()
                }
                Entry::Knock(_) => self.selection_of(entry),
                _ => None,
            })
            .collect();
        let entries = self.selectable();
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
        match next {
            Some(next) => {
                if let Selected::Lane(lane) = &next {
                    self.tray_follow(lane);
                }
                self.select(next);
            }
            None => self.notice = Some("Nobody is waiting on you.".into()),
        }
    }

    /// Enter: inspect a live session, or open a floor.
    fn open(&mut self) -> Outcome {
        if let Some(why) = self
            .selected_lane()
            .and_then(|lane| self.out_of_reach(lane))
        {
            self.notice = Some(why);
            return Outcome::Stay;
        }
        if let Some(agent) = self.selected_agent() {
            return Outcome::Jump(agent.target.clone());
        }
        match &self.selected {
            Some(Selected::Floor(floor)) => {
                let zoom = (self.zoom != Some(*floor)).then_some(*floor);
                self.set_zoom(zoom);
            }
            Some(Selected::Past(_)) => {
                self.notice = Some(
                    "No pane for this session. S saves a digest to pick it up elsewhere.".into(),
                );
            }
            Some(Selected::Knock(_)) => {
                self.notice = Some("y lets it into the server room, x refuses.".into());
            }
            Some(Selected::ServerRoom) => return Outcome::Docker,
            Some(Selected::Machine(id)) => {
                let id = id.clone();
                return self.terminal_on(&id);
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// `y` and `x`: answer the door for the selection.
    fn answer(&mut self, let_in: bool) -> Outcome {
        let (socket, pane, standing) = if let Some(request) = self.selected_knock() {
            (
                request.socket.clone(),
                request.pane.clone(),
                Standing::Asking(request.clone()),
            )
        } else if let Some(lane) = self.selected_lane().filter(|lane| lane.live.is_some()) {
            (
                lane.session.clone(),
                lane.pane_id.clone(),
                self.standing(lane),
            )
        } else {
            return Outcome::Stay;
        };
        self.pinned = true;
        match (let_in, standing) {
            (true, Standing::Asking(_) | Standing::Denied) => {
                Outcome::Door(Answer::LetIn { socket, pane })
            }
            (false, Standing::Asking(_)) => Outcome::Door(Answer::Refuse { socket, pane }),
            (false, Standing::Granted(_) | Standing::Denied) => {
                Outcome::Door(Answer::StartOver { socket, pane })
            }
            (true, Standing::Granted(_)) => {
                self.notice = Some("It is already inside. x takes that back.".into());
                Outcome::Stay
            }
            (_, Standing::None) => {
                self.notice = Some("This session hasn't asked for the server room.".into());
                Outcome::Stay
            }
        }
    }

    fn digest(&mut self) -> Outcome {
        let Some(session) = self.trace.session.clone() else {
            self.notice = Some("Nothing to digest: select a session with a transcript.".into());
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
        if let Some(Pending::Talk(talk)) = &mut self.pending {
            if talk.choosing {
                // The question is on its screen: your key goes to it.
                let key = match code {
                    KeyCode::Esc => {
                        self.pending = None;
                        return Outcome::Stay;
                    }
                    KeyCode::Char(c) if c.is_ascii_alphanumeric() => c.to_string(),
                    KeyCode::Enter => "enter".into(),
                    KeyCode::Up => "up".into(),
                    KeyCode::Down => "down".into(),
                    KeyCode::Tab => "tab".into(),
                    _ => return Outcome::Stay,
                };
                return Outcome::Press(talk.target.clone(), key);
            }
            match code {
                KeyCode::Enter => {
                    let text = talk.text.trim().to_owned();
                    let (target, name) = (talk.target.clone(), talk.name.clone());
                    self.pending = None;
                    if !text.is_empty() {
                        return Outcome::Say { target, name, text };
                    }
                }
                KeyCode::Esc => self.pending = None,
                KeyCode::Backspace => {
                    talk.text.pop();
                }
                KeyCode::Char(c) => talk.text.push(c),
                _ => {}
            }
            return Outcome::Stay;
        }
        if let Some(Pending::Load(path)) = &mut self.pending {
            match code {
                KeyCode::Enter => {
                    let path = path.trim().to_owned();
                    self.pending = None;
                    if !path.is_empty() {
                        return Outcome::Load(path);
                    }
                }
                KeyCode::Esc => self.pending = None,
                KeyCode::Backspace => {
                    path.pop();
                }
                KeyCode::Char(c) => path.push(c),
                _ => {}
            }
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
            // The card closes before anything else: it is what is on top.
            KeyCode::Esc if self.tray_drawn() => return self.tray_act(tray::Act::Close),
            KeyCode::Esc if !self.trace.search.is_empty() => self.trace.search.clear(),
            KeyCode::Char('!') => return self.tray_act(tray::Act::Toggle),
            // Esc steps back: out of a floor first, then out of the office.
            KeyCode::Esc if self.zoom.is_some() => self.set_zoom(None),
            KeyCode::Char('q') | KeyCode::Esc => return Outcome::Quit,
            // While the building is on screen each arrow moves the way it
            // points, with or without the list beside it. `j` and `k` move
            // through the list, and so do up and down when there is no
            // building to move in.
            KeyCode::Up if self.seating.is_some() => self.step(Way::Up),
            KeyCode::Down if self.seating.is_some() => self.step(Way::Down),
            KeyCode::Right => self.step(Way::Right),
            KeyCode::Left => self.step(Way::Left),
            KeyCode::Up | KeyCode::Char('k') => self.select_offset(-1),
            KeyCode::Down | KeyCode::Char('j') => self.select_offset(1),
            KeyCode::Home | KeyCode::Char('g') => self.select_offset(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.select_offset(isize::MAX / 2),
            KeyCode::Char(']') => self.change_level(true),
            KeyCode::Char('[') => self.change_level(false),
            KeyCode::Tab | KeyCode::Char('w') => self.next_waiting(),
            KeyCode::Char('z') => {
                let zoom = match self.selected_level() {
                    Level::Floor(index) if self.zoom.is_none() => Some(index),
                    _ => None,
                };
                self.set_zoom(zoom);
            }
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('i') => return self.open(),
            // A floor starts a session. A machine's level opens a terminal
            // there, which is where a session on it starts.
            KeyCode::Char('n') => match self.selected_level() {
                Level::Floor(floor) => return Outcome::Launch(floor),
                Level::Machine(index) => return self.terminal_at(index),
                Level::ServerRoom => {
                    self.notice = Some(
                        "Choose a floor to start a session, or a machine's level for a terminal on it."
                            .into(),
                    );
                }
            },
            KeyCode::Char('y') => return self.answer(true),
            KeyCode::Char('x') => return self.answer(false),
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
            KeyCode::Char('l') => self.show_list = !self.show_list,
            KeyCode::Char('X') => self.pending = Some(Pending::Choose),
            KeyCode::Char('L') => self.pending = Some(Pending::Load(String::new())),
            KeyCode::Char('m') => self.talk(),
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
        // The card lies over everything else, so its buttons are looked
        // for first.
        let at = Position::new(column, row);
        let hit = self
            .hits
            .iter()
            .find(|(rect, hit)| matches!(hit, Hit::Tray(_)) && rect.contains(at))
            .or_else(|| self.hits.iter().find(|(rect, _)| rect.contains(at)))
            .map(|(_, hit)| hit.clone());
        match hit {
            Some(Hit::Tray(act)) => return self.tray_act(act),
            // A click on the card is not a click on what it covers.
            _ if self.over_tray(column, row) => {}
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

/// The session id an agent was reported with.
fn reported(agent: &Agent) -> Option<&str> {
    agent
        .target
        .agent_session
        .as_ref()
        .filter(|value| value["kind"] == "id")
        .and_then(|value| value["value"].as_str())
}

/// The transcript format behind a herdr agent, by its detected kind first.
pub fn provider_of(agent: &Agent) -> Option<Provider> {
    agent
        .target
        .agent
        .as_deref()
        .and_then(Provider::from_agent)
        .or_else(|| agent.agent.as_deref().and_then(Provider::from_agent))
}

/// How a session ends: by closing its pane, or by itself where it has none.
fn ending(
    target: AgentTarget,
    name: String,
    outside: Option<String>,
    session: Option<Box<Session>>,
) -> Outcome {
    match outside {
        Some(_) => Outcome::End {
            target,
            name,
            session,
        },
        None => Outcome::Delete(target, session),
    }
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
