//! Which network this Mac is on, who else is on it, and who made their
//! network chips. Parsers take command output as text so tests can feed them
//! captured samples.

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::Command;

/// Refuse to sweep anything larger than a /22 (1,022 hosts).
const SMALLEST_PREFIX: u8 = 22;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Network {
    pub interface: String,
    pub base: Ipv4Addr,
    pub prefix: u8,
    pub own_address: Ipv4Addr,
    pub own_mac: Option<String>,
    pub gateway: Option<Ipv4Addr>,
    /// The tunnel interface, when a VPN owns the default route and this
    /// network is the Wi-Fi underneath it.
    #[serde(default)]
    pub vpn: Option<String>,
    /// The router's MAC address. Two networks can share a subnet, but not a
    /// router, so this is what tells home from a cafe.
    #[serde(default)]
    pub gateway_mac: Option<String>,
    /// The Wi-Fi name, when macOS tells atlas. It hides the name from apps
    /// without Location Services access, which usually includes this one.
    #[serde(default)]
    pub ssid: Option<String>,
}

impl Network {
    pub fn cidr(&self) -> String {
        format!("{}/{}", self.base, self.prefix)
    }

    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix))
            .unwrap_or(0)
    }

    pub fn contains(&self, address: Ipv4Addr) -> bool {
        u32::from(address) & self.mask() == u32::from(self.base)
    }

    fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.base) | !self.mask())
    }
}

/// A device seen on the network, before any port scan.
#[derive(Clone, Debug, PartialEq)]
pub struct Neighbour {
    pub address: Ipv4Addr,
    pub mac: String,
}

fn output(program: &str, arguments: &[&str]) -> anyhow::Result<String> {
    let result = Command::new(program)
        .args(arguments)
        .output()
        .with_context(|| format!("running {program}"))?;
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

/// Describe the network behind the default route.
pub fn detect() -> anyhow::Result<Network> {
    let Some((mut interface, mut gateway)) =
        parse_default_route(&output("route", &["-n", "get", "default"])?)
    else {
        bail!("This Mac isn't on a network. Join Wi-Fi, then scan again.");
    };
    let mut details = output("ifconfig", &[&interface])?;
    let mut vpn = None;
    if is_tunnel(&details) {
        // A VPN owns the default route. The Wi-Fi keeps a default route of its
        // own, scoped to its interface, and that one leads to the local network.
        let routes = parse_default_routes(&output("netstat", &["-rn", "-f", "inet"])?);
        let Some((physical, physical_gateway)) = route_beside(&routes, &interface) else {
            bail!(
                "A VPN on {interface} is this Mac's only route, so atlas can't find the local network."
            );
        };
        details = output("ifconfig", &[&physical])?;
        if is_tunnel(&details) {
            bail!(
                "{interface} and {physical} are both VPN tunnels, so atlas can't find the local network."
            );
        }
        vpn = Some(std::mem::replace(&mut interface, physical));
        gateway = Some(physical_gateway);
    }
    let Some((own_address, prefix, own_mac)) = parse_interface(&details) else {
        bail!("{interface} has no IPv4 address. Reconnect Wi-Fi, then scan again.");
    };
    let mut network = build(interface, gateway, own_address, prefix, own_mac)?;
    network.vpn = vpn;
    // Traffic to anywhere goes through the router, so the kernel has its MAC.
    if let Some(gateway) = network.gateway {
        network.gateway_mac = parse_arp(&output("arp", &["-an"])?, &network)
            .into_iter()
            .find(|neighbour| neighbour.address == gateway)
            .map(|neighbour| neighbour.mac);
    }
    network.ssid = output("ipconfig", &["getsummary", &network.interface])
        .ok()
        .and_then(|text| parse_ssid(&text));
    Ok(network)
}

/// The `SSID : name` line of `ipconfig getsummary`, unless macOS redacted it.
fn parse_ssid(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("SSID"))
        .filter_map(|rest| rest.trim_start().strip_prefix(':'))
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty() && name != "<redacted>")
}

