//! What the system says about running programs: who started whom, on which
//! terminal, with which environment and in which folder. Only your own
//! programs can be read, and only what picks an account is kept.

use crate::accounts::Home;
use crate::sessions::Provider;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// The terminal it is on, such as `ttys004`. None for a background one.
    pub tty: Option<String>,
    /// When it started, in UTC, as in `Tue Dec 29 10:13:36 2026`.
    pub started: String,
    /// The program: its path, or its name where that is all `ps` says.
    pub program: String,
}

impl Process {
    /// `claude` for `/opt/homebrew/bin/claude`.
    pub fn name(&self) -> &str {
        self.program
            .rsplit('/')
            .next()
            .unwrap_or(&self.program)
            // A login shell's name starts with a dash.
            .trim_start_matches('-')
    }
}

/// Every process, by id.
pub fn all() -> HashMap<u32, Process> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,ppid=,tty=,lstart=,comm="])
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => table(&String::from_utf8_lossy(&output.stdout)),
        _ => HashMap::new(),
    }
}

fn table(text: &str) -> HashMap<u32, Process> {
    text.lines()
        .filter_map(|line| {
            // The program comes last and may have spaces in its path.
            let (pid, rest) = word(line)?;
            let (parent, rest) = word(rest)?;
            let (tty, mut program) = word(rest)?;
            let mut started = Vec::new();
            for _ in 0..5 {
                let (part, rest) = word(program)?;
                started.push(part);
                program = rest;
            }
            let pid = pid.parse().ok()?;
            Some((
                pid,
                Process {
                    pid,
                    parent: parent.parse().ok()?,
                    tty: (!matches!(tty, "?" | "??" | "-")).then(|| tty.to_owned()),
                    started: started.join(" "),
                    program: program.trim().to_owned(),
                },
            ))
        })
        .collect()
}

fn word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let end = text.find(char::is_whitespace)?;
    Some((&text[..end], &text[end..]))
}

/// Send a signal to one process.
pub fn signal(pid: u32, signal: libc::c_int) -> std::io::Result<()> {
    // Zero and below name groups of processes, this one's own among them.
    let pid = libc::pid_t::try_from(pid)
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: a system call on a number, with no memory involved.
    match unsafe { libc::kill(pid, signal) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Whether there is a process with this number that you can signal. One that
/// has ended keeps its number until the program that started it has looked,
/// which a suspended one doesn't, and that is not alive.
pub fn alive(pid: u32) -> bool {
    signal(pid, 0).is_ok() && state(pid) != Some(b'Z')
}

/// Whether it is suspended, as Ctrl+Z does.
pub fn suspended(pid: u32) -> bool {
    state(pid) == Some(b'T')
}

/// The letter `ps` has for what a process is doing.
fn state(pid: u32) -> Option<u8> {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.stdout.trim_ascii_start().first().copied()
}

/// The processes above `pid`, its parent first.
pub fn above(all: &HashMap<u32, Process>, pid: u32) -> Vec<&Process> {
    let mut chain: Vec<&Process> = Vec::new();
    let mut at = all.get(&pid).map(|process| process.parent);
    while let Some(process) = at.and_then(|pid| all.get(&pid)) {
        // A table read while programs come and go can point in a circle.
        if process.pid == pid || chain.iter().any(|seen| seen.pid == process.pid) {
            break;
        }
        chain.push(process);
        at = Some(process.parent);
    }
    chain
}

/// A program's arguments and its environment, as it was started with them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    pub args: Vec<String>,
    env: HashMap<String, String>,
    /// There was no environment to read. macOS keeps back that of its own
    /// programs, its shells among them.
    hidden: bool,
}

impl Start {
    #[cfg(test)]
    pub fn with(args: &[&str], env: &[(&str, &str)]) -> Start {
        Start {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            hidden: false,
        }
    }

    /// Whether it has your home folder. One that has another is somebody
    /// else's, or part of a demo or a test.
    pub fn is_yours(&self, user: &Path) -> bool {
        self.var("HOME").is_none_or(|home| {
            let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
            Path::new(&home) == user || real(Path::new(&home)) == real(user)
        })
    }

    /// The sign-in folder a harness started like this uses. None when its
    /// environment is hidden: that is not the same as the usual folder.
    pub fn home(&self, provider: Provider, user: &Path) -> Option<Home> {
        (!self.hidden).then(|| Home::with(provider, |name| self.var(name), user))
    }

    pub fn var(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }
}

/// The variables worth keeping. Everything else in there, tokens and keys
/// included, is dropped as it is read.
fn kept(name: &str) -> bool {
    name == "HOME"
        || crate::accounts::HOME_VARS.contains(&name)
        || crate::outside::PANE_VARS.contains(&name)
}

fn env_of<'a>(vars: impl Iterator<Item = &'a [u8]>) -> HashMap<String, String> {
    vars.filter_map(|var| {
        let (name, value) = std::str::from_utf8(var).ok()?.split_once('=')?;
        kept(name).then(|| (name.to_owned(), value.to_owned()))
    })
    .collect()
}

