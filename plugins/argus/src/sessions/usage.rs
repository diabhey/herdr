//! Tokens your agents used today, read from their transcripts.
//!
//! Counts fresh tokens: input, cache writes and output. Cache reads are left
//! out; they cost a fraction of the rest and would swamp the number. Claude
//! logs one reply's usage on several lines, so each message counts once. Codex
//! logs running totals, so each event adds what grew since the last one.
//! Cursor transcripts carry no usage.

use super::{Provider, Session};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// A transcript seen for the first time is read from at most this far back,
/// so a huge Codex rollout doesn't stall the scan.
const FIRST_READ_MAX: u64 = 64 * 1024 * 1024;

#[derive(Default)]
struct Transcript {
    /// Bytes read so far; always just after a newline.
    offset: u64,
    tokens: u64,
    /// Claude message ids already counted.
    seen: HashSet<String>,
    /// Codex's last running total of fresh tokens.
    total: Option<u64>,
}

#[derive(Default)]
pub struct Meter {
    day_start: i64,
    files: HashMap<PathBuf, Transcript>,
}

impl Meter {
    /// Tokens used since `day_start` across `sessions`. Reads only what each
    /// transcript added since the last call.
    pub fn update(&mut self, sessions: &[Session], day_start: i64) -> u64 {
        if day_start != self.day_start {
            self.day_start = day_start;
            self.files.clear();
        }
        for session in sessions {
            if session.modified < day_start || session.provider == Provider::Cursor {
                continue;
            }
            let state = self.files.entry(session.path.clone()).or_default();
            read_new(session.provider, &session.path, state, day_start);
        }
        self.files.values().map(|file| file.tokens).sum()
    }
}

