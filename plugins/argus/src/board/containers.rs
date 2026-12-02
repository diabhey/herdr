//! Containers as board lanes. One `docker container ls` per poll, plus one
//! `docker container inspect` for start and finish times, only for containers
//! whose state changed since the last poll.

use super::model::Status;
use crate::docker::{json_lines, Engine};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

/// Exit codes that `docker stop` (SIGTERM, then SIGKILL) and Ctrl+C produce.
/// They mean someone stopped the container, not that it failed.
const STOP_CODES: [i64; 3] = [130, 137, 143];

/// A failed exit asks for attention this long. After that it is history.
pub const FAILURE_FRESH: i64 = 3600;

/// Label argus puts on its network-map probe containers.
const PROBE_LABELS: [&str; 2] = ["argus.netmap.probe", "lazydocker.netmap.probe"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Times {
    pub started: Option<i64>,
    pub finished: Option<i64>,
    pub exit_code: i64,
    pub oom: bool,
    pub restarts: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    /// Full id, as `docker container ls --no-trunc` prints it.
    pub id: String,
    pub name: String,
    pub image: String,
    pub project: String,
    pub service: String,
    /// Docker's state: running, exited, paused, restarting, created, dead, removing.
    pub state: String,
    /// Docker's human status, e.g. `Up 2 hours (healthy)`.
    pub summary: String,
    pub times: Times,
}

impl Container {
    /// Board status and the short label the lane shows for it.
    pub fn status(&self, now: i64) -> (Status, String) {
        let fresh = self
            .times
            .finished
            .is_some_and(|at| now - at < FAILURE_FRESH);
        let failed = |label: String| {
            let status = if fresh { Status::Blocked } else { Status::Idle };
            (status, label)
        };
        match self.state.as_str() {
            "running" if self.summary.contains("(unhealthy)") => {
                (Status::Blocked, "unhealthy".into())
            }
            "running" if self.summary.contains("(health: starting)") => {
                (Status::Working, "starting".into())
            }
            "running" => (Status::Working, "up".into()),
            "restarting" => (Status::Blocked, "restarting".into()),
            "dead" => (Status::Blocked, "dead".into()),
            "paused" => (Status::Idle, "paused".into()),
            "exited" if self.times.oom => failed("oom killed".into()),
            "exited" if self.times.exit_code == 0 => (Status::Idle, "exited".into()),
            "exited" if STOP_CODES.contains(&self.times.exit_code) => {
                (Status::Idle, "stopped".into())
            }
            "exited" => failed(format!("exited {}", self.times.exit_code)),
            other => (Status::Idle, other.to_string()),
        }
    }

    /// When the current state began, as far as docker knows.
    pub fn since(&self) -> Option<i64> {
        match self.state.as_str() {
            "running" | "restarting" => self.times.started,
            // Docker does not record when a container was paused.
            "exited" | "dead" => self.times.finished,
            _ => None,
        }
    }

    /// Whether the container is up in some form: anything `docker stop` applies to.
    pub fn is_up(&self) -> bool {
        matches!(self.state.as_str(), "running" | "paused" | "restarting")
    }

    /// `shop/api`: Compose project and service, or nothing for a plain container.
    pub fn place(&self) -> String {
        match (self.project.is_empty(), self.service.is_empty()) {
            (false, false) => format!("{}/{}", self.project, self.service),
            (false, true) => self.project.clone(),
            _ => String::new(),
        }
    }
}

/// What the board can do to a container. Each verb sits on the same key as
/// its agent counterpart: `p` pauses, `r` brings it back, `d` takes it down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Pause,
    Unpause,
    Start,
    Restart,
    Stop,
    Remove,
}

impl Verb {
    /// The verbs that apply in the container's current state, with their keys.
    pub fn available(container: &Container) -> Vec<(char, Verb)> {
        match container.state.as_str() {
            "running" => vec![('p', Verb::Pause), ('r', Verb::Restart), ('d', Verb::Stop)],
            "paused" => vec![('r', Verb::Unpause), ('d', Verb::Stop)],
            "restarting" => vec![('r', Verb::Restart), ('d', Verb::Stop)],
            "removing" => Vec::new(),
            _ => vec![('r', Verb::Start), ('d', Verb::Remove)],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Verb::Pause => "Pause",
            Verb::Unpause => "Unpause",
            Verb::Start => "Start",
            Verb::Restart => "Restart",
            Verb::Stop => "Stop",
            Verb::Remove => "Remove",
        }
    }

