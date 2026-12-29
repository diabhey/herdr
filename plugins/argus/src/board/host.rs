//! Talks to the running herdr server through its CLI (`HERDR_BIN_PATH`), which
//! is the whole plugin API and hides the socket transport. Saved SSH machines
//! are reached the same way, with `herdr --machine <id>` in front.

use super::model::Status;
use crate::accounts::Home;
use crate::process;
use crate::sessions::Provider;
use anyhow::{Context, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AgentTarget {
    pub pane_id: String,
    pub terminal_id: String,
    pub agent: Option<String>,
    /// Opaque provider session reference when the agent reports one.
    pub agent_session: Option<serde_json::Value>,
    /// Saved SSH machine the pane lives on; None for this herdr server.
    #[serde(skip)]
    pub machine: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub target: AgentTarget,
    pub workspace_id: String,
    pub tab_id: Option<String>,
    pub agent: Option<String>,
    pub status: Status,
    pub title: Option<String>,
    /// The pane's working directory, for finding its transcript.
    pub cwd: Option<String>,
    /// The host the session runs on, while the pane's foreground job is an
    /// SSH connection to it. The poller fills this in; `agent list` doesn't
    /// say.
    pub ssh: Option<String>,
    /// The folder with the sign-in it runs on. The poller fills this in too.
    pub home: Option<Home>,
    /// Whether that was read from the harness itself. When not, it is the one
    /// of whatever is in front, such as a script or the shell.
    pub home_is_sure: bool,
    /// The terminal it is in, for a session outside herdr. Its `pane_id` is
    /// then its process and names no pane.
    pub outside: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Labels {
    pub workspaces: HashMap<String, String>,
    pub tabs: HashMap<String, String>,
}

impl Labels {
    /// `herdr/2`: workspace label, then tab label when the workspace has tabs.
    pub fn place(&self, workspace_id: Option<&str>, tab_id: Option<&str>) -> String {
        let workspace = workspace_id
            .map(|id| {
                self.workspaces
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| id.to_string())
            })
            .unwrap_or_default();
        match tab_id.and_then(|id| self.tabs.get(id)) {
            Some(tab) => format!("{workspace}/{tab}"),
            None => workspace,
        }
    }
}

pub fn herdr_bin() -> String {
    std::env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".to_string())
}

/// A saved SSH machine from `herdr machine list`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    pub label: String,
    /// SSH target and remote session: together, which server this reaches.
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub enabled: bool,
}

/// Enabled saved machines. None configured is an empty list, not an error.
pub fn machines() -> anyhow::Result<Vec<Machine>> {
    let output = run(None, &["machine", "list", "--json"])?;
    let machines: Vec<Machine> =
        serde_json::from_slice(&output).context("unexpected machine list shape")?;
    Ok(distinct_enabled(machines))
}

/// Enabled machines, keeping the first profile for each server. Two profiles
/// for the same SSH target and session would list the same agents twice.
fn distinct_enabled(machines: Vec<Machine>) -> Vec<Machine> {
    let mut seen = std::collections::HashSet::new();
    machines
        .into_iter()
        .filter(|machine| machine.enabled)
        .filter(|machine| seen.insert((machine.target.clone(), machine.session.clone())))
        .collect()
}

