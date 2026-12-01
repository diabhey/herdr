// Ported from diabhey/lazydocker pkg/commands/netmap.go. See LAZYDOCKER-LICENSE.
use super::engine::{json_lines, Engine};
use super::resources::{self, Resource};
use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

pub(super) const HOST: &str = "@host";
pub(super) const EXTERNAL: &str = "@external";
const HISTORY: Duration = Duration::from_secs(30);

const INSPECT: &str = r#"{"id":{{json .Id}},"pid":{{.State.Pid}},"mode":{{json .HostConfig.NetworkMode}},"mounts":{{json .Mounts}},"networks":{{json .NetworkSettings.Networks}}}"#;
const HEARTBEAT: &str = r#"trap 'exit 0' TERM INT
touch /tmp/heartbeat || exit 1
while sleep 10; do
  idle=$(( $(date +%s) - $(stat -c %Y /tmp/heartbeat) ))
  [ "$idle" -le 120 ] || exit 0
done"#;
const SAMPLE: &str = r#"touch /tmp/heartbeat
for arg; do
  id=${arg%:*}
  pid=${arg##*:}
  printf '### %s\n' "$id"
  cat "/proc/$pid/net/tcp" "/proc/$pid/net/tcp6" "/proc/$pid/net/unix" "/proc/$pid/net/dev" 2>/dev/null
done
if [ "$(cat /proc/sys/net/netfilter/nf_conntrack_acct 2>/dev/null)" = 1 ] && [ -r /proc/net/nf_conntrack ]; then
  printf '### @conntrack\n'
  cat /proc/net/nf_conntrack
fi"#;

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub id: String,
    pub name: String,
    pub project: String,
    pub networks: Vec<String>,
    pub addresses: Vec<IpAddr>,
    pub ports: Vec<u16>,
    pub unix: Vec<String>,
    pub published: String,
    pub rate: Option<(u64, u64)>,
    pub sampled: bool,
    pub shared_namespace: bool,
    gone: Option<Instant>,
}

