use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const READ_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_OUTPUT: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Engine {
    context: Option<String>,
    label: String,
    stop: Arc<AtomicBool>,
    /// `PATH` without the server-room door's stand-ins, when they are on it.
    /// What you do on the Docker screen is you: it never waits at the door.
    path: Option<std::ffi::OsString>,
}

/// `path` without `shims`, or None when `shims` isn't on it.
fn without(path: &std::ffi::OsStr, shims: &std::path::Path) -> Option<std::ffi::OsString> {
    let same = |dir: &std::path::Path| {
        dir == shims
            || std::fs::canonicalize(dir)
                .is_ok_and(|dir| std::fs::canonicalize(shims).is_ok_and(|shims| dir == shims))
    };
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(path).collect();
    if !dirs.iter().any(|dir| same(dir)) {
        return None;
    }
    std::env::join_paths(dirs.into_iter().filter(|dir| !same(dir))).ok()
}

impl Engine {
    pub fn new() -> Self {
        let config_dir = std::env::var_os("DOCKER_CONFIG")
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::home_dir().map(|dir| dir.join(".docker")));
        let context = std::env::var("DOCKER_CONTEXT")
            .ok()
            .filter(|value| !value.is_empty());
        let host = std::env::var("DOCKER_HOST")
            .ok()
            .filter(|value| !value.is_empty());
        let configured = || {
            config_dir
                .and_then(|dir| std::fs::read(dir.join("config.json")).ok())
                .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                .and_then(|json| json["currentContext"].as_str().map(str::to_owned))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "default".into())
        };
        let (context, label) = match (context, host) {
            (Some(context), _) => (Some(context.clone()), context),
            (None, Some(_)) => (None, "DOCKER_HOST".into()),
            (None, None) => {
                let context = configured();
                (Some(context.clone()), context)
            }
        };
        let shims = crate::gate::Door::new(&crate::paths::state_dir()).bin();
        Self {
            context,
            label,
            stop: Arc::new(AtomicBool::new(false)),
            path: std::env::var_os("PATH").and_then(|path| without(&path, &shims)),
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn command(&self, args: &[impl AsRef<std::ffi::OsStr>]) -> Command {
        let mut command = Command::new("docker");
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        if let Some(context) = &self.context {
            command.args(["--context", context]);
        }
        command.args(args);
        command
    }

    /// `sh -c script` pointed at the same engine, for custom commands.
    pub fn shell_command(&self, script: &str) -> Command {
        let mut command = Command::new("sh");
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command.args(["-c", script]);
        if let Some(context) = &self.context {
            command.env("DOCKER_CONTEXT", context);
        }
        command
    }

    pub fn shell(&self, script: &str) -> Result<String> {
        self.capture(
            self.shell_command(script),
            Duration::from_secs(900),
            true,
            false,
        )
    }

    pub fn read(&self, args: &[impl AsRef<std::ffi::OsStr>]) -> Result<String> {
        self.capture(self.command(args), READ_TIMEOUT, false, false)
    }

    pub fn logs(&self, args: &[String]) -> Result<String> {
        self.capture(self.command(args), READ_TIMEOUT, true, false)
    }

    pub fn perform(&self, args: &[String]) -> Result<String> {
        self.capture(self.command(args), Duration::from_secs(900), true, false)
    }

    pub fn start_probe(&self, args: &[&str]) -> Result<String> {
        self.capture(self.command(args), Duration::from_secs(60), false, false)
    }

    pub fn probe(&self, args: &[&str]) -> Result<String> {
        self.capture(self.command(args), Duration::from_secs(4), false, false)
    }

    pub fn cleanup(&self, name: &str) {
        let _ = self.capture(
            self.command(&["rm", "-f", name]),
            Duration::from_secs(2),
            false,
            true,
        );
    }

    fn capture(
        &self,
        mut command: Command,
        timeout: Duration,
        merge: bool,
        cleanup: bool,
    ) -> Result<String> {
        if self.stopped() && !cleanup {
            bail!("Docker command cancelled");
        }
        command.stdin(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }

        let (reader, writer) = io::pipe()?;
        let stderr = if merge {
            Stdio::from(writer.try_clone()?)
        } else {
            Stdio::piped()
        };
        command.stdout(writer).stderr(stderr);
        let mut child = command.spawn().context("Could not start the Docker CLI")?;
        drop(command);
        let stdout = std::thread::spawn(move || read_output(reader));
        let stderr = child
            .stderr
            .take()
            .map(|pipe| std::thread::spawn(move || read_output(pipe)));
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()?
                && stdout.is_finished()
                && stderr.as_ref().is_none_or(|thread| thread.is_finished())
            {
                break status;
            }
            if started.elapsed() >= timeout || (self.stopped() && !cleanup) {
                #[cfg(unix)]
                // The CLI can start subprocesses (Compose, SSH) that inherit its output pipes.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                bail!("Docker command timed out or was cancelled");
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        let output = stdout
            .join()
            .map_err(|_| anyhow::anyhow!("Docker output reader failed"))??;
        let error = stderr
            .map(|thread| {
                thread
                    .join()
                    .map_err(|_| anyhow::anyhow!("Docker error reader failed"))?
            })
            .transpose()?
            .unwrap_or_default();
        if !status.success() {
            let message = if error.trim().is_empty() {
                output.trim()
            } else {
                error.trim()
            };
            bail!(
                "{}",
                if message.is_empty() {
                    status.to_string()
                } else {
                    message
                        .chars()
                        .rev()
                        .take(2400)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect()
                }
            );
        }
        Ok(output)
    }
}

fn read_output(mut reader: impl Read) -> Result<String> {
    let mut buffer = Vec::new();
    reader
        .by_ref()
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_OUTPUT {
        io::copy(&mut reader, &mut io::sink())?;
        bail!("Docker returned more than 32 MiB of output");
    }
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

pub(crate) fn json_lines<T: DeserializeOwned>(output: &str) -> Result<Vec<T>> {
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("Could not parse Docker output"))
        .collect()
}

pub(super) fn display_text(value: &str) -> String {
    let mut clean = String::new();
    let mut input = value.chars();
    while let Some(c) = input.next() {
        match c {
            '\x1b' => match input.next() {
                Some('[') => {
                    // CSI sequences end with an ASCII character in the range @ through ~.
                    for end in input.by_ref() {
                        if ('@'..='~').contains(&end) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '^' | '_') => {
                    // OSC, DCS and related strings end with BEL or ESC backslash.
                    let mut escaped = false;
                    for end in input.by_ref() {
                        if end == '\x07' || (escaped && end == '\\') {
                            break;
                        }
                        escaped = end == '\x1b';
                    }
                }
                _ => {}
            },
            '\n' => clean.push(c),
            '\t' => clean.push_str("    "),
            c if !c.is_control() => clean.push(c),
            _ => {}
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::Path;

    #[test]
    fn the_docker_screen_keeps_the_doors_stand_ins_off_its_own_path() {
        let shims = Path::new("/state/gate/bin");
        let with = OsString::from("/usr/local/bin:/state/gate/bin:/usr/bin");
        assert_eq!(
            without(&with, shims),
            Some(OsString::from("/usr/local/bin:/usr/bin"))
        );
        // A PATH without them is left alone.
        assert_eq!(without(&OsString::from("/usr/bin:/bin"), shims), None);
    }
}
