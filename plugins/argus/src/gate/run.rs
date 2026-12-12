//! `argus gate-run --gate DIR --config DIR <tool> [args…]`: what a stand-in
//! runs in place of the real tool. It decides, then becomes the real tool or
//! exits with a message written for the agent that made the call.

use super::classify::classify;
use super::{Door, Entry, Request, Standing, Verdict, command_line, verdict};
use crate::building::{self, Access};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The door refused: `126`, as a shell says "found it, may not run it".
const REFUSED: i32 = 126;
/// Nobody answered in time: `75`, the temporary-failure code. Try again later.
const NO_ANSWER: i32 = 75;
const POLL: Duration = Duration::from_millis(250);
/// A session that keeps asking is announced again this often, not every time.
const ANNOUNCE_EVERY: i64 = 5 * 60;

struct Call {
    door: Door,
    config_dir: PathBuf,
    tool: String,
    args: Vec<String>,
}

fn parse(mut raw: std::vec::IntoIter<String>) -> anyhow::Result<Call> {
    let mut gate = None;
    let mut config = None;
    let tool = loop {
        match raw.next().as_deref() {
            Some("--gate") => gate = raw.next().map(PathBuf::from),
            Some("--config") => config = raw.next().map(PathBuf::from),
            Some(tool) => break tool.to_owned(),
            None => anyhow::bail!("gate-run needs a tool to run"),
        }
    };
    Ok(Call {
        door: gate.map_or_else(|| Door::new(&crate::paths::state_dir()), Door::at),
        config_dir: config.unwrap_or_else(crate::paths::config_dir),
        tool,
        args: raw.collect(),
    })
}

/// The real tool: the first one on `PATH` that isn't a stand-in.
pub fn real_tool(tool: &str, shims: &Path, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let shims = std::fs::canonicalize(shims).unwrap_or_else(|_| shims.to_owned());
    std::env::split_paths(path)
        .filter(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()) != shims)
        .map(|dir| dir.join(tool))
        .find(|candidate| candidate.is_file())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Become the real tool. Only returns when that failed.
fn become_tool(real: &Path, args: &[String]) -> i32 {
    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(real).args(args).exec();
    eprintln!("argus: could not run {}: {error}", real.display());
    127
}

/// Tell the user through herdr: a toast, and the floor's request sound or herdr's own.
fn announce(who: &str, command: &str, sound: Option<&Path>) {
    use std::process::{Command, Stdio};
    let herdr = std::env::var("HERDR_BIN_PATH").unwrap_or_else(|_| "herdr".into());
    let body = format!(
        "{who} wants in: {}",
        crate::sessions::truncate(command, 120)
    );
    let _ = Command::new(herdr)
        .args(["notification", "show", "Server room", "--body", &body])
        .args(["--sound", if sound.is_some() { "none" } else { "request" }])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Some(sound) = sound {
        crate::sound::play(sound);
    }
}

