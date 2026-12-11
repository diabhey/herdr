//! Local wall-clock time, for the clock on the wall, the sky in the windows
//! and dates on achievements.

fn local(seconds: i64) -> libc::tm {
    let time = seconds as libc::time_t;
    // SAFETY: localtime_r only writes the tm we hand it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut tm);
        tm
    }
}

/// (hour, minute, second) now.
pub fn local_clock() -> (u32, u32, u32) {
    let tm = local(crate::office::engine::now_ms() / 1000);
    (tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `11 Dec 2026` for unix milliseconds.
pub fn date_text(ms: i64) -> String {
    let tm = local(ms / 1000);
    format!(
        "{} {} {}",
        tm.tm_mday,
        MONTHS[tm.tm_mon.clamp(0, 11) as usize],
        tm.tm_year + 1900
    )
}
