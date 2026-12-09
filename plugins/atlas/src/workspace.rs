//! `atlas workspace`: a directory per network, for the terminal that opens
//! beside the grid. Notes, scripts and agent sessions about a network stay
//! together, and the network's saved scan is linked in for an agent to read.

use crate::model::Device;
use crate::network::{self, Network, Vendors};
use crate::nmap;
use crate::store::{self, Store};
use anyhow::Context;
use std::path::{Path, PathBuf};

/// Written into each directory, so a second router with the same name gets a
/// directory of its own instead of sharing this one.
const MARKER: &str = ".atlas-network";
/// The marker atlas wrote while it was called sonar; such a directory is taken over.
const LEGACY_MARKER: &str = ".sonar-network";
/// The link to the network's saved scan.
const SCAN_LINK: &str = "atlas-scan.json";
const LEGACY_SCAN_LINK: &str = "sonar-scan.json";
/// Keeps the directory out of git when the root is a repository.
const GITIGNORE: &str = ".gitignore";

/// Create, or find, the directory under `root` for the network this Mac is
/// on, and return its path.
pub fn prepare(root: &Path, store: Option<&Store>) -> anyhow::Result<PathBuf> {
    let network = network::detect()?;
    let saved = store.and_then(|store| store.find(&network));
    let name = match &saved {
        Some(saved) => store::name(&network, &saved.devices),
        None => store::name(&network, &[router_guess(&network)]),
    };
    let identity = network
        .gateway_mac
        .clone()
        .unwrap_or_else(|| format!("{} via {:?}", network.cidr(), network.gateway));
    let directory = claim(root, &slug(&name), &identity)?;
    ignore_in_git(&directory)?;
    if let Some(store) = store {
        let devices: &[Device] = saved.as_ref().map_or(&[], |saved| &saved.devices);
        link_scan(&directory, &store.path(&network, devices))?;
    }
    Ok(directory)
}

/// The router as a device, with its maker from its MAC, so a network with no
/// scan yet can still be named after the router.
fn router_guess(network: &Network) -> Device {
    let mac = network.gateway_mac.clone().unwrap_or_default();
    let vendor = nmap::binary()
        .map(|binary| Vendors::load(&binary).lookup(&mac))
        .unwrap_or_default();
    Device {
        address: network.gateway.unwrap_or(network.base),
        mac,
        vendor,
        hostname: String::new(),
        ports: Vec::new(),
        unanswered: None,
        scanned: None,
        answered: false,
        status: Default::default(),
    }
}

/// `root/name`, or `root/name-2` and so on when another network already
/// holds that name.
fn claim(root: &Path, name: &str, identity: &str) -> anyhow::Result<PathBuf> {
    for attempt in 1.. {
        let directory = if attempt == 1 {
            root.join(name)
        } else {
            root.join(format!("{name}-{attempt}"))
        };
        let marker = directory.join(MARKER);
        adopt_legacy_marker(&directory, &marker);
        match std::fs::read_to_string(&marker) {
            Ok(owner) if owner.trim() == identity => return Ok(directory),
            Ok(_) => continue,
            // A directory atlas didn't make: someone else's, so leave it be.
            Err(_) if directory.exists() => continue,
            Err(_) => {
                std::fs::create_dir_all(&directory)
                    .with_context(|| format!("creating {}", directory.display()))?;
                std::fs::write(&marker, format!("{identity}\n"))
                    .with_context(|| format!("writing {}", marker.display()))?;
                return Ok(directory);
            }
        }
    }
    unreachable!("the loop only ends by returning")
}

/// Renames a sonar-era marker, so directories made before the rename stay claimed.
fn adopt_legacy_marker(directory: &Path, marker: &Path) {
    let legacy = directory.join(LEGACY_MARKER);
    if !marker.exists() && legacy.exists() {
        let _ = std::fs::rename(&legacy, marker);
    }
}

/// A `.gitignore` of `*`, so git skips the directory and all it holds. One
/// already there is left as it is.
fn ignore_in_git(directory: &Path) -> anyhow::Result<()> {
    let path = directory.join(GITIGNORE);
    if path.exists() {
        return Ok(());
    }
    std::fs::write(
        &path,
        "# Made by atlas: keep this network's directory out of git.\n*\n",
    )
    .with_context(|| format!("writing {}", path.display()))
}

