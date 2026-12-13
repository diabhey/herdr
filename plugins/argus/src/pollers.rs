//! Keep subprocesses and transcript reads off the UI thread.

use crate::board::Feed;
use crate::board::host::{self as herdr, Agent, Labels, Machine};
use crate::board::journal::Journal;
use crate::board::trace::TraceUpdate;
use crate::sessions::parse::Reader;
use crate::sessions::spend::{Account, Ledger, Prices};
use crate::sessions::team::Team;
use crate::sessions::{self, Catalog, Session};
use crate::{Begun, now};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Seconds between polls of the herdr server and the journal.
const HERDR_POLL: Duration = Duration::from_secs(1);
/// Labels change rarely; refresh them every this many polls.
const LABEL_EVERY: u32 = 5;
/// The spend ledger is written at most this often.
const LEDGER_SAVE: Duration = Duration::from_secs(20);
/// How often to look for new transcripts, and to read the open one's new lines.
const CATALOG_POLL: Duration = Duration::from_secs(5);
const TRACE_POLL: Duration = Duration::from_millis(700);
/// How often to look at which agents each session has started.
const TEAM_POLL: Duration = Duration::from_secs(2);
/// Saved SSH machines: how often to re-read the list, poll each machine's
/// sessions, retry an unreachable one, and refresh its workspace labels.
const MACHINES_EVERY: Duration = Duration::from_secs(10);
const REMOTE_POLL: Duration = Duration::from_secs(3);
const REMOTE_RETRY: Duration = Duration::from_secs(15);
const REMOTE_LABEL_EVERY: u32 = 10;
/// Background results. Pollers never block the UI on a subprocess.
pub(super) enum Update {
    Herdr(Feed),
    /// Transcripts on disk, newest first.
    Catalog(Vec<Session>),
    /// Every session's tokens by day, read from the transcripts.
    Spend(Vec<Account>),
    /// The agents each watched session has started, by transcript.
    Teams(HashMap<PathBuf, Team>),
    /// New lines of the open transcript.
    Trace(TraceUpdate),
    /// A background job finished; show this.
    Notice(String),
    /// The enabled saved SSH machines.
    Machines(Vec<Machine>),
    Containers(Machine, String),
    /// One poll of a saved machine, by profile id.
    Remote(String, Result<(Vec<Agent>, Option<Labels>), String>),
    /// A session the launcher asked for has started, or couldn't.
    Started(Result<Begun, String>),
    /// A member of a review team was started, or could not be.
    Member {
        run: String,
        role: String,
        result: Result<Begun, String>,
    },
}

/// Watches `herdr machine list` and runs one poller per enabled machine, so a
/// slow SSH link holds up only its own machine.
pub(super) fn spawn_machine_pollers(updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut running: HashMap<String, Arc<AtomicBool>> = HashMap::new();
        loop {
            // An older herdr without `machine list` just means no machines.
            let machines = herdr::machines().unwrap_or_default();
            running.retain(|id, stop| {
                let keep = machines.iter().any(|machine| &machine.id == id);
                if !keep {
                    stop.store(true, Ordering::Relaxed);
                }
                keep
            });
            for machine in &machines {
                running.entry(machine.id.clone()).or_insert_with(|| {
                    let stop = Arc::new(AtomicBool::new(false));
                    spawn_remote_poller(machine.id.clone(), stop.clone(), updates.clone());
                    stop
                });
            }
            if updates.send(Update::Machines(machines)).is_err() {
                for stop in running.values() {
                    stop.store(true, Ordering::Relaxed);
                }
                return;
            }
            std::thread::sleep(MACHINES_EVERY);
        }
    });
}

pub(super) fn spawn_remote_poller(id: String, stop: Arc<AtomicBool>, updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut since_labels = REMOTE_LABEL_EVERY;
        while !stop.load(Ordering::Relaxed) {
            let result = herdr::agents(Some(&id))
                .map(|agents| {
                    let labels = (since_labels >= REMOTE_LABEL_EVERY)
                        .then(|| herdr::labels(Some(&id)).ok())
                        .flatten();
                    since_labels = if labels.is_some() {
                        0
                    } else {
                        since_labels + 1
                    };
                    (agents, labels)
                })
                .map_err(|err| {
                    format!("{err:#}")
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                });
            let pause = if result.is_ok() {
                REMOTE_POLL
            } else {
                REMOTE_RETRY
            };
            if stop.load(Ordering::Relaxed)
                || updates.send(Update::Remote(id.clone(), result)).is_err()
            {
                return;
            }
            std::thread::sleep(pause);
        }
    });
}

