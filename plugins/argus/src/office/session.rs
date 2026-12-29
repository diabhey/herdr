//! A session as the office draws it: who sits at a desk, what they are doing,
//! which agents they have started, and where they stand with the server room.

use crate::sessions::evidence::Evidence;
use crate::sessions::team::Member;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Working,
    /// Waiting on you: a question or an approval.
    Blocked,
    Idle,
    /// Finished, with output you haven't read.
    Done,
}

/// Where a session stands at the server-room door.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Door {
    #[default]
    Outside,
    /// Waiting to be let in, with the command it wants to run and since when.
    Asking {
        command: String,
        since: i64,
    },
    Inside,
    Refused,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Occupant {
    pub pane_id: String,
    /// The name under the desk: where it works, and its tab when that has a name.
    pub name: String,
    /// The harness: claude, codex, cursor, …
    pub kind: String,
    pub status: Status,
    /// Seconds the status has held, when the office knows.
    pub held: Option<i64>,
    pub level: super::Level,
    /// The last thing it was asked.
    pub ask: Option<String>,
    /// The agents it has started that are still at work, oldest first.
    pub team: Vec<Member>,
    /// How many of its agents have finished.
    pub finished: usize,
    pub door: Door,
    pub evidence: Evidence,
    /// The terminal it is in, when that is not in herdr.
    pub outside: Option<String>,
}

impl Occupant {
    /// The line under the name: what the session is doing, in a few words.
    pub fn note(&self) -> String {
        if let Door::Asking { .. } = self.door {
            return "▤ wants the server room".into();
        }
        let agents = match self.team.len() {
            0 => String::new(),
            1 => " · 1 agent".into(),
            many => format!(" · {many} agents"),
        };
        let note = match self.status {
            Status::Working => format!("∿ working{agents}"),
            Status::Blocked => "◌ waiting on you".into(),
            Status::Done => match self.evidence.summary() {
                Some(evidence) => format!("✓ done · {evidence}"),
                None => "✓ done".into(),
            },
            Status::Idle => format!("─ idle{agents}"),
        };
        match &self.outside {
            Some(terminal) => format!("{note} · in {terminal}"),
            None => note,
        }
    }

    /// Needs you now: a question, or a knock at the server-room door.
    pub fn needs_you(&self) -> bool {
        self.status == Status::Blocked || matches!(self.door, Door::Asking { .. })
    }
}

#[cfg(test)]
pub fn occupant(pane: &str, status: Status) -> Occupant {
    Occupant {
        pane_id: pane.into(),
        name: pane.into(),
        kind: "claude".into(),
        status,
        held: Some(60),
        level: super::Level::Floor(0),
        ask: None,
        team: Vec::new(),
        finished: 0,
        door: Door::Outside,
        evidence: Evidence::default(),
        outside: None,
    }
}

#[cfg(test)]
pub fn member(id: &str, kind: &str, last: i64) -> Member {
    Member {
        id: id.into(),
        kind: kind.into(),
        about: format!("{kind} work"),
        model: Some("haiku".into()),
        started: last - 30,
        last,
        done: false,
        depth: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_says_what_matters_most() {
        let mut session = occupant("p1", Status::Working);
        assert_eq!(session.note(), "∿ working");
        session.team = vec![member("a", "Explore", 100), member("b", "Plan", 100)];
        assert_eq!(session.note(), "∿ working · 2 agents");
        session.status = Status::Done;
        session
            .evidence
            .checks
            .push(("cargo test".into(), Some(true)));
        assert_eq!(session.note(), "✓ done · cargo test ✓");
        assert!(!session.needs_you());
        // A knock at the door outranks everything: it is waiting on you.
        session.door = Door::Asking {
            command: "docker compose up".into(),
            since: 0,
        };
        assert_eq!(session.note(), "▤ wants the server room");
        assert!(session.needs_you());
        session.door = Door::Outside;
        session.status = Status::Idle;
        session.team.clear();
        session.outside = Some("Ghostty".into());
        assert_eq!(session.note(), "─ idle · in Ghostty");
    }
}
