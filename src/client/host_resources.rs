use super::*;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

/// Samples host resources off the render path, once per interval per client, and turns
/// cumulative counters into rates.
pub(super) fn watch(
    event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    should_quit: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut sampler = crate::platform::HostResourceSampler::new();
        let mut previous = None;
        while !should_quit.load(Ordering::Acquire) {
            let now = std::time::Instant::now();
            if let Some(usage) = sampler.sample() {
                let readings = shell::SystemReadings::derive(
                    previous
                        .as_ref()
                        .map(|(usage, at): &(_, std::time::Instant)| {
                            (usage, now.duration_since(*at))
                        }),
                    usage.clone(),
                );
                previous = Some((usage, now));
                if event_tx
                    .blocking_send(ClientLoopEvent::SystemReadings(readings))
                    .is_err()
                {
                    break;
                }
            }
            std::thread::sleep(SAMPLE_INTERVAL);
        }
    });
}
