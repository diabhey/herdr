# sonar

A herdr plugin that port-scans the Wi-Fi you're on. Devices go down the side. Every port that any device has open goes across the top. A lit cell means that device answers on that port.

```
 sonar   192.168.50.0/24 on en0                                                                                  depth: Top 1,000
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

macOS only for now. Sonar reads the network from `route`, `ifconfig` and `arp`, and it parses their macOS output.

## Open it

Bind the action in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+shift+s"
type = "plugin_action"
command = "sonar.scan"
description = "sonar port scan"
```

It opens as a popup showing the last scan, so there is something to read before you scan again. A scan stops when the popup closes. For an all-ports scan you want to leave running, open sonar in its own tab:

```sh
herdr plugin pane open --plugin sonar --entrypoint scan --placement tab
```

## Keys

| Key | Does |
| --- | --- |
| `↑` `↓` / `j` `k` / wheel | Select a device |
| `←` `→` / `h` `l` | Select a port |
| `s` | Find every device on the network, then scan each one |
| `r` | Rescan the selected device |
| `d` | Change depth: Common 100, Top 1,000, All 65,535 |
| `x` | Stop the scan |
| `p` | Ping the selected port with one connection attempt from this Mac |
| `o` / `Enter` | Open the selected port in a browser, when it serves a web page |
| `q` / `Esc` | Close |

Rows, cells, port numbers and the action row all take clicks.

## Reading the grid

| Cell | Means |
| --- | --- |
| `●` green | Open |
| `●` yellow | Open, and risky to leave open at home: FTP, telnet, MQTT, MySQL, PostgreSQL, Redis, MongoDB, Remote Desktop, VNC |
| `·` | Closed, or the device didn't reply |
| blank | Not scanned yet |

The mark left of a device's name shows its scan: a green spinner while nmap looks for open ports, a blue one while it identifies what runs on them, `…` queued, `!` failed, `■` stopped before it finished.

The panel under the grid describes the selected device and the port under the cursor. The second line says what happened to the ports that aren't open. "Gave no reply" means a firewall dropped the probes, which is what phones do. "Closed" means the device answered and refused, which is what a Mac with its firewall off does.

Press `p` to ping the port under the cursor. Sonar makes one TCP connection from this Mac and puts the result next to the port: answered and how long it took, refused, or no reply within 2 seconds. It works on closed cells too, so you can recheck a port without scanning the device again.

A rescan keeps each device's old results on screen until its new ones arrive. If an address now belongs to a different MAC, sonar treats it as a new device and clears the row.

## How it scans

Sonar takes the network from the default route. It refuses public address ranges and anything larger than a /22.

Finding devices takes two steps because sonar runs without root. Unprivileged nmap can't send ARP requests, so its ping sweep (`nmap -sn`) only sees devices that reply on port 80 or 443. But each probe makes the kernel resolve the address, so after the sweep sonar reads the ARP table to get every device with its MAC. macOS keeps ARP entries for about 20 minutes, so a device that just left the network can still show up, with no open ports.

Each device then gets two nmap runs, four devices at a time. The first is `nmap -Pn -sT -T4`, a TCP connect scan that finds the open ports and nothing else. The grid lights up as each one lands. The second is `nmap -Pn -n -sT -sV --version-light -T4 -p <open ports>`, which asks each open port what runs there. Every device gets its first run before any second run starts, because the second is the slow one. My router's ports took 6 seconds to find and 44 to identify. If the second run fails, the open ports stay on the grid and the device gets a `!`.

Sonar doesn't scan UDP, so DNS over UDP, mDNS and DHCP won't appear.

On my network, a Common 100 scan of six devices took 1m25s. Finding them took 20 seconds, every device's open ports were on the grid by the one-minute mark, and identifying services took the rest. Phones make deeper scans slow because every dropped probe waits for a timeout. Sonar gives up on finding a device's ports after 5 minutes at Common 100, 15 at Top 1,000, and 60 at All 65,535. It gives up on identifying them after 10.

Maker names come from the `nmap-mac-prefixes` list that ships with nmap. Phones randomise their MAC per network, and sonar labels those "Private Wi-Fi address" since the prefix says nothing about who made them.

## Text output

For a script, or a quick look without the grid:

```sh
sonar scan --depth common
```

Progress goes to stderr and the results to stdout. Inside a plugin pane the last scan is saved to `$HERDR_PLUGIN_STATE_DIR/last-scan.json`. Outside herdr, pass `--state PATH` to keep one.

## Layout

| Path | What it does |
| --- | --- |
| `herdr-plugin.toml` | The pane and action herdr registers |
| `run.sh` | Builds if needed, then runs `target/release/sonar` |
| `open-pane.sh` | Action that opens the pane |
| `src/main.rs` | Arguments, terminal setup, the event loop, `sonar scan` |
| `src/app.rs` | The grid: state, keys, mouse, drawing |
| `src/scan.rs` | Queues both runs for each device on background threads and reports progress over a channel |
| `src/nmap.rs` | Starts nmap, kills it on stop, parses its grepable output |
| `src/network.rs` | Parses `route`, `ifconfig` and `arp`, looks up makers |
| `src/ports.rs` | Plain-language notes for common ports |
| `src/reach.rs` | The port ping: one TCP connection attempt and what it found |
| `src/model.rs` | Devices, ports, the saved scan |

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked preview -- --ignored --nocapture   # prints the grid with sample data
```
