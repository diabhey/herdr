//! An agent as the office sees it: who sits at a desk and what they're doing.
//! Built from argus's own agent feed, local agents only.

use crate::board::host::{self, Labels};
use crate::board::model;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Working,
    Blocked,
    Idle,
    Done,
}

impl Status {
    pub fn at_desk(self) -> bool {
        matches!(self, Status::Working | Status::Blocked)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub pane_id: String,
    /// Tab label, then workspace label.
    pub name: String,
    /// The agent program: claude, codex, cursor, …
    pub kind: String,
    pub status: Status,
}

/// The office's staff, from argus's agent list and labels.
pub fn from_host(agents: &[host::Agent], labels: &Labels) -> Vec<Agent> {
    let own = std::env::var("HERDR_PANE_ID").ok();
    agents
        .iter()
        .filter(|agent| agent.target.machine.is_none())
        .filter(|agent| own.as_deref() != Some(agent.target.pane_id.as_str()))
        .map(|agent| {
            let name = agent
                .tab_id
                .as_ref()
                .and_then(|tab| labels.tabs.get(tab).cloned())
                .or_else(|| labels.workspaces.get(&agent.workspace_id).cloned())
                .unwrap_or_else(|| agent.target.pane_id.clone());
            Agent {
                pane_id: agent.target.pane_id.clone(),
                name,
                kind: agent
                    .target
                    .agent
                    .clone()
                    .or_else(|| agent.agent.clone())
                    .unwrap_or_else(|| "agent".into()),
                status: match agent.status {
                    model::Status::Working => Status::Working,
                    model::Status::Blocked => Status::Blocked,
                    model::Status::Done => Status::Done,
                    model::Status::Idle | model::Status::Unknown => Status::Idle,
                },
            }
        })
        .collect()
}
