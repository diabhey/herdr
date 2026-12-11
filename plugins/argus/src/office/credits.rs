//! ◆ Credits: what agents' usage would have cost at API list prices, counted
//! from the first time the office ran. A port of Agent Office's `premium.py`.
//!
//! Sources: Claude Code logs (`~/.claude/projects/**/*.jsonl`) and the usagelog
//! run log for Codex and Cursor (`~/.usagelog/usage.jsonl`), if there is one.
//! The first scan only records how far every log has grown; later scans read
//! just what was appended.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Remember API-call ids this long, to drop duplicate log lines.
const SEEN_SECS: f64 = 3.0 * 86_400.0;

/// USD per million tokens: input, output, cache read, cache write 5m, cache
/// write 1h (None: 1.25× and 2× input). Keep in step with API list prices.
type Price = (f64, f64, f64, Option<f64>, Option<f64>);
const PRICES: &[(&str, Price)] = &[
    (
        "claude-fable-5-2",
        (8.0, 40.0, 0.20, Some(10.0), Some(16.0)),
    ),
    (
        "claude-mythos-5-2",
        (8.0, 40.0, 0.20, Some(10.0), Some(16.0)),
    ),
    ("claude-fable-5-1", (10.0, 50.0, 0.25, None, None)),
    ("claude-mythos-5-1", (10.0, 50.0, 0.25, None, None)),
    ("claude-opus-5-5", (4.0, 20.0, 0.20, None, None)),
    ("claude-opus-5", (5.0, 25.0, 0.50, None, None)),
    ("claude-opus-4-8", (5.0, 25.0, 0.50, None, None)),
    ("claude-opus-4-7", (5.0, 25.0, 0.50, None, None)),
    ("claude-opus-4-6", (5.0, 25.0, 0.50, None, None)),
    ("claude-sonnet-5-5", (2.0, 10.0, 0.10, None, None)),
    ("claude-sonnet-5", (2.0, 10.0, 0.20, None, None)),
    ("claude-sonnet-4-6", (3.0, 15.0, 0.30, None, None)),
    ("claude-haiku-5-5", (0.10, 0.50, 0.01, None, None)),
    ("claude-haiku-4-5", (1.0, 5.0, 0.10, None, None)),
    ("gpt-6.1-sol", (2.0, 10.0, 0.10, None, None)),
];
/// Fast mode input and output prices.
const FAST: &[(&str, (f64, f64))] = &[
    ("claude-opus-5-5", (8.0, 40.0)),
    ("claude-fable-5-2", (16.0, 80.0)),
    ("claude-mythos-5-2", (16.0, 80.0)),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub model: String,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub output: u64,
    pub fast: bool,
}

impl Usage {
    fn tokens(&self) -> u64 {
        self.input + self.cache_read + self.cache_write_5m + self.cache_write_1h + self.output
    }
}

fn price_for(model: &str) -> Option<(&'static str, Price)> {
    let model = model.to_lowercase();
    let model = model.strip_prefix("cursor-").unwrap_or(&model);
    // Longest prefix wins: claude-opus-5-5 before claude-opus-5.
    let mut matches: Vec<_> = PRICES
        .iter()
        .filter(|(key, _)| {
            model == *key
                || model
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.starts_with('-') || rest.starts_with('@'))
        })
        .collect();
    matches.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
    matches.first().map(|(key, price)| (*key, *price))
}

/// USD for one API call, or None for a model without a price.
pub fn cost(usage: &Usage) -> Option<f64> {
    let (key, (mut input, mut output, mut read, w5, w1)) = price_for(&usage.model)?;
    let mut scale = 1.0;
    if usage.fast
        && let Some((_, (fast_in, fast_out))) = FAST.iter().find(|(name, _)| *name == key)
    {
        scale = fast_in / input;
        input = *fast_in;
        output = *fast_out;
        read *= scale;
    }
    let w5 = w5.map_or(input * 1.25, |price| price * scale);
    let w1 = w1.map_or(input * 2.0, |price| price * scale);
    Some(
        (usage.input as f64 * input
            + usage.cache_read as f64 * read
            + usage.cache_write_5m as f64 * w5
            + usage.cache_write_1h as f64 * w1
            + usage.output as f64 * output)
            / 1e6,
    )
}