fn run(machine: Option<&str>, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new(herdr_bin());
    if let Some(machine) = machine {
        command.args(["--machine", machine]);
    }
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running herdr {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "herdr {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

fn call(machine: Option<&str>, args: &[&str]) -> anyhow::Result<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_slice(&run(machine, args)?)
        .with_context(|| format!("herdr {} returned non-JSON output", args.join(" ")))?;
    if let Some(error) = value.get("error") {
        bail!("herdr {}: {error}", args.join(" "));
    }
    Ok(value)
}

#[derive(Deserialize)]
struct RawAgent {
    #[serde(flatten)]
    target: AgentTarget,
    workspace_id: String,
    #[serde(default)]
    tab_id: Option<String>,
    /// Set by `herdr agent rename`, e.g. `reviewer` for a codex agent.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_agent: Option<String>,
    #[serde(default)]
    agent_status: Option<String>,
    #[serde(default)]
    terminal_title_stripped: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

pub fn agents(machine: Option<&str>) -> anyhow::Result<Vec<Agent>> {
    let value = call(machine, &["agent", "list"])?;
    let raw: Vec<RawAgent> = serde_json::from_value(value["result"]["agents"].clone())
        .context("unexpected agent list shape")?;
    Ok(raw
        .into_iter()
        .map(|raw| Agent {
            workspace_id: raw.workspace_id,
            tab_id: raw.tab_id,
            agent: raw
                .name
                .filter(|name| !name.is_empty())
                .or(raw.display_agent)
                .or_else(|| raw.target.agent.clone()),
            target: AgentTarget {
                machine: machine.map(str::to_owned),
                ..raw.target
            },
            status: raw
                .agent_status
                .as_deref()
                .map_or(Status::Unknown, Status::parse),
            title: raw
                .terminal_title_stripped
                .filter(|title| !title.is_empty()),
            cwd: raw.cwd.filter(|cwd| !cwd.is_empty()),
            ssh: None,
            home: None,
            home_is_sure: false,
            outside: None,
        })
        .collect())
}

/// What a pane has in front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// The process that leads it.
    pub leader: u32,
    /// The host it is an SSH connection to, or None when it is anything else.
    /// An agent herdr sees in such a pane runs on that host: its folder, its
    /// transcript and what it spends are there, and the pane's own folder
    /// says nothing about it.
    pub ssh: Option<String>,
    /// Every process in it, with its command line.
    processes: Vec<(u32, Vec<String>)>,
}

impl Job {
    /// The sign-in folder the harness in front was started with. A script
    /// that picks the account and then runs the harness leads the job and
    /// has the shell's environment, so the harness itself is asked first.
    /// Says whether it was the harness that answered.
    pub fn home(&self, provider: Provider, user: &std::path::Path) -> Option<(Home, bool)> {
        let ask = |pid| process::start(pid)?.home(provider, user);
        self.candidates(provider)
            .into_iter()
            .find_map(ask)
            .map(|home| (home, true))
            // Started under another name, or paused with the shell in front.
            .or_else(|| ask(self.leader).map(|home| (home, false)))
    }

    /// Its processes that are the harness by name, the likeliest first.
    fn candidates(&self, provider: Provider) -> Vec<u32> {
        let mut found: Vec<(usize, bool, u32)> = self
            .processes
            .iter()
            .filter_map(|(pid, args)| {
                let rank = process::runs(args, provider.program())?;
                Some((rank, *pid != self.leader, *pid))
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, _, pid)| pid).collect()
    }
}

/// A pane's foreground job. An error when herdr doesn't say what it is,
/// which is not the same as a job that isn't ssh.
pub fn job(pane_id: &str) -> anyhow::Result<Job> {
    let value = call(None, &["pane", "process-info", "--pane", pane_id])?;
    let info = &value["result"]["process_info"];
    let leader = info["foreground_process_group_id"]
        .as_u64()
        .and_then(|leader| u32::try_from(leader).ok());
    leader
        .zip(ssh_link(info))
        .map(|(leader, ssh)| Job {
            leader,
            ssh,
            processes: processes(info),
        })
        .context("herdr did not say what the pane's foreground job is")
}

fn processes(info: &serde_json::Value) -> Vec<(u32, Vec<String>)> {
    info["foreground_processes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|process| {
            let pid = u32::try_from(process["pid"].as_u64()?).ok()?;
            let args = match process["argv"].as_array() {
                Some(argv) => argv
                    .iter()
                    .filter_map(|arg| arg.as_str())
                    .map(str::to_owned)
                    .collect(),
                None => vec![process["name"].as_str()?.to_owned()],
            };
            Some((pid, args))
        })
        .collect()
}

/// None when the answer doesn't name the job's leader. `Some(None)` when it
/// does and the leader isn't ssh.
fn ssh_link(info: &serde_json::Value) -> Option<Option<String>> {
    let group = info["foreground_process_group_id"].as_u64()?;
    // Only the job's leader counts. An agent on this machine runs ssh under
    // itself whenever it pushes to a git remote.
    let leader = info["foreground_processes"]
        .as_array()?
        .iter()
        .find(|process| process["pid"].as_u64() == Some(group))?;
    Some(ssh_of(leader))
}

/// The host, when the process is an ssh client.
fn ssh_of(leader: &serde_json::Value) -> Option<String> {
    let argv: Vec<&str> = leader["argv"]
        .as_array()
        .map(|argv| argv.iter().filter_map(|arg| arg.as_str()).collect())
        .unwrap_or_default();
    let program = argv
        .first()
        .copied()
        .or_else(|| leader["name"].as_str())?
        .rsplit('/')
        .next()?;
    let autossh = match program {
        "ssh" => false,
        "autossh" => true,
        _ => return None,
    };
    // An ssh whose destination can't be read is still an ssh.
    Some(
        ssh_destination(&argv, autossh)
            .and_then(ssh_hostname)
            .unwrap_or_else(|| "ssh".to_owned()),
    )
}

/// The destination in an ssh command line: the first argument that is
/// neither an option nor an option's value. What follows it is the command
/// to run there, and when that is ssh again, as in `ssh -t jump ssh studio`,
/// the session is on the host the last hop names.
fn ssh_destination<'a>(argv: &[&'a str], autossh: bool) -> Option<&'a str> {
    // From ssh(1). autossh passes these on and takes a port after -M itself,
    // where ssh's -M takes nothing.
    const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    let mut args = argv.iter().skip(1).copied();
    while let Some(arg) = args.next() {
        if arg == "--" {
            return args.next();
        }
        let Some(flags) = arg.strip_prefix('-').filter(|flags| !flags.is_empty()) else {
            let onward: Vec<&str> = args.collect();
            let hop = onward
                .first()
                .is_some_and(|program| program.rsplit('/').next() == Some("ssh"));
            return hop
                .then(|| ssh_destination(&onward, false))
                .flatten()
                .or(Some(arg));
        };
        // `-tt`, `-vp2222`, `-Cp 2222`: flags share a dash, and the first one
        // that takes a value takes the rest of the word or the next word.
        if let Some(at) = flags.find(|flag| WITH_VALUE.contains(flag) || (autossh && flag == 'M'))
            && at + 1 == flags.len()
        {
            args.next();
        }
    }
    None
}

