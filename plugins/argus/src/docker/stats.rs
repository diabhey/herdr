//! Live resource usage. A background poller samples `docker stats` for every
//! running container, and each container keeps a short history for the graphs.

use super::engine::{Engine, json_lines};
use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Instant;

/// Samples kept per container. At one sample every ~2s this is about ten minutes.
pub const HISTORY: usize = 300;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Percent of one CPU, so four busy cores read 400.
    pub cpu: f64,
    pub memory: u64,
    pub memory_limit: u64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub block_read: u64,
    pub block_write: u64,
    pub pids: u64,
}

impl Sample {
    fn add(&mut self, other: &Sample) {
        self.cpu += other.cpu;
        self.memory += other.memory;
        self.memory_limit = self.memory_limit.max(other.memory_limit);
        self.net_rx += other.net_rx;
        self.net_tx += other.net_tx;
        self.block_read += other.block_read;
        self.block_write += other.block_write;
        self.pids += other.pids;
    }
}

#[derive(Default)]
pub struct Stats {
    tick: u64,
    times: VecDeque<(u64, Instant)>,
    history: HashMap<String, VecDeque<(u64, Sample)>>,
}

impl Stats {
    pub fn record(&mut self, samples: Vec<(String, Sample)>, at: Instant) {
        self.tick += 1;
        let tick = self.tick;
        self.times.push_back((tick, at));
        while self.times.len() > HISTORY {
            self.times.pop_front();
        }
        for (id, sample) in samples {
            let series = self.history.entry(id).or_default();
            series.push_back((tick, sample));
            while series.len() > HISTORY {
                series.pop_front();
            }
        }
        let oldest = tick.saturating_sub(HISTORY as u64);
        self.history
            .retain(|_, series| series.back().is_some_and(|(last, _)| *last > oldest));
    }

    /// The newest sample summed over `ids`, if any of them was in the last poll.
    pub fn latest<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Option<Sample> {
        let mut total = None::<Sample>;
        for id in ids {
            let Some((tick, sample)) = self.history.get(id).and_then(|series| series.back()) else {
                continue;
            };
            if *tick != self.tick {
                continue;
            }
            total.get_or_insert_with(Sample::default).add(sample);
        }
        total
    }

    /// Samples summed over `ids`, oldest first, with when each poll finished.
    pub fn series<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Vec<(Instant, Sample)> {
        let mut sums = BTreeMap::<u64, Sample>::new();
        for id in ids {
            for (tick, sample) in self.history.get(id).into_iter().flatten() {
                sums.entry(*tick).or_default().add(sample);
            }
        }
        let times: HashMap<u64, Instant> = self.times.iter().copied().collect();
        sums.into_iter()
            .filter_map(|(tick, sample)| times.get(&tick).map(|at| (*at, sample)))
            .collect()
    }
}

pub fn poll(engine: &Engine) -> Result<Vec<(String, Sample)>> {
    let output = engine.read(&["stats", "--no-stream", "--no-trunc", "--format", "json"])?;
    Ok(json_lines::<Value>(&output)?
        .iter()
        .filter_map(parse)
        .collect())
}

fn parse(stat: &Value) -> Option<(String, Sample)> {
    let id = stat["ID"].as_str().filter(|id| !id.is_empty())?.to_owned();
    let field = |name: &str| stat[name].as_str().unwrap_or_default();
    let pair = |name: &str| {
        let (left, right) = field(name).split_once('/').unwrap_or(("", ""));
        (bytes(left).unwrap_or(0), bytes(right).unwrap_or(0))
    };
    let (memory, memory_limit) = pair("MemUsage");
    let (net_rx, net_tx) = pair("NetIO");
    let (block_read, block_write) = pair("BlockIO");
    Some((
        id,
        Sample {
            cpu: field("CPUPerc")
                .trim()
                .trim_end_matches('%')
                .parse()
                .unwrap_or(0.0),
            memory,
            memory_limit,
            net_rx,
            net_tx,
            block_read,
            block_write,
            pids: field("PIDs").trim().parse().unwrap_or(0),
        },
    ))
}

/// Sizes as docker prints them: `0B`, `1.5kB`, `12.3MiB`, `2GB`.
pub fn bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim() {
        "" | "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * scale).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn sizes_parse_in_decimal_and_binary_units() {
        assert_eq!(bytes("0B"), Some(0));
        assert_eq!(bytes("1.5kB"), Some(1500));
        assert_eq!(bytes(" 2MiB "), Some(2 * 1024 * 1024));
        assert_eq!(bytes("1GB"), Some(1_000_000_000));
        assert_eq!(bytes("--"), None);
    }

    #[test]
    fn a_stats_line_becomes_a_sample() {
        let line = json!({
            "ID": "abc",
            "CPUPerc": "12.50%",
            "MemUsage": "100MiB / 2GiB",
            "NetIO": "1kB / 2kB",
            "BlockIO": "0B / 4.1MB",
            "PIDs": "7",
        });
        let (id, sample) = parse(&line).expect("parses");
        assert_eq!(id, "abc");
        assert_eq!(sample.cpu, 12.5);
        assert_eq!(sample.memory, 100 * 1024 * 1024);
        assert_eq!(sample.memory_limit, 2 * 1024 * 1024 * 1024);
        assert_eq!((sample.net_rx, sample.net_tx), (1000, 2000));
        assert_eq!(sample.block_write, 4_100_000);
        assert_eq!(sample.pids, 7);
    }

    #[test]
    fn replicas_sum_per_poll_and_stopped_containers_drop_from_latest() {
        let start = Instant::now();
        let mut stats = Stats::default();
        let cpu = |cpu| Sample {
            cpu,
            ..Sample::default()
        };
        stats.record(vec![("a".into(), cpu(10.0)), ("b".into(), cpu(5.0))], start);
        stats.record(
            vec![("a".into(), cpu(20.0))],
            start + Duration::from_secs(2),
        );
        let series = stats.series(["a", "b"]);
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].1.cpu, 15.0);
        assert_eq!(series[1].1.cpu, 20.0);
        assert_eq!(stats.latest(["a", "b"]).map(|s| s.cpu), Some(20.0));
        assert_eq!(stats.latest(["b"]), None);
    }

    #[test]
    fn history_is_capped() {
        let mut stats = Stats::default();
        for _ in 0..HISTORY + 20 {
            stats.record(vec![("a".into(), Sample::default())], Instant::now());
        }
        assert_eq!(stats.series(["a"]).len(), HISTORY);
    }
}
