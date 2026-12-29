//! Coding-agent transcripts: Claude Code, Codex and Cursor write every turn to
//! a JSONL file. `catalog` finds them, `parse` turns lines into events, and
//! `Reader` follows one file (and its subagents) as it grows.

pub mod catalog;
pub mod digest;
pub mod evidence;
pub mod parse;
pub mod spend;
pub mod team;
pub mod trash;

pub use catalog::Catalog;

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Provider {
    Claude,
    Codex,
    Cursor,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }

    /// The program you type to start it.
    pub fn program(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor-agent",
        }
    }

    /// The provider behind a herdr agent name, when argus can read its transcripts.
    pub fn from_agent(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "cursor" | "cursor-agent" => Some(Self::Cursor),
            _ => None,
        }
    }
}

/// One transcript on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub provider: Provider,
    pub id: String,
    pub path: PathBuf,
    /// Where the agent was started, when the transcript says.
    pub cwd: Option<String>,
    /// The provider's own title, or the first prompt.
    pub title: Option<String>,
    /// The most recent thing you asked, from the end of the transcript.
    pub last_prompt: Option<String>,
    /// How its newest reply ends, when nothing was asked of it since: where
    /// a question to you would be.
    pub last_reply: Option<String>,
    /// Last write, seconds since the epoch.
    pub modified: i64,
    /// Cursor keys transcripts by a folder name derived from the cwd.
    pub project: String,
    /// Bytes of the main transcript.
    pub size: u64,
    /// The Claude config folder it came from: empty for `~/.claude`, `work`
    /// for `~/.claude-work`.
    pub profile: String,
    /// Whether its last turn is still open, for a harness that writes down
    /// when a turn starts and ends. Codex does.
    pub at_work: Option<bool>,
    /// What the session ran to back up its work since the last ask.
    pub evidence: evidence::Evidence,
}

impl Session {
    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    /// `claude`, or `claude work` for a session from `~/.claude-work`.
    pub fn agent(&self) -> String {
        if self.profile.is_empty() {
            self.provider.label().to_owned()
        } else {
            format!("{} {}", self.provider.label(), self.profile)
        }
    }

    /// Folder to show: the cwd, with the home directory shortened.
    pub fn place(&self) -> String {
        self.cwd.as_deref().map(tilde).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Prompt,
    Thinking,
    Reply,
    Tool,
    Result,
    Error,
    Note,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub at: Option<i64>,
    /// None for the main agent, else the subagent's name.
    pub actor: Option<String>,
    pub kind: Kind,
    /// The tool's name for `Tool` and for its `Result` or `Error`; empty otherwise.
    pub label: String,
    pub text: String,
    /// For a `Result` or `Error`: the first line of the call it answers.
    pub call: String,
}

/// Whether a prompt tells you what the session is about: not a slash command,
/// a wrapped command output, or a one-word reply like `exit` or `yes`.
pub fn says_something(prompt: &str) -> bool {
    let prompt = prompt.trim();
    !prompt.starts_with('/')
        && !prompt.starts_with('<')
        && prompt.split_whitespace().nth(1).is_some()
}

/// What a transcript says about itself, beyond its events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    /// The reader skipped the start of a very large file.
    pub truncated: bool,
}

/// Claude config folders with their profile names: `~/.claude`, every
/// `~/.claude-<name>` that holds transcripts (one per `CLAUDE_CONFIG_DIR`
/// account), and `CLAUDE_CONFIG_DIR` itself when it points elsewhere.
pub fn claude_roots(home: &Path) -> Vec<(String, PathBuf)> {
    let mut roots = vec![(String::new(), home.join(".claude"))];
    if let Ok(entries) = std::fs::read_dir(home) {
        let mut extra: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let profile = name.strip_prefix(".claude-")?.to_owned();
                let path = entry.path();
                path.join("projects").is_dir().then_some((profile, path))
            })
            .collect();
        extra.sort();
        roots.extend(extra);
    }
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from)
        && dir.join("projects").is_dir()
        && !roots.iter().any(|(_, root)| *root == dir)
    {
        let profile = dir
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.trim_start_matches('.').trim_start_matches("claude-"))
            .unwrap_or("custom")
            .to_owned();
        roots.push((profile, dir));
    }
    roots
}

