//! The office ends when its terminal does: killed, not closed with a key.
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The two ends of a new terminal, 160 by 50. The first is the window's.
fn terminal() -> (std::fs::File, OwnedFd) {
    let (mut window, mut program) = (0, 0);
    let mut size = libc::winsize {
        ws_row: 50,
        ws_col: 160,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: both ends are written before they are read, and the call only
    // reads the size.
    unsafe {
        let made = libc::openpty(
            &mut window,
            &mut program,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        );
        assert_eq!(made, 0, "a terminal");
        // The office must not hold the window's end open itself.
        libc::fcntl(window, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(window, libc::F_SETFL, libc::O_NONBLOCK);
        (
            std::fs::File::from_raw_fd(window),
            OwnedFd::from_raw_fd(program),
        )
    }
}

fn office(dir: &Path, terminal: OwnedFd, told: bool) -> Child {
    let end = || Stdio::from(terminal.try_clone().expect("the terminal"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_argus"));
    command
        .arg("office")
        .env_clear()
        .env("HOME", dir)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color")
        .env("HERDR_PLUGIN_STATE_DIR", dir)
        .env("HERDR_PLUGIN_CONFIG_DIR", dir)
        .env("HERDR_DISABLE_SOUND", "1")
        .env("HERDR_SOCKET_PATH", "demo")
        .env("HERDR_BIN_PATH", "/usr/bin/false")
        .stdin(end())
        .stdout(end())
        .stderr(end());
    if told {
        // SAFETY: both calls may be made between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY.into(), 0);
                Ok(())
            });
        }
    }
    command.spawn().expect("the office")
}

/// `told`: the system tells the program that its terminal went, as it does
/// for the one the terminal was opened for. A program started from a shell
/// that stays hears nothing.
fn ends_with_its_terminal(told: bool) {
    let dir = std::env::temp_dir().join(format!("argus-hangup-{told}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("isolated directory");
    let (mut window, program) = terminal();
    let mut office = office(&dir, program, told);
    let pin = dir.join("office.pid");
    // Take what it draws, until it has been waiting for a key for a while.
    let started = Instant::now();
    let mut drawn = 0;
    let mut buffer = [0u8; 65536];
    while started.elapsed() < Duration::from_secs(2) {
        match window.read(&mut buffer) {
            Ok(count) => drawn += count,
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(drawn > 1000, "it drew {drawn} bytes");
    assert!(pin.exists());
    assert!(office.try_wait().expect("status").is_none(), "it runs");

    drop(window);
    let gone = Instant::now();
    let status = loop {
        if let Some(status) = office.try_wait().expect("status") {
            break Some(status);
        }
        if gone.elapsed() > Duration::from_secs(5) {
            office.kill().expect("kill");
            office.wait().expect("wait");
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let left = pin.exists();
    std::fs::remove_dir_all(&dir).expect("cleanup");
    let status = status.expect("it still ran 5 seconds after its terminal was gone");
    assert!(status.success(), "{status}");
    assert!(
        !left,
        "it left its pid file, so the next one would not open"
    );
}

#[test]
fn the_office_ends_when_the_system_says_its_terminal_is_gone() {
    ends_with_its_terminal(true);
}

#[test]
fn the_office_ends_when_its_terminal_is_gone_and_nobody_says_so() {
    ends_with_its_terminal(false);
}
