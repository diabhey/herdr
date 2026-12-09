//! Tallies today's Claude and Codex token use from their local session logs, and the
//! latest Codex rate-limit reading, for the sidebar's system widgets.
//!
//! Each pass reads only the bytes appended since the previous pass, so the first pass
//! after midnight is the only expensive one.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;

const SCAN_INTERVAL: Duration = Duration::from_secs(30);
/// Session logs nest `projects/<project>/<session>.jsonl` and sometimes a level deeper.
const MAX_DEPTH: usize = 4;

pub(super) fn watch(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    std::thread::spawn(move || {
        let mut scanner = UsageScanner::new(home);
        let mut previous = None;
        while !should_quit.load(Ordering::Acquire) {
            if let Some(usage) = scanner.scan() {
                if previous != Some(usage) {
                    previous = Some(usage);
                    if event_tx
                        .blocking_send(ClientLoopEvent::AgentUsage(usage))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            std::thread::sleep(SCAN_INTERVAL);
        }
    });
}

struct UsageScanner {
    home: PathBuf,
    /// RFC 3339 UTC time of local midnight; log timestamps sort against it as text.
    day_start: String,
    offsets: HashMap<PathBuf, u64>,
    /// Claude writes one line per content block, each repeating the message's usage.
    claude_messages: HashSet<String>,
    codex_limit_at: String,
    usage: shell::AgentUsage,
}

impl UsageScanner {
    fn new(home: PathBuf) -> Self {
        Self {
            home,
            day_start: String::new(),
            offsets: HashMap::new(),
            claude_messages: HashSet::new(),
            codex_limit_at: String::new(),
            usage: shell::AgentUsage::default(),
        }
    }

    fn scan(&mut self) -> Option<shell::AgentUsage> {
        let (day_start, midnight) = local_midnight()?;
        if day_start != self.day_start {
            *self = Self::new(std::mem::take(&mut self.home));
            self.day_start = day_start;
        }
        for path in self.claude_logs(midnight) {
            self.read_new_lines(&path, Log::Claude);
        }
        for path in self.codex_logs(midnight) {
            self.read_new_lines(&path, Log::Codex);
        }
        Some(self.usage)
    }

    fn claude_logs(&self, modified_since: SystemTime) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.home) else {
            return Vec::new();
        };
        let mut logs = Vec::new();
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(".claude") {
                collect_logs(&entry.path().join("projects"), modified_since, 0, &mut logs);
            }
        }
        logs
    }

    /// Codex files sessions by start date, so a session begun yesterday may still be writing.
    fn codex_logs(&self, modified_since: SystemTime) -> Vec<PathBuf> {
        let sessions = self.home.join(".codex").join("sessions");
        let mut logs = Vec::new();
        for days_ago in [0, 1] {
            let Some(date) = SystemTime::now().checked_sub(Duration::from_secs(86_400 * days_ago))
            else {
                continue;
            };
            let Some((year, month, day)) = local_date(date) else {
                continue;
            };
            let dir = sessions
                .join(format!("{year:04}"))
                .join(format!("{month:02}"))
                .join(format!("{day:02}"));
            collect_logs(&dir, modified_since, MAX_DEPTH, &mut logs);
        }
        logs
    }

    fn read_new_lines(&mut self, path: &Path, log: Log) {
        let Ok(mut file) = std::fs::File::open(path) else {
            return;
        };
        let length = file.metadata().map_or(0, |metadata| metadata.len());
        let mut offset = self.offsets.get(path).copied().unwrap_or(0);
        if offset > length {
            offset = 0;
        }
        if offset == length || file.seek(SeekFrom::Start(offset)).is_err() {
            return;
        }
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                // A line still being written is read whole on the next pass.
                Ok(_) if line.last() != Some(&b'\n') => break,
                Ok(read) => {
                    offset += read as u64;
                    self.record_line(&line, log);
                }
            }
        }
        self.offsets.insert(path.to_path_buf(), offset);
    }

    fn record_line(&mut self, line: &[u8], log: Log) {
        let marker: &[u8] = match log {
            Log::Claude => b"\"usage\"",
            Log::Codex => b"\"token_count\"",
        };
        if !line.windows(marker.len()).any(|window| window == marker) {
            return;
        }
        let Ok(entry) = serde_json::from_slice::<serde_json::Value>(line) else {
            return;
        };
        let timestamp = entry
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        match log {
            Log::Claude => {
                if timestamp < self.day_start.as_str() {
                    return;
                }
                if let Some(tokens) = claude_tokens(&entry, &mut self.claude_messages) {
                    self.usage.claude_tokens += tokens;
                }
            }
            Log::Codex => {
                let payload = &entry["payload"];
                if timestamp >= self.day_start.as_str() {
                    self.usage.codex_tokens += codex_tokens(&payload["info"]["last_token_usage"]);
                }
                if timestamp >= self.codex_limit_at.as_str() {
                    if let Some(limit) = codex_limit(&payload["rate_limits"]["primary"]) {
                        self.codex_limit_at = timestamp.to_string();
                        self.usage.codex_limit = Some(limit);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Log {
    Claude,
    Codex,
}

/// Fresh input, cache writes and output; cache reads are excluded because they re-read
/// the same context on every turn and would dwarf the rest.
fn claude_tokens(entry: &serde_json::Value, seen: &mut HashSet<String>) -> Option<u64> {
    if entry.get("type").and_then(serde_json::Value::as_str) != Some("assistant") {
        return None;
    }
    let message = entry.get("message")?;
    let id = message.get("id").and_then(serde_json::Value::as_str)?;
    let usage = message.get("usage")?;
    if !seen.insert(id.to_string()) {
        return None;
    }
    let field = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    Some(field("input_tokens") + field("cache_creation_input_tokens") + field("output_tokens"))
}

/// Uncached input plus output, to match the Claude count.
fn codex_tokens(usage: &serde_json::Value) -> u64 {
    let field = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    field("input_tokens").saturating_sub(field("cached_input_tokens")) + field("output_tokens")
}

fn codex_limit(primary: &serde_json::Value) -> Option<shell::RateLimit> {
    let used = primary.get("used_percent")?.as_f64()?;
    Some(shell::RateLimit {
        used_percent: used.clamp(0.0, 100.0).round() as u8,
        resets_at: primary.get("resets_at").and_then(serde_json::Value::as_i64),
    })
}

fn collect_logs(dir: &Path, modified_since: SystemTime, depth: usize, logs: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if depth < MAX_DEPTH {
                collect_logs(&path, modified_since, depth + 1, logs);
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
            && entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified >= modified_since)
        {
            logs.push(path);
        }
    }
}

/// Local midnight as RFC 3339 UTC text and as a file time.
fn local_midnight() -> Option<(String, SystemTime)> {
    let local = crate::platform::local_datetime()?;
    let since_midnight =
        u64::from(local.hour()) * 3600 + u64::from(local.minute()) * 60 + u64::from(local.second());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let midnight = now.checked_sub(since_midnight)?;
    let text = time::OffsetDateTime::from_unix_timestamp(i64::try_from(midnight).ok()?)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()?;
    Some((text, UNIX_EPOCH + Duration::from_secs(midnight)))
}

/// The local calendar date of `at`, using today's UTC offset.
fn local_date(at: SystemTime) -> Option<(i32, u8, u8)> {
    let local = crate::platform::local_datetime()?;
    let now = time::OffsetDateTime::now_utc();
    let offset = (local.assume_utc() - now).whole_minutes();
    let at = time::OffsetDateTime::from_unix_timestamp(
        i64::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?,
    )
    .ok()?
        + time::Duration::minutes(offset);
    Some((at.year(), at.month() as u8, at.day()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_claude_message_once_without_cache_reads() {
        let mut seen = HashSet::new();
        let entry = serde_json::json!({
            "type": "assistant",
            "message": {"id": "msg_1", "usage": {
                "input_tokens": 2, "cache_creation_input_tokens": 100,
                "cache_read_input_tokens": 5000, "output_tokens": 30
            }}
        });
        assert_eq!(claude_tokens(&entry, &mut seen), Some(132));
        assert_eq!(claude_tokens(&entry, &mut seen), None);
        let user = serde_json::json!({"type": "user", "message": {"id": "msg_2", "usage": {}}});
        assert_eq!(claude_tokens(&user, &mut seen), None);
    }

    #[test]
    fn counts_uncached_codex_input_and_reads_the_limit() {
        let usage = serde_json::json!({"input_tokens": 26571, "cached_input_tokens": 26368, "output_tokens": 119});
        assert_eq!(codex_tokens(&usage), 322);
        let primary = serde_json::json!({"used_percent": 16.4, "window_minutes": 10080, "resets_at": 1796904772});
        assert_eq!(
            codex_limit(&primary),
            Some(shell::RateLimit {
                used_percent: 16,
                resets_at: Some(1796904772)
            })
        );
    }

    #[test]
    fn reads_only_appended_complete_lines() {
        let dir = std::env::temp_dir().join(format!("herdr-agent-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("session.jsonl");
        let line = |id: &str| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"2999-01-01T00:00:00Z\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":1,\"output_tokens\":2}}}}}}\n"
            )
        };
        std::fs::write(&path, format!("{}{{\"partial", line("a"))).expect("write log");
        let mut scanner = UsageScanner::new(dir.clone());
        scanner.day_start = "2000-01-01T00:00:00Z".into();
        scanner.read_new_lines(&path, Log::Claude);
        assert_eq!(scanner.usage.claude_tokens, 3);
        std::fs::write(&path, format!("{}{}", line("a"), line("b"))).expect("append log");
        scanner.read_new_lines(&path, Log::Claude);
        assert_eq!(scanner.usage.claude_tokens, 6);
        std::fs::remove_dir_all(dir).expect("remove temp dir");
    }
}