/// Which live agent maps to which transcript. Claude reports its session id
/// through herdr; for the others, the newest transcript started in the pane's
/// folder is the best guess.
pub fn locate<'a>(
    catalog: &'a [Session],
    provider: Provider,
    session_id: Option<&str>,
    cwd: Option<&str>,
) -> Option<&'a Session> {
    if let Some(id) = session_id.filter(|id| !id.is_empty())
        && let Some(found) = catalog
            .iter()
            .find(|s| s.provider == provider && s.id == id)
    {
        return Some(found);
    }
    let cwd = cwd?.trim_end_matches('/');
    let key = cursor_key(cwd);
    catalog
        .iter()
        .filter(|s| s.provider == provider)
        .filter(|s| match provider {
            Provider::Cursor => s.project == key,
            _ => s.cwd.as_deref().map(|c| c.trim_end_matches('/')) == Some(cwd),
        })
        .max_by_key(|s| s.modified)
}

/// Cursor's folder name for a project: the path with separators as dashes.
pub fn cursor_key(cwd: &str) -> String {
    cwd.trim_start_matches('/')
        .chars()
        .map(|c| if c == '/' || c == '.' { '-' } else { c })
        .collect()
}

pub fn tilde(path: &str) -> String {
    match dirs::home_dir().and_then(|home| home.to_str().map(str::to_owned)) {
        Some(home) if path == home => "~".into(),
        Some(home) if path.starts_with(&format!("{home}/")) => format!("~{}", &path[home.len()..]),
        _ => path.to_owned(),
    }
}

/// `2026-12-08T09:15:26.873Z` or with a `+01:00` offset, to epoch seconds.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let rest = text.get(19..)?;
    let rest = rest
        .strip_prefix('.')
        .map_or(rest, |r| r.trim_start_matches(|c: char| c.is_ascii_digit()));
    let offset = match rest.as_bytes().first() {
        None | Some(b'Z' | b'z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6).and_then(|m| m.parse().ok()).unwrap_or(0);
            let total = hours * 3600 + minutes * 60;
            if *sign == b'-' { -total } else { total }
        }
        _ => return None,
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Cursor stamps prompts as `Sunday, Aug 2, 2026, 3:01 PM (UTC+2)`.
pub fn parse_cursor_stamp(text: &str) -> Option<i64> {
    let mut parts = text.split(", ");
    let _weekday = parts.next()?;
    let mut month_day = parts.next()?.split(' ');
    let month = match month_day.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let day: i64 = month_day.next()?.parse().ok()?;
    let year: i64 = parts.next()?.trim().parse().ok()?;
    let mut clock = parts.next()?.split(' ');
    let (hour, minute) = clock.next()?.split_once(':')?;
    let (mut hour, minute): (i64, i64) = (hour.parse().ok()?, minute.parse().ok()?);
    match clock.next()? {
        "PM" if hour != 12 => hour += 12,
        "AM" if hour == 12 => hour = 0,
        _ => {}
    }
    let zone = clock.next().unwrap_or("(UTC)");
    let zone = zone.trim_start_matches("(UTC").trim_end_matches(')');
    let offset = if zone.is_empty() {
        0
    } else {
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let zone = &zone[1..];
        let (h, m) = zone.split_once(':').unwrap_or((zone, "0"));
        sign * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60)
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 - offset)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The local calendar day holding `at`: its `YYYY-MM-DD` name and the epoch
/// second it began.
pub fn local_day(at: i64) -> (String, i64) {
    // SAFETY: `localtime_r` and `mktime` only read and write the `tm` we own.
    unsafe {
        let time = at as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&time, &mut tm).is_null() {
            return (String::new(), at - at.rem_euclid(86_400));
        }
        let name = format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        );
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        (name, libc::mktime(&mut tm) as i64)
    }
}

