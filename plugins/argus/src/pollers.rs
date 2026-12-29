//! Keep subprocesses and transcript reads off the UI thread.

use crate::accounts::{self, Home, Signins};
use crate::board::Feed;
use crate::board::host::{self as herdr, Agent, Labels, Machine};
use crate::board::journal::Journal;
use crate::board::trace::TraceUpdate;
use crate::outside::{self, Inside};
use crate::sessions::parse::Reader;
use crate::sessions::spend::{Account, Ledger, Prices};
use crate::sessions::team::Team;
use crate::sessions::{self, Catalog, Session};
use crate::{Begun, now};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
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
    /// This session's transcript went to the Trash.
    Trashed(Box<Session>),
    /// What the screen of the session on the tray's card shows.
    Question {
        item: String,
        lines: Vec<String>,
    },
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

/// Polls between looks at what a pane runs. A look costs a subprocess.
const LOOK_EVERY: u32 = 3;

/// Polls between looks for sessions outside herdr. A look lists every program
/// on the machine, which takes about 40 ms.
const OUTSIDE_EVERY: u32 = 3;
/// Polls between looks at who is signed in.
const SIGNIN_EVERY: u32 = 5;

/// What a look at a session's pane says about where it runs.
#[derive(Clone, Debug, Default, PartialEq)]
struct Look {
    /// The process in front.
    leader: Option<u32>,
    /// The host its job is an ssh connection to.
    ssh: Option<String>,
    /// The sign-in folder it was started with.
    home: Option<Home>,
    /// Whether the harness itself said so.
    home_is_sure: bool,
}

/// Look at an agent's pane.
fn look(agent: &Agent, user: &Path) -> anyhow::Result<Look> {
    let job = herdr::job(&agent.target.pane_id)?;
    // Over ssh the sign-in is on the far side.
    let home = match (&job.ssh, crate::board::provider_of(agent)) {
        (None, Some(provider)) => job.home(provider, user),
        _ => None,
    };
    let home_is_sure = home.as_ref().is_some_and(|(_, sure)| *sure);
    Ok(Look {
        leader: Some(job.leader),
        ssh: job.ssh,
        home: home.map(|(home, _)| home),
        home_is_sure,
    })
}

/// Which sessions run on another machine, over ssh: the ones in a pane whose
/// foreground job is ssh. What a pane runs can change while herdr goes on
/// listing a session there, as when one session ends and the next starts
/// over ssh right after it, so each pane is looked at again every few polls.
#[derive(Default)]
struct Links {
    /// By terminal: the poll it was last looked at, and what was seen.
    seen: HashMap<String, (u32, Look)>,
}

impl Links {
    /// Say of each agent whether it is over ssh, and which sign-in it runs
    /// on. `look` reads its pane's foreground job from herdr.
    fn mark(
        &mut self,
        agents: &mut [Agent],
        tick: u32,
        look: impl Fn(&Agent) -> anyhow::Result<Look>,
    ) {
        self.seen.retain(|terminal, _| {
            agents
                .iter()
                .any(|agent| &agent.target.terminal_id == terminal)
        });
        for agent in agents {
            let terminal = &agent.target.terminal_id;
            let known = self.seen.get(terminal).cloned();
            let seen = match known {
                Some((looked, seen)) if tick.wrapping_sub(looked) < LOOK_EVERY => seen,
                _ => match look(agent) {
                    Ok(seen) => {
                        self.seen.insert(terminal.clone(), (tick, seen.clone()));
                        seen
                    }
                    // herdr didn't say. Go by the last look, and look again
                    // at the next poll.
                    Err(_) => known.map(|(_, seen)| seen).unwrap_or_default(),
                },
            };
            agent.ssh = seen.ssh;
            agent.home = seen.home;
            agent.home_is_sure = seen.home_is_sure;
        }
    }

    /// The process in front in each pane with a session.
    fn leaders(&self) -> HashSet<u32> {
        self.seen
            .values()
            .filter_map(|(_, seen)| seen.leader)
            .collect()
    }
}