fn parse_time(text: &str) -> Option<f64> {
    // 2026-12-11T10:53:01.123Z: days from the civil date, then the clock.
    let (date, time) = text.trim_end_matches('Z').split_once('T')?;
    let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let time = time.split(['+']).next()?;
    let mut clock = time.split(':');
    let hours: f64 = clock.next()?.parse().ok()?;
    let minutes: f64 = clock.next()?.parse().ok()?;
    let seconds: f64 = clock.next().unwrap_or("0").parse().ok()?;
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days as f64 * 86_400.0 + hours * 3600.0 + minutes * 60.0 + seconds)
}

/// One Claude Code log line: its dedupe key, time and usage.
fn claude_record(line: &str) -> Option<(String, f64, Usage)> {
    if !line.contains("\"usage\"") || !line.contains("\"assistant\"") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value["type"] != "assistant" {
        return None;
    }
    let message = &value["message"];
    let usage = &message["usage"];
    let model = message["model"].as_str()?;
    if !usage.is_object() || model.starts_with('<') {
        return None;
    }
    let at = parse_time(value["timestamp"].as_str()?)?;
    let n = |v: &serde_json::Value| v.as_u64().unwrap_or(0);
    let write_total = n(&usage["cache_creation_input_tokens"]);
    let write_1h = n(&usage["cache_creation"]["ephemeral_1h_input_tokens"]);
    let write_5m = usage["cache_creation"]["ephemeral_5m_input_tokens"]
        .as_u64()
        .unwrap_or_else(|| write_total.saturating_sub(write_1h));
    let key = format!(
        "{}:{}",
        message["id"].as_str().unwrap_or("None"),
        value["requestId"].as_str().unwrap_or("None")
    );
    Some((
        key,
        at,
        Usage {
            model: model.to_string(),
            input: n(&usage["input_tokens"]),
            cache_read: n(&usage["cache_read_input_tokens"]),
            cache_write_5m: write_5m,
            cache_write_1h: write_1h,
            output: n(&usage["output_tokens"]),
            fast: usage["speed"] == "fast",
        },
    ))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Counter {
    pub started_at: f64,
    pub total: f64,
    pub providers: HashMap<String, f64>,
    pub unpriced_tokens: u64,
    files: HashMap<String, u64>,
    usagelog: u64,
    seen: HashMap<String, f64>,
}

impl Counter {
    fn add(&mut self, provider: &str, usage: &Usage) {
        match cost(usage) {
            Some(cost) => {
                self.total += cost;
                *self.providers.entry(provider.to_string()).or_default() += cost;
            }
            None => self.unpriced_tokens += usage.tokens(),
        }
    }
}

/// Whole lines appended since `offset`, and the offset after them.
fn read_new(path: &Path, offset: u64) -> std::io::Result<(Vec<String>, u64)> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut chunk = Vec::new();
    file.read_to_end(&mut chunk)?;
    // Leave a half-written last line for next time.
    let end = chunk
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let lines = String::from_utf8_lossy(&chunk[..end])
        .lines()
        .map(str::to_owned)
        .collect();
    Ok((lines, offset + end as u64))
}

fn jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => jsonl_files(&path, out),
            Ok(kind) if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") => {
                out.push(path)
            }
            _ => {}
        }
    }
}

