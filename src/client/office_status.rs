//! Read today's Argus spend on a background thread. Old game saves contain
//! a balance called `cash`, which has no relation to session usage.

use std::path::Path;
use std::time::Duration;

use super::*;

const READ_INTERVAL: Duration = Duration::from_secs(2);

pub(super) fn watch(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
) {
    let path = crate::plugin_paths::plugin_state_dir("argus").join("office.json");
    std::thread::spawn(move || {
        let mut previous = None;
        while !should_quit.load(Ordering::Acquire) {
            let cents = read_cents(&path);
            if cents != previous {
                previous = cents;
                if event_tx
                    .blocking_send(ClientLoopEvent::OfficeSpend(cents))
                    .is_err()
                {
                    break;
                }
            }
            std::thread::sleep(READ_INTERVAL);
        }
    });
}

fn read_cents(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    cents_of(&text)
}

fn cents_of(text: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let spent = value.get("spent_today")?.as_f64()?;
    Some((spent.max(0.0) * 100.0).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_todays_spend_rounded_like_argus() {
        assert_eq!(cents_of(r#"{"spent_today":6.029,"cash":90}"#), Some(603));
        assert_eq!(cents_of(r#"{"spent_today":0.29}"#), Some(29));
        assert_eq!(cents_of(r#"{"spent_today":-1}"#), Some(0));
        assert_eq!(cents_of(r#"{"version":1,"cash":6.02}"#), None);
        assert_eq!(cents_of(r#"{"spent_today":"bad","cash":10}"#), None);
        assert_eq!(cents_of("not json"), None);
    }
}
