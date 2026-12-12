//! The server-room door. Sessions under herdr ask before they use Docker:
//! a stand-in named `docker` goes first on their `PATH` and hands every call
//! to `argus gate-run`, which lets it through, makes it wait for an answer
//! from the office, or refuses it. Every call is written to a log.
//!
//! The door is a house rule for sessions that follow it, not a lock: a
//! program that calls the real binary by its full path walks past. A hard
//! block belongs in the harness's own permission rules or a sandbox.
//!
//! Everything is a file under `<state>/gate/`, so the office, the stand-ins
//! and the event hook agree without talking to each other:
//!
//! | Path | What |
//! | --- | --- |
//! | `bin/<tool>` | The stand-ins |
//! | `requests/<key>.json` | A session waiting at the door |
//! | `grants/<key>.json` | A session let in, and until when |
//! | `denied/<key>` | A session refused |
//! | `access.log` | Every call, one JSON line each |

pub mod classify;
pub mod run;

use anyhow::{Context, Result};
use classify::Class;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A request nobody answered goes stale after this long.
pub const REQUEST_TTL: i64 = 30 * 60;
/// The log rotates at this size, keeping one old file.
const LOG_MAX: u64 = 1024 * 1024;

/// A session waiting at the door.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub pane: String,
    /// The herdr server the pane belongs to. Pane ids repeat across servers.
    #[serde(default)]
    pub socket: String,
    pub tool: String,
    /// The command as typed, shortened.
    pub command: String,
    #[serde(default)]
    pub cwd: String,
    /// When it first asked, seconds since the epoch.
    pub at: i64,
}

/// A session that was let in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub pane: String,
    #[serde(default)]
    pub socket: String,
    pub at: i64,
    /// Seconds since the epoch; zero means until the session ends.
    #[serde(default)]
    pub until: i64,
}

impl Grant {
    pub fn live(&self, now: i64) -> bool {
        self.until == 0 || now < self.until
    }
}

/// Where a session stands with the door.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Never asked, or its grant ran out.
    None,
    Asking(Request),
    Granted(Grant),
    Denied,
}

/// A session that was refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub pane: String,
    #[serde(default)]
    pub socket: String,
    pub at: i64,
}

/// The door as the office sees it at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Everyone waiting, longest first.
    pub requests: Vec<Request>,
    pub grants: Vec<Grant>,
    pub denied: Vec<Refusal>,
}

impl Snapshot {
    pub fn standing(&self, socket: &str, pane: &str) -> Standing {
        let same =
            |other_socket: &str, other_pane: &str| other_socket == socket && other_pane == pane;
        if let Some(grant) = self
            .grants
            .iter()
            .find(|grant| same(&grant.socket, &grant.pane))
        {
            return Standing::Granted(grant.clone());
        }
        if self
            .denied
            .iter()
            .any(|refusal| same(&refusal.socket, &refusal.pane))
        {
            return Standing::Denied;
        }
        match self
            .requests
            .iter()
            .find(|request| same(&request.socket, &request.pane))
        {
            Some(request) => Standing::Asking(request.clone()),
            None => Standing::None,
        }
    }
}

/// One line of the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub t: i64,
    pub pane: String,
    #[serde(default)]
    pub socket: String,
    pub tool: String,
    /// `read` or `change`.
    pub class: String,
    /// What the door did: `open`, `granted`, `asked`, `refused`, `timeout`.
    pub decision: String,
    pub command: String,
    #[serde(default)]
    pub cwd: String,
}

#[derive(Clone, Debug)]
pub struct Door {
    dir: PathBuf,
}

/// A file name for one pane of one herdr server.
pub fn key(socket: &str, pane: &str) -> String {
    let pane: String = pane
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    // FNV-1a: stable across runs, unlike the standard hasher.
    let hash = socket
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("{pane}-{:08x}", hash as u32)
}

