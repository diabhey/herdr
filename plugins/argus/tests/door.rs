//! Exercise the actual wrapper and decision path with a harmless stand-in.
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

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
