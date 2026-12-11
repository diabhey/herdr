//! Pure timeline math: transitions in, segments and stats out.
//! Nothing here touches the terminal, the clock or herdr.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Working,
    Blocked,
    Done,
    Idle,
    Unknown,
}

impl Status {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "working" => Self::Working,
            "blocked" => Self::Blocked,
            "done" => Self::Done,
            "idle" => Self::Idle,
            _ => Self::Unknown,
        }
    }

    /// Blocked agents need an answer; done agents have output nobody has read.
    /// Either way the agent is waiting on a human.
    pub fn waiting(self) -> bool {
        matches!(self, Self::Blocked | Self::Done)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Idle => "idle",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Status(Status),
    Closed,
    /// The pane moved and now has this id. Its history moves with it.
    MovedTo(String),
}

/// One recorded change to one pane in one herdr session.
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    pub at: i64,
    /// The server's API socket path. Pane ids are only unique per session.
    pub session: String,
    pub pane_id: String,
    pub workspace_id: Option<String>,
    pub agent: Option<String>,
    pub change: Change,
}

impl Transition {
    pub fn key(&self) -> PaneKey {
        PaneKey::new(&self.session, &self.pane_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneKey {
    pub session: String,
    pub pane_id: String,
}

impl PaneKey {
    pub fn new(session: &str, pane_id: &str) -> Self {
        Self {
            session: session.to_string(),
            pane_id: pane_id.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: i64,
    pub end: i64,
    pub status: Status,
}

impl Segment {
    fn overlap(&self, from: i64, to: i64) -> i64 {
        (self.end.min(to) - self.start.max(from)).max(0)
    }
}

/// What the running server says about a pane right now: its status and the
/// earliest moment this process saw it in that status without interruption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observed {
    pub status: Status,
    pub since: i64,
    /// The status was already set when this process first saw the pane, so
    /// `since` is when argus looked, not when the status began.
    pub first_seen: bool,
}

/// Fold one pane's transitions (in journal order) into contiguous segments.
///
/// `live` is the server's current view. When it is `None` the pane is gone, or
/// no server answered, so an open segment ends at `horizon`: the last moment the
/// journal proves the server was alive.
pub fn segments(
    transitions: &[&Transition],
    live: Option<Observed>,
    now: i64,
    horizon: i64,
) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut open: Option<(i64, Status)> = None;
    let close = |out: &mut Vec<Segment>, open: Option<(i64, Status)>, end: i64| {
        if let Some((start, status)) = open
            && end > start
        {
            out.push(Segment { start, end, status });
        }
    };
    for transition in transitions {
        let next = match &transition.change {
            Change::Status(status) if *status != Status::Unknown => Some(*status),
            Change::Status(_) | Change::Closed => None,
            // The lane already carries the moved pane; the status under its new
            // id follows as its own transition.
            Change::MovedTo(_) => continue,
        };
        if let (Some((_, current)), Some(next)) = (open, next)
            && current == next
        {
            continue;
        }
        close(&mut out, open, transition.at);
        open = next.map(|status| (transition.at, status));
    }
    match (open, live) {
        (_, Some(observed)) if observed.status == Status::Unknown => {
            close(&mut out, open, observed.since.max(open.map_or(0, |o| o.0)));
        }
        // The live segment is kept even at zero length so the current status
        // always has a start time.
        (Some((start, status)), Some(observed)) if status == observed.status => {
            out.push(Segment {
                start,
                end: now.max(start),
                status,
            });
        }
        (open, Some(observed)) => {
            // The hook may lag the server, or the pane predates the journal.
            let change = open.map_or(observed.since, |(start, _)| observed.since.max(start));
            close(&mut out, open, change);
            out.push(Segment {
                start: change,
                end: now.max(change),
                status: observed.status,
            });
        }
        (open, None) => close(&mut out, open, horizon.min(now)),
    }
    out
}

/// A stretch during which an agent waited on a human, adjacent blocked and
/// done segments merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub start: i64,
    pub end: i64,
}

pub fn waits(segments: &[Segment]) -> Vec<Wait> {
    let mut out: Vec<Wait> = Vec::new();
    for segment in segments.iter().filter(|segment| segment.status.waiting()) {
        match out.last_mut() {
            Some(last) if last.end == segment.start => last.end = segment.end,
            _ => out.push(Wait {
                start: segment.start,
                end: segment.end,
            }),
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneStats {
    /// Seconds spent working inside the window.
    pub busy: i64,
    /// Seconds spent waiting on a human inside the window.
    pub waited: i64,
    /// Waits that began inside the window.
    pub handoffs: usize,
    /// Longest single wait that overlaps the window, clipped to it.
    pub longest_wait: i64,
}

pub fn lane_stats(segments: &[Segment], from: i64, to: i64) -> LaneStats {
    let busy = segments
        .iter()
        .filter(|segment| segment.status == Status::Working)
        .map(|segment| segment.overlap(from, to))
        .sum();
    let waits = waits(segments);
    let clipped = |wait: &Wait| (wait.end.min(to) - wait.start.max(from)).max(0);
    LaneStats {
        busy,
        waited: waits.iter().map(clipped).sum(),
        handoffs: waits
            .iter()
            .filter(|wait| wait.start >= from && wait.start < to)
            .count(),
        longest_wait: waits.iter().map(clipped).max().unwrap_or(0),
    }
}

/// An answer this quick keeps you fully in sync.
pub const SYNC_GRACE: i64 = 60;
/// An answer this slow, or a question still open this long, scores nothing.
pub const SYNC_LIMIT: i64 = 600;

/// Score one answer: full marks up to `SYNC_GRACE`, falling to nothing at
/// `SYNC_LIMIT`.
fn answer_score(seconds: i64) -> f64 {
    let late = (seconds - SYNC_GRACE).max(0) as f64;
    (1.0 - late / (SYNC_LIMIT - SYNC_GRACE) as f64).clamp(0.0, 1.0)
}

/// How quickly you answered agents blocked on you over `[from, to)`, from 0.0
/// to 1.0, or `None` when no question needs scoring yet.
///
/// It counts blocked stretches that started in the window. Done is left out:
/// output nobody has read yet is not a question, and an agent left done
/// overnight should not sink the score. A question still open counts once it
/// is past `SYNC_GRACE`, so ignoring one hurts before it is answered.
pub fn sync<'a>(lanes: impl IntoIterator<Item = &'a [Segment]>, from: i64, to: i64) -> Option<f64> {
    let mut answers = Vec::new();
    for segments in lanes {
        for segment in segments
            .iter()
            .filter(|s| s.status == Status::Blocked && s.start >= from && s.start < to)
        {
            let seconds = segment.end.min(to) - segment.start;
            let still_open = segment.end >= to;
            if !still_open || seconds > SYNC_GRACE {
                answers.push(answer_score(seconds));
            }
        }
    }
    (!answers.is_empty()).then(|| answers.iter().sum::<f64>() / answers.len() as f64)
}

/// Transitions grouped into one history per pane, in journal order.
pub struct Histories<'a> {
    /// Each history under the key its pane has after every move.
    pub panes: Vec<(PaneKey, Vec<&'a Transition>)>,
    /// The history a key refers to now. A reused id maps to its newest pane.
    pub current: HashMap<PaneKey, usize>,
}

/// Group transitions by pane. A move hands the pane's history to its new id,
/// so moved work is counted once.
pub fn histories(transitions: &[Transition]) -> Histories<'_> {
    let mut panes: Vec<(PaneKey, Vec<&Transition>)> = Vec::new();
    let mut current: HashMap<PaneKey, usize> = HashMap::new();
    for transition in transitions {
        let key = transition.key();
        let index = *current.entry(key.clone()).or_insert_with(|| {
            panes.push((key.clone(), Vec::new()));
            panes.len() - 1
        });
        panes[index].1.push(transition);
        match &transition.change {
            Change::MovedTo(to) => {
                current.remove(&key);
                let moved = PaneKey::new(&transition.session, to);
                panes[index].0 = moved.clone();
                // Hooks run concurrently, so the new id may already have
                // journaled a status before the move line landed. Fold it in.
                if let Some(early) = current.insert(moved, index).filter(|i| *i != index) {
                    let early = std::mem::take(&mut panes[early].1);
                    panes[index].1.extend(early);
                    panes[index].1.sort_by_key(|transition| transition.at);
                }
            }
            // A later pane that reuses this id starts a fresh history.
            Change::Closed => {
                current.remove(&key);
            }
            Change::Status(_) => {}
        }
    }
    Histories { panes, current }
}

/// Drop transitions older than `cutoff`, keeping each pane's last one before
/// it so its status at the cutoff is still known. Panes that closed before the
/// cutoff disappear entirely.
pub fn prune(transitions: &mut Vec<Transition>, cutoff: i64) {
    let mut seen = HashSet::new();
    let mut keep = vec![false; transitions.len()];
    for (index, transition) in transitions.iter().enumerate().rev() {
        if transition.at >= cutoff {
            keep[index] = true;
        } else if seen.insert(transition.key()) {
            keep[index] = !matches!(transition.change, Change::Closed);
        }
    }
    let mut flags = keep.into_iter();
    transitions.retain(|_| flags.next().unwrap_or(false));
}

/// Triage order: longest waiting first, then working, then idle, then panes
/// that no longer exist.
pub fn urgency(status: Option<Status>, current_for: i64) -> (u8, i64) {
    let tier = match status {
        Some(Status::Blocked) => 0,
        Some(Status::Done) => 1,
        Some(Status::Working) => 2,
        Some(Status::Idle) => 3,
        Some(Status::Unknown) => 4,
        None => 5,
    };
    (tier, -current_for)
}

pub fn format_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        3600..=86_399 => format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{}d{}h", seconds / 86_400, seconds % 86_400 / 3600),
    }
}

/// Short form for tight columns: `42s`, `4m`, `1h2m`, `3d`.
pub fn format_short(seconds: i64) -> String {
    let seconds = seconds.max(0);
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 if seconds % 3600 / 60 == 0 => format!("{}h", seconds / 3600),
        3600..=86_399 => format!("{}h{}m", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{}d", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(at: i64, pane: &str, change: Change) -> Transition {
        Transition {
            at,
            session: "/run/a.sock".into(),
            pane_id: pane.into(),
            workspace_id: Some("w1".into()),
            agent: Some("claude".into()),
            change,
        }
    }

    fn at(at: i64, status: Option<Status>) -> Transition {
        on(at, "w1:p1", status.map_or(Change::Closed, Change::Status))
    }

    fn seg(start: i64, end: i64, status: Status) -> Segment {
        Segment { start, end, status }
    }

    fn observed(status: Status, since: i64) -> Option<Observed> {
        Some(Observed {
            status,
            since,
            first_seen: false,
        })
    }

    #[test]
    fn folds_transitions_and_extends_live_status_to_now() {
        let log = [
            at(10, Some(Status::Working)),
            at(40, Some(Status::Blocked)),
            at(50, Some(Status::Working)),
        ];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, observed(Status::Working, 0), 100, 50),
            vec![
                seg(10, 40, Status::Working),
                seg(40, 50, Status::Blocked),
                seg(50, 100, Status::Working),
            ]
        );
    }

    #[test]
    fn repeated_status_does_not_split_a_segment() {
        let log = [at(10, Some(Status::Working)), at(20, Some(Status::Working))];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, observed(Status::Working, 5), 30, 20),
            vec![seg(10, 30, Status::Working)]
        );
    }

    #[test]
    fn pane_close_ends_the_open_segment() {
        let log = [at(10, Some(Status::Done)), at(25, None)];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, None, 100, 25),
            vec![seg(10, 25, Status::Done)]
        );
    }

    #[test]
    fn live_status_ahead_of_the_journal_starts_when_first_seen() {
        let log = [at(10, Some(Status::Working))];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, observed(Status::Blocked, 60), 90, 10),
            vec![seg(10, 60, Status::Working), seg(60, 90, Status::Blocked)]
        );
    }

    #[test]
    fn pane_without_history_uses_first_observation() {
        assert_eq!(
            segments(&[], observed(Status::Idle, 70), 90, 0),
            vec![seg(70, 90, Status::Idle)]
        );
    }

    #[test]
    fn vanished_pane_ends_at_the_journal_horizon() {
        let log = [at(10, Some(Status::Working))];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, None, 500, 80),
            vec![seg(10, 80, Status::Working)]
        );
    }

    #[test]
    fn unknown_status_is_a_gap() {
        let log = [
            at(10, Some(Status::Working)),
            at(20, Some(Status::Unknown)),
            at(30, Some(Status::Idle)),
        ];
        let refs: Vec<_> = log.iter().collect();
        assert_eq!(
            segments(&refs, observed(Status::Idle, 0), 40, 30),
            vec![seg(10, 20, Status::Working), seg(30, 40, Status::Idle)]
        );
    }

    #[test]
    fn a_move_hands_the_history_to_the_new_id() {
        let log = [
            on(10, "w1:p1", Change::Status(Status::Working)),
            on(40, "w1:p1", Change::MovedTo("w2:p1".into())),
            on(40, "w2:p1", Change::Status(Status::Working)),
            on(60, "w2:p1", Change::Status(Status::Blocked)),
        ];
        let grouped = histories(&log);
        assert_eq!(grouped.panes.len(), 1);
        let moved = PaneKey::new("/run/a.sock", "w2:p1");
        assert_eq!(grouped.current.get(&moved), Some(&0));
        assert!(
            !grouped
                .current
                .contains_key(&PaneKey::new("/run/a.sock", "w1:p1"))
        );
        assert_eq!(
            segments(&grouped.panes[0].1, observed(Status::Blocked, 0), 100, 60),
            vec![seg(10, 60, Status::Working), seg(60, 100, Status::Blocked)]
        );
    }

    #[test]
    fn a_status_journaled_before_its_move_joins_the_moved_history() {
        let log = [
            on(10, "w1:p1", Change::Status(Status::Working)),
            on(40, "w2:p1", Change::Status(Status::Blocked)),
            on(40, "w1:p1", Change::MovedTo("w2:p1".into())),
        ];
        let grouped = histories(&log);
        let moved = PaneKey::new("/run/a.sock", "w2:p1");
        let index = grouped.current[&moved];
        assert_eq!(grouped.panes[index].1.len(), 3);
        assert!(grouped.panes.iter().filter(|(_, h)| !h.is_empty()).count() == 1);
        assert_eq!(
            segments(
                &grouped.panes[index].1,
                observed(Status::Blocked, 0),
                50,
                40
            ),
            vec![seg(10, 40, Status::Working), seg(40, 50, Status::Blocked)]
        );
    }

    #[test]
    fn sessions_with_the_same_pane_id_stay_apart() {
        let mut other = at(20, Some(Status::Blocked));
        other.session = "/run/b.sock".into();
        let log = [at(10, Some(Status::Working)), other];
        assert_eq!(histories(&log).panes.len(), 2);
    }

    #[test]
    fn a_reused_pane_id_starts_a_fresh_history() {
        let log = [
            at(10, Some(Status::Working)),
            at(20, None),
            at(30, Some(Status::Idle)),
        ];
        let grouped = histories(&log);
        assert_eq!(grouped.panes.len(), 2);
        assert_eq!(grouped.current.get(&log[0].key()), Some(&1));
    }

    #[test]
    fn prune_keeps_the_state_at_the_cutoff() {
        let mut log = vec![
            on(10, "a", Change::Status(Status::Working)),
            on(20, "a", Change::Status(Status::Blocked)),
            on(30, "b", Change::Status(Status::Working)),
            on(40, "b", Change::Closed),
            on(60, "a", Change::Status(Status::Working)),
        ];
        prune(&mut log, 50);
        let kept: Vec<_> = log.iter().map(|t| (t.at, t.pane_id.as_str())).collect();
        assert_eq!(kept, [(20, "a"), (60, "a")]);
    }

    #[test]
    fn waits_merge_blocked_then_done() {
        let segments = [
            seg(0, 10, Status::Working),
            seg(10, 20, Status::Blocked),
            seg(20, 35, Status::Done),
            seg(35, 50, Status::Working),
            seg(50, 55, Status::Blocked),
        ];
        assert_eq!(
            waits(&segments),
            vec![Wait { start: 10, end: 35 }, Wait { start: 50, end: 55 }]
        );
    }

    #[test]
    fn lane_stats_clip_to_the_window() {
        let segments = [
            seg(0, 40, Status::Working),
            seg(40, 70, Status::Blocked),
            seg(70, 100, Status::Working),
        ];
        assert_eq!(
            lane_stats(&segments, 50, 100),
            LaneStats {
                busy: 30,
                waited: 20,
                handoffs: 0,
                longest_wait: 20,
            }
        );
        assert_eq!(lane_stats(&segments, 0, 100).handoffs, 1);
    }

    #[test]
    fn quick_answers_keep_you_in_sync() {
        let lane = [
            seg(0, 100, Status::Working),
            seg(100, 130, Status::Blocked),
            seg(130, 400, Status::Working),
        ];
        assert_eq!(sync([&lane[..]], 0, 400), Some(1.0));
    }

    #[test]
    fn slow_answers_cost_sync_in_proportion() {
        // 330s is halfway from the grace period to the limit.
        let slow = [seg(0, 330, Status::Blocked), seg(330, 400, Status::Working)];
        let lost = [seg(0, 900, Status::Blocked), seg(900, 1000, Status::Idle)];
        assert_eq!(sync([&slow[..]], 0, 1000), Some(0.5));
        assert_eq!(sync([&slow[..], &lost[..]], 0, 1000), Some(0.25));
    }

    #[test]
    fn an_open_question_counts_only_once_it_is_late() {
        let fresh = [seg(0, 50, Status::Working), seg(50, 80, Status::Blocked)];
        assert_eq!(sync([&fresh[..]], 0, 80), None);
        let ignored = [seg(0, 50, Status::Working), seg(50, 700, Status::Blocked)];
        assert_eq!(sync([&ignored[..]], 0, 700), Some(0.0));
    }

    #[test]
    fn unread_output_is_not_a_question() {
        let lane = [seg(0, 10, Status::Working), seg(10, 5000, Status::Done)];
        assert_eq!(sync([&lane[..]], 0, 5000), None);
    }

    #[test]
    fn sync_only_scores_questions_asked_in_the_window() {
        let lane = [
            seg(0, 900, Status::Blocked),
            seg(900, 1000, Status::Working),
        ];
        assert_eq!(sync([&lane[..]], 500, 1000), None);
        assert_eq!(sync(std::iter::empty::<&[Segment]>(), 0, 10), None);
    }

    #[test]
    fn urgency_puts_the_longest_wait_first() {
        let mut lanes = [
            ("idle", urgency(Some(Status::Idle), 900)),
            ("blocked-short", urgency(Some(Status::Blocked), 10)),
            ("done", urgency(Some(Status::Done), 500)),
            ("blocked-long", urgency(Some(Status::Blocked), 300)),
            ("gone", urgency(None, 0)),
        ];
        lanes.sort_by_key(|(_, key)| *key);
        let order: Vec<_> = lanes.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            order,
            ["blocked-long", "blocked-short", "done", "idle", "gone"]
        );
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(format_duration(42), "42s");
        assert_eq!(format_duration(252), "4m12s");
        assert_eq!(format_duration(3720), "1h02m");
        assert_eq!(format_duration(90_000), "1d1h");
        assert_eq!(format_short(3720), "1h2m");
        assert_eq!(format_short(7200), "2h");
    }
}
