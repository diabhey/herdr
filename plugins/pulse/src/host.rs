//! Talks to the running herdr server through its CLI (`HERDR_BIN_PATH`), which
//! is the whole plugin API and hides the socket transport.

use crate::model::Status;
use anyhow::{bail, Context};
use serde::Deserialize;
use std::collections::HashMap;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub pane_id: String,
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

fn call(args: &[&str]) -> anyhow::Result<serde_json::Value> {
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
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("herdr {} returned non-JSON output", args.join(" ")))?;
    if let Some(error) = value.get("error") {
        bail!("herdr {}: {error}", args.join(" "));
    }
    Ok(value)
}

#[derive(Deserialize)]
struct RawAgent {
    pane_id: String,
    workspace_id: String,
    #[serde(default)]
    tab_id: Option<String>,
    /// Set by `herdr agent rename`, e.g. `reviewer` for a codex agent.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    agent: Option<String>,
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
            pane_id: raw.pane_id,
            workspace_id: raw.workspace_id,
            tab_id: raw.tab_id,
            agent: raw
                .name
                .filter(|name| !name.is_empty())
                .or(raw.display_agent)
                .or(raw.agent),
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