/// The host in `host`, `user@host` or `ssh://user@host:port`. A saved
/// machine's target and a typed destination compare by this.
pub fn ssh_hostname(destination: &str) -> Option<String> {
    let uri = destination.strip_prefix("ssh://");
    let rest = uri.unwrap_or(destination).trim_end_matches('/');
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let host = match rest.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next()?,
        // Only a URI carries a port. Elsewhere a colon is an IPv6 address.
        None if uri.is_some() => rest.split(':').next()?,
        None => rest,
    };
    (!host.is_empty()).then(|| host.to_owned())
}

fn id_labels(
    machine: Option<&str>,
    args: &[&str],
    list: &str,
    id: &str,
) -> anyhow::Result<HashMap<String, String>> {
    let value = call(machine, args)?;
    let items = value["result"][list]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(items
        .iter()
        .filter_map(|item| {
            Some((
                item[id].as_str()?.to_string(),
                item["label"].as_str()?.to_string(),
            ))
        })
        .collect())
}

pub fn labels(machine: Option<&str>) -> anyhow::Result<Labels> {
    let workspaces = id_labels(
        machine,
        &["workspace", "list"],
        "workspaces",
        "workspace_id",
    )?;
    let mut tabs = HashMap::new();
    for workspace_id in workspaces.keys() {
        tabs.extend(id_labels(
            machine,
            &["tab", "list", "--workspace", workspace_id],
            "tabs",
            "tab_id",
        )?);
    }
    Ok(Labels { workspaces, tabs })
}

/// A pane as the launcher needs it: where it is and which folder it is in.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Pane {
    pub pane_id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub focused: bool,
}

pub fn panes() -> anyhow::Result<Vec<Pane>> {
    let value = call(None, &["pane", "list"])?;
    serde_json::from_value(value["result"]["panes"].clone()).context("unexpected pane list shape")
}

pub fn pane(pane_id: &str) -> anyhow::Result<Pane> {
    let value = call(None, &["pane", "get", pane_id])?;
    serde_json::from_value(value["result"]["pane"].clone()).context("unexpected pane get shape")
}

/// A new place for a session to run: a pane with a shell in `cwd`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub pane_id: String,
    pub tab_id: String,
    /// The terminal in the pane. Unlike a pane id, herdr never gives the
    /// same one out twice.
    pub terminal_id: Option<String>,
}

fn opened(value: &serde_json::Value) -> anyhow::Result<Opened> {
    let text = |path: [&str; 2]| {
        value["result"][path[0]][path[1]]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("herdr did not say which {} it made", path[0]))
    };
    Ok(Opened {
        pane_id: text(["root_pane", "pane_id"])?,
        tab_id: text(["tab", "tab_id"])?,
        terminal_id: value["result"]["root_pane"]["terminal_id"]
            .as_str()
            .map(str::to_owned),
    })
}

