//! Scans that outlive the grid.
//!
//! herdr ends every process in a pane's session when the pane closes. So the
//! grid doesn't scan itself: it starts `atlas worker` in a session of its own,
//! and the worker writes each [`Update`] to a log in the plugin state
//! directory. The grid reads the log as it grows. A grid opened while a worker
//! runs reads the log from the top and carries on from there.
//!
//! The worker saves the scan when it finishes, whether or not a grid is open.

use crate::model::{Depth, Saved};
use crate::scan::{Target, Update};
use crate::store::Store;
use anyhow::Context;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// How often the worker looks for a stop request.
const STOP_CHECK: Duration = Duration::from_millis(200);

/// The files one scan shares between its worker and any open grid.
#[derive(Clone, Debug)]
pub struct Files {
    /// The plugin state directory, which holds the saved scans too.
    directory: PathBuf,
    /// Every update of the current or last scan, one JSON object per line.
    log: PathBuf,
    /// The worker's process ID, present while it runs.
    pid: PathBuf,
    /// Created by a grid to ask the worker to stop.
    stop: PathBuf,
}

impl Files {
    pub fn new(directory: &Path) -> Files {
        Files {
            directory: directory.to_owned(),
            log: directory.join("scan.log"),
            pid: directory.join("scan.pid"),
            stop: directory.join("scan.stop"),
        }
    }

    /// The process ID of a worker that is still running.
    pub fn running(&self) -> Option<u32> {
        let pid: u32 = std::fs::read_to_string(&self.pid)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        alive(pid).then_some(pid)
    }

    /// Start a worker in its own session and return a reader for its log.
    pub fn spawn(&self, depth: Depth, target: Target) -> anyhow::Result<Follower> {
        anyhow::ensure!(
            self.running().is_none(),
            "A scan is already running in the background."
        );
        if let Some(directory) = self.log.parent() {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("creating {}", directory.display()))?;
        }
        // Start the log here, so the grid can read it before the worker writes.
        File::create(&self.log).with_context(|| format!("creating {}", self.log.display()))?;
        remove(&self.stop)?;
        let program = std::env::current_exe().context("finding the atlas binary")?;
        let mut command = Command::new(program);
        command
            .arg("worker")
            .args(["--depth", depth.flag()])
            .arg("--state-dir")
            .arg(&self.directory);
        if let Target::Device(address) = target {
            command.args(["--device", &address.to_string()]);
        }
        // SAFETY: setsid is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting the background scan")?;
        // The worker writes its own pid file too. Writing it here as well
        // closes the gap before the worker gets that far.
        std::fs::write(&self.pid, child.id().to_string())
            .with_context(|| format!("writing {}", self.pid.display()))?;
        // Reap the worker when it ends, so it doesn't linger as a zombie that
        // still looks alive while this grid stays open.
        std::thread::spawn(move || child.wait());
        Ok(Follower::new(self.log.clone()))
    }

    /// A reader for the log of the worker that is running now.
    pub fn follow(&self) -> Option<Follower> {
        self.running()?;
        Some(Follower::new(self.log.clone()))
    }

    /// Ask the worker to stop. It answers through the log with `Done`.
    pub fn request_stop(&self) -> anyhow::Result<()> {
        File::create(&self.stop)
            .map(drop)
            .with_context(|| format!("creating {}", self.stop.display()))
    }
}

fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 checks that the process exists and sends nothing.
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0
}

fn remove(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
    }
}

/// Reads updates from a worker's log as they arrive.
pub struct Follower {
    path: PathBuf,
    reader: Option<BufReader<File>>,
    /// A line the worker has only partly written.
    partial: String,
    done: bool,
}

impl Follower {
    fn new(path: PathBuf) -> Follower {
        Follower {
            path,
            reader: None,
            partial: String::new(),
            done: false,
        }
    }