    /// Past tense for the notice once docker is done.
    pub fn done(self) -> &'static str {
        match self {
            Verb::Pause => "Paused",
            Verb::Unpause => "Unpaused",
            Verb::Start => "Started",
            Verb::Restart => "Restarted",
            Verb::Stop => "Stopped",
            Verb::Remove => "Removed",
        }
    }

    /// Stopping and removing lose work in the container, so they ask first.
    pub fn destructive(self) -> bool {
        matches!(self, Verb::Stop | Verb::Remove)
    }

    pub fn args(self, id: &str) -> Vec<String> {
        let command = match self {
            Verb::Pause => "pause",
            Verb::Unpause => "unpause",
            Verb::Start => "start",
            Verb::Restart => "restart",
            Verb::Stop => "stop",
            Verb::Remove => "rm",
        };
        vec!["container".into(), command.into(), id.into()]
    }
}

/// Run a verb against the current docker context. Blocks; call it off the UI thread.
pub fn perform(verb: Verb, id: &str) -> Result<()> {
    Engine::new().perform(&verb.args(id)).map(|_| ())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    #[serde(rename = "ID")]
    id: String,
    #[serde(default)]
    names: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    labels: String,
}

fn label<'a>(labels: &'a str, name: &str) -> &'a str {
    labels
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
        .unwrap_or_default()
}

/// Parse `docker container ls --format json` output, skipping argus's own probes.
pub fn parse_list(output: &str) -> Result<Vec<Container>> {
    let listed: Vec<Listed> = json_lines(output)?;
    Ok(listed
        .into_iter()
        .filter(|raw| {
            !PROBE_LABELS
                .iter()
                .any(|probe| label(&raw.labels, probe) == "true")
        })
        .map(|raw| Container {
            project: label(&raw.labels, "com.docker.compose.project").to_string(),
            service: label(&raw.labels, "com.docker.compose.service").to_string(),
            id: raw.id,
            name: raw.names,
            image: raw.image,
            state: raw.state,
            summary: raw.status,
            times: Times::default(),
        })
        .collect())
}

/// The `--format` template for inspect: one tab-separated line per container.
const INSPECT_FORMAT: &str = "{{.Id}}\t{{.State.StartedAt}}\t{{.State.FinishedAt}}\t{{.State.ExitCode}}\t{{.State.OOMKilled}}\t{{.RestartCount}}";

/// Parse inspect output written with [`INSPECT_FORMAT`].
pub fn parse_inspect(output: &str) -> HashMap<String, Times> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let id = fields.next()?.trim();
            let started = timestamp(fields.next()?);
            let finished = timestamp(fields.next()?);
            let exit_code = fields.next()?.trim().parse().unwrap_or(0);
            let oom = fields.next()?.trim() == "true";
            let restarts = fields.next().and_then(|f| f.trim().parse().ok());
            (!id.is_empty()).then(|| {
                (
                    id.to_string(),
                    Times {
                        started,
                        finished,
                        exit_code,
                        oom,
                        restarts: restarts.unwrap_or(0),
                    },
                )
            })
        })
        .collect()
}