/// A new tab in the workspace that already works in `cwd`, or a new workspace
/// named after the folder when none does. Focus stays where it is.
pub fn open_in(cwd: &str, tab_label: Option<&str>) -> anyhow::Result<Opened> {
    let folder = cwd.trim_end_matches('/');
    let workspace = panes()?
        .into_iter()
        .find(|pane| pane.cwd.as_deref().map(|cwd| cwd.trim_end_matches('/')) == Some(folder))
        .map(|pane| pane.workspace_id);
    match workspace {
        Some(workspace) => {
            let mut args = vec![
                "tab",
                "create",
                "--workspace",
                &workspace,
                "--cwd",
                cwd,
                "--no-focus",
            ];
            if let Some(label) = tab_label {
                args.extend(["--label", label]);
            }
            opened(&call(None, &args)?)
        }
        None => {
            let label = std::path::Path::new(folder).file_name().map_or_else(
                || folder.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
            let made = opened(&call(
                None,
                &[
                    "workspace",
                    "create",
                    "--cwd",
                    cwd,
                    "--label",
                    &label,
                    "--no-focus",
                ],
            )?)?;
            if let Some(tab_label) = tab_label {
                // The workspace is named after the folder; the tab says what runs in it.
                let _ = run(None, &["tab", "rename", &made.tab_id, tab_label]);
            }
            Ok(made)
        }
    }
}

/// Type `command` into a pane's shell and submit it.
pub fn run_in(pane_id: &str, command: &str) -> anyhow::Result<()> {
    run(None, &["pane", "run", pane_id, command]).map(|_| ())
}

/// Go to a pane, or to its tab when the pane can't be focused by itself.
pub fn focus_pane(pane_id: &str, tab_id: &str) -> anyhow::Result<()> {
    match call(None, &["agent", "focus", pane_id]) {
        Ok(_) => Ok(()),
        Err(_) => focus_tab(tab_id),
    }
}

pub fn focus_tab(tab_id: &str) -> anyhow::Result<()> {
    call(None, &["tab", "focus", tab_id]).map(|_| ())
}

/// Label a pane for herdr's own sidebar rows: `$floor`, `$persona`.
pub fn tag(pane_id: &str, tokens: &[(&str, &str)]) {
    let mut args = vec!["pane", "report-metadata", pane_id, "--source", "argus"];
    let pairs: Vec<String> = tokens
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    for pair in &pairs {
        args.extend(["--token", pair]);
    }
    let _ = run(None, &args);
}

/// Whether `ssh` can take this as its destination: one word, and not an
/// option.
fn destination_ok(destination: &str) -> bool {
    !destination.is_empty()
        && !destination.starts_with('-')
        && !destination
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
}

/// Whether a word can be typed into a pane's shell. `pane run` types its
/// line, and a shell takes a control character as a key press whatever
/// quotes are around it: Ctrl-C drops the line and a return submits what
/// comes after. Another machine's herdr says what its terminals are called,
/// so only plain names are typed: letters, digits, `._:@-` and what `more`
/// adds. That also leaves out the backslash, which fish reads inside quotes.
fn typed_ok(word: &str, more: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:@-".contains(c) || more.contains(c))
}

/// What a destination may have besides: an address in brackets, or a URI.
const IN_A_DESTINATION: &str = "[]/%";

/// The line that opens a shell on `destination`, to run in a pane's shell.
pub fn ssh_line(destination: &str) -> anyhow::Result<String> {
    use crate::building::launch::sh_quote;
    anyhow::ensure!(
        typed_ok(destination, IN_A_DESTINATION),
        "Its SSH target has characters that can't be typed into a shell"
    );
    Ok(format!("ssh -- {}", sh_quote(destination)))
}

/// A new tab beside the office with `command` running in its shell, brought
/// to the screen. Outside herdr's panes it goes to the workspace in focus.
pub fn open_tab(label: &str, command: &str) -> anyhow::Result<Opened> {
    let workspace = std::env::var("HERDR_PANE_ID")
        .ok()
        .and_then(|id| pane(&id).ok())
        .map(|pane| pane.workspace_id);
    let home = dirs::home_dir().map(|home| home.to_string_lossy().into_owned());
    // One word with its value, so a label that starts with a dash stays a label.
    let label = format!("--label={label}");
    let mut args = vec!["tab", "create", &label, "--focus"];
    if let Some(workspace) = &workspace {
        args.extend(["--workspace", workspace]);
    }
    if let Some(home) = &home {
        args.extend(["--cwd", home]);
    }
    let made = opened(&call(None, &args)?)?;
    run_in(&made.pane_id, command)?;
    Ok(made)
}

impl Machine {
    /// Without a terminal: for a command whose output is read here.
    fn ssh(&self) -> anyhow::Result<Command> {
        anyhow::ensure!(
            self.enabled && destination_ok(&self.target),
            "Invalid or disabled SSH target"
        );
        let mut ssh = Command::new("ssh");
        ssh.args([
            "-oBatchMode=yes",
            "-oConnectTimeout=6",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=2",
            "-T",
            "--",
            &self.target,
        ]);
        Ok(ssh)
    }

    /// The line that attaches a pane's shell to one of this machine's
    /// terminals. The saved-machine JSON API checks identity, but cannot
    /// carry an interactive terminal, so ssh does. The pane is a terminal of
    /// its own, where ssh may ask for a password.
    fn attach_text(&self, terminal: &str) -> anyhow::Result<String> {
        use crate::building::launch::sh_quote;
        anyhow::ensure!(
            self.enabled && typed_ok(&self.target, IN_A_DESTINATION),
            "Invalid or disabled SSH target"
        );
        anyhow::ensure!(
            !self.session.is_empty() && !terminal.is_empty(),
            "Missing remote session or terminal"
        );
        // The terminal's id is the far side's word. It is typed here.
        anyhow::ensure!(
            typed_ok(&self.session, "") && typed_ok(terminal, ""),
            "Its session or terminal has a name that can't be typed into a shell"
        );
        let there = format!(
            "herdr --session {} terminal attach {}",
            sh_quote(&self.session),
            sh_quote(terminal)
        );
        Ok(format!(
            "ssh -t -oServerAliveInterval=10 -oServerAliveCountMax=2 -- {} {}",
            sh_quote(&self.target),
            sh_quote(&there)
        ))
    }

    /// `attach_text` for a session, once it is still the one that was picked.
    pub fn attach_line(&self, target: &AgentTarget) -> anyhow::Result<String> {
        anyhow::ensure!(
            target.machine.as_deref() == Some(&self.id),
            "Machine changed"
        );
        check_target(target)?;
        self.attach_text(&target.terminal_id)
    }
    pub fn docker_counts(&self) -> anyhow::Result<String> {
        let mut child = self
            .ssh()?
            .arg("docker ps -a --format '{{.State}}'")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while child.try_wait()?.is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Remote Docker check timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let result = child.wait_with_output()?;
        anyhow::ensure!(result.status.success(), "Docker unavailable");
        let states = std::str::from_utf8(&result.stdout)?;
        Ok(format!(
            "{}/{} up",
            states.lines().filter(|s| *s == "running").count(),
            states.lines().count()
        ))
    }
}

#[cfg(test)]
#[test]
fn a_question_is_read_off_the_end_of_a_screen_without_its_frame() {
    let screen = "\
some earlier output
╭──────────────────────────────╮
│ Bash command                 │
│                              │
│   docker compose up -d       │
│ Do you want to proceed?      │
│ ❯ 1. Yes                     │
│   2. No                      │
╰──────────────────────────────╯
";
    assert_eq!(
        question_lines(screen, 4),
        [
            "docker compose up -d",
            "Do you want to proceed?",
            "❯ 1. Yes",
            "2. No"
        ]
    );
    assert_eq!(question_lines(screen, 50).len(), 6);
    assert!(question_lines("\n  \n", 5).is_empty());
    // An answer that starts with a dash is still text, not an option.
    assert_eq!(as_text("-1 is fine"), " -1 is fine");
    assert_eq!(as_text("one each"), "one each");
}

#[cfg(test)]
#[test]
fn a_remote_terminal_opens_from_a_line_a_pane_can_run() {
    let mut machine = Machine {
        target: "you@devbox".into(),
        session: "work".into(),
        enabled: true,
        ..Default::default()
    };
    // The far side's command is one word to this side's shell.
    assert_eq!(
        machine.attach_text("term-2").expect("line"),
        concat!(
            "ssh -t -oServerAliveInterval=10 -oServerAliveCountMax=2 -- 'you@devbox' ",
            r"'herdr --session '\''work'\'' terminal attach '\''term-2'\'''"
        )
    );
    assert_eq!(ssh_line("you@devbox").expect("line"), "ssh -- 'you@devbox'");
    // The ids herdr gives out, and the addresses ssh takes, are typed as is.
    assert!(machine.attach_text("term_66280b13dcb721").is_ok());
    for fine in [
        "ssh://you@[fe80::1%en0]:2222/",
        "10.0.0.7",
        "you@dev-box.local",
    ] {
        assert!(ssh_line(fine).is_ok(), "{fine:?}");
    }
    // Nothing that ssh would read as an option, or the shell as more words.
    for bad in [
        "-oProxyCommand=x",
        "dev box",
        "",
        "dev\nbox",
        "dev';x",
        "dev\\",
    ] {
        machine.target = bad.into();
        assert!(machine.attach_text("term-2").is_err(), "{bad:?}");
        assert!(ssh_line(bad).is_err(), "{bad:?}");
    }
    machine.target = "devbox".into();
    assert!(machine.attach_text("").is_err());
    // A shell that is typed into takes Ctrl-C and a return as key presses,
    // quoted or not, so a terminal or session named with them is refused.
    for bad in [
        "t\u{3}touch x\r",
        "term\r",
        "term\u{1b}[201~",
        "term 2",
        "term'2",
        "term\\",
        "$(x)",
        "-t",
    ] {
        assert!(machine.attach_text(bad).is_err(), "terminal {bad:?}");
        machine.session = bad.into();
        assert!(machine.attach_text("term-2").is_err(), "session {bad:?}");
        machine.session = "work".into();
    }
    machine.enabled = false;
    assert!(machine.attach_text("term-2").is_err());
}
pub fn focus(target: &AgentTarget) -> anyhow::Result<()> {
    call(
        target.machine.as_deref(),
        &["agent", "focus", &target.pane_id],
    )
    .map(|_| ())
}

fn check_target(target: &AgentTarget) -> anyhow::Result<()> {
    let response = call(
        target.machine.as_deref(),
        &["agent", "get", &target.pane_id],
    )?;
    let mut current: AgentTarget = serde_json::from_value(response["result"]["agent"].clone())
        .context("unexpected agent get shape")?;
    current.machine.clone_from(&target.machine);
    anyhow::ensure!(&current == target, "the selected agent pane changed");
    Ok(())
}

/// Text as an argument herdr takes for text: a leading dash would be read as
/// an option, so it gets a space in front.
fn as_text(text: &str) -> String {
    if text.starts_with('-') {
        format!(" {text}")
    } else {
        text.to_owned()
    }
}

/// Type `text` into a session and submit it, as you would in its terminal.
pub fn say(target: &AgentTarget, text: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        target.machine.is_none(),
        "messages go to sessions on this machine"
    );
    check_target(target)?;
    let text = as_text(text);
    // herdr's own way in pastes the text and submits it as one piece. It
    // wants the agent's process in front. A pane herdr knows only by what was
    // reported to it takes the text typed, then Enter.
    match call(None, &["agent", "prompt", &target.pane_id, &text]) {
        Ok(_) => Ok(()),
        Err(error) if format!("{error:#}").contains("agent_not_ready") => {
            run(None, &["pane", "send-text", &target.pane_id, &text])?;
            run(None, &["pane", "send-keys", &target.pane_id, "enter"]).map(|_| ())
        }
        Err(error) => Err(error),
    }
}

