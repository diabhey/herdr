//! Reads the JSONL journal that `record.sh` appends from herdr event hooks.

use crate::model::{Change, Status, Transition};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Line {
    t: i64,
    #[serde(default)]
    s: Option<String>,
    e: Envelope,
}

#[derive(Deserialize)]
struct Envelope {
    event: String,
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    #[serde(default)]
    pane_id: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    agent_status: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    display_agent: Option<String>,
    /// `pane.moved` only: the id before the move, and the pane after it.
    #[serde(default)]
    previous_pane_id: Option<String>,
    #[serde(default)]
    pane: Option<Box<Data>>,
}

impl Data {
    fn agent_name(&self) -> Option<String> {
        self.display_agent.clone().or_else(|| self.agent.clone())
    }
}

/// Which session's lines to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sessions {
    /// Only lines from this socket. Lines without a socket count as its own.
    Only(String),
    /// Every session, each kept apart by its socket.
    All,
}

/// Parse one journal line into zero, one or two transitions (a move ends the
/// old id and gives the new one its status). Other sessions, unrelated events
/// and malformed lines (a torn write, a hand edit) yield nothing.
pub fn parse_line(line: &str, sessions: &Sessions) -> Vec<Transition> {
    let Ok(line) = serde_json::from_str::<Line>(line) else {
        return Vec::new();
    };
    let recorded = line.s.unwrap_or_default();
    let session = match sessions {
        Sessions::Only(want) if recorded.is_empty() || *want == recorded => want.clone(),
        Sessions::Only(_) => return Vec::new(),
        Sessions::All => recorded,
    };
    let data = line.e.data;
    let transition = |pane_id: String, data: &Data, change| Transition {
        at: line.t,
        session: session.clone(),
        pane_id,
        workspace_id: data.workspace_id.clone(),
        agent: data.agent_name(),
        change,
    };
    match line.e.event.as_str() {
        "pane_agent_status_changed" | "pane.agent_status_changed" => {
            match (data.pane_id.clone(), data.agent_status.as_deref()) {
                (Some(pane_id), Some(status)) => {
                    vec![transition(
                        pane_id,
                        &data,
                        Change::Status(Status::parse(status)),
                    )]
                }
                _ => Vec::new(),
            }
        }
        "pane_closed" | "pane.closed" => match data.pane_id.clone() {
            Some(pane_id) => vec![transition(pane_id, &data, Change::Closed)],
            None => Vec::new(),
        },
        "pane_moved" | "pane.moved" => {
            let (Some(previous), Some(pane)) =
                (data.previous_pane_id.clone(), data.pane.as_deref())
            else {
                return Vec::new();
            };
            let Some(pane_id) = pane.pane_id.clone() else {
                return Vec::new();
            };
            let mut out = vec![transition(
                previous,
                &data,
                Change::MovedTo(pane_id.clone()),
            )];
            if let Some(status) = pane.agent_status.as_deref() {
                out.push(transition(
                    pane_id,
                    pane,
                    Change::Status(Status::parse(status)),
                ));
            }
            out
        }
        _ => Vec::new(),
    }
}

pub fn parse(text: &str, sessions: &Sessions) -> Vec<Transition> {
    text.lines()
        .flat_map(|line| parse_line(line, sessions))
        .collect()
}

pub struct Journal {
    files: [PathBuf; 2],
    sessions: Sessions,
}

impl Journal {
    pub fn new(path: PathBuf, sessions: Sessions) -> Self {
        let mut rotated = path.clone().into_os_string();
        rotated.push(".1");
        Self {
            files: [PathBuf::from(rotated), path],
            sessions,
        }
    }

    pub fn path(&self) -> &Path {
        &self.files[1]
    }

    /// Rotated file first, then the live one: journal order is time order.
    pub fn load(&self) -> Vec<Transition> {
        let mut out = Vec::new();
        for file in &self.files {
            if let Ok(text) = std::fs::read_to_string(file) {
                out.extend(parse(&text, &self.sessions));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{"t":100,"s":"/run/a.sock","e":{"event":"pane_agent_status_changed","data":{"type":"pane_agent_status_changed","pane_id":"w1:p2","workspace_id":"w1","agent_status":"blocked","agent":"claude"}}}"#;
    const CLOSED: &str = r#"{"t":120,"s":"/run/a.sock","e":{"event":"pane_closed","data":{"type":"pane_closed","pane_id":"w1:p2","workspace_id":"w1"}}}"#;
    const MOVED: &str = r#"{"t":130,"s":"/run/a.sock","e":{"event":"pane_moved","data":{"type":"pane_moved","previous_pane_id":"w1:p2","previous_workspace_id":"w1","previous_tab_id":"w1:t1","pane":{"pane_id":"w2:p1","terminal_id":"t","workspace_id":"w2","tab_id":"w2:t1","focused":false,"agent":"claude","agent_status":"working","revision":3}}}}"#;

    fn only(socket: &str) -> Sessions {
        Sessions::Only(socket.into())
    }

    #[test]
    fn reads_status_changes_and_closes() {
        let parsed = parse(&format!("{STATUS}\n{CLOSED}\n"), &only("/run/a.sock"));
        let changes: Vec<_> = parsed
            .iter()
            .map(|t| (t.at, t.pane_id.as_str(), t.change.clone()))
            .collect();
        assert_eq!(
            changes,
            [
                (100, "w1:p2", Change::Status(Status::Blocked)),
                (120, "w1:p2", Change::Closed),
            ]
        );
        assert_eq!(parsed[0].agent.as_deref(), Some("claude"));
    }

    #[test]
    fn a_move_ends_the_old_id_and_starts_the_new_one() {
        let parsed = parse(MOVED, &Sessions::All);
        let changes: Vec<_> = parsed
            .iter()
            .map(|t| {
                (
                    t.pane_id.as_str(),
                    t.workspace_id.as_deref(),
                    t.change.clone(),
                )
            })
            .collect();
        assert_eq!(
            changes,
            [
                ("w1:p2", None, Change::MovedTo("w2:p1".into())),
                ("w2:p1", Some("w2"), Change::Status(Status::Working)),
            ]
        );
    }

    #[test]
    fn keeps_sessions_apart() {
        let other = STATUS.replace("/run/a.sock", "/run/b.sock");
        let text = format!("{STATUS}\n{other}\n");
        assert_eq!(parse(&text, &only("/run/a.sock")).len(), 1);
        let sessions: Vec<_> = parse(&text, &Sessions::All)
            .into_iter()
            .map(|t| t.session)
            .collect();
        assert_eq!(sessions, ["/run/a.sock", "/run/b.sock"]);
    }

    #[test]
    fn a_line_without_a_socket_belongs_to_the_filtered_session() {
        let line = STATUS.replace(r#""s":"/run/a.sock","#, "");
        let parsed = parse(&line, &only("/run/z.sock"));
        assert_eq!(parsed[0].session, "/run/z.sock");
    }

    #[test]
    fn ignores_junk() {
        let text = format!("{STATUS}\n{{\"t\":1,\n\nnot json\n");
        assert_eq!(parse(&text, &Sessions::All).len(), 1);
    }

    #[test]
    fn prefers_the_display_agent_name() {
        let line = STATUS.replace(
            r#""agent":"claude""#,
            r#""agent":"pi","display_agent":"pi:opus""#,
        );
        let parsed = parse_line(&line, &Sessions::All);
        assert_eq!(parsed[0].agent.as_deref(), Some("pi:opus"));
    }
}
