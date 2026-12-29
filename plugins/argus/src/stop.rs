//! When argus should stop without a key: it is asked to, or its terminal is
//! gone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};
use std::time::Duration;

/// How often to look whether the terminal is still there.
const LOOK_EVERY: Duration = Duration::from_millis(250);

static STOP: AtomicBool = AtomicBool::new(false);
static GONE: AtomicBool = AtomicBool::new(false);
/// Which of standard output and error were the terminal when argus started.
static SCREENS: OnceLock<Vec<libc::c_int>> = OnceLock::new();

/// Whether to stop, for either reason.
pub fn requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Whether the terminal is gone, so there is nothing to draw on or put back.
pub fn terminal_gone() -> bool {
    GONE.load(Ordering::Relaxed)
}

/// Stop when herdr closes the pane (SIGHUP) or argus is asked to (SIGTERM),
/// so the terminal is put back on the way out, and when the terminal goes.
pub fn watch() {
    for signal in [libc::SIGHUP, libc::SIGTERM] {
        // SAFETY: the handler only stores to an atomic.
        unsafe {
            libc::signal(signal, on_signal as *const () as libc::sighandler_t);
        }
    }
    // SAFETY: it only asks what each of them is.
    let terminal = |end: &libc::c_int| unsafe { libc::isatty(*end) } == 1;
    if terminal(&libc::STDIN_FILENO) {
        SCREENS.get_or_init(|| {
            [libc::STDOUT_FILENO, libc::STDERR_FILENO]
                .into_iter()
                .filter(terminal)
                .collect()
        });
        std::thread::spawn(|| {
            while !terminal_gone() {
                std::thread::sleep(LOOK_EVERY);
                settle();
            }
        });
    }
}

/// Dropped before the screen is: what puts the screen back must not write to
/// a terminal that went since the last look.
pub struct Settle;

impl Drop for Settle {
    fn drop(&mut self) {
        settle();
    }
}

/// When the terminal is gone, put something harmless in its place and stop.
fn settle() {
    static ONCE: Once = Once::new();
    if SCREENS.get().is_some() && hung_up(libc::STDIN_FILENO) {
        ONCE.call_once(|| {
            replace();
            GONE.store(true, Ordering::Relaxed);
            STOP.store(true, Ordering::Relaxed);
        });
    }
}

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// Whether the other end of a terminal is closed. A signal doesn't always say
/// so: a program started from a shell that stays gets none. On macOS the
/// terminal still answers as one after that, and only a poll for input tells.
fn hung_up(terminal: libc::c_int) -> bool {
    let mut poll = libc::pollfd {
        fd: terminal,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one descriptor is passed, and the call returns at once.
    let ready = unsafe { libc::poll(&mut poll, 1, 0) };
    ready > 0 && poll.revents & libc::POLLHUP != 0
}

/// Put an input that is empty in place of the terminal, and an output that
/// goes nowhere. Crossterm reads a terminal that is gone over and over, and
/// never comes back to a main loop that would stop. An empty input ends its
/// read, so argus leaves the usual way and cleans up after itself. Printing
/// to a terminal that is gone would panic on that way.
fn replace() {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for both, and the path ends in a zero. The
    // writing end stays open on purpose: without it the input would be at its
    // end, not empty.
    unsafe {
        let nowhere = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        if nowhere >= 0 {
            for screen in SCREENS.get().into_iter().flatten() {
                libc::dup2(nowhere, *screen);
            }
        }
        if libc::pipe(ends.as_mut_ptr()) == 0 {
            libc::fcntl(ends[0], libc::F_SETFL, libc::O_NONBLOCK);
            libc::dup2(ends[0], libc::STDIN_FILENO);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_has_hung_up_when_its_window_is_closed_and_not_before() {
        let (mut window, mut program) = (0, 0);
        // SAFETY: both ends are written before they are used, and each is
        // closed once.
        unsafe {
            let none = std::ptr::null_mut();
            let made = libc::openpty(
                &mut window,
                &mut program,
                none,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert_eq!(made, 0);
            assert!(!hung_up(program));
            // A key that waits is no hang-up.
            assert_eq!(libc::write(window, b"k\n".as_ptr().cast(), 2), 2);
            assert!(!hung_up(program));
            libc::close(window);
            assert!(hung_up(program));
            libc::close(program);
        }
    }
}