/// Press a key in a session's terminal: an option of the question it shows.
pub fn press(target: &AgentTarget, key: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        target.machine.is_none(),
        "messages go to sessions on this machine"
    );
    check_target(target)?;
    run(None, &["pane", "send-keys", &target.pane_id, key]).map(|_| ())
}

/// The bottom of a session's screen as text: the question it is showing.
pub fn screen(target: &AgentTarget) -> anyhow::Result<String> {
    let text = run(
        None,
        &[
            "agent",
            "read",
            &target.pane_id,
            "--source",
            "detection",
            "--format",
            "text",
        ],
    )?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// A character of the frame a harness draws around a question.
pub fn frame(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '│' | '┃'
                | '║'
                | '╭'
                | '╮'
                | '╰'
                | '╯'
                | '┌'
                | '┐'
                | '└'
                | '┘'
                | '─'
                | '━'
                | '═'
        )
}

/// What a screen is asking: its last lines without the frame around them.
pub fn question_lines(screen: &str, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = screen
        .lines()
        .map(|line| line.trim_matches(frame).to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    let from = lines.len().saturating_sub(most);
    lines.split_off(from)
}

pub fn pause(target: &AgentTarget) -> anyhow::Result<()> {
    check_target(target)?;
    call(
        target.machine.as_deref(),
        &["agent", "send-keys", &target.pane_id, "ctrl+z"],
    )
    .map(|_| ())
}

fn foreground_shell(info: &serde_json::Value) -> Option<(u64, &str)> {
    let shell = info["shell_pid"].as_u64()?;
    if info["foreground_process_group_id"].as_u64() != Some(shell) {
        return None;
    }
    // shell_pid can also be the PID of a directly launched application.
    let leader = info["foreground_processes"]
        .as_array()?
        .iter()
        .find(|process| process["pid"].as_u64() == Some(shell))?;
    let name = leader["name"]
        .as_str()?
        .rsplit('/')
        .next()?
        .trim_start_matches('-');
    matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "fish" | "ksh" | "mksh" | "csh" | "tcsh"
    )
    .then_some((shell, name))
}