/// The command as the log and the office show it: one line, 300 characters at most.
pub fn command_line(tool: &str, args: &[String]) -> String {
    // Deployment arguments can include inline credentials.
    if classify::INFRA.contains(&tool) {
        let words = match tool {
            "aws" | "az" => 2,
            "gcloud" => 3,
            _ => 1,
        };
        let action = args
            .iter()
            .take(words)
            .take_while(|word| {
                word.len() <= 32
                    && !word.starts_with('-')
                    && word
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c == b'-' || c.is_ascii_digit())
            })
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        return format!("{tool} {action} (arguments hidden)");
    }
    let mut line = tool.to_owned();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    let line: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    crate::sessions::truncate(&line, 300)
}

impl Door {
    pub fn new(state_dir: &Path) -> Door {
        Door {
            dir: state_dir.join("gate"),
        }
    }

    pub fn at(dir: PathBuf) -> Door {
        Door { dir }
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the stand-ins live. This goes first on a session's `PATH`.
    pub fn bin(&self) -> PathBuf {
        self.dir.join("bin")
    }

    fn request_path(&self, key: &str) -> PathBuf {
        self.dir.join("requests").join(format!("{key}.json"))
    }

    fn grant_path(&self, key: &str) -> PathBuf {
        self.dir.join("grants").join(format!("{key}.json"))
    }

    fn denied_path(&self, key: &str) -> PathBuf {
        self.dir.join("denied").join(key)
    }

    fn write(&self, path: &Path, text: &str) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Readers never see half a file.
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    // ---------- the stand-ins ----------

    fn shim(&self, tool: &str, argus: &Path, config_dir: &Path) -> String {
        let quote = crate::building::launch::sh_quote;
        format!(
            r#"#!/bin/sh
# argus: the server-room door. Sessions under herdr ask before they use {tool}.
argus={argus}
if [ -x "$argus" ]; then
    exec "$argus" gate-run --gate {gate} --config {config} {tool_word} "$@"
fi
echo "argus: cannot check {tool} permissions. Restore the Argus binary." >&2
exit 126
"#,
            argus = quote(&argus.to_string_lossy()),
            gate = quote(&self.dir.to_string_lossy()),
            config = quote(&config_dir.to_string_lossy()),
            tool_word = quote(tool),
        )
    }

    /// Write a stand-in for every tool behind the door, and remove the ones
    /// for tools that no longer are. Returns whether anything changed.
    pub fn install(&self, tools: &[String], argus: &Path, config_dir: &Path) -> Result<bool> {
        let bin = self.bin();
        std::fs::create_dir_all(&bin).with_context(|| format!("{}", bin.display()))?;
        let mut changed = false;
        for tool in tools {
            let path = bin.join(tool);
            let wanted = self.shim(tool, argus, config_dir);
            if std::fs::read_to_string(&path).is_ok_and(|have| have == wanted) {
                continue;
            }
            self.write(&path, &wanted)
                .with_context(|| format!("{}", path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            }
            changed = true;
        }
        for entry in std::fs::read_dir(&bin)?.flatten() {
            let name = entry.file_name();
            if !tools.iter().any(|tool| name == tool.as_str()) {
                changed |= std::fs::remove_file(entry.path()).is_ok();
            }
        }
        Ok(changed)
    }

    // ---------- asking and answering ----------

    /// File a request. A session that is already waiting keeps its first time.
    pub fn ask(&self, mut request: Request) -> std::io::Result<Request> {
        let key = key(&request.socket, &request.pane);
        if let Standing::Asking(earlier) = self.standing(&request.socket, &request.pane, request.at)
        {
            request.at = earlier.at;
        }
        let text = serde_json::to_string(&request).map_err(std::io::Error::other)?;
        self.write(&self.request_path(&key), &text)?;
        Ok(request)
    }

    /// Everyone waiting, longest first. Requests older than `REQUEST_TTL` are gone.
    pub fn requests(&self, now: i64) -> Vec<Request> {
        let Ok(entries) = std::fs::read_dir(self.dir.join("requests")) else {
            return Vec::new();
        };
        let mut requests: Vec<Request> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let request: Request =
                    serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
                if now - request.at > REQUEST_TTL {
                    let _ = std::fs::remove_file(path);
                    return None;
                }
                Some(request)
            })
            .collect();
        requests.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.pane.cmp(&b.pane)));
        requests
    }

    /// Everyone holding a grant that hasn't run out.
    pub fn grants(&self, now: i64) -> Vec<Grant> {
        let Ok(entries) = std::fs::read_dir(self.dir.join("grants")) else {
            return Vec::new();
        };
        let mut grants: Vec<Grant> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let grant: Grant =
                    serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
                if !grant.live(now) {
                    let _ = std::fs::remove_file(path);
                    return None;
                }
                Some(grant)
            })
            .collect();
        grants.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.pane.cmp(&b.pane)));
        grants
    }

    /// Everything at the door right now, in one look.
    pub fn snapshot(&self, now: i64) -> Snapshot {
        let mut denied: Vec<Refusal> = std::fs::read_dir(self.dir.join("denied"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                serde_json::from_str(&std::fs::read_to_string(entry.path()).ok()?).ok()
            })
            .collect();
        denied.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.pane.cmp(&b.pane)));
        Snapshot {
            requests: self.requests(now),
            grants: self.grants(now),
            denied,
        }
    }

    pub fn standing(&self, socket: &str, pane: &str, now: i64) -> Standing {
        let key = key(socket, pane);
        if let Some(grant) = std::fs::read_to_string(self.grant_path(&key))
            .ok()
            .and_then(|text| serde_json::from_str::<Grant>(&text).ok())
            .filter(|grant| grant.live(now))
        {
            return Standing::Granted(grant);
        }
        if self.denied_path(&key).exists() {
            return Standing::Denied;
        }
        match std::fs::read_to_string(self.request_path(&key))
            .ok()
            .and_then(|text| serde_json::from_str::<Request>(&text).ok())
            .filter(|request| now - request.at <= REQUEST_TTL)
        {
            Some(request) => Standing::Asking(request),
            None => Standing::None,
        }
    }

    /// Let a session in, for `minutes` or, at zero, until it ends.
    pub fn grant(&self, socket: &str, pane: &str, minutes: u64, now: i64) -> std::io::Result<()> {
        let key = key(socket, pane);
        let grant = Grant {
            pane: pane.to_owned(),
            socket: socket.to_owned(),
            at: now,
            until: if minutes == 0 {
                0
            } else {
                now + minutes as i64 * 60
            },
        };
        let text = serde_json::to_string(&grant).map_err(std::io::Error::other)?;
        self.write(&self.grant_path(&key), &text)?;
        let _ = std::fs::remove_file(self.denied_path(&key));
        let _ = std::fs::remove_file(self.request_path(&key));
        Ok(())
    }

    /// Refuse a session. It stays refused until it is let in or ends.
    pub fn deny(&self, socket: &str, pane: &str, now: i64) -> std::io::Result<()> {
        let key = key(socket, pane);
        let refusal = Refusal {
            pane: pane.to_owned(),
            socket: socket.to_owned(),
            at: now,
        };
        let text = serde_json::to_string(&refusal).map_err(std::io::Error::other)?;
        self.write(&self.denied_path(&key), &text)?;
        let _ = std::fs::remove_file(self.grant_path(&key));
        let _ = std::fs::remove_file(self.request_path(&key));
        Ok(())
    }

    /// The session ended, or its standing is taken back: it starts over.
    pub fn forget(&self, socket: &str, pane: &str) {
        let key = key(socket, pane);
        let _ = std::fs::remove_file(self.grant_path(&key));
        let _ = std::fs::remove_file(self.denied_path(&key));
        let _ = std::fs::remove_file(self.request_path(&key));
    }

    // ---------- the log ----------

    fn log_path(&self) -> PathBuf {
        self.dir.join("access.log")
    }

    pub fn log(&self, entry: &Entry) {
        use std::io::Write;
        let path = self.log_path();
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LOG_MAX) {
            let _ = std::fs::rename(&path, path.with_extension("log.1"));
        }
        let Ok(mut line) = serde_json::to_string(entry) else {
            return;
        };
        line.push('\n');
        // One write per line, so lines from two sessions never interleave.
        if let Ok(mut file) = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// The last `count` calls, oldest first.
    pub fn recent(&self, count: usize) -> Vec<Entry> {
        let text = std::fs::read_to_string(self.log_path()).unwrap_or_default();
        let entries: Vec<Entry> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        entries[entries.len().saturating_sub(count)..].to_vec()
    }
}