/// Polls herdr, and this machine for what herdr can't say: the sessions in
/// other terminals, and who is signed in where. `keeps` says whether this
/// argus is the one that writes the sign-ins to disk.
pub(super) fn spawn_herdr_poller(
    journal: Option<Journal>,
    state_dir: PathBuf,
    keeps: Arc<AtomicBool>,
    updates: Sender<Update>,
) {
    std::thread::spawn(move || {
        let mut tick = 0u32;
        let mut links = Links::default();
        let user = accounts::user();
        let socket = herdr::server_socket().unwrap_or_default();
        let mut signins = Signins::load(&state_dir);
        let (mut sent, mut unsaved) = (false, false);
        loop {
            let mut feed = Feed {
                transitions: journal.as_ref().map(Journal::load).unwrap_or_default(),
                ..Feed::default()
            };
            match herdr::agents(None) {
                Ok(mut agents) => {
                    links.mark(&mut agents, tick, |agent| look(agent, &user));
                    // Without herdr's own list a session in a pane could be
                    // taken for one outside.
                    if tick.is_multiple_of(OUTSIDE_EVERY) {
                        let inside = Inside::new(&socket, &agents, links.leaders());
                        feed.outside = outside::sessions(&user, inside);
                    }
                    feed.agents = Some(agents);
                }
                Err(err) => feed.error = Some(format!("{err:#}")),
            }
            if tick.is_multiple_of(LABEL_EVERY) {
                feed.labels = herdr::labels(None).ok();
            }
            let mut homes: Vec<Home> = feed
                .agents
                .iter()
                .chain(&feed.outside)
                .flatten()
                .filter_map(|agent| agent.home.clone())
                .collect();
            if tick.is_multiple_of(SIGNIN_EVERY) {
                homes.extend(accounts::usual_homes(&user));
            } else {
                // One not seen before can't wait: it places a session.
                homes.retain(|home| !signins.knows(home));
            }
            homes.sort();
            homes.dedup();
            let changed = signins.look(&homes, &user, now());
            unsaved |= changed;
            if changed || !sent {
                feed.signins = Some(signins.clone());
                sent = true;
            }
            if unsaved && keeps.load(Ordering::Relaxed) {
                unsaved = signins.save(&state_dir).is_err();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::host::AgentTarget;
    use crate::board::model::Status;
    use std::cell::RefCell;

    fn agent(pane: &str, terminal: &str) -> Agent {
        Agent {
            target: AgentTarget {
                pane_id: pane.into(),
                terminal_id: terminal.into(),
                agent: Some("codex".into()),
                agent_session: None,
                machine: None,
            },
            workspace_id: "w1".into(),
            tab_id: None,
            agent: Some("codex".into()),
            status: Status::Idle,
            title: None,
            cwd: None,
            ssh: None,
            home: None,
            home_is_sure: false,
            outside: None,
        }
    }

    /// What herdr says each pane's foreground job is: a host, not ssh, or
    /// nothing it can say.
    type Jobs = RefCell<HashMap<&'static str, Result<Option<&'static str>, ()>>>;

    /// One poll: the panes herdr lists, marked. Returns where each runs.
    fn poll(
        links: &mut Links,
        tick: u32,
        listed: &[(&str, &str)],
        jobs: &Jobs,
        looked: &RefCell<Vec<String>>,
    ) -> Vec<Option<String>> {
        let mut agents: Vec<Agent> = listed
            .iter()
            .map(|(pane, terminal)| agent(pane, terminal))
            .collect();
        links.mark(&mut agents, tick, |agent| {
            let pane = agent.target.pane_id.as_str();
            looked.borrow_mut().push(pane.to_owned());
            match jobs.borrow().get(pane).copied() {
                Some(Ok(host)) => Ok(Look {
                    ssh: host.map(str::to_owned),
                    ..Look::default()
                }),
                _ => anyhow::bail!("herdr did not answer"),
            }
        });
        agents.into_iter().map(|agent| agent.ssh).collect()
    }

    /// Draws the office's list from what really runs on this machine. It only
    /// reads, and needs no pane of its own.
    #[test]
    #[ignore = "prints this machine's own sessions for a check by eye"]
    fn print_this_machine() {
        let user = accounts::user();
        let (building, _) = crate::building::load(&crate::paths::config_dir());
        let socket = herdr::server_socket().unwrap_or_default();
        let mut agents = herdr::agents(None).expect("herdr answers");
        let mut links = Links::default();
        links.mark(&mut agents, 0, |agent| look(agent, &user));
        let inside = Inside::new(&socket, &agents, links.leaders());
        let outside = outside::sessions(&user, inside);
        let mut signins = Signins::default();
        signins.look(&accounts::usual_homes(&user), &user, now());
        let mut board = crate::board::Board::new(true, socket, building);
        board.set_catalog(Catalog::new(user).scan(now() - 7 * 86_400));
        board.ingest(
            Feed {
                agents: Some(agents),
                outside,
                signins: Some(signins),
                labels: herdr::labels(None).ok(),
                ..Feed::default()
            },
            now(),
        );
        for desk in board.occupants() {
            println!(
                "{:?}  {:<8} {:<24} {}",
                desk.level,
                desk.kind,
                desk.name,
                desk.note()
            );
        }
        for harness in &board.building.harnesses {
            println!("{}", harness.label());
        }
    }

    #[test]
    fn a_session_is_wherever_its_pane_was_last_seen_to_run() {
        let jobs: Jobs = RefCell::new(HashMap::from([
            ("p1", Ok(None)),
            ("p2", Ok(Some("studio"))),
        ]));
        let looked = RefCell::new(Vec::new());
        let mut links = Links::default();
        let both = [("p1", "t1"), ("p2", "t2")];
        let studio = Some("studio".to_owned());

        // Each pane is looked at when its session first shows up.
        assert_eq!(
            poll(&mut links, 0, &both, &jobs, &looked),
            [None, studio.clone()]
        );
        assert_eq!(*looked.borrow(), ["p1", "p2"]);

        // The local session ends and the next one starts over ssh in the
        // same pane, with herdr listing the pane throughout. Between looks
        // the last answer stands, and nothing is asked of herdr.
        jobs.borrow_mut().insert("p1", Ok(Some("workbox")));
        assert_eq!(
            poll(&mut links, 1, &both, &jobs, &looked),
            [None, studio.clone()]
        );
        assert_eq!(looked.borrow().len(), 2);

        // The next look finds it, and finds the other's connection gone.
        jobs.borrow_mut().insert("p2", Ok(None));
        assert_eq!(
            poll(&mut links, LOOK_EVERY, &both, &jobs, &looked),
            [Some("workbox".to_owned()), None]
        );
        assert_eq!(looked.borrow().len(), 4);

        // A pane that stops being listed is forgotten, so a session that
        // shows up there later is looked at straight away.
        poll(&mut links, LOOK_EVERY + 1, &both[..1], &jobs, &looked);
        jobs.borrow_mut().insert("p2", Ok(Some("studio")));
        assert_eq!(
            poll(&mut links, LOOK_EVERY + 2, &both, &jobs, &looked)[1],
            studio
        );
        assert_eq!(looked.borrow().len(), 5);
    }

    #[test]
    fn when_herdr_does_not_say_the_last_look_stands_and_it_is_asked_again() {
        let jobs: Jobs = RefCell::new(HashMap::from([("p1", Err(()))]));
        let looked = RefCell::new(Vec::new());
        let mut links = Links::default();
        let listed = [("p1", "t1")];
        let studio = Some("studio".to_owned());

        // Nothing is known yet, and no answer is not an answer of "not ssh":
        // it is asked again at the very next poll.
        assert_eq!(poll(&mut links, 0, &listed, &jobs, &looked), [None]);
        jobs.borrow_mut().insert("p1", Ok(Some("studio")));
        assert_eq!(poll(&mut links, 1, &listed, &jobs, &looked)[0], studio);
        assert_eq!(looked.borrow().len(), 2);

        // A look that fails later leaves the session where it was.
        jobs.borrow_mut().insert("p1", Err(()));
        assert_eq!(
            poll(&mut links, 1 + LOOK_EVERY, &listed, &jobs, &looked)[0],
            studio
        );
        assert_eq!(
            poll(&mut links, 2 + LOOK_EVERY, &listed, &jobs, &looked)[0],
            studio
        );
        assert_eq!(looked.borrow().len(), 4);
    }
}
