//! Saved scans, one per network, so a scan at a cafe doesn't replace the one
//! from home.
//!
//! Each network's last scan lives in `networks/<key>.json` under the plugin
//! state directory. The key is the router's MAC address, since two networks
//! can share a subnet but not a router. A scan that never learned the router's
//! MAC falls back to its subnet and router address.

use crate::model::{Device, Saved};
use crate::network::Network;
use anyhow::Context;
use std::path::{Path, PathBuf};

/// The file every scan went to before scans were kept per network.
const OLD_SINGLE_SCAN: &str = "last-scan.json";

#[derive(Clone, Debug)]
pub struct Store {
    directory: PathBuf,
}

/// One saved scan in the list of networks.
pub struct Entry {
    pub saved: Saved,
}

impl Entry {
    pub fn name(&self) -> String {
        self.saved.network.as_ref().map_or_else(
            || "Unknown network".to_owned(),
            |network| name(network, &self.saved.devices),
        )
    }
}

impl Store {
    /// The store under a plugin state directory. Moves a scan saved by an
    /// older sonar into it.
    pub fn open(state_directory: &Path) -> Store {
        let store = Store {
            directory: state_directory.join("networks"),
        };
        let old = state_directory.join(OLD_SINGLE_SCAN);
        if let Ok(saved) = Saved::load(&old)
            && saved.network.is_some()
            && store.save(&saved).is_ok()
        {
            let _ = std::fs::remove_file(&old);
        }
        store
    }

    pub fn save(&self, saved: &Saved) -> anyhow::Result<()> {
        let network = saved
            .network
            .as_ref()
            .context("a scan with no network can't be saved")?;
        saved.save(&self.path(network, &saved.devices))
    }

    /// Where the scan of this network is saved, or will be.
    pub fn path(&self, network: &Network, devices: &[Device]) -> PathBuf {
        self.directory
            .join(format!("{}.json", key(network, devices)))
    }

    /// Every saved scan, most recent first. Files that don't parse are skipped.
    pub fn list(&self) -> Vec<Entry> {
        let Ok(files) = std::fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut entries: Vec<Entry> = files
            .filter_map(Result::ok)
            .map(|file| file.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter_map(|path| Saved::load(&path).ok())
            .filter(|saved| saved.network.is_some())
            .map(|saved| Entry { saved })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.saved.finished_at));
        entries
    }

    /// The last scan of this network, if there is one.
    pub fn find(&self, network: &Network) -> Option<Saved> {
        self.list()
            .into_iter()
            .find(|entry| {
                entry
                    .saved
                    .network
                    .as_ref()
                    .is_some_and(|saved| same_network(saved, &entry.saved.devices, network))
            })
            .map(|entry| entry.saved)
    }

    /// The most recent scan of any network.
    pub fn latest(&self) -> Option<Saved> {
        self.list().into_iter().next().map(|entry| entry.saved)
    }
}

/// The router's MAC, from the network or, for scans saved before sonar
/// recorded it there, from the router's row in the scan.
fn router_mac<'a>(network: &'a Network, devices: &'a [Device]) -> Option<&'a str> {
    network.gateway_mac.as_deref().or_else(|| {
        devices
            .iter()
            .find(|device| Some(device.address) == network.gateway && !device.mac.is_empty())
            .map(|device| device.mac.as_str())
    })
}

fn key(network: &Network, devices: &[Device]) -> String {
    match router_mac(network, devices) {
        Some(mac) => format!("router-{}", mac.replace(':', "-")),
        None => format!(
            "subnet-{}-{}-via-{}",
            network.base,
            network.prefix,
            network
                .gateway
                .map_or_else(|| "none".to_owned(), |gateway| gateway.to_string())
        ),
    }
}

/// Whether a scan's network, with the devices it found, is the network `here`.
pub fn same_network(saved: &Network, devices: &[Device], here: &Network) -> bool {
    match (router_mac(saved, devices), here.gateway_mac.as_deref()) {
        (Some(saved_mac), Some(here_mac)) => saved_mac == here_mac,
        _ => {
            saved.base == here.base && saved.prefix == here.prefix && saved.gateway == here.gateway
        }
    }
}

