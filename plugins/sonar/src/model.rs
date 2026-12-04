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