fn read_new(provider: Provider, path: &std::path::Path, state: &mut Transcript, day_start: i64) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if len < state.offset {
        // Rewritten: start over.
        *state = Transcript::default();
    }
    let mut start = state.offset;
    if start == 0 && len > FIRST_READ_MAX {
        start = len - FIRST_READ_MAX;
    }
    if start >= len || file.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buffer = Vec::new();
    if file.read_to_end(&mut buffer).is_err() {
        return;
    }
    // Only whole lines; the rest waits for the next read.
    let Some(end) = buffer.iter().rposition(|&b| b == b'\n') else {
        return;
    };
    let mut lines = buffer[..end].split(|&b| b == b'\n');
    if start > 0 && start != state.offset {
        // Started mid-file: the first piece is a partial line.
        lines.next();
    }
    for line in lines {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        if !(line.contains("\"usage\"") || line.contains("\"token_count\"")) {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = value["timestamp"].as_str().and_then(parse_time);
        let today = at.is_some_and(|at| at >= day_start);
        match provider {
            Provider::Claude => {
                let usage = &value["message"]["usage"];
                if !usage.is_object() {
                    continue;
                }
                let id = value["message"]["id"]
                    .as_str()
                    .or_else(|| value["requestId"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                if !id.is_empty() && !state.seen.insert(id) {
                    continue;
                }
                if today {
                    state.tokens += fresh(usage, "cache_creation_input_tokens", 0);
                }
            }
            Provider::Codex => {
                let usage = &value["payload"]["info"]["total_token_usage"];
                if !usage.is_object() {
                    continue;
                }
                let total = fresh(usage, "cache_write_input_tokens", cached(usage));
                let grew = total.saturating_sub(state.total.unwrap_or(total));
                state.total = Some(total.max(state.total.unwrap_or(0)));
                if today {
                    state.tokens += grew;
                }
            }
            Provider::Cursor => {}
        }
    }
    state.offset = start + end as u64 + 1;
}

fn number(usage: &Value, key: &str) -> u64 {
    usage[key].as_u64().unwrap_or(0)
}

fn cached(usage: &Value) -> u64 {
    number(usage, "cached_input_tokens")
}

/// Input not served from cache, plus cache writes, plus output. Codex counts
/// cached input inside `input_tokens`; Claude keeps it apart.
fn fresh(usage: &Value, writes: &str, cached: u64) -> u64 {
    number(usage, "input_tokens").saturating_sub(cached)
        + number(usage, writes)
        + number(usage, "output_tokens")
}

/// Seconds since the epoch for an RFC 3339 UTC time like
/// `2026-12-10T15:03:14.446Z`. Other offsets are not used by these logs.
fn parse_time(text: &str) -> Option<i64> {
    let field = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second) = (field(11..13)?, field(14..16)?, field(17..19)?);
    // Days from 1970-01-01 to the date, by Howard Hinnant's civil-days method.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

/// `950`, `12k`, `1.2M`.
pub fn format_tokens(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=999_999 => format!("{}k", tokens / 1000),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(provider: Provider, path: PathBuf) -> Session {
        Session {
            provider,
            id: "s".into(),
            path,
            cwd: None,
            title: None,
            last_prompt: None,
            modified: i64::MAX,
            project: String::new(),
            size: 0,
            profile: String::new(),
        }
    }

    fn temp(name: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("argus-usage-{}-{name}", std::process::id()));
        std::fs::write(&path, text).expect("write");
        path
    }

    #[test]
    fn times_parse_to_epoch_seconds() {
        assert_eq!(parse_time("1970-01-02T00:00:01.5Z"), Some(86_401));
        assert_eq!(parse_time("2026-12-10T15:03:14.446Z"), Some(1_796_914_994));
        assert_eq!(parse_time("garbage"), None);
    }

    #[test]
    fn claude_counts_each_message_once_and_skips_cache_reads() {
        let line = |id: &str, at: &str| {
            format!(
                "{{\"timestamp\":\"{at}\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":2,\"cache_creation_input_tokens\":100,\"cache_read_input_tokens\":5000,\"output_tokens\":10}}}}}}\n"
            )
        };
        let text = [
            line("old", "2026-12-09T10:00:00Z"),
            line("m1", "2026-12-10T10:00:00Z"),
            line("m1", "2026-12-10T10:00:01Z"),
            line("m2", "2026-12-10T11:00:00Z"),
        ]
        .concat();
        let path = temp("claude.jsonl", &text);
        let mut meter = Meter::default();
        let today = parse_time("2026-12-10T00:00:00Z").expect("time");
        let used = meter.update(&[session(Provider::Claude, path.clone())], today);
        // Appended lines are read on the next call, and only those.
        std::fs::write(
            &path,
            format!("{text}{}", line("m3", "2026-12-10T12:00:00Z")),
        )
        .expect("append");
        let later = meter.update(&[session(Provider::Claude, path.clone())], today);
        let _ = std::fs::remove_file(&path);
        assert_eq!(used, 224);
        assert_eq!(later, 336);
    }

    #[test]
    fn codex_adds_what_its_running_total_grew_by() {
        let line = |at: &str, input: u64, cached: u64, output: u64| {
            format!(
                "{{\"timestamp\":\"{at}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":{input},\"cached_input_tokens\":{cached},\"output_tokens\":{output}}}}}}}}}\n"
            )
        };
        let text = [
            line("2026-12-09T23:00:00Z", 1000, 0, 100),
            line("2026-12-10T01:00:00Z", 3000, 1500, 200),
            line("2026-12-10T01:00:01Z", 3000, 1500, 200),
        ]
        .concat();
        let path = temp("codex.jsonl", &text);
        let today = parse_time("2026-12-10T00:00:00Z").expect("time");
        let used = Meter::default().update(&[session(Provider::Codex, path.clone())], today);
        let _ = std::fs::remove_file(&path);
        // 1100 before midnight; 1700 by 01:00, so 600 today.
        assert_eq!(used, 600);
    }

    #[test]
    fn token_counts_read_short() {
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(12_400), "12k");
        assert_eq!(format_tokens(1_240_000), "1.2M");
    }
}

#[cfg(test)]
mod live {
    #[test]
    #[ignore = "reads this machine's transcripts"]
    fn print_tokens_today() {
        let home = dirs::home_dir().expect("home");
        let sessions = super::super::catalog::Catalog::new(home).scan(0);
        let (_, midnight) = crate::board::days::local_day(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_secs() as i64,
        );
        let started = std::time::Instant::now();
        let used = super::Meter::default().update(&sessions, midnight);
        println!(
            "{} tokens today, read in {:?}",
            super::format_tokens(used),
            started.elapsed()
        );
    }
}