/// Reads what the logs gained since the last scan into the counter saved at
/// `state_path`, saves it, and returns it.
pub fn scan(home: &Path, state_path: &Path, now: f64) -> anyhow::Result<Counter> {
    let saved: Option<Counter> = std::fs::read_to_string(state_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let first = saved.is_none();
    let mut counter = saved.unwrap_or_else(|| Counter {
        started_at: now,
        ..Counter::default()
    });

    let mut paths = Vec::new();
    jsonl_files(&home.join(".claude").join("projects"), &mut paths);
    let mut files = HashMap::new();
    for path in paths {
        let Ok(size) = std::fs::metadata(&path).map(|meta| meta.len()) else {
            continue;
        };
        let key = path.to_string_lossy().into_owned();
        if first {
            files.insert(key, size);
            continue;
        }
        // A new or rewritten log is read whole; the time filter keeps it fair.
        let mut offset = counter
            .files
            .get(&key)
            .copied()
            .filter(|offset| *offset <= size)
            .unwrap_or(0);
        if size > offset {
            let Ok((lines, end)) = read_new(&path, offset) else {
                continue;
            };
            offset = end;
            for line in lines {
                let Some((id, at, usage)) = claude_record(&line) else {
                    continue;
                };
                // Older than the game, or one call logged once per content block.
                if at < counter.started_at || counter.seen.contains_key(&id) {
                    continue;
                }
                counter.seen.insert(id, at);
                counter.add("claude", &usage);
            }
        }
        files.insert(key, offset);
    }
    counter.files = files;

    let usagelog = home.join(".usagelog").join("usage.jsonl");
    if let Ok(size) = std::fs::metadata(&usagelog).map(|meta| meta.len()) {
        let mut offset = if first { size } else { counter.usagelog };
        if offset > size {
            offset = 0;
        }
        if size > offset {
            let (lines, end) = read_new(&usagelog, offset)?;
            offset = end;
            for line in lines {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let usage = &value["usage"];
                let Some(at) = value["startedAt"].as_str().and_then(parse_time) else {
                    continue;
                };
                if !usage.is_object() || at < counter.started_at {
                    continue;
                }
                let n = |v: &serde_json::Value| v.as_u64().unwrap_or(0);
                let cached = n(&usage["cachedInputTokens"]);
                let model = value["model"]
                    .as_str()
                    .or_else(|| value["modelsReported"][0].as_str())
                    .unwrap_or_default();
                let tool = value["tool"].as_str().unwrap_or("other").to_string();
                counter.add(
                    &tool,
                    &Usage {
                        model: model.to_string(),
                        input: n(&usage["inputTokens"]).saturating_sub(cached),
                        cache_read: cached,
                        output: n(&usage["outputTokens"]),
                        ..Usage::default()
                    },
                );
            }
        }
        counter.usagelog = offset;
    }

    counter.seen.retain(|_, at| *at >= now - SEEN_SECS);
    if let Some(dir) = state_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = state_path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&counter)?)?;
    std::fs::rename(&tmp, state_path)?;
    Ok(counter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_price_prefix_wins() {
        assert_eq!(
            price_for("claude-opus-5-5-20261101").unwrap().0,
            "claude-opus-5-5"
        );
        assert_eq!(price_for("claude-opus-5").unwrap().0, "claude-opus-5");
        assert_eq!(
            price_for("cursor-claude-sonnet-5").unwrap().0,
            "claude-sonnet-5"
        );
        assert!(price_for("claude-opus-50").is_none());
        assert!(price_for("mystery").is_none());
    }

    #[test]
    fn costs_follow_list_prices() {
        let usage = Usage {
            model: "claude-opus-5-5".into(),
            input: 1_000_000,
            output: 1_000_000,
            cache_write_5m: 1_000_000,
            ..Usage::default()
        };
        assert!((cost(&usage).unwrap() - (4.0 + 20.0 + 5.0)).abs() < 1e-9);
        let fast = Usage {
            fast: true,
            ..usage
        };
        assert!((cost(&fast).unwrap() - (8.0 + 40.0 + 10.0)).abs() < 1e-9);
    }

    #[test]
    fn reads_claude_lines() {
        let line = r#"{"type":"assistant","timestamp":"2026-12-11T10:00:00.000Z","requestId":"r1","message":{"id":"m1","model":"claude-sonnet-5","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":3,"cache_creation_input_tokens":7,"cache_creation":{"ephemeral_1h_input_tokens":2}}}}"#;
        let (key, at, usage) = claude_record(line).unwrap();
        assert_eq!(key, "m1:r1");
        assert_eq!(at, 1_796_983_200.0);
        assert_eq!(usage.cache_write_5m, 5);
        assert_eq!(usage.cache_write_1h, 2);
    }

    #[test]
    fn counts_only_what_came_after_the_first_scan() {
        let home = std::env::temp_dir().join(format!("office-credits-{}", std::process::id()));
        let logs = home.join(".claude/projects/p");
        std::fs::create_dir_all(&logs).unwrap();
        let line = |id: &str| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"2030-01-01T00:00:00Z\",\"requestId\":\"{id}\",\"message\":{{\"id\":\"{id}\",\"model\":\"claude-opus-5-5\",\"usage\":{{\"output_tokens\":1000000}}}}}}\n"
            )
        };
        let log = logs.join("s.jsonl");
        std::fs::write(&log, line("a")).unwrap();
        let state = home.join("state.json");
        assert_eq!(scan(&home, &state, 0.0).unwrap().total, 0.0);
        let mut text = line("a");
        text.push_str(&line("b"));
        text.push_str(&line("b"));
        std::fs::write(&log, text).unwrap();
        assert_eq!(scan(&home, &state, 0.0).unwrap().total, 20.0);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