fn build(
    interface: String,
    gateway: Option<Ipv4Addr>,
    own_address: Ipv4Addr,
    prefix: u8,
    own_mac: Option<String>,
) -> anyhow::Result<Network> {
    let mut network = Network {
        interface,
        base: own_address,
        prefix,
        own_address,
        own_mac,
        gateway,
        vpn: None,
        gateway_mac: None,
        ssid: None,
    };
    network.base = Ipv4Addr::from(u32::from(own_address) & network.mask());
    if !own_address.is_private() {
        bail!(
            "{} isn't a private network, so atlas won't scan it.",
            network.cidr()
        );
    }
    if prefix < SMALLEST_PREFIX {
        bail!(
            "{} is too large to sweep. The limit is a /{SMALLEST_PREFIX}.",
            network.cidr()
        );
    }
    Ok(network)
}

/// Interface and gateway from `route -n get default`.
fn parse_default_route(text: &str) -> Option<(String, Option<Ipv4Addr>)> {
    let field = |name: &str| {
        text.lines()
            .filter_map(|line| line.trim().strip_prefix(name))
            .map(|value| value.trim().to_owned())
            .next()
    };
    let interface = field("interface:")?;
    let gateway = field("gateway:").and_then(|value| value.parse().ok());
    Some((interface, gateway))
}

/// Every IPv4 default route in `netstat -rn -f inet`, as interface and gateway.
/// A tunnel's gateway is a link (`link#26`), which gives `None`.
fn parse_default_routes(text: &str) -> Vec<(String, Option<Ipv4Addr>)> {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|words| words.first() == Some(&"default"))
        .filter_map(|words| Some(((*words.get(3)?).to_owned(), words.get(1)?.parse().ok())))
        .collect()
}

/// The first default route that leaves through a router on an interface
/// other than `tunnel`.
fn route_beside(routes: &[(String, Option<Ipv4Addr>)], tunnel: &str) -> Option<(String, Ipv4Addr)> {
    routes
        .iter()
        .filter(|(interface, _)| interface != tunnel)
        .find_map(|(interface, gateway)| Some((interface.clone(), (*gateway)?)))
}

/// VPN tunnels are point-to-point links; `ifconfig` says so in the flags.
fn is_tunnel(ifconfig_text: &str) -> bool {
    ifconfig_text
        .lines()
        .next()
        .is_some_and(|flags| flags.contains("POINTOPOINT"))
}

/// IPv4 address, prefix length and MAC from `ifconfig <interface>`.
fn parse_interface(text: &str) -> Option<(Ipv4Addr, u8, Option<String>)> {
    let words_after = |keyword: &str| {
        text.lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .find(|words| words.first() == Some(&keyword))
    };
    let inet = words_after("inet")?;
    let address = inet.get(1)?.parse().ok()?;
    let netmask_position = inet.iter().position(|word| *word == "netmask")?;
    let netmask_hex = inet.get(netmask_position + 1)?.strip_prefix("0x")?;
    let netmask = u32::from_str_radix(netmask_hex, 16).ok()?;
    let own_mac = words_after("ether").and_then(|words| words.get(1).map(|mac| normalise_mac(mac)));
    Some((address, netmask.count_ones() as u8, own_mac))
}

/// Every neighbour the kernel has resolved on this network.
///
/// Without root nmap can't send ARP itself, but each probe of its ping sweep
/// makes the kernel resolve the address, so afterwards `arp` lists who's there.
pub fn neighbours(network: &Network) -> anyhow::Result<Vec<Neighbour>> {
    let mut found = parse_arp(&output("arp", &["-an"])?, network);
    if !found
        .iter()
        .any(|neighbour| neighbour.address == network.own_address)
    {
        found.push(Neighbour {
            address: network.own_address,
            mac: network.own_mac.clone().unwrap_or_default(),
        });
    }
    found.sort_by_key(|neighbour| neighbour.address);
    Ok(found)
}

/// Lines look like `? (192.168.50.1) at 7c:10:c9:8a:bb:01 on en0 ifscope [ethernet]`.
fn parse_arp(text: &str, network: &Network) -> Vec<Neighbour> {
    text.lines()
        .filter_map(|line| {
            let (_, after_open) = line.split_once('(')?;
            let (address, after_address) = after_open.split_once(')')?;
            let mut words = after_address.split_whitespace();
            let (at, mac, on, interface) =
                (words.next()?, words.next()?, words.next()?, words.next()?);
            let address: Ipv4Addr = address.parse().ok()?;
            let usable = at == "at"
                && on == "on"
                && interface == network.interface
                && mac.contains(':')
                && mac != "ff:ff:ff:ff:ff:ff"
                && network.contains(address)
                && address != network.base
                && address != network.broadcast();
            usable.then(|| Neighbour {
                address,
                mac: normalise_mac(mac),
            })
        })
        .collect()
}