    /// Whether the log has reached `Done`. Nothing more will arrive.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Every complete update written since the last call.
    pub fn read(&mut self) -> anyhow::Result<Vec<Update>> {
        if self.reader.is_none() {
            match File::open(&self.path) {
                Ok(file) => self.reader = Some(BufReader::new(file)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Vec::new());
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("opening {}", self.path.display()));
                }
            }
        }
        let Some(reader) = &mut self.reader else {
            return Ok(Vec::new());
        };
        let mut updates = Vec::new();
        while !self.done {
            let read = reader
                .read_line(&mut self.partial)
                .with_context(|| format!("reading {}", self.path.display()))?;
            if read == 0 || !self.partial.ends_with('\n') {
                break;
            }
            let update: Update = serde_json::from_str(&self.partial)
                .with_context(|| format!("parsing {}", self.path.display()))?;
            self.partial.clear();
            self.done = matches!(update, Update::Done { .. });
            updates.push(update);
        }
        Ok(updates)
    }
}

/// `atlas worker`: run one scan with no terminal, log every update, and save
/// the result. Started by [`Files::spawn`].
pub fn work(depth: Depth, target: Target, files: &Files) -> anyhow::Result<()> {
    let pid = std::process::id().to_string();
    std::fs::write(&files.pid, &pid).with_context(|| format!("writing {}", files.pid.display()))?;
    let outcome = log_scan(depth, target, files);
    // Leave the pid file alone if a newer worker has already replaced it.
    if std::fs::read_to_string(&files.pid).is_ok_and(|current| current.trim() == pid) {
        let _ = std::fs::remove_file(&files.pid);
    }
    let _ = std::fs::remove_file(&files.stop);
    outcome
}

fn log_scan(depth: Depth, target: Target, files: &Files) -> anyhow::Result<()> {
    let mut log = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&files.log)
        .with_context(|| format!("opening {}", files.log.display()))?;
    // The scan's first update says which network it's on, and the app loads
    // that network's last scan then.
    let (sender, updates) = mpsc::channel();
    let store = Store::open(&files.directory);
    let mut app = crate::app::App::new(Saved::default(), Some(store), sender);
    app.set_depth(depth);
    app.tick(crate::now());
    app.start(target);
    loop {
        let update = match updates.recv_timeout(STOP_CHECK) {
            Ok(update) => update,
            Err(RecvTimeoutError::Timeout) => {
                if files.stop.exists() {
                    app.stop();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let done = matches!(update, Update::Done { .. });
        let line = serde_json::to_string(&update)?;
        app.tick(crate::now());
        // Save before logging Done, so a grid that reads Done finds the result saved.
        app.receive(update);
        writeln!(log, "{line}").with_context(|| format!("writing {}", files.log.display()))?;
        if done {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("atlas-background-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn the_follower_reads_whole_lines_as_they_land_and_stops_at_done() {
        let directory = scratch("follow");
        let files = Files::new(&directory);
        let mut follower = Follower::new(files.log.clone());
        // No log yet: nothing to read, and no error.
        assert!(follower.read().unwrap().is_empty());

        let began = serde_json::to_string(&Update::Began(Depth::Common, Target::Network)).unwrap();
        let started =
            serde_json::to_string(&Update::Started(Ipv4Addr::new(192, 168, 50, 1))).unwrap();
        let done = serde_json::to_string(&Update::Done {
            error: None,
            stopped: false,
        })
        .unwrap();
        let mut log = File::create(&files.log).unwrap();
        // The second line is only half written.
        write!(log, "{began}\n{}", &started[..5]).unwrap();
        assert_eq!(follower.read().unwrap().len(), 1);
        assert!(!follower.done());

        write!(log, "{}\n{done}\n{began}\n", &started[5..]).unwrap();
        let updates = follower.read().unwrap();
        assert!(matches!(updates[0], Update::Started(_)), "started");
        assert!(matches!(updates[1], Update::Done { .. }), "done");
        // Anything after Done belongs to no scan this follower knows about.
        assert_eq!(updates.len(), 2);
        assert!(follower.done());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_pid_file_for_a_dead_process_means_nothing_runs() {
        let directory = scratch("pid");
        let files = Files::new(&directory);
        assert_eq!(files.running(), None);
        std::fs::write(&files.pid, std::process::id().to_string()).unwrap();
        assert_eq!(files.running(), Some(std::process::id()));
        // Exited and reaped, so the pid names no process.
        let mut child = Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        std::fs::write(&files.pid, gone.to_string()).unwrap();
        assert_eq!(files.running(), None);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