/// Seconds since the epoch for an RFC 3339 time such as docker prints:
/// `2026-12-02T10:37:34.123456789Z`. Docker's zero time (year 1) is `None`.
pub fn timestamp(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let (date, time) = raw.split_once('T')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if year <= 1 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Split the clock from the zone: `Z`, `+01:00` or `-05:00`.
    let zone_at = time.find(['Z', '+', '-'])?;
    let (clock, zone) = time.split_at(zone_at);
    let clock = clock.split('.').next()?;
    let mut clock = clock.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    let offset = match zone {
        "Z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (hours, minutes) = zone[1..].split_once(':')?;
            sign * (hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60)
        }
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Keeps inspect results between polls so only changed containers are inspected.
pub struct Poller {
    engine: Engine,
    /// Per container: the state it had when inspected, and what inspect said.
    known: HashMap<String, (String, Times)>,
}

impl Poller {
    pub fn new() -> Self {
        Self {
            engine: Engine::new(),
            known: HashMap::new(),
        }
    }

    pub fn poll(&mut self) -> Result<Vec<Container>> {
        let output =
            self.engine
                .read(&["container", "ls", "--all", "--no-trunc", "--format", "json"])?;
        let mut containers = parse_list(&output)?;
        let stale: Vec<&str> = containers
            .iter()
            .filter(|c| {
                self.known
                    .get(&c.id)
                    .is_none_or(|(state, _)| state != &c.state)
            })
            .map(|c| c.id.as_str())
            .collect();
        if !stale.is_empty() {
            let mut args = vec!["container", "inspect", "--format", INSPECT_FORMAT];
            args.extend(stale);
            // A container removed between ls and inspect fails the whole call;
            // the next poll retries, and the lane shows without times meanwhile.
            if let Ok(output) = self.engine.read(&args).context("docker inspect") {
                let states: HashMap<&str, &str> = containers
                    .iter()
                    .map(|c| (c.id.as_str(), c.state.as_str()))
                    .collect();
                for (id, times) in parse_inspect(&output) {
                    if let Some(state) = states.get(id.as_str()) {
                        self.known.insert(id, (state.to_string(), times));
                    }
                }
            }
        }
        self.known
            .retain(|id, _| containers.iter().any(|container| &container.id == id));
        for container in &mut containers {
            if let Some((_, times)) = self.known.get(&container.id) {
                container.times = *times;
            }
        }
        Ok(containers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(state: &str, summary: &str, times: Times) -> Container {
        Container {
            id: "abc".into(),
            name: "api-1".into(),
            image: "shop/api".into(),
            project: "shop".into(),
            service: "api".into(),
            state: state.into(),
            summary: summary.into(),
            times,
        }
    }

    fn exited(code: i64, finished: i64) -> Container {
        container(
            "exited",
            "Exited",
            Times {
                started: Some(0),
                finished: Some(finished),
                exit_code: code,
                ..Times::default()
            },
        )
    }

    #[test]
    fn running_containers_work_unless_unhealthy() {
        let t = Times::default();
        assert_eq!(
            container("running", "Up 2 hours (healthy)", t).status(0),
            (Status::Working, "up".into())
        );
        assert_eq!(
            container("running", "Up 2 hours (unhealthy)", t).status(0),
            (Status::Blocked, "unhealthy".into())
        );
        assert_eq!(
            container("running", "Up 3 seconds (health: starting)", t).status(0),
            (Status::Working, "starting".into())
        );
        assert_eq!(
            container("restarting", "Restarting (1) 2 seconds ago", t)
                .status(0)
                .0,
            Status::Blocked
        );
        assert_eq!(
            container("paused", "Up (Paused)", t).status(0).0,
            Status::Idle
        );
    }

    #[test]
    fn only_recent_failures_need_you() {
        let now = 10_000;
        assert_eq!(
            exited(1, now - 60).status(now),
            (Status::Blocked, "exited 1".into())
        );
        assert_eq!(
            exited(1, now - FAILURE_FRESH).status(now),
            (Status::Idle, "exited 1".into())
        );
        assert_eq!(
            exited(0, now - 60).status(now),
            (Status::Idle, "exited".into())
        );
        for code in STOP_CODES {
            assert_eq!(
                exited(code, now - 60).status(now),
                (Status::Idle, "stopped".into())
            );
        }
        let mut oom = exited(137, now - 60);
        oom.times.oom = true;
        assert_eq!(oom.status(now), (Status::Blocked, "oom killed".into()));
    }

    #[test]
    fn parses_docker_timestamps() {
        assert_eq!(timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            timestamp("2026-12-02T10:37:34.123456789Z"),
            Some(1_796_207_854)
        );
        assert_eq!(timestamp("2026-12-02T11:37:34+01:00"), Some(1_796_207_854));
        assert_eq!(timestamp("2000-02-29T00:00:00Z"), Some(951_782_400));
        assert_eq!(timestamp("0001-01-01T00:00:00Z"), None);
        assert_eq!(timestamp("garbage"), None);
    }

    #[test]
    fn parses_list_and_skips_map_probes() {
        let output = concat!(
            r#"{"ID":"a1","Names":"shop-api-1","Image":"shop/api","State":"running","Status":"Up 2 hours","Labels":"com.docker.compose.project=shop,com.docker.compose.service=api"}"#,
            "\n",
            r#"{"ID":"p1","Names":"probe","Image":"busybox","State":"running","Status":"Up","Labels":"argus.netmap.probe=true"}"#,
            "\n"
        );
        let containers = parse_list(output).expect("valid list");
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].place(), "shop/api");
        assert_eq!(containers[0].name, "shop-api-1");
    }

    #[test]
    fn parses_inspect_lines() {
        let output = "a1\t1970-01-01T00:01:00Z\t0001-01-01T00:00:00Z\t0\tfalse\t3\n\
                      b2\t1970-01-01T00:00:00Z\t1970-01-01T00:02:00Z\t137\ttrue\t0\n";
        let times = parse_inspect(output);
        assert_eq!(
            times["a1"],
            Times {
                started: Some(60),
                finished: None,
                exit_code: 0,
                oom: false,
                restarts: 3
            }
        );
        assert!(times["b2"].oom);
        assert_eq!(times["b2"].finished, Some(120));
    }
}