pub(super) fn spawn_herdr_poller(journal: Option<Journal>, updates: Sender<Update>) {
    std::thread::spawn(move || {
        let mut tick = 0u32;
        loop {
            let mut feed = Feed {
                transitions: journal.as_ref().map(Journal::load).unwrap_or_default(),
                ..Feed::default()
            };
            match herdr::agents(None) {
                Ok(agents) => feed.agents = Some(agents),
                Err(err) => feed.error = Some(format!("{err:#}")),
            }
            if tick.is_multiple_of(LABEL_EVERY) {
                feed.labels = herdr::labels(None).ok();
            }
            tick = tick.wrapping_add(1);
            if updates.send(Update::Herdr(feed)).is_err() {
                return;
            }
            std::thread::sleep(HERDR_POLL);
        }
    });
}

/// Finds the transcripts and keeps the spend ledger from them. `keeps` says
/// whether this argus is the one that writes the ledger to disk.
pub(super) fn spawn_catalog_poller(
    updates: Sender<Update>,
    state_dir: PathBuf,
    keeps: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let mut catalog = Catalog::new(home);
        let (mut watch, building, _) = crate::building::Watch::new(crate::paths::config_dir());
        catalog.set_checks(building.checks);
        let mut ledger = Ledger::load(state_dir.join("spend.json"));
        // Which rate a call is billed at is a fact about the model, so the
        // built-in list decides it; dollars are worked out when they are shown.
        let prices = Prices::default();
        let (mut sent, mut unsaved) = (false, false);
        let mut saved = Instant::now() - LEDGER_SAVE;
        loop {
            // Every session on disk: the list shows recent ones, cleanup needs all.
            if let Some((building, None)) = watch.poll() {
                catalog.set_checks(building.checks);
            }
            let sessions = catalog.scan(0);
            if updates.send(Update::Catalog(sessions.clone())).is_err() {
                return;
            }
            // The first pass reads one year of transcripts; later ones only
            // what was appended.
            let changed = ledger.update(&sessions, &prices, now());
            unsaved |= changed;
            if (changed || !sent) && updates.send(Update::Spend(ledger.accounts())).is_err() {
                return;
            }
            sent = true;
            if unsaved && keeps.load(Ordering::Relaxed) && saved.elapsed() >= LEDGER_SAVE {
                ledger.save();
                saved = Instant::now();
                unsaved = false;
            }
            std::thread::sleep(CATALOG_POLL);
        }
    });
}

/// Reads which agents each live session has started. `watched` is the
/// transcripts to look beside; the app keeps it current.
pub(super) fn spawn_team_poller(updates: Sender<Update>, watched: Arc<Mutex<Vec<Session>>>) {
    std::thread::spawn(move || {
        let mut scanner = sessions::team::Scanner::default();
        let mut last: Option<HashMap<PathBuf, Team>> = None;
        loop {
            let sessions = watched.lock().map(|list| list.clone()).unwrap_or_default();
            scanner.keep(&sessions);
            let teams: HashMap<PathBuf, Team> = sessions
                .iter()
                .map(|session| (session.path.clone(), scanner.scan(session, now())))
                .filter(|(_, team)| !team.members.is_empty())
                .collect();
            if last.as_ref() != Some(&teams) {
                last = Some(teams.clone());
                if updates.send(Update::Teams(teams)).is_err() {
                    return;
                }
            }
            std::thread::sleep(TEAM_POLL);
        }
    });
}

/// Follows whichever transcript the board has open. Requests replace the
/// current one; between requests it reads whatever was appended.
pub(super) fn spawn_trace_reader(updates: Sender<Update>) -> Sender<Option<Session>> {
    let (requests, incoming) = mpsc::channel::<Option<Session>>();
    std::thread::spawn(move || {
        let mut reader: Option<Reader> = None;
        let mut fresh = false;
        loop {
            match incoming.recv_timeout(TRACE_POLL) {
                Ok(mut request) => {
                    // Only the newest request matters after fast scrolling.
                    while let Ok(newer) = incoming.try_recv() {
                        request = newer;
                    }
                    reader = request.map(Reader::new);
                    fresh = true;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let Some(reader) = reader.as_mut() else {
                continue;
            };
            let (events, error) = match reader.poll() {
                Ok(events) => (events, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };
            if !fresh && events.is_empty() && error.is_none() {
                continue;
            }
            let update = TraceUpdate {
                path: reader.session.path.clone(),
                reset: fresh,
                meta: reader.meta.clone(),
                events,
                error,
            };
            fresh = false;
            if updates.send(Update::Trace(update)).is_err() {
                return;
            }
        }
    });
    requests
}