/// A bare fg is unambiguous only when the shell has one job-control group.
/// ps -a lists processes with a terminal on both Linux and macOS.
fn has_one_stopped_job(processes: &str, shell: u64) -> bool {
    let mut job: Option<u64> = None;
    for line in processes.lines() {
        let mut fields = line.split_whitespace();
        if fields.next().and_then(|pid| pid.parse().ok()) != Some(shell) {
            continue;
        }
        let Some(group) = fields.next().and_then(|pid| pid.parse().ok()) else {
            return false;
        };
        if group == shell {
            continue;
        }
        if !fields.next().is_some_and(|state| state.starts_with('T'))
            || job.is_some_and(|previous| previous != group)
        {
            return false;
        }
        job = Some(group);
    }
    job.is_some()
}

fn check_single_stopped_job(shell: u64) -> anyhow::Result<()> {
    let output = Command::new("ps")
        .args(["-a", "-o", "ppid=,pgid=,stat="])
        .output()
        .context("reading shell jobs")?;
    anyhow::ensure!(output.status.success(), "could not read shell jobs");
    anyhow::ensure!(
        has_one_stopped_job(&String::from_utf8_lossy(&output.stdout), shell),
        "could not identify a single stopped job in this pane"
    );
    Ok(())
}

pub fn resume(target: &AgentTarget) -> anyhow::Result<()> {
    let pane = &target.pane_id;
    let machine = target.machine.as_deref();
    let process_info = || call(machine, &["pane", "process-info", "--pane", pane]);
    check_target(target)?;
    let response = process_info()?;
    let (shell, name) = foreground_shell(&response["result"]["process_info"])
        .context("the pane must be at its shell prompt to resume")?;
    let command = match name {
        // Use the shell's own job table. Interactive zsh can have stopped
        // helper processes that are invisible to jobs and cannot be fg'd.
        "bash" | "zsh" => r#"test -n "$(jobs -sp)" && test "$(jobs -p)" = "$(jobs -sp %+)" && fg"#,
        // The job check reads local processes, so it can't vouch for a
        // shell on another machine.
        _ if machine.is_some() => {
            bail!("resume on another machine needs bash or zsh in the pane")
        }
        _ => {
            check_single_stopped_job(shell)?;
            "fg"
        }
    };
    // Discard any partial shell command before submitting fg. Both pane
    // commands are quiet on success, unlike the JSON-returning agent calls.
    run(machine, &["pane", "send-keys", pane, "ctrl+c"])?;
    run(machine, &["pane", "run", pane, command])?;
    // pane.run acknowledges input delivery. Only the shell can confirm fg
    // succeeded by giving the terminal back to the job.
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(40));
        if process_info()?["result"]["process_info"]["foreground_process_group_id"]
            .as_u64()
            .is_some_and(|group| group != shell)
        {
            return Ok(());
        }
    }
    bail!("could not resume a single stopped job in this pane")
}

pub fn delete(target: &AgentTarget) -> anyhow::Result<()> {
    check_target(target)?;
    call(
        target.machine.as_deref(),
        &["pane", "close", &target.pane_id],
    )
    .map(|_| ())
}

