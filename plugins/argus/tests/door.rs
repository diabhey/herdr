//! Exercise the actual wrapper and decision path with a harmless stand-in.
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// Not a test of its own: the next one runs a copy of this program called
/// `claude`, which makes the call as a session you started yourself would.
#[test]
#[ignore = "run by the test below"]
fn a_session_that_makes_the_call() {
    if let Ok(shim) = std::env::var("SHIM") {
        let status = Command::new(shim).arg("apply").status().expect("run");
        std::process::exit(status.code().unwrap_or(1));
    }
}

/// Two floors with one rule each. The session's subscription picks the rule,
/// as it picks the floor its desk is on, whatever folder it works in.
#[test]
fn the_rule_is_that_of_the_floor_with_the_sessions_subscription() {
    let dir = std::env::temp_dir().join(format!("argus-door-floor-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".claude-work")).expect("isolated directory");
    std::fs::create_dir_all(dir.join("client")).expect("isolated directory");
    let dir = std::fs::canonicalize(dir).expect("path");
    let fake = dir.join("kubectl");
    std::fs::write(&fake, "#!/bin/sh\nexit 0\n").expect("fake");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).expect("executable");
    std::fs::write(
        dir.join("building.toml"),
        format!(
            r#"
[[floors]]
id = "personal"
roots = ["{}"]
harnesses = ["claude"]
server_room = "allow"
[[floors]]
id = "work"
roots = ["{}/client"]
harnesses = ["claude-work"]
server_room = "deny"
[[harnesses]]
id = "claude"
account = "you@example.com"
[[harnesses]]
id = "claude-work"
kind = "claude"
account = "you@work.example"
env = {{ CLAUDE_CONFIG_DIR = "~/.claude-work" }}
[server_room]
tools = ["kubectl"]
"#,
            dir.display(),
            dir.display()
        ),
    )
    .expect("config");
    let bin = dir.join("gate/bin");
    let path = std::env::join_paths([bin.clone(), dir.clone(), "/usr/bin".into(), "/bin".into()])
        .expect("path");
    let run_in = |folder: &str, program: &std::path::Path, args: &[&str], vars: &[(&str, &str)]| {
        Command::new(program)
            .args(args)
            .current_dir(dir.join(folder))
            .env_clear()
            .env("HOME", &dir)
            .env("PATH", &path)
            .env("HERDR_PLUGIN_STATE_DIR", &dir)
            .env("HERDR_PLUGIN_CONFIG_DIR", &dir)
            .env("HERDR_DISABLE_SOUND", "1")
            .env("HERDR_PANE_ID", "p1")
            .env("HERDR_SOCKET_PATH", "demo")
            .env("HERDR_BIN_PATH", "/usr/bin/false")
            .envs(vars.iter().copied())
            .output()
            .expect("run")
            .status
            .code()
    };
    let argus = std::path::Path::new(env!("CARGO_BIN_EXE_argus"));
    assert_eq!(run_in("", argus, &["gate", "install"], &[]), Some(0));
    let shim = bin.join("kubectl");
    let sign_in = |file: &str, email: &str| {
        let text = format!(r#"{{"oauthAccount":{{"emailAddress":"{email}"}}}}"#);
        std::fs::write(dir.join(file), text).expect("sign in");
    };
    let apply = |vars: &[(&str, &str)]| run_in("", &shim, &["apply"], vars);
    let work_folder = dir.join(".claude-work").display().to_string();
    sign_in(".claude.json", "you@example.com");
    sign_in(".claude-work/.claude.json", "you@work.example");
    assert_eq!(apply(&[("ARGUS_HARNESS", "claude")]), Some(0));
    assert_eq!(
        apply(&[
            ("ARGUS_HARNESS", "claude-work"),
            ("CLAUDE_CONFIG_DIR", &work_folder)
        ]),
        Some(126)
    );
    // Work's account signed in where the personal one belongs.
    sign_in(".claude.json", "you@work.example");
    assert_eq!(apply(&[("ARGUS_HARNESS", "claude")]), Some(126));
    // So does a session you started yourself.
    let claude = dir.join("claude");
    std::fs::copy(std::env::current_exe().expect("this program"), &claude).expect("copy");
    let shim_path = shim.display().to_string();
    let by_hand = |folder: &str| {
        let args = ["--ignored", "--exact", "a_session_that_makes_the_call"];
        run_in(folder, &claude, &args, &[("SHIM", &shim_path)])
    };
    assert_eq!(by_hand(""), Some(126));
    sign_in(".claude.json", "you@example.com");
    assert_eq!(by_hand(""), Some(0));
    // A folder whose floor refuses keeps refusing, whoever pays.
    assert_eq!(by_hand("client"), Some(126));
    std::fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn an_unwritable_request_or_invalid_rule_cannot_launch_a_tool() {
    let dir = std::env::temp_dir().join(format!("argus-door-e2e-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("isolated directory");
    let file = dir.join("building.toml");
    let binary = env!("CARGO_BIN_EXE_argus");
    let fake = dir.join("kubectl");
    std::fs::write(&fake, "#!/bin/sh\nprintf '%s' \"$1\" > \"$MARKER\"\n").expect("fake");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).expect("executable");
    let marker = dir.join("ran");
    let bin = dir.join("gate/bin");
    let path = std::env::join_paths([bin.clone(), dir.clone(), "/usr/bin".into(), "/bin".into()])
        .expect("path");
    let command = |executable: &std::path::Path, args: &[&str]| {
        Command::new(executable)
            .args(args)
            .current_dir(&dir)
            .env_clear()
            .env("HOME", &dir)
            .env("PATH", &path)
            .env("MARKER", &marker)
            .env("HERDR_PLUGIN_STATE_DIR", &dir)
            .env("HERDR_PLUGIN_CONFIG_DIR", &dir)
            .env("HERDR_DISABLE_SOUND", "1")
            .env("HERDR_PANE_ID", "p1")
            .env("HERDR_SOCKET_PATH", "demo")
            .env("HERDR_BIN_PATH", "/usr/bin/false")
            .output()
            .expect("run")
            .status
            .code()
    };
    let config = "[server_room]\nwait_seconds=0\ntools=['kubectl']\n";
    std::fs::write(&file, config).expect("config");
    assert_eq!(command(binary.as_ref(), &["gate", "install"]), Some(0));
    let shim = bin.join("kubectl");
    assert_eq!(command(&shim, &["get", "pods"]), Some(0));
    assert_eq!(std::fs::read_to_string(&marker).expect("marker"), "get");
    std::fs::remove_file(&marker).expect("reset");
    let requests = dir.join("gate/requests");
    std::fs::write(&requests, "invalid directory").expect("obstruction");
    assert_eq!(
        command(&shim, &["apply", "--token=demo-private"]),
        Some(126)
    );
    std::fs::remove_file(&requests).expect("unblock");
    assert_eq!(command(&shim, &["apply", "--token=demo-private"]), Some(75));
    std::fs::write(&file, "[server_room]\naccess='invalid'").expect("broken policy");
    assert_eq!(command(&shim, &["get", "pods"]), Some(126));
    assert!(!marker.exists());
    let log = std::fs::read_to_string(dir.join("gate/access.log")).expect("log");
    assert!(!log.contains("demo-private"));
    std::fs::remove_dir_all(dir).expect("cleanup");
}