impl Node {
    pub fn running(&self) -> bool {
        self.gone.is_none()
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct LinkKey {
    pub from: String,
    pub to: String,
    pub target: Endpoint,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Endpoint {
    Tcp(u16),
    Unix(String),
}

#[derive(Clone, Debug)]
pub(super) struct Link {
    pub key: LinkKey,
    pub established: usize,
    pub connecting: usize,
    pub closing: usize,
    pub fresh: usize,
    pub total: usize,
    pub rate: u64,
    pub remotes: BTreeSet<String>,
    pub seen: Instant,
    pub activity: Option<Instant>,
}

impl Link {
    fn new(key: LinkKey, seen: Instant) -> Self {
        Self {
            key,
            established: 0,
            connecting: 0,
            closing: 0,
            fresh: 0,
            total: 0,
            rate: 0,
            remotes: BTreeSet::new(),
            seen,
            activity: None,
        }
    }

    pub fn open(&self) -> bool {
        self.established + self.connecting > 0
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub sampled_at: Instant,
    pub source: &'static str,
    pub accounting: bool,
    pub warning: Option<String>,
}

#[derive(Default, Deserialize)]
struct Inspect {
    id: String,
    pid: u32,
    mode: String,
    mounts: Option<Vec<Mount>>,
    networks: Option<BTreeMap<String, Network>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    source: String,
    destination: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Network {
    #[serde(rename = "IPAddress")]
    ipv4: String,
    #[serde(rename = "GlobalIPv6Address")]
    ipv6: String,
    gateway: String,
    #[serde(rename = "IPv6Gateway")]
    gateway6: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Closing,
    Connecting,
    Established,
}

#[derive(Clone, Copy)]
struct Tcp {
    local: SocketAddr,
    remote: SocketAddr,
    state: u8,
}

struct Unix {
    inode: u64,
    path: String,
    listening: bool,
    connected: bool,
}

#[derive(Default)]
struct Table {
    tcp: Vec<Tcp>,
    unix: Vec<Unix>,
    counters: Option<(u64, u64)>,
    readable: bool,
}

impl Table {
    fn ports(&self) -> BTreeSet<u16> {
        self.tcp
            .iter()
            .filter(|s| s.state == 10 && !s.local.ip().is_loopback())
            .map(|s| s.local.port())
            .collect()
    }

    fn sockets(&self) -> BTreeSet<&str> {
        self.unix
            .iter()
            .filter(|s| s.listening && !s.path.is_empty() && !s.path.starts_with('@'))
            .map(|s| s.path.as_str())
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Flow(SocketAddr, SocketAddr);

struct Connection {
    key: LinkKey,
    phase: Phase,
    remote: Option<String>,
}

fn normalized(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(addr),
        _ => addr,
    }
}

fn proc_addr(text: &str) -> Option<SocketAddr> {
    let (hex, port) = text.split_once(':')?;
    if !hex.is_ascii() || !matches!(hex.len(), 8 | 32) {
        return None;
    }
    let mut bytes = [0; 16];
    for (index, word) in hex.as_bytes().chunks_exact(8).enumerate() {
        let word = u32::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok()?;
        // Engines supported by Docker Desktop and standard Linux images serialize little-endian words.
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    let ip = if hex.len() == 8 {
        IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))
    } else {
        normalized(Ipv6Addr::from(bytes).into())
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

fn parse_tcp(line: &str) -> Option<Tcp> {
    let mut fields = line.split_whitespace();
    fields.next()?.strip_suffix(':')?.parse::<u32>().ok()?;
    Some(Tcp {
        local: proc_addr(fields.next()?)?,
        remote: proc_addr(fields.next()?)?,
        state: u8::from_str_radix(fields.next()?, 16).ok()?,
    })
}

fn parse_unix(line: &str) -> Option<Unix> {
    let mut fields = line.split_whitespace();
    let address = fields.next()?.strip_suffix(':')?;
    if address.len() < 8 || !address.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    fields.nth(1)?;
    let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
    if !matches!(u16::from_str_radix(fields.next()?, 16).ok()?, 1 | 5) {
        return None;
    }
    let state = u8::from_str_radix(fields.next()?, 16).ok()?;
    let inode = fields.next()?.parse().ok()?;
    let path = fields
        .next()
        .map(|start| {
            // Preserve internal whitespace in filesystem socket paths.
            let offset = start.as_ptr() as usize - line.as_ptr() as usize;
            line[offset..].trim_end().to_owned()
        })
        .unwrap_or_default();
    Some(Unix {
        inode,
        path,
        listening: flags & 0x10000 != 0,
        connected: state == 3,
    })
}

fn parse_table(text: &str) -> Table {
    let mut table = Table::default();
    for line in text.lines() {
        if let Some(tcp) = parse_tcp(line) {
            table.tcp.push(tcp);
            table.readable = true;
        } else if let Some(unix) = parse_unix(line) {
            table.unix.push(unix);
            table.readable = true;
        } else if line.trim_start().starts_with("sl ") || line.starts_with("Num ") {
            table.readable = true;
        } else if let Some((device, counters)) = line.split_once(':') {
            let device = device.trim();
            let fields: Vec<_> = counters.split_whitespace().collect();
            if device.is_empty() || device.contains([' ', '|']) || fields.len() != 16 {
                continue;
            }
            if let (Ok(rx), Ok(tx)) = (fields[0].parse::<u64>(), fields[8].parse::<u64>()) {
                table.readable = true;
                let totals = table.counters.get_or_insert((0_u64, 0_u64));
                if device != "lo" {
                    totals.0 = totals.0.saturating_add(rx);
                    totals.1 = totals.1.saturating_add(tx);
                }
            }
        }
    }
    table
}

fn parse_conntrack(text: &str) -> HashMap<Flow, u64> {
    let mut counters = HashMap::new();
    for line in text.lines() {
        if line.split_whitespace().nth(2) != Some("tcp") {
            continue;
        }
        let value = |key| {
            line.split_whitespace()
                .find_map(|field| field.strip_prefix(key))
        };
        let address = |ip, port| {
            Some(SocketAddr::new(
                normalized(value(ip)?.parse().ok()?),
                value(port)?.parse().ok()?,
            ))
        };
        let bytes = line
            .split_whitespace()
            .filter_map(|field| field.strip_prefix("bytes=")?.parse::<u64>().ok())
            .reduce(u64::saturating_add);
        if let (Some(client), Some(server), Some(bytes)) =
            (address("src=", "sport="), address("dst=", "dport="), bytes)
        {
            counters.insert(Flow(client, server), bytes);
        }
    }
    counters
}

fn is_desktop_host(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(addr) if matches!(addr.octets(), [192, 168, 65, _] | [0, 250, 250, _]))
}

fn connections(
    tables: &BTreeMap<&str, &Table>,
    owners: &HashMap<IpAddr, &str>,
    gateways: &HashSet<IpAddr>,
) -> HashMap<Flow, Connection> {
    let listener: HashMap<_, _> = tables
        .iter()
        .map(|(&id, table)| (id, table.ports()))
        .collect();
    let mut flows = HashMap::<_, Connection>::new();
    for (&id, table) in tables {
        for socket in &table.tcp {
            let phase = match socket.state {
                1 | 8 => Phase::Established,
                2 | 3 => Phase::Connecting,
                4..=7 | 9 | 11 => Phase::Closing,
                _ => continue,
            };
            let ip = socket.remote.ip();
            if ip.is_unspecified() || ip.is_loopback() || ip == socket.local.ip() {
                continue;
            }
            let peer = owners.get(&ip).copied().unwrap_or_else(|| {
                if gateways.contains(&ip) || is_desktop_host(ip) {
                    HOST
                } else {
                    EXTERNAL
                }
            });
            if id == peer {
                continue;
            }
            let local = socket.local.port();
            let remote = socket.remote.port();
            let inbound = if socket.state == 3 || listener[id].contains(&local) {
                true
            } else if socket.state == 2
                || listener
                    .get(peer)
                    .is_some_and(|ports| ports.contains(&remote))
            {
                false
            } else {
                local < 32768 && remote >= 32768
            };
            let (flow, from, to, target) = if inbound {
                (Flow(socket.remote, socket.local), peer, id, local)
            } else {
                (Flow(socket.local, socket.remote), id, peer, remote)
            };
            let remote = matches!(peer, HOST | EXTERNAL).then(|| {
                if inbound {
                    ip.to_string()
                } else {
                    socket.remote.to_string()
                }
            });
            let conn = Connection {
                key: LinkKey {
                    from: from.into(),
                    to: to.into(),
                    target: Endpoint::Tcp(target),
                },
                phase,
                remote,
            };
            flows
                .entry(flow)
                .and_modify(|previous| {
                    previous.phase = previous.phase.max(phase);
                })
                .or_insert(conn);
        }
    }
    flows
}

fn shared_mount(server: &Inspect, client: &Inspect, path: &str) -> bool {
    server.mounts.iter().flatten().any(|mount| {
        let path = std::path::Path::new(path);
        path.starts_with(&mount.destination)
            && !mount.source.is_empty()
            && client
                .mounts
                .iter()
                .flatten()
                .any(|other| other.source == mount.source)
    })
}

fn unix_connections(
    tables: &BTreeMap<&str, &Table>,
    inspected: &HashMap<&str, &Inspect>,
) -> HashMap<u64, LinkKey> {
    let listeners: HashMap<_, _> = tables
        .iter()
        .map(|(&id, table)| (id, table.sockets()))
        .collect();
    let mut by_path: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for id in tables.keys() {
        for path in &listeners[id] {
            by_path.entry(path).or_default().push(id);
        }
    }
    let mut links = HashMap::new();
    for (&client, table) in tables {
        for socket in &table.unix {
            if !socket.connected
                || socket.listening
                || listeners[client].contains(socket.path.as_str())
            {
                continue;
            }
            let Some(candidates) = by_path.get(socket.path.as_str()) else {
                continue;
            };
            let mut candidates = candidates.iter().copied().filter(|&id| id != client);
            let first = candidates.next();
            let server = first
                .into_iter()
                .chain(candidates.clone())
                .find(|id| {
                    inspected
                        .get(id)
                        .zip(inspected.get(client))
                        .is_some_and(|(server, client)| shared_mount(server, client, &socket.path))
                })
                .or_else(|| {
                    if candidates.next().is_none() {
                        first
                    } else {
                        None
                    }
                });
            if let Some(server) = server {
                links.entry(socket.inode).or_insert_with(|| LinkKey {
                    from: client.into(),
                    to: server.into(),
                    target: Endpoint::Unix(socket.path.clone()),
                });
            }
        }
    }
    links
}

pub(super) struct Collector {
    engine: Engine,
    helper: String,
    started: bool,
    attempted: bool,
    retry_at: Option<Instant>,
    warning: Option<String>,
    previous: Option<Instant>,
    nodes: BTreeMap<String, Node>,
    links: BTreeMap<LinkKey, Link>,
    flows: HashSet<Flow>,
    inodes: HashSet<u64>,
    totals: HashMap<Flow, u64>,
    dev: HashMap<String, (u64, u64)>,
}

impl Collector {
    pub fn new(engine: Engine) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let helper = format!("argus-netmap-{}-{nonce:x}", std::process::id());
        Self {
            engine,
            helper,
            started: false,
            attempted: false,
            retry_at: None,
            warning: None,
            previous: None,
            nodes: BTreeMap::new(),
            links: BTreeMap::new(),
            flows: HashSet::new(),
            inodes: HashSet::new(),
            totals: HashMap::new(),
            dev: HashMap::new(),
        }
    }

    fn read_tables(
        &mut self,
        inspected: &[Inspect],
    ) -> (
        BTreeMap<String, Table>,
        Option<HashMap<Flow, u64>>,
        &'static str,
    ) {
        let targets: Vec<_> = inspected
            .iter()
            .filter(|item| item.pid > 0 && !item.mode.starts_with("container:"))
            .collect();
        if targets.is_empty() {
            return (BTreeMap::new(), None, "Engine");
        }

        if !self.started && self.retry_at.is_none_or(|at| Instant::now() >= at) {
            self.attempted = true;
            // Keep the host namespaces read-only aside from the helper's private heartbeat.
            let args = [
                "run",
                "--detach",
                "--rm",
                "--name",
                &self.helper,
                "--label",
                "argus.netmap.probe=true",
                "--pid=host",
                "--network=host",
                "--read-only",
                "--tmpfs",
                "/tmp:rw,noexec,nosuid,size=64k",
                "--cap-drop=ALL",
                "--cap-add=SYS_PTRACE",
                "--security-opt=no-new-privileges",
                "busybox:latest",
                "sh",
                "-c",
                HEARTBEAT,
            ];
            match self.engine.start_probe(&args) {
                Ok(_) => {
                    self.started = true;
                    self.warning = None;
                }
                Err(error) => {
                    self.engine.cleanup(&self.helper);
                    self.retry_at = Some(Instant::now() + HISTORY);
                    self.warning = Some(format!(
                        "Helper unavailable. Using container exec where possible. {error}"
                    ));
                }
            }
        }

        if self.started {
            let mut tables = BTreeMap::new();
            let mut bytes = None;
            let mut ok = true;
            for batch in targets.chunks(64) {
                let targets: Vec<_> = batch
                    .iter()
                    .map(|item| format!("{}:{}", item.id, item.pid))
                    .collect();
                let mut args = vec!["exec", &self.helper, "sh", "-c", SAMPLE, "argus-netmap"];
                args.extend(targets.iter().map(String::as_str));
                match self.engine.probe(&args) {
                    Ok(output) => {
                        for section in output.split("### ").skip(1) {
                            if let Some((id, text)) = section.split_once('\n') {
                                if id == "@conntrack" {
                                    bytes = Some(parse_conntrack(text));
                                } else {
                                    tables.insert(id.to_owned(), parse_table(text));
                                }
                            }
                        }
                    }
                    Err(error) => {
                        self.warning = Some(format!(
                            "Helper sampling failed. Using container exec where possible. {error}"
                        ));
                        self.engine.cleanup(&self.helper);
                        self.started = false;
                        self.retry_at = Some(Instant::now() + Duration::from_secs(5));
                        ok = false;
                        break;
                    }
                }
            }
            if ok && tables.values().all(|table| table.readable) && tables.len() == targets.len() {
                return (tables, bytes, "Host helper");
            }
            if ok {
                self.warning = Some("Some host socket tables were inaccessible. Trying container exec for those containers.".into());
                let missing = targets
                    .into_iter()
                    .filter(|item| !tables.get(&item.id).is_some_and(|table| table.readable))
                    .collect();
                tables.extend(self.read_with_exec(missing));
                return (tables, bytes, "Helper + exec");
            }
        }

        (self.read_with_exec(targets), None, "Container exec")
    }

    fn read_with_exec(&self, targets: Vec<&Inspect>) -> BTreeMap<String, Table> {
        let mut results = BTreeMap::new();
        for batch in targets.chunks(8) {
            if self.engine.stopped() {
                break;
            }
            std::thread::scope(|scope| {
                let threads: Vec<_> = batch.iter().map(|item| scope.spawn(|| {
                    // A missing IPv6 table must not discard the other tables.
                    self.engine.probe(&["exec", &item.id, "sh", "-c", "cat /proc/net/tcp /proc/net/tcp6 /proc/net/unix /proc/net/dev 2>/dev/null; :"])
                        .or_else(|_| self.engine.probe(&["exec", &item.id, "cat", "/proc/net/tcp"]))
                        .ok().map(|out| (item.id.clone(), parse_table(&out)))
                })).collect();
                results.extend(
                    threads
                        .into_iter()
                        .filter_map(|thread| thread.join().ok().flatten()),
                );
            });
        }
        results
    }

    pub fn sample(&mut self) -> Result<Snapshot> {
        let running: Vec<_> = resources::list(&self.engine, Resource::Containers)?
            .into_iter()
            .filter(|item| matches!(item.state.as_str(), "running" | "paused"))
            .collect();
        let mut inspected = Vec::<Inspect>::new();
        let mut incomplete = false;
        for batch in running.chunks(64) {
            let mut args = vec!["container", "inspect", "--format", INSPECT];
            args.extend(batch.iter().map(|item| item.id.as_str()));
            match self
                .engine
                .read(&args)
                .and_then(|output| json_lines(&output))
            {
                Ok(records) => inspected.extend(records),
                Err(_) => incomplete = true,
            }
        }
        let (raw_tables, counters, source) = self.read_tables(&inspected);
        let tables: BTreeMap<_, _> = raw_tables.into_iter().collect::<BTreeMap<_, _>>();
        // A sample refreshes inspect data so restarts and network reconnects update PIDs and addresses.
        let details: HashMap<_, _> = inspected
            .iter()
            .map(|item| (item.id.as_str(), item))
            .collect();
        let now = Instant::now();
        let elapsed = self
            .previous
            .map(|prev| now.duration_since(prev).as_secs_f64());
        let delta_rate = |current: u64, previous: u64| match elapsed {
            Some(seconds) if seconds > 0.0 && current >= previous => {
                ((current - previous) as f64 / seconds) as u64
            }
            _ => 0,
        };
        let mut owners = HashMap::new();
        let mut gateways = HashSet::new();
        let mut seen = HashSet::new();
        for item in &running {
            let info = details.get(item.id.as_str());
            let mut node = Node {
                id: item.id.clone(),
                name: item.name.clone(),
                project: item.project.clone(),
                networks: Vec::new(),
                addresses: Vec::new(),
                ports: Vec::new(),
                unix: Vec::new(),
                published: item
                    .fields
                    .iter()
                    .find(|(key, _)| *key == "Ports")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default(),
                rate: None,
                sampled: false,
                shared_namespace: false,
                gone: None,
            };
            seen.insert(item.id.as_str());
            if let Some(info) = info {
                node.shared_namespace = info.mode == "host" || info.mode.starts_with("container:");
                for (name, network) in info.networks.iter().flatten() {
                    node.networks.push(name.clone());
                    for addr in [&network.ipv4, &network.ipv6]
                        .into_iter()
                        .filter_map(|raw| raw.parse().ok())
                        .map(normalized)
                    {
                        owners.entry(addr).or_insert(item.id.as_str());
                        node.addresses.push(addr);
                    }
                    gateways.extend(
                        [&network.gateway, &network.gateway6]
                            .into_iter()
                            .filter_map(|raw| raw.parse().ok())
                            .map(normalized),
                    );
                }
            }
            if let Some(table) = tables.get(item.id.as_str()) {
                node.sampled = table.readable;
                node.ports.extend(table.ports());
                node.unix
                    .extend(table.sockets().into_iter().map(str::to_owned));
                if let Some((rx, tx)) = table.counters {
                    if let Some((prev_rx, prev_tx)) = self.dev.insert(item.id.clone(), (rx, tx)) {
                        node.rate = Some((delta_rate(rx, prev_rx), delta_rate(tx, prev_tx)));
                    }
                } else {
                    self.dev.remove(&item.id);
                }
            } else {
                self.dev.remove(&item.id);
            }
            self.nodes.insert(item.id.clone(), node);
        }
        self.dev.retain(|id, _| seen.contains(id.as_str()));
        self.nodes.retain(|id, node| {
            if seen.contains(id.as_str()) {
                return true;
            }
            node.rate = None;
            now.duration_since(*node.gone.get_or_insert(now)) < HISTORY
        });

        let attribution: BTreeMap<_, _> = tables
            .iter()
            .filter(|(id, _)| {
                // Host-network containers expose a shared table. Show their listeners but don't
                // claim that another host process's connections belong to that container.
                details
                    .get(id.as_str())
                    .is_some_and(|info| info.mode != "host")
            })
            .map(|(id, table)| (id.as_str(), table))
            .collect();
        let tcp = connections(&attribution, &owners, &gateways);
        let unix = unix_connections(&attribution, &details);
        let mut sample = BTreeMap::new();
        // Aggregate sockets by directed endpoint while keeping individual flow identities for deltas.
        for (flow, connection) in &tcp {
            let link = sample
                .entry(connection.key.clone())
                .or_insert_with(|| Link::new(connection.key.clone(), now));
            match connection.phase {
                Phase::Established => link.established += 1,
                Phase::Connecting => link.connecting += 1,
                Phase::Closing => link.closing += 1,
            }
            if self.previous.is_some() && !self.flows.contains(flow) {
                link.fresh += 1;
            }
            if let Some(&current) = counters.as_ref().and_then(|c| c.get(flow)) {
                if let Some(&previous) = self.totals.get(flow) {
                    link.rate = link.rate.saturating_add(delta_rate(current, previous));
                }
            }
            if let Some(remote) = &connection.remote {
                if link.remotes.len() < 4 {
                    link.remotes.insert(remote.clone());
                }
            }
        }
        for (inode, key) in &unix {
            let link = sample
                .entry(key.clone())
                .or_insert_with(|| Link::new(key.clone(), now));
            link.established += 1;
            if self.previous.is_some() && !self.inodes.contains(inode) {
                link.fresh += 1;
            }
        }
        self.flows = tcp.into_keys().collect();
        self.inodes = unix.into_keys().collect();
        let accounting = counters.is_some();
        self.totals = counters.unwrap_or_default();
        self.previous = Some(now);
        self.links.retain(|_, link| {
            if now.duration_since(link.seen) >= HISTORY {
                return false;
            }
            link.established = 0;
            link.connecting = 0;
            link.closing = 0;
            link.fresh = 0;
            link.rate = 0;
            true
        });
        for (key, mut link) in sample {
            if let Some(previous) = self.links.get(&key) {
                link.activity = previous.activity;
                link.total = previous.total.saturating_add(link.fresh);
                if link.remotes.len() < 4 {
                    let available = 4 - link.remotes.len();
                    link.remotes.extend(
                        previous
                            .remotes
                            .difference(&link.remotes)
                            .take(available)
                            .cloned()
                            .collect::<Vec<_>>(),
                    );
                }
            } else {
                link.total = link.established + link.connecting + link.closing;
            }
            if link.fresh > 0 || link.rate > 0 {
                link.activity = Some(now);
            }
            self.links.insert(key, link);
        }
        let mut nodes: Vec<_> = self.nodes.values().cloned().collect();
        nodes.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
        let warning = if incomplete {
            Some("Some containers changed during inspection. Waiting for the next sample.".into())
        } else if self.started && source == "Host helper" {
            None
        } else {
            self.warning.clone()
        };
        Ok(Snapshot {
            nodes,
            links: self.links.values().cloned().collect(),
            sampled_at: now,
            source,
            accounting,
            warning,
        })
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        if self.attempted {
            self.engine.cleanup(&self.helper);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_ipv6_and_ipv4_mapped_proc_addresses() {
        assert_eq!(
            proc_addr("0000000000000000FFFF0000020011AC:1F90"),
            Some("172.17.0.2:8080".parse().unwrap())
        );
        assert_eq!(
            proc_addr("B80D0120000000000000000001000000:01BB"),
            Some("[2001:db8::1]:443".parse().unwrap())
        );
        assert_eq!(proc_addr("abc:xyz"), None);
    }

    #[test]
    fn deduplicates_both_ends_of_an_open_tcp_connection() {
        let client = parse_table("0: 020011AC:C001 030011AC:1F90 01");
        let server =
            parse_table("0: 00000000:1F90 00000000:0000 0A\n1: 030011AC:1F90 020011AC:C001 01");
        let tables = BTreeMap::from([("client", &client), ("server", &server)]);
        let owners = HashMap::from([
            ("172.17.0.2".parse().unwrap(), "client"),
            ("172.17.0.3".parse().unwrap(), "server"),
        ]);
        let flows = connections(&tables, &owners, &HashSet::new());
        assert_eq!(flows.len(), 1);
        let link = &flows.values().next().unwrap().key;
        assert_eq!(link.from, "client");
        assert_eq!(link.to, "server");
        assert_eq!(link.target, Endpoint::Tcp(8080));
    }

    #[test]
    fn resolves_conflicting_unix_socket_paths_by_shared_mount() {
        let path = "/run/shared/service socket";
        let client = parse_table(&format!(
            "0000000000000000: 00000004 00000000 00000000 0001 03 56 {path}"
        ));
        let one = parse_table(&format!(
            "0000000000000000: 00000002 00000000 00010000 0001 01 57 {path}"
        ));
        let two = parse_table(&format!(
            "0000000000000000: 00000002 00000000 00010000 0001 01 58 {path}"
        ));
        let tables = BTreeMap::from([("client", &client), ("one", &one), ("two", &two)]);
        assert!(unix_connections(&tables, &HashMap::new()).is_empty());

        let mount = |source: &str| Inspect {
            mounts: Some(vec![Mount {
                source: source.into(),
                destination: "/run/shared".into(),
            }]),
            ..Default::default()
        };
        let client = mount("/first");
        let one = mount("/second");
        let two = mount("/first");
        let inspected = HashMap::from([("client", &client), ("one", &one), ("two", &two)]);
        let links = unix_connections(&tables, &inspected);
        assert_eq!(
            links[&56],
            LinkKey {
                from: "client".into(),
                to: "two".into(),
                target: Endpoint::Unix(path.into())
            }
        );
    }

    #[test]
    fn sums_conntrack_bytes_and_excludes_loopback_interface_traffic() {
        let line = "ipv4 2 tcp 6 22 ESTABLISHED src=172.17.0.2 dst=172.17.0.3 sport=49153 dport=8080 packets=2 bytes=128 src=172.17.0.3 dst=172.17.0.2 sport=8080 dport=49153 packets=2 bytes=156";
        let flow = Flow(
            "172.17.0.2:49153".parse().unwrap(),
            "172.17.0.3:8080".parse().unwrap(),
        );
        assert_eq!(parse_conntrack(line)[&flow], 284);
        let table = parse_table(
            "lo: 129 1 0 0 0 0 0 0 129 1 0 0 0 0 0 0\neth0: 200 1 0 0 0 0 0 0 300 1 0 0 0 0 0 0",
        );
        assert_eq!(table.counters, Some((200, 300)));
    }
}
