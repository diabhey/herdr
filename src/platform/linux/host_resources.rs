//! Host memory, CPU, temperature, network, battery and disk readings for the client's
//! system widgets.

use std::path::Path;

use super::super::{BatteryReading, CpuTicks, HostResourceUsage, NetworkBytes, ResourceGauge};

pub(crate) struct HostResourceSampler;

impl HostResourceSampler {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn sample(&mut self) -> Option<HostResourceUsage> {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let (memory, swap) = parse_meminfo(&meminfo)?;
        Some(HostResourceUsage {
            memory,
            swap,
            disk: disk_gauge().unwrap_or_default(),
            cpu_ticks: std::fs::read_to_string("/proc/stat")
                .ok()
                .and_then(|text| parse_cpu_ticks(&text)),
            cpu_temperature: cpu_temperature(),
            gpu_utilization: None,
            network: std::fs::read_to_string("/proc/net/dev")
                .ok()
                .and_then(|text| parse_net_dev(&text)),
            battery: battery(),
            top_process: None,
        })
    }
}

/// Used memory is total minus `MemAvailable`, as `free` reports it.
fn parse_meminfo(text: &str) -> Option<(ResourceGauge, ResourceGauge)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kib| kib.saturating_mul(1024))
    };
    let total = field("MemTotal")?;
    let available = field("MemAvailable")?;
    let swap_total = field("SwapTotal").unwrap_or(0);
    let swap_free = field("SwapFree").unwrap_or(0);
    Some((
        ResourceGauge::new(total.saturating_sub(available), total),
        ResourceGauge::new(swap_total.saturating_sub(swap_free), swap_total),
    ))
}

/// Idle time is `idle` plus `iowait`; everything else on the `cpu` line is busy.
fn parse_cpu_ticks(text: &str) -> Option<CpuTicks> {
    let fields = text
        .lines()
        .find_map(|line| line.strip_prefix("cpu "))?
        .split_whitespace()
        .take(8)
        .map(|field| field.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let total = fields.iter().sum::<u64>();
    let idle = fields.get(3).copied().unwrap_or(0) + fields.get(4).copied().unwrap_or(0);
    Some(CpuTicks {
        busy: total.saturating_sub(idle),
        total,
    })
}

fn parse_net_dev(text: &str) -> Option<NetworkBytes> {
    let mut totals = NetworkBytes::default();
    let mut found = false;
    for line in text.lines().skip(2) {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let counters = counters.split_whitespace().collect::<Vec<_>>();
        let (Some(received), Some(sent)) = (
            counters.first().and_then(|value| value.parse::<u64>().ok()),
            counters.get(8).and_then(|value| value.parse::<u64>().ok()),
        ) else {
            continue;
        };
        totals.received = totals.received.wrapping_add(received);
        totals.sent = totals.sent.wrapping_add(sent);
        found = true;
    }
    found.then_some(totals)
}

/// The package sensor when present, else the hottest thermal zone.
fn cpu_temperature() -> Option<i16> {
    let zones = std::fs::read_dir("/sys/class/thermal").ok()?;
    let mut hottest = None::<i16>;
    for zone in zones.flatten() {
        let path = zone.path();
        let Some(millidegrees) =
            read_trimmed(&path.join("temp")).and_then(|text| text.parse::<i64>().ok())
        else {
            continue;
        };
        let celsius = (millidegrees / 1000).clamp(-100, 200) as i16;
        if read_trimmed(&path.join("type")).as_deref() == Some("x86_pkg_temp") {
            return Some(celsius);
        }
        hottest = Some(hottest.map_or(celsius, |current| current.max(celsius)));
    }
    hottest
}

fn battery() -> Option<BatteryReading> {
    let supplies = std::fs::read_dir("/sys/class/power_supply").ok()?;
    let mut battery = None;
    let mut external_power = false;
    for supply in supplies.flatten() {
        let path = supply.path();
        match read_trimmed(&path.join("type")).as_deref() {
            Some("Battery") if battery.is_none() => {
                let percent = read_trimmed(&path.join("capacity"))
                    .and_then(|text| text.parse::<u8>().ok())?;
                let status = read_trimmed(&path.join("status"));
                battery = Some(BatteryReading {
                    percent: percent.min(100),
                    charging: status.as_deref() == Some("Charging"),
                    external_power: false,
                });
            }
            Some("Mains") => {
                external_power |= read_trimmed(&path.join("online")).as_deref() == Some("1");
            }
            _ => {}
        }
    }
    battery.map(|battery| BatteryReading {
        external_power,
        ..battery
    })
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
}

fn disk_gauge() -> Option<ResourceGauge> {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: the path is NUL-terminated and `stats` is a statvfs buffer.
    if unsafe { libc::statvfs(c"/".as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs succeeded.
    let stats = unsafe { stats.assume_init() };
    let block = stats.f_frsize as u64;
    let total = (stats.f_blocks as u64).saturating_mul(block);
    let available = (stats.f_bavail as u64).saturating_mul(block);
    (total > 0).then(|| ResourceGauge::new(total.saturating_sub(available), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_used_from_available() {
        let (memory, swap) = parse_meminfo(
            "MemTotal:       16000 kB\nMemFree:  1000 kB\nMemAvailable:   4000 kB\nSwapTotal: 2000 kB\nSwapFree: 1500 kB\n",
        )
        .expect("meminfo");
        assert_eq!(memory, ResourceGauge::new(12000 * 1024, 16000 * 1024));
        assert_eq!(swap, ResourceGauge::new(500 * 1024, 2000 * 1024));
    }

    #[test]
    fn parses_cpu_ticks_with_iowait_as_idle() {
        let ticks = parse_cpu_ticks("cpu  10 2 8 70 10 0 0 0 0 0\ncpu0 1 1 1 1 1 0 0 0\n")
            .expect("cpu ticks");
        assert_eq!(
            ticks,
            CpuTicks {
                busy: 20,
                total: 100
            }
        );
    }

    #[test]
    fn sums_net_dev_without_loopback() {
        let text = "Inter-|   Receive\n face |bytes\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n  eth0: 100 1 0 0 0 0 0 0 40 1 0 0 0 0 0 0\n wlan0: 5 1 0 0 0 0 0 0 6 1 0 0 0 0 0 0\n";
        assert_eq!(
            parse_net_dev(text),
            Some(NetworkBytes {
                received: 105,
                sent: 46
            })
        );
    }
}