/// The API socket of the server the herdr CLI talks to: `HERDR_SOCKET_PATH`
/// inside herdr, otherwise whatever `herdr status server` reports. Journal
/// lines carry the same path, so this names the current session.
pub fn server_socket() -> Option<String> {
    if let Some(socket) = std::env::var("HERDR_SOCKET_PATH")
        .ok()
        .filter(|socket| !socket.is_empty())
    {
        return Some(socket);
    }
    let output = Command::new(herdr_bin())
        .args(["status", "server"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    socket_from_status(&String::from_utf8_lossy(&output.stdout))
}

fn socket_from_status(status: &str) -> Option<String> {
    status
        .lines()
        .find_map(|line| line.trim().strip_prefix("socket:"))
        .map(|socket| socket.trim().to_string())
        .filter(|socket| !socket.is_empty())
}

/// Short name for a session socket: `work` for `.../sessions/work/herdr.sock`,
/// `default` for the default socket, the full path for anything else.
pub fn session_label(socket: &str) -> String {
    let path = std::path::Path::new(socket);
    if socket.is_empty() {
        return "unknown".into();
    }
    if path.file_name().and_then(|name| name.to_str()) != Some("herdr.sock") {
        return socket.into();
    }
    let parent = path.parent();
    let grandparent = parent.and_then(|dir| dir.parent());
    match (
        parent
            .and_then(|dir| dir.file_name())
            .and_then(|name| name.to_str()),
        grandparent
            .and_then(|dir| dir.file_name())
            .and_then(|name| name.to_str()),
    ) {
        (Some(name), Some("sessions")) => name.into(),
        _ => "default".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_harness_is_asked_for_its_account_before_the_script_that_ran_it() {
        let job = |leader, info: serde_json::Value| Job {
            leader,
            ssh: None,
            processes: processes(&serde_json::json!({ "foreground_processes": info })),
        };
        let wrapped = job(
            10,
            serde_json::json!([
                {"pid": 30, "name": "node", "argv": ["node", "/srv/claude/server.js"]},
                {"pid": 12, "name": "2.1.0", "argv": ["claude", "--resume"]},
                {"pid": 10, "name": "bash", "argv": ["/bin/bash", "/home/me/bin/claude"]},
            ]),
        );
        assert_eq!(wrapped.candidates(Provider::Claude), [12, 10]);
        // A session that runs another one is still itself.
        let nested = job(
            20,
            serde_json::json!([
                {"pid": 11, "name": "claude", "argv": ["claude", "-p", "x"]},
                {"pid": 20, "name": "claude", "argv": ["claude"]},
            ]),
        );
        assert_eq!(nested.candidates(Provider::Claude), [20, 11]);
        let renamed = job(7, serde_json::json!([{"pid": 7, "name": "my-agent"}]));
        assert!(renamed.candidates(Provider::Codex).is_empty());
    }

    #[test]
    fn resume_requires_a_single_stopped_job_under_the_pane_shell() {
        let stopped = "10 21 T\n10 21 T+\n10 10 S\n98 99 R\n";
        assert!(has_one_stopped_job(stopped, 10));
        assert!(!has_one_stopped_job(stopped, 11));
        assert!(!has_one_stopped_job(&format!("{stopped}10 22 T"), 10));
        assert!(!has_one_stopped_job(&format!("{stopped}10 22 S"), 10));
        assert!(!has_one_stopped_job("10 21 R", 10));
    }

    #[test]
    fn resume_requires_a_foreground_job_control_shell() {
        let mut info = serde_json::json!({
            "shell_pid": 10, "foreground_process_group_id": 10,
            "foreground_processes": [{"pid": 10, "name": "-zsh"}]
        });
        assert_eq!(foreground_shell(&info), Some((10, "zsh")));
        info["foreground_process_group_id"] = 20.into();
        assert_eq!(foreground_shell(&info), None);
        info["foreground_process_group_id"] = 10.into();
        info["foreground_processes"][0]["name"] = "codex".into();
        assert_eq!(foreground_shell(&info), None);
        assert_eq!(foreground_shell(&serde_json::Value::Null), None);
    }

    #[test]
    fn machine_list_parses_and_keeps_only_enabled_machines() {
        let json = r#"[
            {"id": "m1", "label": "laptop", "target": "laptop", "session": "default", "enabled": true, "selected": false},
            {"id": "m2", "label": "old", "target": "old", "session": "default", "enabled": false, "selected": false}
        ]"#;
        let machines: Vec<Machine> = serde_json::from_str(json).expect("parses");
        let enabled = distinct_enabled(machines);
        assert_eq!(enabled.len(), 1);
        assert_eq!(enabled[0].label, "laptop");
    }

    #[test]
    fn duplicate_profiles_for_one_server_count_once() {
        let json = r#"[
            {"id": "a", "label": "hq", "target": "hq", "session": "default", "enabled": true},
            {"id": "b", "label": "hq", "target": "hq", "session": "default", "enabled": true},
            {"id": "c", "label": "hq/work", "target": "hq", "session": "work", "enabled": true}
        ]"#;
        let machines: Vec<Machine> = serde_json::from_str(json).expect("parses");
        let ids: Vec<_> = distinct_enabled(machines)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["a", "c"]);
    }

    #[test]
    fn reads_the_socket_from_server_status() {
        let status = "status: running\nversion: 0.9.5\nsocket: /home/u/.config/herdr/herdr.sock\n";
        assert_eq!(
            socket_from_status(status).as_deref(),
            Some("/home/u/.config/herdr/herdr.sock")
        );
        assert_eq!(socket_from_status("status: stopped\n"), None);
    }

    #[test]
    fn labels_sessions_by_directory() {
        assert_eq!(session_label("/h/.config/herdr/herdr.sock"), "default");
        assert_eq!(
            session_label("/h/.config/herdr/sessions/work/herdr.sock"),
            "work"
        );
        assert_eq!(session_label("/tmp/custom.sock"), "/tmp/custom.sock");
    }

    /// What `pane process-info` says about a pane's foreground job.
    fn job(group: u64, processes: &[(u64, &[&str])]) -> serde_json::Value {
        let processes: Vec<_> = processes
            .iter()
            .map(|(pid, argv)| serde_json::json!({"pid": pid, "argv": argv, "name": argv[0]}))
            .collect();
        serde_json::json!({
            "shell_pid": 1,
            "foreground_process_group_id": group,
            "foreground_processes": processes,
        })
    }

    #[test]
    fn a_pane_whose_job_is_ssh_names_the_host() {
        let host = |argv: &[&str]| ssh_link(&job(7, &[(7, argv)])).flatten();
        assert_eq!(host(&["ssh", "studio"]).as_deref(), Some("studio"));
        assert_eq!(
            host(&["/usr/bin/ssh", "you@studio"]).as_deref(),
            Some("studio")
        );
        // Options and their values come before the destination, the command
        // to run there after it.
        assert_eq!(
            host(&["ssh", "-p", "2222", "-i", "/keys/id", "you@studio"]).as_deref(),
            Some("studio")
        );
        assert_eq!(
            host(&[
                "ssh",
                "-tt",
                "-vp2222",
                "-oBatchMode=yes",
                "studio",
                "tmux",
                "attach"
            ])
            .as_deref(),
            Some("studio")
        );
        assert_eq!(
            host(&["ssh", "-J", "jump", "-Cp", "2222", "studio"]).as_deref(),
            Some("studio")
        );
        assert_eq!(host(&["ssh", "--", "studio"]).as_deref(), Some("studio"));
        assert_eq!(
            host(&["ssh", "ssh://you@studio:2222"]).as_deref(),
            Some("studio")
        );
        // Through a jump host the session is on the host the last hop names.
        assert_eq!(
            host(&["ssh", "-t", "jump", "ssh", "-p", "2222", "you@studio"]).as_deref(),
            Some("studio")
        );
        assert_eq!(host(&["ssh", "jump", "ssh"]).as_deref(), Some("jump"));
        assert_eq!(
            host(&["ssh", "studio", "ls", "ssh"]).as_deref(),
            Some("studio")
        );
        // -M is a switch for ssh and takes a port for autossh.
        assert_eq!(host(&["ssh", "-M", "studio"]).as_deref(), Some("studio"));
        assert_eq!(
            host(&["autossh", "-M", "0", "-t", "studio"]).as_deref(),
            Some("studio")
        );
        // An ssh whose destination can't be read is still an ssh.
        assert_eq!(host(&["ssh", "-p"]).as_deref(), Some("ssh"));
        let unnamed = serde_json::json!({
            "foreground_process_group_id": 7,
            "foreground_processes": [{"pid": 7, "name": "ssh"}],
        });
        assert_eq!(ssh_link(&unnamed), Some(Some("ssh".to_owned())));
    }

    #[test]
    fn only_the_leader_of_the_job_makes_a_pane_an_ssh_connection() {
        // A session on this machine pushing to a git remote: ssh runs under it.
        let pushing = job(
            7,
            &[
                (7, &["claude"]),
                (9, &["ssh", "git@forge", "git-receive-pack"]),
            ],
        );
        assert_eq!(ssh_link(&pushing), Some(None));
        assert_eq!(ssh_link(&job(7, &[(7, &["-zsh"])])), Some(None));
        assert_eq!(
            ssh_link(&job(7, &[(7, &["sshfs", "studio:", "/mnt"])])),
            Some(None)
        );
    }

    #[test]
    fn a_job_herdr_does_not_name_the_leader_of_is_not_a_job_that_is_not_ssh() {
        // The leader isn't among the processes listed, or herdr said nothing.
        // Neither says the pane isn't an ssh connection.
        assert_eq!(ssh_link(&job(7, &[(9, &["ssh", "studio"])])), None);
        assert_eq!(ssh_link(&job(7, &[])), None);
        assert_eq!(ssh_link(&serde_json::json!({})), None);
        assert_eq!(
            ssh_link(&serde_json::json!({"foreground_process_group_id": null})),
            None
        );
    }

    #[test]
    fn a_hostname_drops_the_user_the_port_and_the_scheme() {
        let host = |destination| ssh_hostname(destination);
        assert_eq!(host("studio").as_deref(), Some("studio"));
        assert_eq!(host("you@studio").as_deref(), Some("studio"));
        assert_eq!(host("ssh://studio/").as_deref(), Some("studio"));
        assert_eq!(host("ssh://you@[fe80::1]:2222").as_deref(), Some("fe80::1"));
        // Without a scheme a colon belongs to an IPv6 address.
        assert_eq!(host("fe80::1").as_deref(), Some("fe80::1"));
        assert_eq!(host("you@"), None);
        assert_eq!(host(""), None);
    }
}