/// Point `atlas-scan.json` at the network's saved scan. The link may dangle
/// until the first scan of the network is saved.
fn link_scan(directory: &Path, scan: &Path) -> anyhow::Result<()> {
    // The sonar-era link points at the old state directory; drop it if it is ours.
    let legacy = directory.join(LEGACY_SCAN_LINK);
    if legacy
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        let _ = std::fs::remove_file(&legacy);
    }
    let link = directory.join(SCAN_LINK);
    if std::fs::read_link(&link).is_ok_and(|target| target == scan) {
        return Ok(());
    }
    // Only replace a link atlas made, never a file someone saved there.
    if link
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        std::fs::remove_file(&link).with_context(|| format!("removing {}", link.display()))?;
    } else if link.exists() {
        return Ok(());
    }
    std::os::unix::fs::symlink(scan, &link).with_context(|| format!("linking {}", link.display()))
}

/// A directory name: lowercase words joined by hyphens.
fn slug(name: &str) -> String {
    let words: Vec<String> = name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if words.is_empty() {
        "network".to_owned()
    } else {
        words.join("-")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("atlas-workspace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn names_become_plain_directory_names() {
        assert_eq!(slug("Fortinet router"), "fortinet-router");
        assert_eq!(slug("ZenWiFi_XT8-AB01"), "zenwifi-xt8-ab01");
        assert_eq!(slug("Network 192.168.7.0/24"), "network-192-168-7-0-24");
        assert_eq!(slug("☕"), "network");
    }

    #[test]
    fn each_router_keeps_its_own_directory_even_with_the_same_name() {
        let root = scratch("claim");
        let home = claim(&root, "fortinet-router", "00:09:0f:11:22:33").unwrap();
        let office = claim(&root, "fortinet-router", "00:09:0f:aa:bb:cc").unwrap();
        assert_eq!(home, root.join("fortinet-router"));
        assert_eq!(office, root.join("fortinet-router-2"));
        // Coming back finds the same directory.
        assert_eq!(
            claim(&root, "fortinet-router", "00:09:0f:11:22:33").unwrap(),
            home
        );
        // A directory atlas didn't make is left alone.
        std::fs::create_dir_all(root.join("attic")).unwrap();
        assert_eq!(
            claim(&root, "attic", "7c:10").unwrap(),
            root.join("attic-2")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_directory_ignores_itself_in_git_unless_told_otherwise() {
        let root = scratch("ignore");
        ignore_in_git(&root).unwrap();
        assert!(
            std::fs::read_to_string(root.join(GITIGNORE))
                .unwrap()
                .ends_with("*\n")
        );
        std::fs::write(root.join(GITIGNORE), "notes.md\n").unwrap();
        ignore_in_git(&root).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(GITIGNORE)).unwrap(),
            "notes.md\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_scan_link_follows_the_store_but_never_replaces_a_real_file() {
        let root = scratch("link");
        let scan = root.join("router-a.json");
        link_scan(&root, &scan).unwrap();
        assert_eq!(std::fs::read_link(root.join(SCAN_LINK)).unwrap(), scan);
        let moved = root.join("router-b.json");
        link_scan(&root, &moved).unwrap();
        assert_eq!(std::fs::read_link(root.join(SCAN_LINK)).unwrap(), moved);

        std::fs::remove_file(root.join(SCAN_LINK)).unwrap();
        std::fs::write(root.join(SCAN_LINK), "mine").unwrap();
        link_scan(&root, &scan).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(SCAN_LINK)).unwrap(),
            "mine"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn directories_made_under_the_old_name_are_taken_over() {
        let root = scratch("legacy");
        let directory = root.join("fortinet-router");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(LEGACY_MARKER), "00:09:0f:11:22:33\n").unwrap();
        std::os::unix::fs::symlink(root.join("old.json"), directory.join(LEGACY_SCAN_LINK))
            .unwrap();

        let claimed = claim(&root, "fortinet-router", "00:09:0f:11:22:33").unwrap();
        assert_eq!(claimed, directory);
        assert!(directory.join(MARKER).exists());
        assert!(!directory.join(LEGACY_MARKER).exists());

        let scan = root.join("router-a.json");
        link_scan(&directory, &scan).unwrap();
        assert_eq!(std::fs::read_link(directory.join(SCAN_LINK)).unwrap(), scan);
        assert!(directory.join(LEGACY_SCAN_LINK).symlink_metadata().is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