/// `14:05` in the local time zone.
pub fn clock(epoch: i64) -> String {
    // SAFETY: localtime_r only writes the tm we pass it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let time = epoch as libc::time_t;
    let ok = unsafe { !libc::localtime_r(&time, &mut tm).is_null() };
    if ok {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else {
        "--:--".into()
    }
}

/// First line, trimmed, at most `max` characters.
pub fn first_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    truncate(line, max)
}

/// The last few lines of a reply, each cut to `width`.
pub fn closing_lines(text: &str, lines: usize, width: usize) -> String {
    let mut kept: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(lines)
        .map(|line| truncate(line, width))
        .collect();
    kept.reverse();
    kept.join("\n")
}

/// The one line of a reply to show where there is room for one: its last
/// question, else its last line.
pub fn question(reply: &str) -> &str {
    reply
        .lines()
        .rev()
        .find(|line| line.contains('?'))
        .or_else(|| reply.lines().last())
        .unwrap_or_default()
}

/// `1 session`, `3 sessions`.
pub fn plural(count: usize) -> String {
    if count == 1 {
        "1 session".into()
    } else {
        format!("{count} sessions")
    }
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_handles_fractions_and_offsets() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339("2026-12-08T09:15:26.873Z"),
            Some(1_796_721_326)
        );
        assert_eq!(
            parse_rfc3339("2026-12-08T10:15:26+01:00"),
            parse_rfc3339("2026-12-08T09:15:26Z")
        );
        assert_eq!(parse_rfc3339("nonsense"), None);
    }

    #[test]
    fn a_day_starts_at_local_midnight() {
        let (name, start) = local_day(1_796_900_000);
        assert_eq!(name.len(), 10);
        assert!(start <= 1_796_900_000 && 1_796_900_000 - start < 86_400 + 3600);
        assert_eq!(local_day(start).0, name);
    }

    #[test]
    fn cursor_stamps_respect_the_clock_and_zone() {
        let afternoon = parse_cursor_stamp("Sunday, Aug 2, 2026, 3:01 PM (UTC+2)");
        assert_eq!(afternoon, parse_rfc3339("2026-08-02T13:01:00Z"));
        let midnight = parse_cursor_stamp("Monday, Aug 3, 2026, 12:30 AM (UTC)");
        assert_eq!(midnight, parse_rfc3339("2026-08-03T00:30:00Z"));
        let india = parse_cursor_stamp("Monday, Aug 3, 2026, 9:00 AM (UTC+5:30)");
        assert_eq!(india, parse_rfc3339("2026-08-03T03:30:00Z"));
    }

    fn session(provider: Provider, id: &str, cwd: &str, modified: i64) -> Session {
        Session {
            provider,
            id: id.into(),
            path: PathBuf::from(format!("/t/{id}.jsonl")),
            cwd: Some(cwd.into()),
            title: None,
            last_prompt: None,
            last_reply: None,
            modified,
            project: cursor_key(cwd),
            size: 0,
            profile: String::new(),
            at_work: None,
            evidence: Default::default(),
        }
    }

    #[test]
    fn locate_prefers_the_reported_id_then_the_newest_in_the_folder() {
        let catalog = [
            session(Provider::Claude, "old", "/w", 10),
            session(Provider::Claude, "new", "/w", 20),
            session(Provider::Codex, "cx", "/w", 30),
            session(Provider::Cursor, "cu", "/w/app.v2", 5),
        ];
        let found = |p, id, cwd| locate(&catalog, p, id, cwd).map(|s| s.id.as_str());
        assert_eq!(
            found(Provider::Claude, Some("old"), Some("/w")),
            Some("old")
        );
        assert_eq!(
            found(Provider::Claude, Some("gone"), Some("/w/")),
            Some("new")
        );
        assert_eq!(found(Provider::Codex, None, Some("/w")), Some("cx"));
        assert_eq!(found(Provider::Cursor, None, Some("/w/app.v2")), Some("cu"));
        assert_eq!(found(Provider::Codex, None, Some("/elsewhere")), None);
    }
}
