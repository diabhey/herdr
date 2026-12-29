//! Sessions you started in a terminal herdr doesn't have: a Ghostty tab, the
//! terminal in VS Code, a login over ssh. The office gives each one a desk,
//! so everything that runs on this machine is in the building. It can be seen
//! and ended there, and not steered: its keys are in its own terminal.
//!
//! Claude Code keeps a file per running session in `sessions/` in its config
//! folder, with the session's id, folder, name and state. Codex keeps none,
//! so a Codex session is a `codex` program with a terminal.

use crate::accounts::Home;
use crate::board::host::{Agent, AgentTarget};
use crate::board::model::Status;
use crate::process::{self, Process, Start};
use crate::sessions::{self, Provider};
use anyhow::Context;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SOCKET_VAR: &str = "HERDR_SOCKET_PATH";
const PANE_VAR: &str = "HERDR_PANE_ID";
/// What herdr sets in every pane: the server it is on, and which pane it is.
pub const PANE_VARS: [&str; 2] = [SOCKET_VAR, PANE_VAR];

/// What Claude Code writes about a session while it runs.
#[derive(Debug, Deserialize)]
struct Record {
    pid: u32,
    #[serde(rename = "sessionId")]
    session: String,
    cwd: Option<String>,
    /// `interactive` for one you type in.
    kind: Option<String>,
    name: Option<String>,
    status: Option<String>,
    /// When its process started, as `ps` says it.
    #[serde(rename = "procStart")]
    started: Option<String>,
}

impl Record {
    /// Whether the process with its number is the one that wrote it. A
    /// session that was killed leaves its file, and its number can be some
    /// other program's by now.
    fn is_of(&self, process: &Process, start: &Start) -> bool {
        let started: Vec<&str> = self
            .started
            .iter()
            .flat_map(|at| at.split_whitespace())
            .collect();
        if started.len() == 5 && !process.started.is_empty() {
            return started.join(" ") == process.started;
        }
        // Not written, or not as a date: go by the name.
        process.name() == "claude" || process::runs(&start.args, "claude").is_some()
    }

    fn status(&self) -> Status {
        match self.status.as_deref() {
            Some("busy") => Status::Working,
            Some("waiting") => Status::Blocked,
            Some("idle") => Status::Idle,
            _ => Status::Unknown,
        }
    }
}

/// What herdr already shows, so no session gets two desks.
#[derive(Default)]
pub struct Inside {
    /// The herdr server the office is on.
    pub socket: String,
    /// The program in front in each pane with a session.
    pub leaders: HashSet<u32>,
    /// Session ids herdr was told.
    pub ids: HashSet<String>,
    /// The panes with a session.
    pub panes: HashSet<String>,
    /// That server's process. The office runs in a pane, so it is above the
    /// office. Started from a plain shell there is none, and a session under
    /// any herdr counts as inside.
    server: Option<u32>,
}

impl Inside {
    pub fn new(socket: &str, agents: &[Agent], leaders: HashSet<u32>) -> Inside {
        Inside {
            socket: socket.to_owned(),
            leaders,
            server: None,
            panes: agents
                .iter()
                .map(|agent| agent.target.pane_id.clone())
                .collect(),
            ids: agents
                .iter()
                .filter_map(|agent| agent.target.agent_session.as_ref())
                .filter_map(|session| session["value"].as_str())
                .map(str::to_owned)
                .collect(),
        }
    }
}

/// Every session running outside herdr. None when the system didn't say what
/// runs, which is not the same as nothing running.
pub fn sessions(user: &Path, mut inside: Inside) -> Option<Vec<Agent>> {
    let all = process::all();
    if all.is_empty() {
        return None;
    }
    inside.server = process::above(&all, std::process::id())
        .into_iter()
        .find(|up| up.name() == "herdr")
        .map(|up| up.pid);
    let mut found = claudes(user, &all, &inside);
    found.extend(codexes(user, &all, &inside));
    found.sort_by(|a, b| a.target.pane_id.cmp(&b.target.pane_id));
    Some(found)
}

/// The config folders Claude Code runs with here.
fn claude_dirs(user: &Path, all: &HashMap<u32, Process>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = sessions::claude_roots(user)
        .into_iter()
        .map(|(_, dir)| dir)
        .collect();
    // A config folder anywhere else is only known from a session that uses it.
    dirs.extend(
        all.values()
            .filter(|process| process.tty.is_some() && process.name() == "claude")
            .filter_map(|process| process::start(process.pid))
            .filter(|start| start.is_yours(user))
            .filter_map(|start| start.home(Provider::Claude, user))
            .map(|home| home.dir),
    );
    // One folder can go by two names, and then has every session twice.
    let mut seen = HashSet::new();
    dirs.retain(|dir| seen.insert(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone())));
    dirs
}

