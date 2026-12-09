//! Devices, ports, and the saved copy of the last scan.

use crate::network::Network;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::Path;

/// How many ports to check on each device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Depth {
    Common,
    #[default]
    Top1000,
    All,
}

impl Depth {
    pub fn label(self) -> &'static str {
        match self {
            Depth::Common => "Common 100",
            Depth::Top1000 => "Top 1,000",
            Depth::All => "All 65,535",
        }
    }

    pub fn nmap_flags(self) -> &'static [&'static str] {
        match self {
            Depth::Common => &["--top-ports", "100", "--host-timeout", "5m"],
            Depth::Top1000 => &["--top-ports", "1000", "--host-timeout", "15m"],
            Depth::All => &["-p-", "--max-retries", "2", "--host-timeout", "60m"],
        }
    }

    pub fn next(self) -> Depth {
        match self {
            Depth::Common => Depth::Top1000,
            Depth::Top1000 => Depth::All,
            Depth::All => Depth::Common,
        }
    }

    /// The `--depth` value that [`Depth::parse`] reads back.
    pub fn flag(self) -> &'static str {
        match self {
            Depth::Common => "common",
            Depth::Top1000 => "top1000",
            Depth::All => "all",
        }
    }

    pub fn parse(text: &str) -> Option<Depth> {
        match text {
            "common" => Some(Depth::Common),
            "top1000" => Some(Depth::Top1000),
            "all" => Some(Depth::All),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Port {
    pub number: u16,
    /// nmap's service name, such as `http` or `ssl/https-alt`.
    pub service: String,
    /// Product and version, when the service identified itself.
    pub detected: String,
}

/// The ports nmap didn't list one by one, such as "994 filtered".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unanswered {
    pub state: String,
    pub count: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Nothing in flight; the device shows its last results, if any.
    #[default]
    Settled,
    Queued,
    /// First pass: finding which ports are open.
    Scanning,
    /// Second pass: the open ports are on screen, nmap is asking each one
    /// what runs there.
    Identifying,
    /// Carries the whole sentence to show, since either pass can fail.
    Failed(String),
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub address: Ipv4Addr,
    pub mac: String,
    pub vendor: String,
    pub hostname: String,
    pub ports: Vec<Port>,
    pub unanswered: Option<Unanswered>,
    /// Depth of the scan the ports came from. `None` until one finishes.
    pub scanned: Option<Depth>,
    /// The device replied to at least one probe, by accepting or refusing it.
    #[serde(default)]
    pub answered: bool,
    #[serde(skip)]
    pub status: Status,
}

impl Device {
    /// The hostname, or a placeholder for devices that don't announce one.
    pub fn label(&self) -> &str {
        if self.hostname.is_empty() {
            "(no name)"
        } else {
            &self.hostname
        }
    }

    pub fn port(&self, number: u16) -> Option<&Port> {
        self.ports.iter().find(|port| port.number == number)
    }

    /// Whether this device has replied to this Mac. Scans saved before
    /// `answered` existed only show it through an open port or closed ones.
    pub fn replied(&self) -> bool {
        self.answered
            || !self.ports.is_empty()
            || self
                .unanswered
                .as_ref()
                .is_some_and(|rest| rest.state == "closed")
    }

    /// Fill in what service detection learned. The first pass decides which
    /// ports are open, so a port missing from `identified` stays as it was.
    pub fn identify(&mut self, identified: Vec<Port>) {
        for port in identified {
            if let Some(known) = self
                .ports
                .iter_mut()
                .find(|known| known.number == port.number)
            {
                *known = port;
            }
        }
    }

    /// What the device is, where the scan makes that clear.
    pub fn role(&self, network: Option<&Network>) -> Option<&'static str> {
        if network.is_some_and(|network| network.gateway == Some(self.address)) {
            Some("Router")
        } else if network.is_some_and(|network| network.own_address == self.address) {
            Some("This Mac")
        } else if self.port(62078).is_some() {
            Some("iPhone or iPad")
        } else {
            None
        }
    }
}

/// Whether the Wi-Fi keeps its devices from reaching each other, judged from
/// who replied to the scan. Cafes and hotels often turn this on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Isolation {
    /// At least one device other than the router replied to this Mac.
    Off { answered: usize, others: usize },
    /// Other devices are there, and none replied to anything. A VPN that
    /// blocks local traffic produces the same silence.
    LooksOn { others: usize, behind_vpn: bool },
    /// Only the router and this Mac were found, so there was nobody to test.
    Unknown,
}

impl Isolation {
    /// `None` until a scan has had every device's first pass, unless a reply
    /// has already settled it.
    pub fn judge(devices: &[Device], network: Option<&Network>) -> Option<Isolation> {
        let network = network?;
        let is_router = |device: &&Device| Some(device.address) == network.gateway;
        let router_mac = devices
            .iter()
            .find(is_router)
            .map(|device| device.mac.as_str());
        let others: Vec<&Device> = devices
            .iter()
            .filter(|device| !is_router(device) && device.address != network.own_address)
            .collect();
        // Some networks have the router answer for every address. A reply from
        // its MAC says nothing about the device behind it.
        let answered = others
            .iter()
            .filter(|device| device.replied() && Some(device.mac.as_str()) != router_mac)
            .count();
        if answered > 0 {
            return Some(Isolation::Off {
                answered,
                others: others.len(),
            });
        }
        let waiting = devices.iter().any(|device| match device.status {
            Status::Queued | Status::Scanning => true,
            Status::Failed(_) => false,
            _ => device.scanned.is_none(),
        });
        if waiting || devices.is_empty() {
            return None;
        }
        Some(if others.is_empty() {
            Isolation::Unknown
        } else {
            Isolation::LooksOn {
                others: others.len(),
                behind_vpn: network.vpn.is_some(),
            }
        })
    }

