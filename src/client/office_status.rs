//! Reads the dollar figure for the sidebar's office row. The argus plugin writes
//! `office.json` in its state directory; `cash` there is what its sessions spent
//! today at API list prices.
//!
//! The file is read on this thread every couple of seconds, never while rendering.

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
                    .blocking_send(ClientLoopEvent::OfficeCash(cents))
                    .is_err()
                {
                    break;
                }
            }
            std::thread::sleep(READ_INTERVAL);
        }
    });
}

/// The office's cash in cents, or None without a readable save.
fn read_cents(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    cents_of(&text)
}

fn cents_of(text: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let cash = value.get("cash")?.as_f64()?;
    Some((cash.max(0.0) * 100.0).floor() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cash_in_cents() {
        assert_eq!(cents_of(r#"{"version":1,"cash":6.029}"#), Some(602));
        assert_eq!(cents_of(r#"{"cash":-1}"#), Some(0));
        assert_eq!(cents_of(r#"{"version":1}"#), None);
        assert_eq!(cents_of("not json"), None);
    }
}