pub fn main(raw: std::vec::IntoIter<String>) -> i32 {
    let call = match parse(raw) {
        Ok(call) => call,
        Err(error) => {
            eprintln!("argus: {error}");
            return 2;
        }
    };
    let Call {
        door,
        config_dir,
        tool,
        args,
    } = call;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(real) = real_tool(&tool, &door.bin(), &path) else {
        eprintln!("{tool}: not found");
        return 127;
    };
    // A shell with no pane cannot file an approval request.
    let Some(pane) = std::env::var("HERDR_PANE_ID")
        .ok()
        .filter(|pane| !pane.is_empty())
    else {
        eprintln!("argus: cannot check {tool} permissions without a Herdr pane.");
        return REFUSED;
    };
    let socket = std::env::var("HERDR_SOCKET_PATH").unwrap_or_default();
    let cwd = std::env::current_dir()
        .map(|cwd| cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (building, trouble) = building::load(&config_dir);
    if let Some(error) = trouble {
        eprintln!("argus: unable to check server-room permissions. {error}");
        return REFUSED;
    }
    let floor = building.floor_of(Some(&cwd));
    let persona = std::env::var("ARGUS_PERSONA").ok();
    let rule = building.door_rule(floor, persona.as_deref());
    let gate = &building.server_room;
    let class = classify(&tool, &args);
    let command = command_line(&tool, &args);
    let entry = |decision: &str| Entry {
        t: now(),
        pane: pane.clone(),
        socket: socket.clone(),
        tool: tool.clone(),
        class: class.word().to_owned(),
        decision: decision.to_owned(),
        command: command.clone(),
        cwd: cwd.clone(),
    };
    let standing = door.standing(&socket, &pane, now());
    let refuse = |why: &str| {
        door.log(&entry("refused"));
        eprintln!(
            "argus: {why}\nCarry on without {tool} and tell the user what you couldn't do. Don't run {tool} another way."
        );
        REFUSED
    };
    match verdict(rule, gate.read_only, class, &standing) {
        Verdict::Open => {
            let let_in = matches!(standing, Standing::Granted(_)) && rule == Access::Ask;
            door.log(&entry(if let_in { "granted" } else { "open" }));
            become_tool(&real, &args)
        }
        Verdict::Refuse if standing == Standing::Denied => {
            refuse("the office refused server-room access for this session.")
        }
        Verdict::Refuse => refuse(&format!(
            "the house rule for this session is no {tool} (floor {}).",
            building.floors[floor].name
        )),
        Verdict::Wait => {
            let earlier = match &standing {
                Standing::Asking(request) => Some(request.at),
                _ => None,
            };
            let request = Request {
                pane: pane.clone(),
                socket: socket.clone(),
                tool: tool.clone(),
                command: command.clone(),
                cwd: cwd.clone(),
                at: now(),
            };
            if let Err(error) = door.ask(request) {
                return refuse(&format!(
                    "cannot save the server-room request for {tool}. {error}"
                ));
            }
            door.log(&entry("asked"));
            if earlier.is_none_or(|at| now() - at >= ANNOUNCE_EVERY) {
                let who = Path::new(&cwd)
                    .file_name()
                    .map_or_else(|| pane.clone(), |name| name.to_string_lossy().into_owned());
                announce(&who, &command, building.request_sound(floor));
            }
            eprintln!(
                "argus: {tool} is behind the server-room door. Asked the office to let this session in; waiting up to {}s.",
                gate.wait_seconds
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(gate.wait_seconds);
            loop {
                match door.standing(&socket, &pane, now()) {
                    Standing::Granted(_) => {
                        // A building reload can revoke access while a request waits.
                        let (latest, error) = building::load(&config_dir);
                        let current_rule =
                            latest.door_rule(latest.floor_of(Some(&cwd)), persona.as_deref());
                        let grant = door.standing(&socket, &pane, now());
                        if error.is_some()
                            || !latest.server_room.tools.contains(&tool)
                            || verdict(current_rule, latest.server_room.read_only, class, &grant)
                                != Verdict::Open
                        {
                            return refuse(
                                "server-room permission changed while waiting. Try again.",
                            );
                        }
                        eprintln!("argus: the office let this session in.");
                        door.log(&entry("granted"));
                        return become_tool(&real, &args);
                    }
                    Standing::Denied => {
                        return refuse("the office refused server-room access for this session.");
                    }
                    Standing::None | Standing::Asking(_) => {}
                }
                if std::time::Instant::now() >= deadline {
                    door.log(&entry("timeout"));
                    eprintln!(
                        "argus: the office hasn't answered yet. The request stays open there.\nTell the user this session is waiting for server-room access, then run the command again later. Don't run {tool} another way."
                    );
                    return NO_ANSWER;
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_tool_is_the_first_on_path_that_is_not_a_stand_in() {
        let root = std::env::temp_dir().join(format!("argus-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (shims, first, second) = (root.join("gate/bin"), root.join("a"), root.join("b"));
        for dir in [&shims, &first, &second] {
            std::fs::create_dir_all(dir).expect("mkdir");
        }
        std::fs::write(shims.join("docker"), "#!/bin/sh\n").expect("write");
        std::fs::write(second.join("docker"), "#!/bin/sh\n").expect("write");
        let path = std::env::join_paths([&shims, &first, &second]).expect("path");
        assert_eq!(
            real_tool("docker", &shims, &path),
            Some(second.join("docker"))
        );
        assert_eq!(real_tool("podman", &shims, &path), None);
        let only_shims = std::env::join_paths([&shims]).expect("path");
        assert_eq!(real_tool("docker", &shims, &only_shims), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_stand_in_passes_its_folders_and_the_tool_before_the_arguments() {
        let raw = [
            "--gate", "/s/gate", "--config", "/c", "docker", "--gate", "ps",
        ]
        .map(str::to_owned)
        .to_vec()
        .into_iter();
        let call = parse(raw).expect("parses");
        assert_eq!(call.door.dir(), Path::new("/s/gate"));
        assert_eq!(call.config_dir, Path::new("/c"));
        assert_eq!(call.tool, "docker");
        // Options after the tool are the tool's own.
        assert_eq!(call.args, ["--gate", "ps"]);
    }
}
