//! Reads the JSONL journal that `record.sh` appends from herdr event hooks, so
//! agents are paid for work done while the office tab was shut.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

/// One stretch of working longer than this, with no event to end it, is most
/// likely a server that went away mid-work. Pay it no further.
const LONGEST_SPAN_SECS: i64 = 3 * 3600;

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
    agent_status: Option<String>,
    #[serde(default)]
    previous_pane_id: Option<String>,
    #[serde(default)]
    pane: Option<Box<Data>>,
}

enum Change {
    Working(bool),
    Gone,
    MovedTo(String),
}

fn parse(line: &str, socket: Option<&str>) -> Vec<(i64, String, Change)> {
    let Ok(line) = serde_json::from_str::<Line>(line) else {
        return Vec::new();
    };
    if let (Some(want), Some(recorded)) = (socket, line.s.as_deref())
        && !recorded.is_empty()
        && recorded != want
    {
        return Vec::new();
    }
    let at = line.t;
    let data = line.e.data;
    match line.e.event.as_str() {
        "pane_agent_status_changed" | "pane.agent_status_changed" => {
            match (data.pane_id, data.agent_status) {
                (Some(pane), Some(status)) => {
                    vec![(at, pane, Change::Working(status == "working"))]
                }
                _ => Vec::new(),
            }
        }
        "pane_closed" | "pane.closed" => data
            .pane_id
            .map(|pane| vec![(at, pane, Change::Gone)])
            .unwrap_or_default(),
        "pane_moved" | "pane.moved" => {
            let (Some(previous), Some(pane)) = (data.previous_pane_id, data.pane) else {
                return Vec::new();
            };
            let Some(pane_id) = pane.pane_id else {
                return Vec::new();
            };
            let mut out = vec![(at, previous, Change::MovedTo(pane_id.clone()))];
            if let Some(status) = pane.agent_status {
                out.push((at, pane_id, Change::Working(status == "working")));
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Seconds each pane spent working between `from` and `to` (unix seconds),
/// keyed by the pane's id at `to`.
pub fn working_seconds(
    text: &str,
    socket: Option<&str>,
    from: i64,
    to: i64,
) -> HashMap<String, f64> {
    let mut since: HashMap<String, i64> = HashMap::new();
    let mut paid: HashMap<String, f64> = HashMap::new();
    let pay = |paid: &mut HashMap<String, f64>, pane: &str, start: i64, end: i64| {
        let start = start.max(from).max(end - LONGEST_SPAN_SECS);
        let end = end.min(to);
        if end > start {
            *paid.entry(pane.to_string()).or_default() += (end - start) as f64;
        }
    };
    let mut changes: Vec<_> = text.lines().flat_map(|line| parse(line, socket)).collect();
    changes.sort_by_key(|(at, _, _)| *at);
    for (at, pane, change) in changes {
        if at > to {
            break;
        }
        let started = since.remove(&pane);
        if let Some(start) = started {
            pay(&mut paid, &pane, start, at);
        }
        match change {
            Change::Working(true) => {
                since.insert(pane, at);
            }
            Change::Working(false) | Change::Gone => {}
            Change::MovedTo(new_id) => {
                if let Some(earned) = paid.remove(&pane) {
                    *paid.entry(new_id.clone()).or_default() += earned;
                }
                if started.is_some() {
                    since.insert(new_id, at);
                }
            }
        }
    }
    for (pane, start) in since {
        pay(&mut paid, &pane, start, to);
    }
    paid
}

pub fn read(path: &Path) -> String {
    let mut text = std::fs::read_to_string(path.with_extension("jsonl.1")).unwrap_or_default();
    text.push_str(&std::fs::read_to_string(path).unwrap_or_default());
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(t: i64, pane: &str, status: &str) -> String {
        format!(
            r#"{{"t":{t},"s":"/a.sock","e":{{"event":"pane_agent_status_changed","data":{{"pane_id":"{pane}","agent_status":"{status}"}}}}}}"#
        )
    }

    #[test]
    fn pays_only_working_time_inside_the_window() {
        let text = [
            status(100, "w1:p1", "working"),
            status(160, "w1:p1", "idle"),
            status(170, "w1:p2", "working"),
            status(200, "w1:p1", "working"),
        ]
        .join("\n");
        let paid = working_seconds(&text, Some("/a.sock"), 130, 230);
        assert_eq!(paid["w1:p1"], 30.0 + 30.0);
        assert_eq!(paid["w1:p2"], 60.0);
    }

    #[test]
    fn ignores_other_sessions_and_follows_moves() {
        let other = status(100, "w1:p1", "working").replace("/a.sock", "/b.sock");
        let moved = r#"{"t":150,"s":"/a.sock","e":{"event":"pane_moved","data":{"previous_pane_id":"w1:p3","pane":{"pane_id":"w2:p1","agent_status":"working"}}}}"#;
        let text = [other, status(100, "w1:p3", "working"), moved.to_string()].join("\n");
        let paid = working_seconds(&text, Some("/a.sock"), 0, 200);
        assert!(!paid.contains_key("w1:p1"));
        assert_eq!(paid["w2:p1"], 100.0);
    }

    #[test]
    fn caps_a_span_nothing_ended() {
        let text = status(0, "w1:p1", "working");
        let paid = working_seconds(&text, None, 0, 10 * 3600);
        assert_eq!(paid["w1:p1"], LONGEST_SPAN_SECS as f64);
    }
}