fn claudes(user: &Path, all: &HashMap<u32, Process>, inside: &Inside) -> Vec<Agent> {
    let mut pids = HashSet::new();
    claude_dirs(user, all)
        .into_iter()
        .flat_map(|dir| {
            records(&dir.join("sessions"))
                .into_iter()
                .map(move |record| (dir.clone(), record))
        })
        .filter(|(_, record)| {
            record
                .kind
                .as_deref()
                .is_none_or(|kind| kind == "interactive")
        })
        .filter(|(_, record)| !inside.ids.contains(&record.session))
        .filter_map(|(dir, record)| {
            let process = all.get(&record.pid)?;
            let start = process::start(record.pid)?;
            if !record.is_of(process, &start) || !start.is_yours(user) {
                return None;
            }
            let terminal = outside(all, process, &start, inside)?;
            if !pids.insert(record.pid) {
                return None;
            }
            let home = start.home(Provider::Claude, user).unwrap_or(Home {
                provider: Provider::Claude,
                dir,
            });
            Some(agent(
                process,
                home,
                record.status(),
                terminal,
                record.cwd,
                record.name,
                Some(record.session),
            ))
        })
        .collect()
}

fn records(dir: &Path) -> Vec<Record> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok())
        .collect()
}

fn codexes(user: &Path, all: &HashMap<u32, Process>, inside: &Inside) -> Vec<Agent> {
    let codex = |process: &Process| process.name() == "codex" && process.tty.is_some();
    all.values()
        .filter(|process| codex(process))
        // One that started another is the same session's launcher.
        .filter(|process| !all.get(&process.parent).is_some_and(codex))
        .filter_map(|process| {
            let start = process::start(process.pid)?;
            if !is_session(&start.args) {
                return None;
            }
            if !start.is_yours(user) {
                return None;
            }
            let terminal = outside(all, process, &start, inside)?;
            Some(agent(
                process,
                start
                    .home(Provider::Codex, user)
                    .unwrap_or_else(|| Home::usual(Provider::Codex, user)),
                // Its transcript says, once the board has found it.
                Status::Unknown,
                terminal,
                process::folder(process.pid).map(|cwd| cwd.to_string_lossy().into_owned()),
                None,
                None,
            ))
        })
        .collect()
}

/// Whether a `codex` command line is a session you type in, and not one of
/// its other commands. A task is one argument, so it is never just `exec`.
fn is_session(args: &[String]) -> bool {
    const OTHER: [&str; 20] = [
        "exec",
        "e",
        "review",
        "login",
        "logout",
        "mcp",
        "mcp-server",
        "app-server",
        "cloud",
        "completion",
        "sandbox",
        "debug",
        "apply",
        "features",
        "update",
        "help",
        "--help",
        "-h",
        "--version",
        "-V",
    ];
    // A profile can be called `review`.
    const WITH_VALUE: [&str; 17] = [
        "-c",
        "--config",
        "-m",
        "--model",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-a",
        "--ask-for-approval",
        "-C",
        "--cd",
        "-i",
        "--image",
        "--add-dir",
        "--enable",
        "--disable",
    ];
    !args
        .windows(2)
        .any(|pair| OTHER.contains(&pair[1].as_str()) && !WITH_VALUE.contains(&pair[0].as_str()))
}

/// The terminal a program is in, when it is not in a pane of this herdr.
fn outside(
    all: &HashMap<u32, Process>,
    process: &Process,
    start: &Start,
    inside: &Inside,
) -> Option<String> {
    let above = process::above(all, process.pid);
    if inside.leaders.contains(&process.pid)
        || above.iter().any(|up| inside.leaders.contains(&up.pid))
    {
        return None;
    }
    if above.iter().any(|up| match inside.server {
        Some(server) => up.pid == server,
        None => up.name() == "herdr",
    }) {
        return None;
    }
    let window = window(&above);
    // A pane outlives the server it was made by when herdr hands over to a
    // new one, and then has no herdr above it. It still has the pane's
    // environment. So has a program opened from a pane, such as `code .`, and
    // what that one runs is in a window of its own. So does a tmux started
    // in a pane that has closed since, which herdr no longer shows.
    let pane = start
        .var(PANE_VAR)
        .filter(|_| start.var(SOCKET_VAR).as_ref() == Some(&inside.socket));
    if window.is_none() && pane.is_some_and(|pane| inside.panes.contains(&pane)) {
        return None;
    }
    Some(
        window
            .or_else(|| process.tty.clone())
            .unwrap_or_else(|| "the background".into()),
    )
}