/// How surely a command line runs a program: 0 when it is the program, 1 when
/// the program is a script something else runs, such as `node …/bin/claude`.
/// A path that only has the name somewhere in it is neither.
pub fn runs(args: &[String], program: &str) -> Option<usize> {
    args.iter()
        .take(2)
        .position(|arg| arg.rsplit('/').next() == Some(program))
}

/// None when the program is gone or isn't yours.
#[cfg(target_os = "macos")]
pub fn start(pid: u32) -> Option<Start> {
    let mut name = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        libc::c_int::try_from(pid).ok()?,
    ];
    let mut size: libc::size_t = 0;
    // SAFETY: the first call only asks how much there is, the second writes
    // at most `size` bytes into a buffer of that size.
    let raw = unsafe {
        let ask = libc::sysctl(
            name.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if ask != 0 || size == 0 {
            return None;
        }
        let mut raw = vec![0u8; size];
        let read = libc::sysctl(
            name.as_mut_ptr(),
            3,
            raw.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if read != 0 {
            return None;
        }
        raw.truncate(size);
        raw
    };
    procargs(&raw)
}

/// macOS hands over one block: how many arguments, the program's path,
/// padding, the arguments, then the environment, each ended by a zero.
#[cfg(any(target_os = "macos", test))]
fn procargs(raw: &[u8]) -> Option<Start> {
    let (count, rest) = raw.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path = rest.iter().position(|byte| *byte == 0)?;
    let rest = &rest[path..];
    let rest = &rest[rest.iter().position(|byte| *byte != 0)?..];
    let mut words = rest.split(|byte| *byte == 0);
    let args: Vec<String> = words
        .by_ref()
        .take(count)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    // A program that gives itself a shorter name, as Node ones do, leaves
    // the rest of the room for its arguments blank.
    let renamed = args.last().is_some_and(String::is_empty);
    // An empty word ends the environment. What follows is the system's.
    let env: Vec<&[u8]> = words
        .skip_while(|word| renamed && word.is_empty())
        .take_while(|word| !word.is_empty())
        .collect();
    Some(Start {
        args,
        hidden: env.is_empty(),
        env: env_of(env.into_iter()),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn start(pid: u32) -> Option<Start> {
    // Reading these of a program that is just ending can hang for good on
    // WSL, and this is read on the thread that feeds the office.
    if wsl() {
        return None;
    }
    let words = |file: &str| std::fs::read(format!("/proc/{pid}/{file}")).ok();
    let args = words("cmdline")?;
    let env = words("environ")?;
    Some(Start {
        args: args
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect(),
        hidden: env.is_empty(),
        env: env_of(env.split(|byte| *byte == 0)),
    })
}

#[cfg(not(target_os = "macos"))]
fn wsl() -> bool {
    static WSL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WSL.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|text| {
            let text = text.to_ascii_lowercase();
            text.contains("microsoft") || text.contains("wsl")
        })
    })
}

/// The folder a program is in now.
#[cfg(target_os = "macos")]
pub fn folder(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the struct is plain data, and the call writes at most its size.
    let info = unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = libc::c_int::try_from(size_of::<libc::proc_vnodepathinfo>()).ok()?;
        let wrote = libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        );
        if wrote != size {
            return None;
        }
        info
    };
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|byte| byte.cast_unsigned())
        .take_while(|byte| *byte != 0)
        .collect();
    (!path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&path)))
}

