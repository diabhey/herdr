//! Log view options: how far back to read, follow or freeze, timestamps,
//! wrapping, a search that keeps only matching lines, and saving to a file.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// How far back to read. Every window keeps a line cap so a chatty container
/// can't blow past the output limit.
const WINDOWS: [(&str, Option<&str>, u32); 7] = [
    ("last 200 lines", None, 200),
    ("last 1000 lines", None, 1000),
    ("last 15m", Some("15m"), 10_000),
    ("last 1h", Some("1h"), 10_000),
    ("last 6h", Some("6h"), 10_000),
    ("last 24h", Some("24h"), 10_000),
    ("all, up to 10000 lines", None, 10_000),
];

#[derive(Clone)]
pub struct LogView {
    window: usize,
    pub timestamps: bool,
    pub wrap: bool,
    pub follow: bool,
    pub search: String,
    pub searching: bool,
}

impl Default for LogView {
    fn default() -> Self {
        Self {
            window: 1,
            timestamps: false,
            wrap: true,
            follow: true,
            search: String::new(),
            searching: false,
        }
    }
}

impl LogView {
    pub fn window(&self) -> &'static str {
        WINDOWS[self.window].0
    }

    /// Step the window: positive reads further back, negative less.
    pub fn widen(&mut self, delta: isize) {
        self.window = self
            .window
            .saturating_add_signed(delta)
            .min(WINDOWS.len() - 1);
    }

    /// Options shared by `docker logs` and `docker compose logs`.
    pub fn args(&self) -> Vec<String> {
        let (_, since, tail) = WINDOWS[self.window];
        let mut args = vec!["--tail".to_owned(), tail.to_string()];
        if let Some(since) = since {
            args.extend(["--since".to_owned(), since.to_owned()]);
        }
        if self.timestamps {
            args.push("--timestamps".into());
        }
        args
    }

    /// Lines that match the search, case-insensitively. All lines without one.
    pub fn filter<'a>(&self, output: &'a str) -> Vec<&'a str> {
        let needle: Vec<char> = self.search.chars().collect();
        output
            .lines()
            .filter(|line| needle.is_empty() || find(line, &needle, 0).is_some())
            .collect()
    }

    /// One-line description of the current options for the log header.
    pub fn describe(&self) -> String {
        let mut parts = vec![self.window().to_owned()];
        parts.push(if self.follow { "following" } else { "paused" }.into());
        if self.timestamps {
            parts.push("timestamps".into());
        }
        if !self.wrap {
            parts.push("no wrap".into());
        }
        parts.join(" · ")
    }
}

/// Split `line` into (text, is_match) pieces for highlighting `needle`.
pub fn highlight<'a>(line: &'a str, needle: &str) -> Vec<(&'a str, bool)> {
    if needle.is_empty() {
        return vec![(line, false)];
    }
    let needle: Vec<char> = needle.chars().collect();
    let mut pieces = Vec::new();
    let mut start = 0;
    while let Some((at, end)) = find(line, &needle, start) {
        if at > start {
            pieces.push((&line[start..at], false));
        }
        pieces.push((&line[at..end], true));
        start = end;
    }
    if start < line.len() {
        pieces.push((&line[start..], false));
    }
    pieces
}

/// Where saved logs go: `logs/` in the plugin state directory.
pub fn save_dir() -> PathBuf {
    std::env::var_os("HERDR_PLUGIN_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("logs")
}

/// Byte range of the first case-insensitive match of `needle` in `line` at or
/// after `from`. Compares one character at a time, so offsets always land on
/// character boundaries of `line` itself (lowercasing a whole line can change
/// its length: İ becomes two characters).
fn find(line: &str, needle: &[char], from: usize) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    for (at, _) in line[from..].char_indices() {
        let at = from + at;
        let mut chars = line[at..].char_indices();
        let mut end = at;
        let matched = needle.iter().all(|&wanted| match chars.next() {
            Some((offset, c)) if same(c, wanted) => {
                end = at + offset + c.len_utf8();
                true
            }
            _ => false,
        });
        if matched {
            return Some((at, end));
        }
    }
    None
}

/// Write `output` to `dir` and return the path.
pub fn save(dir: &Path, name: &str, output: &str, now: u64) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let path = dir.join(format!("{safe}-{now}.log"));
    std::fs::write(&path, output).with_context(|| format!("Could not write {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_turn_into_docker_flags() {
        let mut view = LogView::default();
        assert_eq!(view.args(), ["--tail", "1000"]);
        view.widen(2);
        view.timestamps = true;
        assert_eq!(
            view.args(),
            ["--tail", "10000", "--since", "1h", "--timestamps"]
        );
        view.widen(99);
        assert_eq!(view.window(), "all, up to 10000 lines");
        view.widen(-99);
        assert_eq!(view.window(), "last 200 lines");
    }

    #[test]
    fn search_keeps_matching_lines_and_marks_matches() {
        let view = LogView {
            search: "err".into(),
            ..LogView::default()
        };
        assert_eq!(
            view.filter("ok\nERROR one\nan error\n"),
            ["ERROR one", "an error"]
        );
        assert_eq!(
            highlight("an Error here", "err"),
            [("an ", false), ("Err", true), ("or here", false)]
        );
        // İ lowercases to a different byte length; this used to panic.
        assert_eq!(
            highlight("Kİİ ok", "k"),
            [("K", true), ("İİ o", false), ("k", true)]
        );
        // Filtering and highlighting agree outside ASCII.
        let accented = LogView {
            search: "é".into(),
            ..LogView::default()
        };
        assert_eq!(accented.filter("Échec\nok"), ["Échec"]);
        assert_eq!(highlight("Échec", "é"), [("É", true), ("chec", false)]);
    }

    #[test]
    fn saved_logs_get_a_safe_file_name() {
        let dir = std::env::temp_dir().join(format!("argus-logs-test-{}", std::process::id()));
        let path = save(&dir, "shop/web", "line\n", 42).expect("saves");
        assert_eq!(path, dir.join("shop-web-42.log"));
        assert_eq!(
            std::fs::read_to_string(&path).ok().as_deref(),
            Some("line\n")
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
