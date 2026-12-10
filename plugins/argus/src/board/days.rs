//! One sync score per local day, kept in `days.json` beside the journal, so a
//! streak survives the journal rotating and argus closing.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// A day at or above this score keeps the streak going.
pub const IN_SYNC: f64 = 0.75;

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

/// Days in a row at or above `IN_SYNC`, counting back from the newest. Days
/// with nothing to score are not in the map, so a day off never breaks it.
/// `today` only adds to the streak: it is not over, so a low score so far
/// does not end one either.
pub fn streak(scores: &BTreeMap<String, f64>, today: &str) -> usize {
    let mut count = 0;
    for (day, score) in scores.iter().rev() {
        if day.as_str() > today {
            continue;
        }
        if *score >= IN_SYNC {
            count += 1;
        } else if day != today {
            break;
        }
    }
    count
}

pub struct Days {
    path: PathBuf,
    pub scores: BTreeMap<String, f64>,
}

impl Days {
    /// The record at `path`, or an empty one when it is missing or unreadable.
    pub fn load(path: PathBuf) -> Self {
        let scores = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, scores }
    }

    /// Set `day`'s score, writing the file only when the score moved.
    pub fn record(&mut self, day: &str, score: f64) {
        let score = (score * 100.0).round() / 100.0;
        if self.scores.get(day) == Some(&score) {
            return;
        }
        self.scores.insert(day.to_owned(), score);
        // A failed write loses today's score, not the board.
        if let Ok(text) = serde_json::to_string_pretty(&self.scores) {
            let _ = std::fs::write(&self.path, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores(days: &[(&str, f64)]) -> BTreeMap<String, f64> {
        days.iter().map(|(day, s)| (day.to_string(), *s)).collect()
    }

    #[test]
    fn a_streak_counts_good_days_back_from_today() {
        let days = scores(&[
            ("2026-12-01", 0.9),
            ("2026-12-02", 0.4),
            ("2026-12-03", 0.8),
            ("2026-12-05", 1.0),
            ("2026-12-06", 0.75),
        ]);
        // 12-04 had nothing to score, so it doesn't break the run.
        assert_eq!(streak(&days, "2026-12-06"), 3);
        // A low day before today ends the run.
        assert_eq!(streak(&days, "2026-12-03"), 1);
    }

    #[test]
    fn a_slow_start_today_does_not_end_the_streak() {
        let days = scores(&[("2026-12-05", 0.9), ("2026-12-06", 0.2)]);
        assert_eq!(streak(&days, "2026-12-06"), 1);
    }

    #[test]
    fn records_round_and_persist() {
        let path = std::env::temp_dir().join(format!("argus-days-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut days = Days::load(path.clone());
        days.record("2026-12-06", 0.8333);
        let again = Days::load(path.clone());
        let _ = std::fs::remove_file(&path);
        assert_eq!(again.scores.get("2026-12-06"), Some(&0.83));
    }

    #[test]
    fn a_day_starts_at_local_midnight() {
        let (name, start) = local_day(1_796_900_000);
        assert_eq!(name.len(), 10);
        assert!(start <= 1_796_900_000 && 1_796_900_000 - start < 86_400 + 3600);
        assert_eq!(local_day(start).0, name);
    }
}