/// `arp` drops leading zeros (`4c:56:9d:f:bb:04`); put them back.
pub fn normalise_mac(mac: &str) -> String {
    mac.split(':')
        .map(|octet| format!("{:0>2}", octet.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join(":")
}

/// Maker lookup backed by the prefix list that ships with nmap.
#[derive(Default)]
pub struct Vendors(HashMap<String, String>);

impl Vendors {
    /// Load `nmap-mac-prefixes` from beside the nmap binary or the usual
    /// share directories. A missing list just means every maker is unknown.
    pub fn load(nmap_binary: &Path) -> Vendors {
        let beside_binary = nmap_binary.canonicalize().ok().and_then(|binary| {
            Some(
                binary
                    .parent()?
                    .parent()?
                    .join("share/nmap/nmap-mac-prefixes"),
            )
        });
        let text = beside_binary
            .into_iter()
            .chain(
                [
                    "/opt/homebrew/share/nmap",
                    "/usr/local/share/nmap",
                    "/usr/share/nmap",
                ]
                .map(|directory| Path::new(directory).join("nmap-mac-prefixes")),
            )
            .find_map(|path| std::fs::read(path).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        Vendors::parse(&text)
    }

    fn parse(text: &str) -> Vendors {
        Vendors(
            text.lines()
                .filter(|line| !line.starts_with('#'))
                .filter_map(|line| line.split_once(' '))
                .map(|(prefix, vendor)| (prefix.to_ascii_uppercase(), vendor.trim().to_owned()))
                .collect(),
        )
    }

    /// Maker of the network chip, or a note that the address is randomised.
    pub fn lookup(&self, mac: &str) -> String {
        let compact: String = mac.replace(':', "").to_ascii_uppercase();
        let locally_administered = u8::from_str_radix(compact.get(..2).unwrap_or("00"), 16)
            .is_ok_and(|first_octet| first_octet & 0x02 != 0);
        if locally_administered {
            return "Private Wi-Fi address".to_owned();
        }
        [9, 7, 6]
            .iter()
            .filter_map(|length| self.0.get(compact.get(..*length)?))
            .next()
            .cloned()
            .unwrap_or_else(|| "Unknown maker".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Network {
        build(
            "en0".to_owned(),
            Some(Ipv4Addr::new(192, 168, 50, 1)),
            Ipv4Addr::new(192, 168, 50, 208),
            24,
            None,
        )
        .unwrap()
    }

    #[test]
    fn the_wifi_name_comes_from_ipconfig_unless_redacted() {
        let named = "<dictionary> {\n  BSSID : 7c:10:c9:8a:bb:01\n  SSID : Attic 5G\n}\n";
        assert_eq!(parse_ssid(named), Some("Attic 5G".to_owned()));
        let hidden = "<dictionary> {\n  BSSID : <redacted>\n  SSID : <redacted>\n}\n";
        assert_eq!(parse_ssid(hidden), None);
    }

    #[test]
    fn default_route_gives_interface_and_gateway() {
        let text = "   route to: default\n    gateway: 192.168.50.1\n  interface: en0\n      flags: <UP>\n";
        assert_eq!(
            parse_default_route(text),
            Some(("en0".to_owned(), Some(Ipv4Addr::new(192, 168, 50, 1))))
        );
        assert_eq!(
            parse_default_route("route: writing to routing socket: not in table\n"),
            None
        );
    }

    #[test]
    fn ifconfig_gives_address_prefix_and_mac() {
        let text = "en0: flags=8863<UP> mtu 1500\n\tether A0:9a:8e:aa:bb:03\n\tinet6 fe80::1%en0 prefixlen 64\n\tinet 192.168.50.208 netmask 0xffffff00 broadcast 192.168.50.255\n";
        assert_eq!(
            parse_interface(text),
            Some((
                Ipv4Addr::new(192, 168, 50, 208),
                24,
                Some("a0:9a:8e:aa:bb:03".to_owned())
            ))
        );
    }

    #[test]
    fn a_vpn_tunnel_is_told_apart_from_wifi() {
        assert!(is_tunnel(
            "utun8: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1420\n\tinet 10.0.0.2 --> 10.0.0.2 netmask 0xffffffff\n"
        ));
        assert!(!is_tunnel(
            "en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\tinet 192.168.50.208 netmask 0xffffff00 broadcast 192.168.50.255\n"
        ));
    }

    #[test]
    fn the_wifi_route_is_found_beside_a_vpns_default_route() {
        let text = "\
Destination        Gateway            Flags               Netif Expire
default            link#26            UCSg                utun8
default            192.168.50.1       UGScIg                en0
127                127.0.0.1          UCS                   lo0
192.168.50         link#14            UCS                   en0      !
";
        let routes = parse_default_routes(text);
        assert_eq!(
            routes,
            vec![
                ("utun8".to_owned(), None),
                ("en0".to_owned(), Some(Ipv4Addr::new(192, 168, 50, 1))),
            ]
        );
        assert_eq!(
            route_beside(&routes, "utun8"),
            Some(("en0".to_owned(), Ipv4Addr::new(192, 168, 50, 1)))
        );
        // With the tunnel as the only way out there is no local network to scan.
        assert_eq!(route_beside(&routes[..1], "utun8"), None);
    }

    #[test]
    fn network_base_comes_from_the_netmask() {
        let network = home();
        assert_eq!(network.cidr(), "192.168.50.0/24");
        assert!(network.contains(Ipv4Addr::new(192, 168, 50, 79)));
        assert!(!network.contains(Ipv4Addr::new(192, 168, 51, 79)));
    }

    #[test]
    fn public_and_oversized_networks_are_refused() {
        let public = build("en0".to_owned(), None, Ipv4Addr::new(8, 8, 8, 8), 24, None);
        assert!(
            public
                .unwrap_err()
                .to_string()
                .contains("isn't a private network")
        );
        let huge = build("en0".to_owned(), None, Ipv4Addr::new(10, 0, 0, 5), 8, None);
        assert!(huge.unwrap_err().to_string().contains("too large"));
    }

    #[test]
    fn arp_keeps_real_neighbours_on_this_interface() {
        let text = "\
? (192.168.50.1) at 7c:10:c9:8a:bb:01 on en0 ifscope [ethernet]
? (192.168.50.50) at 4c:56:9d:f:bb:04 on en0 ifscope [ethernet]
? (192.168.50.60) at (incomplete) on en0 ifscope [ethernet]
? (192.168.50.0) at ff:ff:ff:ff:ff:ff on en0 ifscope [ethernet]
? (192.168.50.255) at ff:ff:ff:ff:ff:ff on en0 ifscope [ethernet]
? (224.0.0.251) at 1:0:5e:0:0:fb on en0 ifscope permanent [ethernet]
? (192.168.50.9) at aa:bb:cc:dd:ee:ff on en5 ifscope [ethernet]
";
        let found = parse_arp(text, &home());
        assert_eq!(
            found,
            vec![
                Neighbour {
                    address: Ipv4Addr::new(192, 168, 50, 1),
                    mac: "7c:10:c9:8a:bb:01".to_owned()
                },
                Neighbour {
                    address: Ipv4Addr::new(192, 168, 50, 50),
                    mac: "4c:56:9d:0f:bb:04".to_owned()
                },
            ]
        );
    }

    #[test]
    fn vendor_lookup_prefers_longer_prefixes_and_spots_private_addresses() {
        let vendors = Vendors::parse("# comment\n7C10C9 ASUSTek Computer\n7C10C98 Longer Match\n");
        assert_eq!(vendors.lookup("7c:10:c9:1a:bb:01"), "ASUSTek Computer");
        assert_eq!(vendors.lookup("7c:10:c9:8a:bb:01"), "Longer Match");
        assert_eq!(vendors.lookup("ce:7f:6c:aa:bb:07"), "Private Wi-Fi address");
        assert_eq!(vendors.lookup("00:11:22:33:44:55"), "Unknown maker");
    }
}
