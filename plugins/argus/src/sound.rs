//! Plays a floor's sound through whatever player the machine has. Nothing
//! waits for it: a missing player or a bad file is silence, not an error.

use std::path::Path;
use std::process::{Command, Stdio};

/// Players to try, with the arguments that make each one quiet and brief.
#[cfg(target_os = "macos")]
const PLAYERS: [(&str, &[&str]); 3] = [
    ("afplay", &[]),
    ("mpv", &["--no-video", "--really-quiet"]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
];
#[cfg(not(target_os = "macos"))]
const PLAYERS: [(&str, &[&str]); 6] = [
    ("mpv", &["--no-video", "--really-quiet"]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
    ("mpg123", &["-q"]),
    ("pw-play", &[]),
    ("paplay", &[]),
    ("aplay", &["-q"]),
];

/// Start playing `file` and return at once. Set `HERDR_DISABLE_SOUND` to mute.
pub fn play(file: &Path) {
    if std::env::var_os("HERDR_DISABLE_SOUND").is_some() || !file.is_file() {
        return;
    }
    for (player, args) in PLAYERS {
        let child = Command::new(player)
            .args(args)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            // Reap it off-thread so a long-lived argus leaves no zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }
    }
}
