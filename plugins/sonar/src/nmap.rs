//! Run nmap and read its grepable output.

use crate::model::{Depth, Port, Unanswered};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// How long service detection may spend on one device's open ports.
const IDENTIFY_TIMEOUT: &str = "10m";

/// Why an nmap run produced no result.
#[derive(Debug)]
pub enum Stop {
    Cancelled,
    Failed(String),
}

/// Stops a scan: sets a flag workers check and kills every running nmap.
#[derive(Clone, Default)]
pub struct Canceller {
    stopped: Arc<AtomicBool>,
    children: Arc<Mutex<HashMap<u32, Child>>>,
}

impl Canceller {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let mut children = self.children.lock().unwrap_or_else(PoisonError::into_inner);
        for child in children.values_mut() {
            // Already-exited children return an error here; nothing to do.
            let _ = child.kill();
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// nmap on PATH, or in the places Homebrew and the system put it. Panes
/// inherit the herdr server's PATH, which may be shorter than a login shell's.
pub fn binary() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    on_path
        .into_iter()
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from))
        .map(|directory| directory.join("nmap"))
        .find(|candidate| candidate.is_file())
}

/// Run nmap with grepable output on stdout and return that output.
pub fn run(binary: &Path, arguments: &[&str], canceller: &Canceller) -> Result<String, Stop> {
    if canceller.stopped() {
        return Err(Stop::Cancelled);
    }
    let mut child = Command::new(binary)
        .args(arguments)
        .args(["-oG", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Stop::Failed(format!("Couldn't start nmap: {error}")))?;
    let mut stdout = child.stdout.take().expect("stdout was piped");
    let mut stderr = child.stderr.take().expect("stderr was piped");
    let process_id = child.id();
    canceller
        .children
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(process_id, child);

    // Drain stderr on its own thread so a chatty nmap can't fill the pipe and stall.
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let mut text = String::new();
    let read = stdout.read_to_string(&mut text);

    let child = canceller
        .children
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&process_id);
    let status = child.map(|mut child| child.wait());
    let errors = errors.join().unwrap_or_default();

    if canceller.stopped() {
        return Err(Stop::Cancelled);
    }
    if let Err(error) = read {
        return Err(Stop::Failed(format!(
            "Couldn't read nmap's output: {error}"
        )));
    }
    match status {
        Some(Ok(status)) if status.success() => Ok(text),
        Some(Ok(status)) => Err(Stop::Failed(
            errors
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .map_or_else(|| format!("nmap exited with {status}."), str::to_owned),
        )),
        Some(Err(error)) => Err(Stop::Failed(format!("Couldn't wait for nmap: {error}"))),
        None => Err(Stop::Failed("Lost track of the nmap process.".to_owned())),
    }
}

/// What a port scan learned about one device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostScan {
    pub hostname: String,
    pub ports: Vec<Port>,
    pub unanswered: Option<Unanswered>,
    /// The device replied to at least one probe, by accepting or refusing it.
    /// A device that only drops probes never sets this.
    pub answered: bool,
}

/// First pass: a TCP connect scan that only finds which ports are open. Service
/// names come from nmap's port table. `-Pn` because the device is already
/// known to be there and phones ignore pings.
pub fn scan_ports(
    binary: &Path,
    address: Ipv4Addr,
    depth: Depth,
    canceller: &Canceller,
) -> Result<HostScan, Stop> {
    let address = address.to_string();
    let arguments: Vec<&str> = ["-Pn", "-sT", "-T4"]
        .into_iter()
        .chain(depth.nmap_flags().iter().copied())
        .chain([address.as_str()])
        .collect();
    let text = run(binary, &arguments, canceller)?;
    parse_host(&text).map_err(Stop::Failed)
}

/// Second pass: light service detection on ports the first pass found open.
/// This is the slow part of a scan, so it runs after the grid is filled in.
/// `-n` because the first pass already looked up the hostname.
pub fn identify_ports(
    binary: &Path,
    address: Ipv4Addr,
    open: &[u16],
    canceller: &Canceller,
) -> Result<Vec<Port>, Stop> {
    let address = address.to_string();
    let port_list = open
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let arguments = [
        "-Pn",
        "-n",
        "-sT",
        "-sV",
        "--version-light",
        "-T4",
        "--host-timeout",
        IDENTIFY_TIMEOUT,
        "-p",
        &port_list,
        &address,
    ];
    let text = run(binary, &arguments, canceller)?;
    parse_host(&text)
        .map(|scan| scan.ports)
        .map_err(|_| Stop::Failed("nmap ran out of time.".to_owned()))
}