/// What to call a network: its Wi-Fi name when known, otherwise the router's
/// own name from the scan, otherwise its subnet.
pub fn name(network: &Network, devices: &[Device]) -> String {
    if let Some(ssid) = &network.ssid {
        return ssid.clone();
    }
    let router = devices
        .iter()
        .find(|device| Some(device.address) == network.gateway);
    match router {
        Some(router) if !router.hostname.is_empty() => router.hostname.clone(),
        Some(router) if !router.vendor.is_empty() && router.vendor != "Unknown maker" => {
            format!("{} router", router.vendor)
        }
        _ => format!("Network {}", network.cidr()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Depth, Device, Status};
    use std::net::Ipv4Addr;

    fn network(router_mac: Option<&str>) -> Network {
        Network {
            interface: "en0".to_owned(),
            base: Ipv4Addr::new(192, 168, 1, 0),
            prefix: 24,
            own_address: Ipv4Addr::new(192, 168, 1, 20),
            own_mac: None,
            gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
            vpn: None,
            gateway_mac: router_mac.map(str::to_owned),
            ssid: None,
        }
    }

    fn router(mac: &str, hostname: &str) -> Device {
        Device {
            address: Ipv4Addr::new(192, 168, 1, 1),
            mac: mac.to_owned(),
            vendor: "ASUSTek Computer".to_owned(),
            hostname: hostname.to_owned(),
            ports: Vec::new(),
            unanswered: None,
            scanned: Some(Depth::Common),
            answered: true,
            status: Status::Settled,
        }
    }

    fn scan(network: Network, devices: Vec<Device>, finished_at: i64) -> Saved {
        Saved {
            network: Some(network),
            devices,
            finished_at: Some(finished_at),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("sonar-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn two_networks_on_the_same_subnet_keep_separate_scans() {
        let directory = scratch("separate");
        let store = Store::open(&directory);
        let home = network(Some("7c:10:c9:8a:bb:01"));
        let cafe = network(Some("00:1a:2b:3c:4d:5e"));
        store
            .save(&scan(
                home.clone(),
                vec![router("7c:10:c9:8a:bb:01", "attic")],
                100,
            ))
            .unwrap();
        store
            .save(&scan(
                cafe.clone(),
                vec![router("00:1a:2b:3c:4d:5e", "")],
                200,
            ))
            .unwrap();

        assert_eq!(store.list().len(), 2);
        let found = store.find(&home).unwrap();
        assert_eq!(found.finished_at, Some(100));
        assert_eq!(name(&home, &found.devices), "attic");
        assert_eq!(store.find(&cafe).unwrap().finished_at, Some(200));
        // Most recent first.
        assert_eq!(store.latest().unwrap().finished_at, Some(200));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn an_older_single_scan_moves_into_the_store_under_its_routers_mac() {
        let directory = scratch("move");
        // Saved before the network recorded the router's MAC.
        scan(network(None), vec![router("7c:10:c9:8a:bb:01", "")], 100)
            .save(&directory.join(OLD_SINGLE_SCAN))
            .unwrap();
        let store = Store::open(&directory);
        assert!(!directory.join(OLD_SINGLE_SCAN).exists());
        assert!(
            directory
                .join("networks/router-7c-10-c9-8a-bb-01.json")
                .exists()
        );
        // Found again once the network knows its router's MAC.
        let found = store.find(&network(Some("7c:10:c9:8a:bb:01"))).unwrap();
        assert_eq!(
            name(found.network.as_ref().unwrap(), &found.devices),
            "ASUSTek Computer router"
        );
        assert!(store.find(&network(Some("00:1a:2b:3c:4d:5e"))).is_none());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_wifi_name_wins_over_the_routers_name() {
        let mut home = network(Some("7c:10:c9:8a:bb:01"));
        home.ssid = Some("Attic 5G".to_owned());
        let devices = [router("7c:10:c9:8a:bb:01", "attic")];
        assert_eq!(name(&home, &devices), "Attic 5G");
        assert_eq!(name(&network(None), &[]), "Network 192.168.1.0/24");
    }
}
