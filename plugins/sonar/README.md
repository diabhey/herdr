# sonar

A herdr plugin that port-scans the Wi-Fi you're on. Devices go down the side. Every port that any device has open goes across the top. A lit cell means that device answers on that port.

```
 sonar   192.168.50.0/24 on en0   Device isolation off: 3 of 4 answered this Mac                                 depth: Top 1,000
 6 devices, 12 open ports, 1 worth a look   scanned 3m ago
                                                                  23    53    80   445  5000  7000  8443 49152 62078
    ZenWiFi_XT8-AB01  192.168.50.1     Router                      ·     ●     ●     ·     ·     ·     ●     ●     ·
    (no name)         192.168.50.11    ASUSTek Computer            ·     ·     ●     ·     ·     ·     ●     ·     ·
    (no name)         192.168.50.32    Unknown maker               ·     ·     ·     ·     ·     ·     ·     ·     ·
▸   attic-nas         192.168.50.40    Synology                    ●     ·     ●     ●     ·     ·     ·     ·     ·
    Mac               192.168.50.208   This Mac                    ·     ·     ·     ·     ●     ●     ·     ·     ·
    iPhone            192.168.50.227   iPhone or iPad              ·     ·     ·     ·     ·     ·     ·     ·     ●

──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 attic-nas  192.168.50.40  00:11:32:aa:bb:cc  Synology
 3 open ports found in the top 1,000. 997 others gave no reply, so a firewall is dropping them.
 Port 23  open  telnet  BusyBox telnetd
 Telnet remote login. Sends everything unencrypted.
 [s] Scan network  [r] Rescan this device  [d] Depth: Top 1,000  [p] Ping port 23  [q] Close
```

`nmap` prints one block per host, which is fine for one host and tedious for ten. The grid puts them side by side, so the NAS that still answers on telnet stands out from the phones that answer on nothing.

Scan networks you own or have permission to scan.

## Install

Sonar wraps `nmap`, so install that first.

```sh
brew install nmap
herdr plugin install diabhey/herdr/plugins/sonar
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every open, so a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/diabhey/herdr/plugins/sonar
```

macOS only for now. Sonar reads the network from `route`, `netstat`, `ifconfig` and `arp`, and it parses their macOS output.

## Open it