/// Read one host's results from grepable output, where each `Host:` line holds
/// tab-separated fields:
///
/// ```text
/// Host: 192.168.50.1 (router)\tPorts: 53/open/tcp//domain//Cloudflare public DNS/, 80/open/tcp//http?///\tIgnored State: filtered (994)
/// ```
pub fn parse_host(text: &str) -> Result<HostScan, String> {
    let mut scan = HostScan::default();
    let fields = text
        .lines()
        .filter(|line| line.starts_with("Host: "))
        .flat_map(|line| line.split('\t'));
    for field in fields {
        if let Some(host) = field.strip_prefix("Host: ") {
            let hostname = host
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map_or("", |(name, _)| name);
            if !hostname.is_empty() {
                scan.hostname = hostname.to_owned();
            }
        } else if let Some(ports) = field.strip_prefix("Ports: ") {
            scan.ports = ports.split(", ").filter_map(parse_port).collect();
            scan.answered |= ports
                .split(", ")
                .any(|entry| matches!(entry.trim().split('/').nth(1), Some("open" | "closed")));
        } else if let Some(ignored) = field.strip_prefix("Ignored State: ") {
            scan.unanswered = ignored.split_once(" (").and_then(|(state, count)| {
                Some(Unanswered {
                    state: state.to_owned(),
                    count: count.trim_end_matches(')').parse().ok()?,
                })
            });
            scan.answered |= ignored.starts_with("closed ");
        } else if field.trim() == "Status: Timeout" {
            return Err("nmap gave up on this device. Try a shallower depth.".to_owned());
        }
    }
    scan.ports.sort_by_key(|port| port.number);
    Ok(scan)
}

/// One entry is `number/state/protocol/owner/service/rpc/version/`. nmap
/// swaps any `/` inside a value for `|`, so `ssl|https-alt` is TLS around
/// https-alt, and a trailing `?` marks a guess from the port number alone.
fn parse_port(entry: &str) -> Option<Port> {
    let parts: Vec<&str> = entry.trim().split('/').collect();
    if parts.get(1) != Some(&"open") {
        return None;
    }
    Some(Port {
        number: parts.first()?.parse().ok()?,
        service: Some(parts.get(4).unwrap_or(&"").trim_end_matches('?'))
            .filter(|service| *service != "unknown")
            .unwrap_or_default()
            .replace('|', "/"),
        detected: parts.get(6).unwrap_or(&"").replace('|', "/"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_ports_hostname_and_ignored_state_are_read() {
        let text = "\
# Nmap 7.99 scan initiated as: nmap -Pn -sT -sV -oG - 192.168.50.1
Host: 192.168.50.1 (ZenWiFi_XT8-AB01)\tStatus: Up
Host: 192.168.50.1 (ZenWiFi_XT8-AB01)\tPorts: 8443/open/tcp//ssl|https-alt?///, 53/open/tcp//domain//Cloudflare public DNS/, 22/closed/tcp//ssh///\tIgnored State: filtered (994)
# Nmap done at Thu Dec  3 18:39:29 2026 -- 1 IP address (1 host up) scanned in 12.01 seconds
";
        let scan = parse_host(text).unwrap();
        assert_eq!(scan.hostname, "ZenWiFi_XT8-AB01");
        assert_eq!(
            scan.ports,
            vec![
                Port {
                    number: 53,
                    service: "domain".to_owned(),
                    detected: "Cloudflare public DNS".to_owned()
                },
                Port {
                    number: 8443,
                    service: "ssl/https-alt".to_owned(),
                    detected: String::new()
                },
            ]
        );
        assert_eq!(
            scan.unanswered,
            Some(Unanswered {
                state: "filtered".to_owned(),
                count: 994
            })
        );
    }

    #[test]
    fn a_ports_only_scan_names_services_without_detecting_them() {
        let text = "Host: 192.168.50.1 (ZenWiFi_XT8-AB01)\tPorts: 53/open/tcp//domain///, 9100/open/tcp//jetdirect///\tIgnored State: filtered (98)\n";
        let scan = parse_host(text).unwrap();
        assert_eq!(
            scan.ports,
            vec![
                Port {
                    number: 53,
                    service: "domain".to_owned(),
                    detected: String::new()
                },
                Port {
                    number: 9100,
                    service: "jetdirect".to_owned(),
                    detected: String::new()
                },
            ]
        );
    }

    #[test]
    fn a_refusal_counts_as_an_answer_and_silence_does_not() {
        let refused_everything = "Host: 192.168.50.9 ()\tStatus: Up\tIgnored State: closed (100)\n";
        assert!(parse_host(refused_everything).unwrap().answered);
        let refused_one =
            "Host: 192.168.50.9 ()\tPorts: 22/closed/tcp//ssh///\tIgnored State: filtered (99)\n";
        let scan = parse_host(refused_one).unwrap();
        assert!(scan.answered && scan.ports.is_empty());
        let silent = "Host: 192.168.50.9 ()\tStatus: Up\tIgnored State: filtered (100)\n";
        assert!(!parse_host(silent).unwrap().answered);
    }

    #[test]
    fn a_silent_host_has_no_ports_and_no_name() {
        let text = "Host: 192.168.50.32 ()\tStatus: Up\nHost: 192.168.50.32 ()\tStatus: Up\tIgnored State: filtered (1000)\n";
        let scan = parse_host(text).unwrap();
        assert_eq!(scan.hostname, "");
        assert!(scan.ports.is_empty());
        assert_eq!(scan.unanswered.unwrap().count, 1000);
    }

    #[test]
    fn a_host_timeout_is_an_error() {
        let text = "Host: 192.168.50.32 ()\tStatus: Timeout\n";
        assert!(parse_host(text).unwrap_err().contains("gave up"));
    }
}