#[cfg(not(target_os = "macos"))]
pub fn folder(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_table_keeps_paths_with_spaces_and_knows_who_has_a_terminal() {
        let all = table(
            "    1     0 ?? Tue Dec 29 10:13:36 2026 /sbin/launchd\n  300     1 ?? Tue Dec 29 10:13:36 2026 /Applications/Visual Studio Code.app/Contents/MacOS/Electron\n  310   300 ttys003 Tue Dec 29 10:13:36 2026 -zsh\n  320   310 ttys003 Tue Dec 29 10:13:36 2026 claude\n",
        );
        assert_eq!(all.len(), 4);
        assert_eq!(all[&320].tty.as_deref(), Some("ttys003"));
        assert_eq!(all[&300].tty, None);
        assert_eq!(all[&310].name(), "zsh");
        assert_eq!(all[&310].started, "Tue Dec 29 10:13:36 2026");
        assert_eq!(all[&300].name(), "Electron");
        let above: Vec<u32> = above(&all, 320).iter().map(|p| p.pid).collect();
        assert_eq!(above, [310, 300, 1]);
    }

    #[test]
    fn a_table_that_points_in_a_circle_still_ends() {
        let all = table(
            "10 11 ttys001 Tue Dec 29 10:13:36 2026 a\n11 10 ttys001 Tue Dec 29 10:13:36 2026 b\n",
        );
        assert_eq!(above(&all, 10).len(), 1);
        assert!(above(&all, 99).is_empty());
    }

    #[test]
    fn only_what_picks_an_account_is_kept_of_an_environment() {
        let mut raw = 2i32.to_ne_bytes().to_vec();
        raw.extend(b"/bin/claude\0\0\0\0claude\0--resume\0SECRET_TOKEN=x\0CLAUDE_CONFIG_DIR=/home/me/.claude-work\0\0CODEX_HOME=/not/the/environment\0");
        let start = procargs(&raw).expect("reads");
        assert_eq!(start.args, ["claude", "--resume"]);
        assert_eq!(
            start.var("CLAUDE_CONFIG_DIR").as_deref(),
            Some("/home/me/.claude-work")
        );
        assert_eq!(start.env.len(), 1);
        assert_eq!(procargs(&[1, 0]), None);
    }

    #[test]
    fn a_program_that_renamed_itself_still_shows_its_environment() {
        let mut raw = 2i32.to_ne_bytes().to_vec();
        raw.extend(b"/bin/node\0\0\0claude\0\0\0\0\0\0\0\0CLAUDE_CONFIG_DIR=/home/me/.claude-work\0\0x=y\0");
        let start = procargs(&raw).expect("reads");
        let home = start.home(Provider::Claude, Path::new("/home/me"));
        assert_eq!(
            home.map(|home| home.dir),
            Some("/home/me/.claude-work".into())
        );
    }

    #[test]
    fn a_program_with_another_home_folder_is_not_yours() {
        let user = Path::new("/home/me");
        let yours = |env: &[(&str, &str)]| Start::with(&["codex"], env).is_yours(user);
        assert!(yours(&[("HOME", "/home/me")]));
        assert!(yours(&[("HOME", "/home/me/")]));
        assert!(!yours(&[("HOME", "/var/tmp/demo/home")]));
        assert!(yours(&[]));
    }

    #[test]
    fn a_hidden_environment_is_not_the_usual_account() {
        let user = Path::new("/home/me");
        let mut raw = 2i32.to_ne_bytes().to_vec();
        raw.extend(b"/bin/bash\0\0/bin/bash\0/home/me/bin/claude\0\0");
        let start = procargs(&raw).expect("reads");
        assert_eq!(start.home(Provider::Claude, user), None);
        let shown = Start::with(&["claude"], &[]);
        assert_eq!(
            shown.home(Provider::Claude, user),
            Some(Home::usual(Provider::Claude, user))
        );
    }

    #[test]
    fn a_program_is_known_by_its_own_name_not_by_a_folder_with_that_name() {
        let runs = |line: &str| {
            let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
            super::runs(&args, "claude")
        };
        assert_eq!(runs("claude --resume"), Some(0));
        assert_eq!(runs("/opt/bin/claude"), Some(0));
        assert_eq!(runs("node /usr/lib/bin/claude -c"), Some(1));
        assert_eq!(runs("bash /home/me/.claude/hooks/x.sh"), None);
        assert_eq!(runs("vim notes.md claude"), None);
    }

    #[test]
    fn this_very_process_can_be_read() {
        let me = std::process::id();
        let start = start(me).expect("own process");
        assert!(!start.args.is_empty());
        let here = std::fs::canonicalize(std::env::current_dir().expect("cwd")).expect("cwd");
        assert_eq!(folder(me), Some(here));
        assert!(all().contains_key(&me));
    }
}