/// What the door does with a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Open,
    Wait,
    Refuse,
}

/// The house rule for one call: the session's rule for commands that change
/// something, the read-only rule for commands that only look, and whatever
/// the office already answered for this session.
pub fn verdict(
    rule: crate::building::Access,
    read_only: crate::building::Access,
    class: Class,
    standing: &Standing,
) -> Verdict {
    use crate::building::Access;
    let rule = match (class, rule) {
        (_, Access::Allow) => Access::Allow,
        (Class::Read, _) => read_only,
        (Class::Change, rule) => rule,
    };
    match (rule, standing) {
        (Access::Allow, _) => Verdict::Open,
        (Access::Deny, _) => Verdict::Refuse,
        (Access::Ask, Standing::Granted(_)) => Verdict::Open,
        (Access::Ask, Standing::Denied) => Verdict::Refuse,
        (Access::Ask, Standing::None | Standing::Asking(_)) => Verdict::Wait,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::building::Access;

    fn door(name: &str) -> Door {
        let dir = std::env::temp_dir().join(format!("argus-door-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Door::new(&dir)
    }

    fn request(pane: &str, at: i64) -> Request {
        Request {
            pane: pane.into(),
            socket: "/run/a.sock".into(),
            tool: "docker".into(),
            command: "docker compose up -d".into(),
            cwd: "/w".into(),
            at,
        }
    }

    #[test]
    fn a_session_waits_until_it_is_let_in_or_refused() {
        let door = door("standing");
        let socket = "/run/a.sock";
        assert_eq!(door.standing(socket, "w1:p1", 100), Standing::None);
        door.ask(request("w1:p1", 100)).expect("asks");
        // Asking again keeps the first time, so the office shows the real wait.
        assert_eq!(door.ask(request("w1:p1", 160)).expect("asks").at, 100);
        assert_eq!(door.requests(200).len(), 1);

        door.grant(socket, "w1:p1", 0, 200).expect("grants");
        assert!(matches!(
            door.standing(socket, "w1:p1", 99_999),
            Standing::Granted(_)
        ));
        assert!(door.requests(200).is_empty(), "an answered request is gone");
        assert_eq!(door.grants(200).len(), 1);

        door.deny(socket, "w1:p1", 250).expect("denies");
        assert_eq!(door.standing(socket, "w1:p1", 300), Standing::Denied);
        assert!(door.grants(300).is_empty());

        // The office reads the same standing from one look at the door.
        let snapshot = door.snapshot(300);
        assert_eq!(snapshot.standing(socket, "w1:p1"), Standing::Denied);
        assert_eq!(snapshot.standing(socket, "w1:p2"), Standing::None);

        door.forget(socket, "w1:p1");
        assert_eq!(door.standing(socket, "w1:p1", 300), Standing::None);
        assert_eq!(door.snapshot(300), Snapshot::default());
        let _ = std::fs::remove_dir_all(door.dir().parent().expect("parent"));
    }

    #[test]
    fn grants_run_out_and_stale_requests_drop() {
        let door = door("expiry");
        let socket = "/run/a.sock";
        door.grant(socket, "w1:p1", 10, 1_000).expect("grants");
        assert!(matches!(
            door.standing(socket, "w1:p1", 1_000 + 599),
            Standing::Granted(_)
        ));
        assert_eq!(door.standing(socket, "w1:p1", 1_000 + 600), Standing::None);
        assert!(door.grants(1_000 + 600).is_empty());

        door.ask(request("w1:p2", 1_000)).expect("asks");
        assert_eq!(door.requests(1_000 + REQUEST_TTL).len(), 1);
        assert!(door.requests(1_000 + REQUEST_TTL + 1).is_empty());
        let _ = std::fs::remove_dir_all(door.dir().parent().expect("parent"));
    }

    #[test]
    fn the_same_pane_id_on_two_servers_is_two_sessions() {
        let door = door("servers");
        door.grant("/run/a.sock", "w1:p1", 0, 1).expect("grants");
        assert_eq!(door.standing("/run/b.sock", "w1:p1", 2), Standing::None);
        assert_ne!(key("/run/a.sock", "w1:p1"), key("/run/b.sock", "w1:p1"));
        assert!(key("/run/a.sock", "w1:p1").starts_with("w1_p1-"));
        let _ = std::fs::remove_dir_all(door.dir().parent().expect("parent"));
    }

    #[test]
    fn the_rule_reads_differently_for_looking_and_changing() {
        let none = Standing::None;
        let granted = Standing::Granted(Grant {
            pane: "p".into(),
            socket: String::new(),
            at: 0,
            until: 0,
        });
        // The default house rule: look freely, ask before changing.
        assert_eq!(
            verdict(Access::Ask, Access::Allow, Class::Read, &none),
            Verdict::Open
        );
        assert_eq!(
            verdict(Access::Ask, Access::Allow, Class::Change, &none),
            Verdict::Wait
        );
        assert_eq!(
            verdict(Access::Ask, Access::Allow, Class::Change, &granted),
            Verdict::Open
        );
        assert_eq!(
            verdict(Access::Ask, Access::Allow, Class::Change, &Standing::Denied),
            Verdict::Refuse
        );
        // A refused session can still look.
        assert_eq!(
            verdict(Access::Ask, Access::Allow, Class::Read, &Standing::Denied),
            Verdict::Open
        );
        // A floor that denies the server room still lets its sessions look,
        // unless looking is denied too.
        assert_eq!(
            verdict(Access::Deny, Access::Allow, Class::Read, &granted),
            Verdict::Open
        );
        assert_eq!(
            verdict(Access::Deny, Access::Allow, Class::Change, &granted),
            Verdict::Refuse
        );
        assert_eq!(
            verdict(Access::Deny, Access::Deny, Class::Read, &none),
            Verdict::Refuse
        );
        // A trusted persona walks in, even where looking would ask.
        assert_eq!(
            verdict(Access::Allow, Access::Ask, Class::Read, &none),
            Verdict::Open
        );
    }

    #[test]
    fn stand_ins_are_written_once_and_retired_with_their_tool() {
        let door = door("shims");
        let argus = Path::new("/opt/argus/it's here/argus");
        let config = Path::new("/home/me/.config/argus");
        let tools = vec!["docker".to_owned(), "docker-compose".to_owned()];
        assert!(door.install(&tools, argus, config).expect("installs"));
        assert!(!door.install(&tools, argus, config).expect("no change"));
        let shim = std::fs::read_to_string(door.bin().join("docker")).expect("shim");
        assert!(shim.starts_with("#!/bin/sh\n"));
        assert!(shim.contains(r"argus='/opt/argus/it'\''s here/argus'"));
        assert!(shim.contains("gate-run --gate "));
        assert!(shim.contains(" 'docker' \"$@\""));
        assert!(door.install(&tools[..1], argus, config).expect("retires"));
        assert!(!door.bin().join("docker-compose").exists());
        let _ = std::fs::remove_dir_all(door.dir().parent().expect("parent"));
    }

    #[test]
    fn the_log_keeps_every_call_in_order() {
        let door = door("log");
        for (t, decision) in [(1, "open"), (2, "asked"), (3, "granted")] {
            door.log(&Entry {
                t,
                pane: "w1:p1".into(),
                socket: String::new(),
                tool: "docker".into(),
                class: "change".into(),
                decision: decision.into(),
                command: "docker run alpine".into(),
                cwd: "/w".into(),
            });
        }
        let recent: Vec<String> = door
            .recent(2)
            .into_iter()
            .map(|entry| entry.decision)
            .collect();
        assert_eq!(recent, ["asked", "granted"]);
        assert_eq!(
            command_line("docker", &["run".into(), "a\nb".into()]),
            "docker run a b"
        );
        let _ = std::fs::remove_dir_all(door.dir().parent().expect("parent"));
    }
}
