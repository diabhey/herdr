//! Finds the app using the most CPU between two samples. Helper processes count toward
//! the app bundle that contains them, so a browser's renderers add up under one name.
//! Processes owned by other users (root daemons) are not readable and are skipped.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

use super::super::TopProcess;

#[derive(Default)]
pub(super) struct TopProcessTracker {
    previous: Option<(Instant, HashMap<i32, u64>)>,
    names: HashMap<i32, String>,
}

impl TopProcessTracker {
    pub(super) fn sample(&mut self) -> Option<TopProcess> {
        let now = Instant::now();
        let times = list_pids()
            .into_iter()
            .filter_map(|pid| Some((pid, cpu_time_ns(pid)?)))
            .collect::<HashMap<_, _>>();
        self.names.retain(|pid, _| times.contains_key(pid));
        let previous = self.previous.replace((now, times));
        let (before_at, before) = previous?;
        let elapsed = now.duration_since(before_at).as_nanos() as f64;
        if elapsed <= 0.0 {
            return None;
        }
        let (_, current) = self.previous.as_ref()?;
        let mut by_app = HashMap::<String, u64>::new();
        for (pid, time) in current {
            let Some(delta) = before
                .get(pid)
                .and_then(|earlier| time.checked_sub(*earlier))
                .filter(|delta| *delta > 0)
            else {
                continue;
            };
            let name = self
                .names
                .entry(*pid)
                .or_insert_with(|| app_name(*pid).unwrap_or_default());
            if !name.is_empty() {
                *by_app.entry(name.clone()).or_default() += delta;
            }
        }
        by_app
            .into_iter()
            .max_by_key(|(_, delta)| *delta)
            .map(|(name, delta)| TopProcess {
                name,
                cpu_percent: (delta as f64 / elapsed * 100.0)
                    .round()
                    .min(f64::from(u16::MAX)) as u16,
            })
    }
}

fn list_pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the current process count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0_i32; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes of pid slots.
    let written = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(written.max(0) as usize);
    pids.retain(|pid| *pid > 0);
    pids
}

/// Total user plus system CPU time in nanoseconds.
fn cpu_time_ns(pid: i32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: `info` is a proc_taskinfo buffer of `size` bytes.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: proc_pidinfo filled the whole struct.
    let info = unsafe { info.assume_init() };
    let ticks = info.pti_total_user.saturating_add(info.pti_total_system);
    let (numer, denom) = timebase();
    Some((u128::from(ticks) * u128::from(numer) / u128::from(denom.max(1))) as u64)
}

/// Mach time units per nanosecond, as numerator and denominator.
// libc marks the mach bindings deprecated in favor of the mach2 crate; one call does not
// justify a new dependency.
#[allow(deprecated)]
fn timebase() -> (u32, u32) {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 1, denom: 1 };
        // SAFETY: `info` is a valid out pointer.
        let ret = unsafe { libc::mach_timebase_info(&mut info) };
        if ret == 0 {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    })
}

fn app_name(pid: i32) -> Option<String> {
    let mut buffer = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds PROC_PIDPATHINFO_MAXSIZE bytes.
    let written =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if written <= 0 {
        return None;
    }
    buffer.truncate(written as usize);
    Some(name_from_path(&String::from_utf8_lossy(&buffer)))
}

/// The outermost `.app` bundle in the path, else the executable's file name.
fn name_from_path(path: &str) -> String {
    path.split('/')
        .find_map(|component| component.strip_suffix(".app"))
        .or_else(|| path.rsplit('/').next())
        .unwrap_or(path)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_helpers_after_their_outer_app() {
        assert_eq!(
            name_from_path(
                "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)"
            ),
            "Google Chrome"
        );
        assert_eq!(name_from_path("/opt/homebrew/bin/node"), "node");
    }

    #[test]
    fn finds_a_busy_process_between_samples() {
        let mut tracker = TopProcessTracker::default();
        assert_eq!(tracker.sample(), None);
        let start = Instant::now();
        let mut spin = 0_u64;
        while start.elapsed().as_millis() < 300 {
            spin = std::hint::black_box(spin.wrapping_add(1));
        }
        let top = tracker.sample().expect("a busy process");
        assert!(!top.name.is_empty());
        assert!(top.cpu_percent > 0);
    }
}