Bind the action in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+shift+s"
type = "plugin_action"
command = "sonar.scan"
description = "sonar port scan"
```

It opens in a new tab on its own. Press `t` to split a terminal off its right side, so you can start an agent there and ask it about what the scan found. Sonar shows the last scan straight away, so there is something to read before you scan again. Close it whenever you like: the scan keeps going in the background and saves its results when it finishes. Open sonar again to watch the rest of the scan, or press `x` there to stop it.

### A directory per network

To have that terminal open in a directory of its own for each network, name a root directory in sonar's config:

```sh
echo '~/code/experiments/routers' > ~/.config/herdr/plugins/config/sonar/workspaces
```

Each time you press `t`, sonar creates `<root>/<router name>` for the network you're on, such as `fortinet-router`, and opens the terminal there, so notes, scripts and agent sessions about one network stay together. Inside it, `sonar-scan.json` links to that network's saved scan, for an agent to read, and a `.gitignore` of `*` keeps the directory out of git when the root is a repository. A second router with the same name gets `fortinet-router-2`; the `.sonar-network` file in each directory records which router it belongs to. Without the config file the terminal opens in your home directory.

Herdr ends every process in a pane when the pane closes, so the grid doesn't scan itself. It starts `sonar worker` in a session of its own, and the worker writes each step of the scan to `scan.log` in the plugin state directory. Any grid that opens reads that log and carries on from where the scan is.

## Keys

| Key | Does |
| --- | --- |
| `↑` `↓` / `j` `k` / wheel | Select a device |
| `←` `→` / `h` `l` | Select a port |
| `s` | Find every device on the network and scan each one as it shows up |
| `r` | Rescan the selected device |
| `d` | Change depth: Common 100, Top 1,000, All 65,535 |
| `x` | Stop the scan, including one that kept going after the grid closed |
| `p` | Ping the selected port with one connection attempt from this Mac |
| `o` / `Enter` | Open the selected port in a browser, when it serves a web page |
| `n` | List the saved scans, one per network, and open one |
| `t` | Split a terminal off the right of sonar, in this network's directory (inside herdr only) |
| `q` / `Esc` | Close, or leave the networks list |

Rows, cells, port numbers and the action row all take clicks.

## One scan per network

Sonar keeps the last scan of every network it has scanned, so a scan at a cafe doesn't replace the one from home. On open it shows the last scan of the network you're on, or an empty grid if it hasn't scanned that one yet.

Networks are told apart by the router's MAC address, so two networks on the same `192.168.1.0/24` still get separate scans. The top bar names the network: its Wi-Fi name when macOS reveals it, otherwise the router's own name from the scan, otherwise its subnet. macOS hides the Wi-Fi name from apps without Location Services access, so you'll usually see the router's name.

Press `n` for the list: each network's name, subnet, device and open-port counts, and when it was scanned, with the one you're on marked. `Enter` or a click puts that scan on the grid. A scan from another network says so in the top bar. Pressing `s` always scans the network you're on and switches the grid back to it.

The scans live in `$HERDR_PLUGIN_STATE_DIR/networks/`, one JSON file per router. A `last-scan.json` from an older sonar moves in there the first time the new one opens.

## Reading the grid

| Cell | Means |
| --- | --- |
| `●` green | Open |
| `●` yellow | Open, and risky to leave open at home: FTP, telnet, MQTT, MySQL, PostgreSQL, Redis, MongoDB, Remote Desktop, VNC |
| `·` | Closed, or the device didn't reply |
| blank | Not scanned yet |

nmap's top-1,000 list misses the ports some smart-home devices take commands on: 1400 for Sonos speakers, 1925 and 1926 for Philips TVs, 3001 for LG TVs, and 8060 for Roku. Common 100 and Top 1,000 scans also try those ports on every device, so a speaker shows its control port instead of looking like it only plays AirPlay.

The mark left of a device's name shows its scan: a green spinner while nmap looks for open ports, a blue one while it identifies what runs on them, `…` queued, `!` failed, `■` stopped before it finished.

The panel under the grid describes the selected device and the port under the cursor. The second line says what happened to the ports that aren't open. "Gave no reply" means a firewall dropped the probes, which is what phones do. "Closed" means the device answered and refused, which is what a Mac with its firewall off does.

Press `p` to ping the port under the cursor. Sonar makes one TCP connection from this Mac and puts the result next to the port: answered and how long it took, refused, or no reply within 2 seconds. It works on closed cells too, so you can recheck a port without scanning the device again.

A rescan keeps each device's old results on screen until its new ones arrive. If an address now belongs to a different MAC, sonar treats it as a new device and clears the row.

## Device isolation

Cafes and hotels often stop the devices on their Wi-Fi from talking to each other. After a scan, the top bar says which kind of network you're on.

| Top bar | Means |
| --- | --- |
| `Device isolation off` | At least one device other than the router replied to this Mac, so devices here can reach each other |
| `Device isolation looks on` | Other devices showed up and none replied to anything |
| `Device isolation unknown` | Sonar found only the router and this Mac, so there was nobody to test |

A reply is an open port or a refused connection. Silence proves less than a reply does. A room full of phones with strict firewalls can look isolated, and a wired printer can answer on a network that isolates its wireless devices.

## How it scans

Sonar takes the network from the default route. It refuses public address ranges and anything larger than a /22.

A VPN usually takes over the default route. Sonar then scans the Wi-Fi underneath the tunnel and says so in the top bar. A VPN that blocks local traffic makes every device silent, so the isolation line adds "unless the VPN blocks local devices".

Finding devices takes two steps because sonar runs without root. Unprivileged nmap can't send ARP requests, so its ping sweep (`nmap -sn`) only sees devices that reply on port 80 or 443. But each probe makes the kernel resolve the address, so sonar reads the ARP table three times a second while the sweep runs. A device joins the grid as soon as its MAC resolves, and its port scan starts without waiting for the sweep to end. macOS keeps ARP entries for about 20 minutes, so a device that just left the network can still show up, with no open ports.

Each device then gets two nmap runs, four devices at a time. The first is `nmap -Pn -sT -T4`, a TCP connect scan that finds the open ports and nothing else. The grid lights up as each one lands. The second is `nmap -Pn -n -sT -sV --version-light -T4 -p <open ports>`, which asks each open port what runs there. First runs go ahead of second runs in the queue, because the second is the slow one. My router's ports took 6 seconds to find and 44 to identify. If the second run fails, the open ports stay on the grid and the device gets a `!`.

Sonar doesn't scan UDP, so DNS over UDP, mDNS and DHCP won't appear.

On my network, a Common 100 scan of eight devices took 1m12s. The devices my Mac had talked to recently were on the grid in under a second, the first open ports showed at 7 seconds, and every device's ports were there by 35. Identifying services took the rest. On a network you just joined, devices trickle in over the 20 to 30 seconds the sweep takes. Phones make deeper scans slow because every dropped probe waits for a timeout. Sonar gives up on finding a device's ports after 5 minutes at Common 100, 15 at Top 1,000, and 60 at All 65,535. It gives up on identifying them after 10.

Maker names come from the `nmap-mac-prefixes` list that ships with nmap. Phones randomise their MAC per network, and sonar labels those "Private Wi-Fi address" since the prefix says nothing about who made them.

## Text output

For a script, or a quick look without the grid:

```sh
sonar scan --depth common
```

Progress goes to stderr, one line each time a device is found, has its ports, and is done. The results go to stdout. Inside a plugin pane the scan is saved with the others, one per network, under `$HERDR_PLUGIN_STATE_DIR/networks/`. Outside herdr, pass `--state-dir DIR` to keep them.

## Layout

| Path | What it does |
| --- | --- |
| `herdr-plugin.toml` | The pane and action herdr registers |
| `run.sh` | Builds if needed, then runs `target/release/sonar` |
| `open-tab.sh` | Action that opens sonar in a new tab |
| `open-terminal.sh` | `t` in sonar: splits a terminal off its right side, in the network's directory |
| `src/main.rs` | Arguments, terminal setup, the event loop, `sonar scan` |
| `src/app.rs` | The grid: state, keys, mouse, drawing |
| `src/background.rs` | Runs a scan in a worker process that outlives the pane, and reads its log back into the grid |
| `src/scan.rs` | Queues both runs for each device on background threads and reports progress over a channel |
| `src/nmap.rs` | Starts nmap, kills it on stop, parses its grepable output |
| `src/network.rs` | Parses `route`, `netstat`, `ifconfig` and `arp`, looks up makers |
| `src/ports.rs` | Plain-language notes for common ports |
| `src/reach.rs` | The port ping: one TCP connection attempt and what it found |
| `src/workspace.rs` | `sonar workspace`: the directory per network for the terminal beside the grid |
| `src/store.rs` | Saved scans, one per network, keyed by the router's MAC, and their names |
| `src/model.rs` | Devices, ports, the isolation verdict, the saved scan |

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked preview -- --ignored --nocapture   # prints the grid with sample data
```
