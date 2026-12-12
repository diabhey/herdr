//! Money made. Nobody can read this from a transcript, so it comes from
//! `income.toml` in the plugin config folder, which only you write:
//!
//! ```toml
//! [[income]]
//! date = "2026-12-01"
//! amount = 1200
//! floor = "work"        # optional: the floor's id
//! note = "Invoice 12"   # optional
//! ```
//!
//! Without the file the board room says nothing is recorded. It never shows
//! a zero it didn't read.

use anyhow::{Result, bail};
use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub amount: f64,
    /// The floor it was earned on, by id. None: the building as a whole.
    pub floor: Option<String>,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Income {
    pub entries: Vec<Entry>,
    /// Why the file doesn't read, when it doesn't.
    pub trouble: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    income: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    date: String,
    amount: f64,
    floor: Option<String>,
    #[serde(default)]
    note: String,
}

fn is_day(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

pub fn parse(text: &str) -> Result<Vec<Entry>> {
    let raw: RawFile = toml::from_str(text)?;
    let mut entries = Vec::new();
    for entry in raw.income {
        if !is_day(&entry.date) {
            bail!("date {:?} is not YYYY-MM-DD", entry.date);
        }
        if !entry.amount.is_finite() {
            bail!("the amount on {} is not a number", entry.date);
        }
        entries.push(Entry {
            day: entry.date,
            amount: entry.amount,
            floor: entry.floor.filter(|floor| !floor.trim().is_empty()),
            note: entry.note,
        });
    }
    Ok(entries)
}

/// The file's name in the plugin config folder.
pub const FILE: &str = "income.toml";

/// Append one validated record without replacing the user's comments or other entries.
pub fn record(config_dir: &Path, day: &str, floor: Option<&str>, amount: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let value: f64 = amount
        .parse()
        .map_err(|_| anyhow::anyhow!("Enter a USD amount"))?;
    if !value.is_finite()
        || value == 0.
        || amount
            .split_once('.')
            .is_some_and(|(_, part)| part.len() > 2)
        || !amount
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-'))
    {
        bail!("Enter a nonzero amount with at most two decimal places");
    }
    let mut entry = format!("\n[[income]]\ndate = \"{day}\"\namount = {value:.2}\n");
    if let Some(id) = floor {
        entry.push_str(&format!("floor = {}\n", serde_json::to_string(id)?));
    }
    std::fs::create_dir_all(config_dir)?;
    let path = config_dir.join(FILE);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&path)?;
    let previous = std::fs::read_to_string(path)?;
    parse(&(previous + &entry))?;
    file.write_all(entry.as_bytes())?;
    Ok(())
}

pub fn load(config_dir: &Path) -> Income {
    let path = config_dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Income::default(),
        Err(error) => {
            return Income {
                entries: Vec::new(),
                trouble: Some(format!("{FILE} can't be read: {error}")),
            };
        }
    };
    match parse(&text) {
        Ok(entries) => Income {
            entries,
            trouble: None,
        },
        Err(error) => Income {
            entries: Vec::new(),
            trouble: Some(format!("{FILE} doesn't read: {error:#}")),
        },
    }
}

impl Income {
    /// What was made from `since` (a day, inclusive) on: on one floor, or in
    /// the whole building. None when nothing is recorded at all, which is not
    /// the same as nothing made.
    pub fn made(&self, floor: Option<&str>, since: &str) -> Option<f64> {
        if self.entries.is_empty() {
            return None;
        }
        Some(
            self.entries
                .iter()
                .filter(|entry| entry.day.as_str() >= since)
                .filter(|entry| floor.is_none() || entry.floor.as_deref() == floor)
                .map(|entry| entry.amount)
                .sum(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn income_adds_up_by_floor_and_day() {
        let income = Income {
            entries: parse(
                r#"
[[income]]
date = "2026-11-01"
amount = 500
floor = "work"

[[income]]
date = "2026-12-05"
amount = 1200.50
floor = "work"
note = "Invoice 12"

[[income]]
date = "2026-12-06"
amount = 40
"#,
            )
            .expect("parses"),
            trouble: None,
        };
        assert_eq!(income.made(None, "2026-12-01"), Some(1240.5));
        assert_eq!(income.made(Some("work"), "2026-12-01"), Some(1200.5));
        assert_eq!(income.made(Some("work"), "2026-01-01"), Some(1700.5));
        // A floor with nothing recorded made nothing; that is a real zero.
        assert_eq!(income.made(Some("personal"), "2026-01-01"), Some(0.0));
    }

    #[test]
    fn nothing_recorded_is_not_zero_and_a_bad_file_says_so() {
        assert_eq!(Income::default().made(None, "2026-01-01"), None);
        assert!(parse("[[income]]\ndate = \"Dec 5\"\namount = 1\n").is_err());
        assert!(parse("[[income]]\ndate = \"2026-12-05\"\n").is_err());
        assert!(parse("[[income]]\ndate = \"2026-12-05\"\namount = 1\nwho = \"x\"\n").is_err());
        let dir = std::env::temp_dir().join(format!("argus-income-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert_eq!(load(&dir), Income::default());
        record(&dir, "2026-12-05", Some("work"), "52.50").expect("save");
        record(&dir, "2026-12-05", None, "-2.50").expect("refund");
        assert_eq!(load(&dir).made(None, "2026-12-01"), Some(50.));
        assert!(record(&dir, "2026-12-05", None, "0.001").is_err());
        std::fs::write(dir.join(FILE), "[[income]]\ndate = 5\n").expect("write");
        assert!(record(&dir, "2026-12-05", None, "30").is_err());
        let broken = load(&dir);
        assert!(broken.entries.is_empty());
        assert!(
            broken
                .trouble
                .is_some_and(|trouble| trouble.starts_with("income.toml doesn't read"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