/// How long a session gets to end once asked. Claude Code runs its hooks for
/// the end of a session before it goes.
const ENDS_WITHIN: Duration = Duration::from_secs(10);

/// What names a process for good. Its number alone doesn't: once it ends, the
/// next program can have it.
fn identity(process: &Process) -> String {
    format!("outside-{} {}", process.pid, process.started)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Now,
    /// It was gone before it could be asked.
    Before,
}

/// End a Claude Code session outside herdr and wait until it is gone. The
/// program is asked, as a shutdown asks it, so it puts its terminal back as it
/// was. That terminal stays open. Can take seconds: not for the thread that
/// draws.
///
/// Not for Codex. Its turns run in a server of their own, which goes on
/// without the program in the terminal and may have other sessions, and that
/// program leaves its terminal as it is when it is ended like this.
pub fn end(target: &AgentTarget) -> anyhow::Result<Ended> {
    end_within(target, ENDS_WITHIN)
}

fn end_within(target: &AgentTarget, patience: Duration) -> anyhow::Result<Ended> {
    let pid: u32 = target.pane_id.parse().context("it has no process")?;
    // Looked up again now: it may have ended since the office saw it.
    let all = process::all();
    anyhow::ensure!(!all.is_empty(), "the system didn't say what runs");
    match all.get(&pid) {
        Some(process) if identity(process) == target.terminal_id => {}
        _ => return Ok(Ended::Before),
    }
    // One suspended with Ctrl+Z can't be asked. It would have to go on first,
    // and Claude Code then reaches for a terminal the shell has by now, which
    // suspends it again. Its terminal was put back when it was suspended.
    let how = if process::suspended(pid) {
        libc::SIGKILL
    } else {
        libc::SIGTERM
    };
    match process::signal(pid, how) {
        Err(err) if err.raw_os_error() == Some(libc::ESRCH) => return Ok(Ended::Before),
        sent => sent?,
    }
    let deadline = Instant::now() + patience;
    while process::alive(pid) {
        anyhow::ensure!(
            Instant::now() < deadline,
            "it was asked to and is still running"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(Ended::Now)
}

/// Whether another running Claude Code has this session open, in herdr or out
/// of it: a second one that resumed it, or the same one started again. Yes
/// when the system doesn't say what runs, since what follows is throwing the
/// transcript away.
pub fn open_elsewhere(user: &Path, ended: &AgentTarget, session: &str) -> bool {
    let all = process::all();
    all.is_empty()
        || claude_dirs(user, &all)
            .iter()
            .flat_map(|dir| records(&dir.join("sessions")))
            .filter(|record| record.session == session)
            .filter_map(|record| Some((all.get(&record.pid)?, record)))
            .filter(|(process, _)| identity(process) != ended.terminal_id)
            .any(|(process, record)| {
                process::start(process.pid).is_none_or(|start| record.is_of(process, &start))
            })
}

/// The program whose window a terminal is in: `Ghostty`, `Visual Studio Code`.
fn window(above: &[&Process]) -> Option<String> {
    for process in above {
        if process.name().starts_with("sshd") {
            return Some("an ssh login".into());
        }
        // Another server than the office's, with panes of its own.
        if process.name() == "herdr" {
            return Some("another herdr session".into());
        }
        if let Some((app, _)) = process.program.split_once(".app/") {
            return app.rsplit('/').next().map(str::to_owned);
        }
    }
    // Where programs aren't kept in bundles, it is the nearest one that is
    // no shell. Above it is the desktop that started it.
    const NOT_WINDOWS: [&str; 16] = [
        "sh", "bash", "dash", "zsh", "fish", "ksh", "login", "su", "sudo", "tmux", "screen",
        "zellij", "node", "launchd", "systemd", "init",
    ];
    above
        .iter()
        .filter(|process| process.pid != 1)
        .map(|process| process.name())
        // `tmux: server`, `(sd-pam)`.
        .find(|name| {
            let word = name.split([':', ' ']).next().unwrap_or(name);
            !word.is_empty() && !NOT_WINDOWS.contains(&word) && !word.starts_with('(')
        })
        .map(str::to_owned)
}

fn agent(
    process: &Process,
    home: Home,
    status: Status,
    terminal: String,
    cwd: Option<String>,
    title: Option<String>,
    session: Option<String>,
) -> Agent {
    let kind = home.provider.label().to_owned();
    Agent {
        target: AgentTarget {
            pane_id: process.pid.to_string(),
            terminal_id: identity(process),
            agent: Some(kind.clone()),
            agent_session: session.map(|id| serde_json::json!({"kind": "id", "value": id})),
            machine: None,
        },
        workspace_id: String::new(),
        tab_id: None,
        agent: Some(kind),
        status,
        title: title.filter(|title| !title.is_empty()),
        cwd: cwd.filter(|cwd| !cwd.is_empty()),
        ssh: None,
        home: Some(home),
        home_is_sure: true,
        outside: Some(terminal),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u32, u32, &str)]) -> HashMap<u32, Process> {
        rows.iter()
            .map(|(pid, parent, program)| {
                (
                    *pid,
                    Process {
                        pid: *pid,
                        parent: *parent,
                        tty: Some(format!("ttys{pid:03}")),
                        started: String::new(),
                        program: (*program).to_owned(),
                    },
                )
            })
            .collect()
    }

    fn inside(leaders: &[u32]) -> Inside {
        Inside {
            socket: "/run/herdr.sock".into(),
            leaders: leaders.iter().copied().collect(),
            panes: ["w1:p1".to_owned()].into(),
            ids: HashSet::new(),
            server: Some(5),
        }
    }

    /// A program that says when it is up, reaped as its shell would do it.
    fn running(script: &str) -> AgentTarget {
        let (mut child, target) = started(script);
        std::thread::spawn(move || child.wait());
        target
    }

    fn started(script: &str) -> (std::process::Child, AgentTarget) {
        use std::io::BufRead;
        let mut child = std::process::Command::new("sh")
            .args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("starts");
        let mut said = String::new();
        std::io::BufReader::new(child.stdout.take().expect("piped"))
            .read_line(&mut said)
            .expect("says it is up");
        let pid = child.id();
        let home = Home::usual(Provider::Claude, Path::new("/home/me"));
        let all = process::all();
        let agent = agent(
            &all[&pid],
            home,
            Status::Idle,
            "Ghostty".into(),
            None,
            None,
            None,
        );
        (child, agent.target)
    }

    const LISTENS: &str = "echo up; while :; do sleep 0.1; done";
    const DEAF: &str = "trap '' TERM; echo up; while :; do sleep 0.1; done";

    #[test]
    fn a_session_outside_herdr_ends_and_is_gone_when_that_is_said() {
        let target = running(LISTENS);
        let pid = target.pane_id.parse().expect("a number");
        assert!(process::alive(pid));
        assert_eq!(end(&target).expect("ends"), Ended::Now);
        assert!(!process::alive(pid));
        // Ending what has ended is no trouble.
        assert_eq!(end(&target).expect("already gone"), Ended::Before);
    }

    #[test]
    fn a_session_whose_launcher_has_not_noticed_is_gone_all_the_same() {
        let (mut child, target) = started(LISTENS);
        assert_eq!(end(&target).expect("ends"), Ended::Now);
        // Its number is still taken, until this looks.
        assert!(process::signal(child.id(), 0).is_ok());
        child.wait().expect("ended");
    }

    #[test]
    fn a_transcript_another_running_session_has_open_is_known() {
        let user = std::env::temp_dir().join(format!("argus-open-{}", std::process::id()));
        let dir = user.join(".claude/sessions");
        std::fs::create_dir_all(&dir).expect("folder");
        let (first, second) = (running(LISTENS), running(LISTENS));
        let all = process::all();
        let write = |target: &AgentTarget, kind: &str| {
            let pid: u32 = target.pane_id.parse().expect("a number");
            let record = serde_json::json!({
                "pid": pid, "sessionId": "abc", "kind": kind, "procStart": all[&pid].started
            });
            std::fs::write(dir.join(format!("{pid}.json")), record.to_string()).expect("write");
        };
        write(&first, "interactive");
        // Its own record is no other session's.
        assert!(!open_elsewhere(&user, &first, "abc"));
        // One you don't type in writes to it as well.
        write(&second, "background");
        assert!(open_elsewhere(&user, &first, "abc"));
        assert!(!open_elsewhere(&user, &first, "another"));
        end(&second).expect("ends");
        assert!(!open_elsewhere(&user, &first, "abc"));
        end(&first).expect("clean up");
        std::fs::remove_dir_all(user).expect("clean up");
    }

    #[test]
    fn a_suspended_session_ends_without_being_asked() {
        let target = running(DEAF);
        let pid = target.pane_id.parse().expect("a number");
        assert!(!process::suspended(pid));
        process::signal(pid, libc::SIGSTOP).expect("suspends");
        while !process::suspended(pid) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(end(&target).expect("ends"), Ended::Now);
        assert!(!process::alive(pid));
    }

    #[test]
    fn a_session_that_does_not_end_is_not_said_to_have() {
        let target = running(DEAF);
        let pid = target.pane_id.parse().expect("a number");
        let failed = end_within(&target, Duration::from_millis(300)).expect_err("still there");
        assert_eq!(failed.to_string(), "it was asked to and is still running");
        assert!(process::alive(pid));
        process::signal(pid, libc::SIGKILL).expect("clean up");
    }

    #[test]
    fn another_program_with_the_same_number_is_left_alone() {
        let target = running(LISTENS);
        let pid = target.pane_id.parse().expect("a number");
        let earlier = AgentTarget {
            terminal_id: format!("outside-{pid} Thu Dec 3 10:13:36 2026"),
            ..target.clone()
        };
        assert_eq!(end(&earlier).expect("that one is gone"), Ended::Before);
        assert!(process::alive(pid));
        end(&target).expect("clean up");
        // Numbers that name a group of processes, or none, reach nothing.
        for bad in ["0", "-1", "", "w1:p1"] {
            let target = AgentTarget {
                pane_id: bad.into(),
                ..target.clone()
            };
            let _ = end(&target);
        }
        assert!(process::signal(0, 0).is_err());
        assert!(process::signal(u32::MAX, 0).is_err());
    }

    /// Started outside any pane, in a pane with a session, and in one that
    /// herdr shows no session in.
    fn plain() -> Start {
        Start::with(&["claude"], &[])
    }

    fn in_pane(pane: &str) -> Start {
        Start::with(
            &["claude"],
            &[(SOCKET_VAR, "/run/herdr.sock"), (PANE_VAR, pane)],
        )
    }

    #[test]
    fn a_session_says_which_terminal_it_is_in() {
        let all = table(&[
            (1, 0, "/sbin/launchd"),
            (10, 1, "/Applications/Ghostty.app/Contents/MacOS/ghostty"),
            (11, 10, "/usr/bin/login"),
            (12, 11, "-/bin/zsh"),
            (13, 12, "claude"),
            (
                20,
                1,
                "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
            ),
            (
                21,
                20,
                "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper.app/Contents/MacOS/Code Helper",
            ),
            (22, 21, "/bin/zsh"),
            (23, 22, "claude"),
            (30, 1, "/usr/sbin/sshd"),
            (31, 30, "-zsh"),
            (32, 31, "codex"),
            (40, 1, "tmux: server"),
            (41, 40, "zsh"),
            (42, 41, "claude"),
            (49, 1, "/usr/bin/gnome-shell"),
            (50, 49, "/usr/bin/kitty"),
            (51, 50, "bash"),
            (52, 51, "codex"),
            (60, 1, "/usr/local/bin/herdr"),
            (61, 60, "zsh"),
            (62, 61, "claude"),
        ]);
        let at = |pid: u32, start: Start| outside(&all, &all[&pid], &start, &inside(&[]));
        assert_eq!(at(13, plain()).as_deref(), Some("Ghostty"));
        assert_eq!(at(23, plain()).as_deref(), Some("Visual Studio Code"));
        // VS Code opened with `code .` in a pane has the pane's environment.
        assert_eq!(
            at(23, in_pane("w1:p1")).as_deref(),
            Some("Visual Studio Code")
        );
        assert_eq!(at(32, plain()).as_deref(), Some("an ssh login"));
        assert_eq!(at(52, plain()).as_deref(), Some("kitty"));
        assert_eq!(at(62, plain()).as_deref(), Some("another herdr session"));
        // Without a window to name, its terminal does.
        assert_eq!(at(42, plain()).as_deref(), Some("ttys042"));
        // tmux started in a pane is in herdr, until that pane is gone.
        assert_eq!(at(42, in_pane("w1:p1")), None);
        assert_eq!(at(42, in_pane("w1:p9")).as_deref(), Some("ttys042"));
    }

    #[test]
    fn a_session_in_a_pane_is_never_shown_twice() {
        let all = table(&[
            (1, 0, "launchd"),
            (5, 1, "/usr/local/bin/herdr"),
            (6, 5, "zsh"),
            (7, 6, "claude"),
            // Its server handed over to a new one and is gone.
            (16, 1, "zsh"),
            (17, 16, "claude"),
            (18, 17, "codex"),
        ]);
        assert_eq!(outside(&all, &all[&7], &plain(), &inside(&[])), None);
        assert_eq!(
            outside(&all, &all[&17], &in_pane("w1:p1"), &inside(&[])),
            None
        );
        assert_eq!(outside(&all, &all[&17], &plain(), &inside(&[17])), None);
        // What a session in a pane starts is that session's.
        assert_eq!(outside(&all, &all[&18], &plain(), &inside(&[17])), None);
        assert!(outside(&all, &all[&17], &plain(), &inside(&[])).is_some());
    }

    #[test]
    fn claudes_own_file_says_what_the_session_is_doing() {
        let read = |status: &str| {
            let text = format!(
                r#"{{"pid":7,"sessionId":"abc","cwd":"/w","kind":"interactive","name":"fix it","status":"{status}","new":[1]}}"#
            );
            serde_json::from_str::<Record>(&text)
                .expect("reads")
                .status()
        };
        assert_eq!(read("busy"), Status::Working);
        assert_eq!(read("waiting"), Status::Blocked);
        assert_eq!(read("idle"), Status::Idle);
        assert_eq!(read("something new"), Status::Unknown);
    }

    #[test]
    fn a_file_left_by_a_session_that_is_gone_is_no_session() {
        let user = std::env::temp_dir().join(format!("argus-outside-{}", std::process::id()));
        let dir = user.join(".claude/sessions");
        std::fs::create_dir_all(&dir).expect("folder");
        // This test's own number: alive, and not Claude.
        let me = std::process::id();
        std::fs::write(
            dir.join(format!("{me}.json")),
            format!(r#"{{"pid":{me},"sessionId":"abc","kind":"interactive"}}"#),
        )
        .expect("write");
        std::fs::write(
            dir.join("4000000.json"),
            r#"{"pid":4000000,"sessionId":"x"}"#,
        )
        .expect("write");
        std::fs::write(dir.join("5.json"), "{half").expect("write");
        let all = process::all();
        assert_eq!(records(&dir).len(), 2);
        assert_eq!(claudes(&user, &all, &inside(&[])).len(), 0);
        std::fs::remove_dir_all(user).expect("clean up");
    }

    #[test]
    fn a_record_is_of_the_process_that_started_when_it_says() {
        let record = |started: &str| -> Record {
            serde_json::from_value(serde_json::json!({
                "pid": 7, "sessionId": "abc", "procStart": started
            }))
            .expect("a record")
        };
        let process = |program: &str, started: &str| Process {
            pid: 7,
            started: started.into(),
            program: program.into(),
            ..Process::default()
        };
        let start = |line: &[&str]| Start::with(line, &[]);
        const AT: &str = "Thu Dec 3 10:13:36 2026";
        // The day is padded with a space, and the program has its version
        // for a name.
        let written = record("Thu Dec  3 10:13:36 2026");
        assert!(written.is_of(&process("/v/2.1.358", AT), &start(&["/v/2.1.358"])));
        let later = process("claude", "Thu Dec 3 11:00:00 2026");
        assert!(!written.is_of(&later, &start(&["claude"])));
        // A number, as other systems count it, can't be compared.
        let counted = record("8812345");
        assert!(counted.is_of(&process("claude", AT), &start(&["claude"])));
        assert!(!counted.is_of(&process("bash", AT), &start(&["bash", "/x/.claude/y.sh"])));
    }

    #[test]
    fn codex_commands_that_are_no_session_are_left_out() {
        let session =
            |line: &str| is_session(&line.split(' ').map(str::to_owned).collect::<Vec<_>>());
        assert!(session("codex"));
        assert!(session("codex --ask-for-approval never"));
        assert!(session("codex resume --last"));
        assert!(!session("codex exec -"));
        assert!(!session("codex -m gpt app-server"));
        assert!(!session("codex --version"));
        assert!(!session("codex cloud"));
        assert!(session("codex -p review"));
        assert!(!session("codex -p review exec -"));
    }
}