    pub fn describe(self) -> String {
        match self {
            Isolation::Off { answered, others } => {
                format!("Device isolation off: {answered} of {others} answered this Mac")
            }
            Isolation::LooksOn {
                others,
                behind_vpn: false,
            } => format!("Device isolation looks on: none of {others} answered this Mac"),
            Isolation::LooksOn {
                others,
                behind_vpn: true,
            } => format!(
                "Device isolation looks on, unless the VPN blocks local devices: none of {others} answered this Mac"
            ),
            Isolation::Unknown => "Device isolation unknown: no other devices found".to_owned(),
        }
    }
}

/// The last scan, kept under the plugin state directory so the grid has
/// something to show the moment it opens.
#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    pub network: Option<Network>,
    pub devices: Vec<Device>,
    pub finished_at: Option<i64>,
}

impl Saved {
    pub fn load(path: &Path) -> anyhow::Result<Saved> {
        if !path.exists() {
            return Ok(Saved::default());
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("creating {}", directory.display()))?;
        }
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Network {
        Network {
            interface: "en0".to_owned(),
            base: Ipv4Addr::new(192, 168, 50, 0),
            prefix: 24,
            own_address: Ipv4Addr::new(192, 168, 50, 208),
            own_mac: None,
            gateway: Some(Ipv4Addr::new(192, 168, 50, 1)),
            vpn: None,
            gateway_mac: None,
            ssid: None,
        }
    }

    fn device(last_octet: u8, mac: &str, answered: bool) -> Device {
        Device {
            address: Ipv4Addr::new(192, 168, 50, last_octet),
            mac: mac.to_owned(),
            vendor: String::new(),
            hostname: String::new(),
            ports: Vec::new(),
            unanswered: None,
            scanned: Some(Depth::Common),
            answered,
            status: Status::Settled,
        }
    }

    fn router() -> Device {
        device(1, "7c:10:c9:8a:bb:01", true)
    }

    fn this_mac() -> Device {
        device(208, "3a:04:f4:aa:bb:06", true)
    }

    #[test]
    fn one_reply_from_another_device_means_isolation_is_off() {
        let devices = [
            router(),
            device(50, "4c:56:9d:0f:bb:04", false),
            device(53, "ce:7f:6c:aa:bb:07", true),
            this_mac(),
        ];
        assert_eq!(
            Isolation::judge(&devices, Some(&home())),
            Some(Isolation::Off {
                answered: 1,
                others: 2
            })
        );
    }

    #[test]
    fn silent_neighbours_mean_isolation_looks_on() {
        let devices = [
            router(),
            device(50, "4c:56:9d:0f:bb:04", false),
            device(53, "ce:7f:6c:aa:bb:07", false),
            this_mac(),
        ];
        assert_eq!(
            Isolation::judge(&devices, Some(&home())),
            Some(Isolation::LooksOn {
                others: 2,
                behind_vpn: false
            })
        );
    }

    #[test]
    fn replies_from_the_routers_own_mac_do_not_count() {
        // The router answers for .50, so the reply proves nothing about .50.
        let devices = [router(), device(50, "7c:10:c9:8a:bb:01", true), this_mac()];
        assert_eq!(
            Isolation::judge(&devices, Some(&home())),
            Some(Isolation::LooksOn {
                others: 1,
                behind_vpn: false
            })
        );
    }

    #[test]
    fn silence_behind_a_vpn_is_reported_with_that_caveat() {
        let network = Network {
            vpn: Some("utun8".to_owned()),
            ..home()
        };
        let devices = [router(), device(50, "4c:56:9d:0f:bb:04", false), this_mac()];
        let verdict = Isolation::judge(&devices, Some(&network)).unwrap();
        assert_eq!(
            verdict,
            Isolation::LooksOn {
                others: 1,
                behind_vpn: true
            }
        );
        assert!(
            verdict
                .describe()
                .contains("unless the VPN blocks local devices")
        );
    }

    #[test]
    fn the_router_and_this_mac_alone_cannot_settle_it() {
        assert_eq!(
            Isolation::judge(&[router(), this_mac()], Some(&home())),
            Some(Isolation::Unknown)
        );
    }

    #[test]
    fn silence_is_not_judged_until_every_device_has_been_scanned() {
        let mut queued = device(53, "ce:7f:6c:aa:bb:07", false);
        queued.status = Status::Queued;
        let devices = [
            router(),
            device(50, "4c:56:9d:0f:bb:04", false),
            queued,
            this_mac(),
        ];
        assert_eq!(Isolation::judge(&devices, Some(&home())), None);
        assert_eq!(Isolation::judge(&devices, None), None);
    }
}
