//! Talks to the running herdr server through its CLI (`HERDR_BIN_PATH`), which
//! is the whole plugin API and hides the socket transport.

use super::model::Status;
use anyhow::{bail, Context};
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub target: AgentTarget,
    pub workspace_id: String,
    pub tab_id: Option<String>,
    pub agent: Option<String>,
    pub status: Status,
    pub title: Option<String>,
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

fn run(args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = Command::new(herdr_bin())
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

fn call(args: &[&str]) -> anyhow::Result<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_slice(&run(args)?)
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
}

pub fn agents() -> anyhow::Result<Vec<Agent>> {
    let value = call(&["agent", "list"])?;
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
            target: raw.target,
            status: raw
                .agent_status
                .as_deref()
                .map_or(Status::Unknown, Status::parse),
            title: raw
                .terminal_title_stripped
                .filter(|title| !title.is_empty()),
        })
        .collect())
}

fn id_labels(args: &[&str], list: &str, id: &str) -> anyhow::Result<HashMap<String, String>> {
    let value = call(args)?;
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

pub fn labels() -> anyhow::Result<Labels> {
    let workspaces = id_labels(&["workspace", "list"], "workspaces", "workspace_id")?;
    let mut tabs = HashMap::new();
    for workspace_id in workspaces.keys() {
        tabs.extend(id_labels(
            &["tab", "list", "--workspace", workspace_id],
            "tabs",
            "tab_id",
        )?);
    }
    Ok(Labels { workspaces, tabs })
}

pub fn focus(pane_id: &str) -> anyhow::Result<()> {
    call(&["agent", "focus", pane_id]).map(|_| ())
}

fn check_target(target: &AgentTarget) -> anyhow::Result<()> {
    let response = call(&["agent", "get", &target.pane_id])?;
    let current: AgentTarget = serde_json::from_value(response["result"]["agent"].clone())
        .context("unexpected agent get shape")?;
    anyhow::ensure!(&current == target, "the selected agent pane changed");
    Ok(())
}

pub fn pause(target: &AgentTarget) -> anyhow::Result<()> {
    check_target(target)?;
    call(&["agent", "send-keys", &target.pane_id, "ctrl+z"]).map(|_| ())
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
    let process_info = || call(&["pane", "process-info", "--pane", pane]);
    check_target(target)?;
    let response = process_info()?;
    let (shell, name) = foreground_shell(&response["result"]["process_info"])
        .context("the pane must be at its shell prompt to resume")?;
    let command = match name {
        // Use the shell's own job table. Interactive zsh can have stopped
        // helper processes that are invisible to jobs and cannot be fg'd.
        "bash" | "zsh" => r#"test -n "$(jobs -sp)" && test "$(jobs -p)" = "$(jobs -sp %+)" && fg"#,
        _ => {
            check_single_stopped_job(shell)?;
            "fg"
        }
    };
    // Discard any partial shell command before submitting fg. Both pane
    // commands are quiet on success, unlike the JSON-returning agent calls.
    run(&["pane", "send-keys", pane, "ctrl+c"])?;
    run(&["pane", "run", pane, command])?;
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
    call(&["pane", "close", &target.pane_id]).map(|_| ())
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
}
