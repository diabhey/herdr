//! Review teams at work. A run starts its reviewers at once, each a session
//! of its own, and starts the lead when they have all reported or left. The
//! office looks at every member once a second and `Run::step` decides what
//! happens next: nothing here starts a session or reads a file itself.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A member that never shows up is given this long before it counts as gone.
const ARRIVAL_SECONDS: i64 = 90;
/// A member that was at its desk counts as gone once it has been missing
/// this long. One look that fails to find it is not enough.
const GONE_SECONDS: i64 = 10;
/// What is kept of one reviewer's report for the lead.
const REPORT_CHARS: usize = 12_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// The reviewers are at work.
    Reviewing,
    /// The lead is merging their reports.
    Merging,
    /// The merged report is in.
    Ready,
    /// It stopped without a report.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// Asked to start; no pane yet, or not yet seen at its desk.
    Starting,
    AtWork,
    Reported,
    /// Its pane closed, or it never started.
    Gone,
}

/// Why a member whose turn is over has not reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    /// Its turn ended without the findings line: it asked something, was
    /// interrupted, or hit an error.
    NoFindings,
    /// No transcript can be matched to it.
    NoTranscript,
}

impl Stop {
    /// How long it may sit like that before the office says so. A session
    /// that just started has no transcript for a moment, so that one waits
    /// longer.
    fn patience(self) -> i64 {
        match self {
            Stop::NoFindings => 20,
            Stop::NoTranscript => 60,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// The name of its tab: `access`, `lead`.
    pub role: String,
    /// The pane it runs in, once it has one.
    pub pane: Option<String>,
    /// The terminal in that pane. herdr gives a closed pane's id to the
    /// next pane, so the pane alone does not say who sits there.
    #[serde(default)]
    pub terminal: Option<String>,
    pub started: i64,
    pub state: State,
    pub report: Option<String>,
    /// When it was first not found at its desk, in the current run of
    /// looks that missed it. Zero while it is there.
    #[serde(default)]
    pub missing: i64,
    /// When its turn was first seen over without a report. Zero while it
    /// works.
    #[serde(default)]
    pub stopped: i64,
    /// Why it has not reported, while its turn is over.
    #[serde(default)]
    pub stop: Option<Stop>,
    /// Whether the office already said that it has stopped.
    #[serde(default)]
    pub nudged: bool,
    /// The size of its transcript when that was last read and held no
    /// report. An unchanged transcript is not read again.
    #[serde(default)]
    pub checked: u64,
}

impl Member {
    fn new(role: &str, now: i64) -> Member {
        Member {
            role: role.to_owned(),
            pane: None,
            terminal: None,
            started: now,
            state: State::Starting,
            report: None,
            missing: 0,
            stopped: 0,
            stop: None,
            nudged: false,
            checked: 0,
        }
    }

    fn settled(&self) -> bool {
        matches!(self.state, State::Reported | State::Gone)
    }
}

/// One review by a team.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// The team's id in the building.
    pub team: String,
    /// `Security review`.
    pub title: String,
    /// What is reviewed, in a word: the folder's name.
    pub subject: String,
    pub folder: String,
    /// The floor and the harness it was started with, by id.
    pub floor: String,
    pub harness: String,
    pub task: String,
    /// What the lead is told before it is handed the reports.
    pub merge: String,
    /// The herdr server its panes are on.
    pub socket: String,
    pub reviewers: Vec<Member>,
    pub lead: Option<Member>,
    pub phase: Phase,
    pub at: i64,
    /// Why a member could not be started, to say again if the run ends.
    #[serde(default)]
    pub trouble: Option<String>,
    /// The lead's task, from when the reviewers are done until the lead is
    /// started. It is on record so that an office taking over starts the
    /// lead, and so that nobody starts it twice.
    #[serde(default)]
    pub pending_lead: Option<String>,
    /// Whether it was already said that the lead is being held back.
    #[serde(default)]
    pub held: bool,
}

/// What the office sees of a member right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// herdr didn't answer, which says nothing about who is there.
    Unknown,
    /// No session in its pane.
    Missing,
    /// At its desk, working or held up by a prompt of its own.
    Busy,
    /// Its turn is over without a report. `size` is how big the transcript
    /// was that showed so; zero when there was none to read.
    Stopped { size: u64, why: Stop },
    /// Its turn is over and this is its report.
    Reported(String),
}

/// What the office is asked to do after a look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Say(String),
    /// Keep the merged report.
    Save(String),
}

/// Small numbers as words, as a sentence would have them.
pub fn count(n: usize) -> String {
    match n {
        1 => "one".into(),
        2 => "two".into(),
        3 => "three".into(),
        4 => "four".into(),
        5 => "five".into(),
        6 => "six".into(),
        other => other.to_string(),
    }
}

/// Names as a sentence lists them: `access`, `access and deps`,
/// `access, input and deps`.
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// The counts a report ends with: `3 Important, 5 Nit, 1 Pre-existing`. The
/// last such line counts. A heading that only says `Findings:` is not one:
/// the line has to give a number, or say there are none.
pub fn findings(report: &str) -> Option<String> {
    const MARK: &str = "findings:";
    let dress = |c: char| matches!(c, '*' | '`' | '_');
    report.lines().rev().find_map(|line| {
        let line = line
            .trim()
            .trim_start_matches(['#', '>', '-', ' '])
            .trim_matches(dress);
        let head = line.get(..MARK.len())?;
        if !head.eq_ignore_ascii_case(MARK) {
            return None;
        }
        let rest = line[MARK.len()..]
            .trim()
            .trim_matches(dress)
            .trim_end_matches('.')
            .trim();
        let lower = rest.to_ascii_lowercase();
        let says = rest.chars().any(|c| c.is_ascii_digit())
            || lower.starts_with("none")
            || lower.starts_with("no ");
        says.then(|| rest.to_owned())
    })
}

/// Whether what a member said holds its report. Only the findings line
/// says so: a turn can also end on a question, an interruption or an error,
/// and none of those is a report to hand on.
pub fn is_report(said: &str) -> bool {
    findings(said).is_some()
}

/// A report short enough to hand on. A long one keeps its end: that is
/// where the findings are, after whatever the session said along the way.
fn clip(report: &str) -> String {
    let report = report.trim();
    let chars = report.chars().count();
    if chars <= REPORT_CHARS {
        return report.to_owned();
    }
    let kept: String = report.chars().skip(chars - REPORT_CHARS).collect();
    format!("[The start of this report was cut for length.]\n{kept}")
}

impl Run {
    #[allow(clippy::too_many_arguments)] // Every field is a different fact about the run.
    pub fn new(
        id: String,
        team: &crate::building::Team,
        folder: &str,
        floor: &str,
        harness: &str,
        task: &str,
        socket: &str,
        now: i64,
    ) -> Run {
        let subject = Path::new(folder.trim_end_matches('/'))
            .file_name()
            .map_or_else(
                || folder.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
        Run {
            id,
            team: team.id.clone(),
            title: team.title.clone(),
            subject,
            folder: folder.to_owned(),
            floor: floor.to_owned(),
            harness: harness.to_owned(),
            task: task.trim().to_owned(),
            merge: team.merge.clone(),
            socket: socket.to_owned(),
            reviewers: team
                .reviewers
                .iter()
                .map(|role| Member::new(&role.id, now))
                .collect(),
            lead: None,
            phase: Phase::Reviewing,
            at: now,
            trouble: None,
            pending_lead: None,
            held: false,
        }
    }

    /// `Security review of storefront`.
    pub fn name(&self) -> String {
        format!("{} of {}", self.title, self.subject)
    }

    pub fn active(&self) -> bool {
        matches!(self.phase, Phase::Reviewing | Phase::Merging)
    }

    /// For the office's header while it runs: `security review of storefront 2/3`.
    pub fn progress(&self) -> Option<String> {
        let name = format!("{} of {}", self.title.to_lowercase(), self.subject);
        match self.phase {
            Phase::Reviewing => {
                let done = self
                    .reviewers
                    .iter()
                    .filter(|member| member.settled())
                    .count();
                Some(format!("{name} {done}/{}", self.reviewers.len()))
            }
            Phase::Merging => Some(format!("{name}: merging")),
            Phase::Ready | Phase::Ended => None,
        }
    }

    fn member_mut(&mut self, role: &str) -> Option<&mut Member> {
        if role == "lead" {
            return self.lead.as_mut();
        }
        self.reviewers.iter_mut().find(|member| member.role == role)
    }

    /// A member's session was started: record where it sits. One that was
    /// given up on for never arriving is taken back, as long as the review
    /// still waits for members like it.
    pub fn seated(&mut self, role: &str, pane: String, terminal: Option<String>, now: i64) {
        let wanted = match role {
            "lead" => self.phase == Phase::Merging,
            _ => self.phase == Phase::Reviewing,
        };
        if let Some(member) = self.member_mut(role) {
            let never_arrived = member.pane.is_none();
            member.pane = Some(pane);
            member.terminal = terminal;
            member.started = now;
            if member.state == State::Gone && never_arrived && wanted {
                member.state = State::Starting;
            }
        }
        self.next_in_line(now);
    }

    /// A member could not be started.
    pub fn failed(&mut self, role: &str, why: String, now: i64) {
        if let Some(member) = self.member_mut(role) {
            member.state = State::Gone;
        }
        self.trouble = Some(why);
        self.next_in_line(now);
    }

    /// Reviewers are started one after another, so the ones still to come
    /// get their time to arrive from now, not from when the run began.
    fn next_in_line(&mut self, now: i64) {
        for member in &mut self.reviewers {
            if member.pane.is_none() && member.state == State::Starting {
                member.started = now;
            }
        }
    }

    /// Whether the lead is due and not yet started.
    pub fn lead_waits(&self) -> bool {
        self.phase == Phase::Merging && self.pending_lead.is_some()
    }

    /// The lead can't be started just now. Its time to arrive only starts
    /// when it is. True the first time, so it is said once.
    pub fn hold_lead(&mut self) -> bool {
        !std::mem::replace(&mut self.held, true)
    }

    /// The lead's task, to start it with. Given out once.
    pub fn take_lead(&mut self, now: i64) -> Option<String> {
        if !self.lead_waits() {
            return None;
        }
        if let Some(lead) = &mut self.lead {
            lead.started = now;
        }
        self.pending_lead.take()
    }

    /// The lead's task: what to do with the reports, then the reports.
    fn lead_task(&self) -> String {
        let mut task = format!("{}\n\nWhat was reviewed: {}\n", self.merge, self.task);
        for member in &self.reviewers {
            match &member.report {
                Some(report) => {
                    task.push_str(&format!(
                        "\n--- Report from {} ---\n{report}\n",
                        member.role
                    ));
                }
                None => task.push_str(&format!(
                    "\n--- {} left without a report ---\n",
                    member.role
                )),
            }
        }
        task
    }

    /// Look at one member that is still out and record what shows. A member
    /// without a pane is still being started: there is nothing to look at,
    /// only a limit on how long that may take. Returns why it has sat
    /// stopped for too long, the first time that is so.
    fn observe(
        member: &mut Member,
        now: i64,
        see: &mut dyn FnMut(&Member) -> Seen,
    ) -> Option<Stop> {
        if member.settled() {
            return None;
        }
        let late = now - member.started > ARRIVAL_SECONDS;
        if member.pane.is_none() {
            if late {
                member.state = State::Gone;
            }
            return None;
        }
        match see(member) {
            // Nothing can be said: not being answered is not the same as
            // the member being gone. Whatever was missing before the
            // silence gets its full time again after it.
            Seen::Unknown => member.missing = 0,
            Seen::Reported(reply) => {
                member.missing = 0;
                member.stopped = 0;
                member.stop = None;
                member.report = Some(clip(&reply));
                member.state = State::Reported;
            }
            Seen::Busy => {
                member.missing = 0;
                member.stopped = 0;
                member.stop = None;
                member.nudged = false;
                member.state = State::AtWork;
            }
            Seen::Stopped { size, why } => {
                member.missing = 0;
                member.state = State::AtWork;
                member.checked = size;
                member.stop = Some(why);
                if member.stopped == 0 {
                    member.stopped = now;
                }
                if !member.nudged && now - member.stopped >= why.patience() {
                    member.nudged = true;
                    return Some(why);
                }
            }
            // Gone when it never arrived, or when it had been at its desk
            // and has now been missing for a while.
            Seen::Missing => {
                if member.missing == 0 {
                    member.missing = now;
                }
                let gone = match member.state {
                    State::AtWork => now - member.missing >= GONE_SECONDS,
                    _ => late,
                };
                if gone {
                    member.state = State::Gone;
                }
            }
        }
        None
    }

    /// What to say about a member that has sat stopped without a report.
    fn stalled(roles: &[String], why: Stop, otherwise: &str) -> String {
        let who = listed(roles);
        match (why, roles.len()) {
            (Stop::NoFindings, 1) => format!(
                "{who} has stopped without its findings. Select it and press m to answer it, or close its tab to {otherwise}."
            ),
            (Stop::NoFindings, _) => format!(
                "{who} have stopped without their findings. Select one and press m to answer it, or close its tab to {otherwise}."
            ),
            (Stop::NoTranscript, _) => format!(
                "{who} has stopped, but the office can't tell which transcript is its own, so its report can't be read. Check herdr's Claude integration for that account: herdr integration status."
            ),
        }
    }

    /// Look at every member that is still out, and say what follows. `see`
    /// is asked about one member at a time.
    pub fn step(&mut self, now: i64, see: &mut dyn FnMut(&Member) -> Seen) -> Vec<Effect> {
        let mut effects = Vec::new();
        let name = self.name();
        match self.phase {
            Phase::Reviewing => {
                let mut newly_reported = false;
                let mut left = Vec::new();
                let mut stalled = false;
                let mut blind = Vec::new();
                for member in &mut self.reviewers {
                    if member.settled() {
                        continue;
                    }
                    match Self::observe(member, now, see) {
                        Some(Stop::NoFindings) => stalled = true,
                        Some(Stop::NoTranscript) => blind.push(member.role.clone()),
                        None => {}
                    }
                    newly_reported |= member.state == State::Reported;
                    if member.state == State::Gone {
                        left.push(member.role.clone());
                    }
                }
                let total = self.reviewers.len();
                let settled = self
                    .reviewers
                    .iter()
                    .filter(|member| member.settled())
                    .count();
                let reported = self
                    .reviewers
                    .iter()
                    .filter(|member| member.state == State::Reported)
                    .count();
                if settled < total {
                    // Who left is said by name; who is done is counted.
                    let mut said = Vec::new();
                    if !left.is_empty() {
                        said.push(format!("{} left without a report.", listed(&left)));
                    }
                    if newly_reported {
                        said.push(format!("{reported} of {total} reviewers done."));
                    }
                    // One line names everyone who is waiting, so the second
                    // to stop doesn't push the first off the screen.
                    if stalled {
                        let waiting: Vec<String> = self
                            .reviewers
                            .iter_mut()
                            .filter(|member| {
                                !member.settled() && member.stop == Some(Stop::NoFindings)
                            })
                            .map(|member| {
                                member.nudged = true;
                                member.role.clone()
                            })
                            .collect();
                        said.push(Self::stalled(
                            &waiting,
                            Stop::NoFindings,
                            "go on without it",
                        ));
                    }
                    for role in blind {
                        said.push(Self::stalled(&[role], Stop::NoTranscript, ""));
                    }
                    if !said.is_empty() {
                        effects.push(Effect::Say(format!("{name}: {}", said.join(" "))));
                    }
                } else if reported == 0 {
                    self.phase = Phase::Ended;
                    effects.push(Effect::Say(match &self.trouble {
                        Some(why) => format!("{name} ended: no reviewer reported. {why}"),
                        None => format!("{name} ended: no reviewer reported."),
                    }));
                } else {
                    self.phase = Phase::Merging;
                    self.lead = Some(Member::new("lead", now));
                    self.pending_lead = Some(self.lead_task());
                    effects.push(Effect::Say(if reported == total {
                        format!(
                            "{name}: all {} done. The lead is merging their reports.",
                            count(total)
                        )
                    } else {
                        format!(
                            "{name}: {reported} of {total} reviewers reported. The lead is merging."
                        )
                    }));
                }
            }
            Phase::Merging => {
                // Until the office has started the lead, there is nobody to
                // look at and no clock running.
                if self.pending_lead.is_some() {
                    return effects;
                }
                let Some(lead) = &mut self.lead else {
                    self.phase = Phase::Ended;
                    return effects;
                };
                if let Some(why) = Self::observe(lead, now, see) {
                    effects.push(Effect::Say(format!(
                        "{name}: {}",
                        Self::stalled(&["lead".into()], why, "end the review")
                    )));
                }
                match lead.state {
                    State::Reported => {
                        let report = lead.report.take().unwrap_or_default();
                        self.phase = Phase::Ready;
                        // The merged report is kept as a file, and each
                        // reviewer's is in its own transcript.
                        for member in &mut self.reviewers {
                            member.report = None;
                        }
                        effects.push(Effect::Say(match findings(&report) {
                            Some(found) => {
                                format!("{name} is ready: {found}. Read it at the lead's desk.")
                            }
                            None => format!("{name} is ready. Read it at the lead's desk."),
                        }));
                        effects.push(Effect::Save(report));
                    }
                    State::Gone => {
                        self.phase = Phase::Ended;
                        effects.push(Effect::Say(match (&lead.pane, &self.trouble) {
                            (None, Some(why)) => {
                                format!("{name} ended: the lead could not be started. {why}")
                            }
                            (None, None) => {
                                format!("{name} ended: the lead could not be started.")
                            }
                            (Some(_), _) => {
                                format!("{name} ended: the lead left before it reported.")
                            }
                        }));
                    }
                    State::Starting | State::AtWork => {}
                }
            }
            Phase::Ready | Phase::Ended => {}
        }
        effects
    }
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("reviews.json")
}

/// Write a file that only its owner can read: a review's findings are not
/// for everyone who has an account on the machine.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// The runs on record: those at work, and the last few that are over.
pub fn load(state_dir: &Path) -> Vec<Run> {
    std::fs::read_to_string(path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(state_dir: &Path, runs: &[Run]) {
    // The finished ones are history; a handful is plenty.
    let over = runs.iter().filter(|run| !run.active()).count();
    let mut skip = over.saturating_sub(20);
    let kept: Vec<&Run> = runs
        .iter()
        .filter(|run| {
            if run.active() || skip == 0 {
                return true;
            }
            skip -= 1;
            false
        })
        .collect();
    let path = path(state_dir);
    let tmp = path.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string(&kept)
        && write_private(&tmp, &text).is_ok()
    {
        let _ = std::fs::rename(tmp, path);
    }
}

/// Where a merged report is kept: `reviews/2026-12-13-storefront-security-review.md`.
/// A second review of the same folder that day gets `-2` before the `.md`,
/// so no report replaces another.
pub fn report_path(state_dir: &Path, run: &Run, day: &str) -> PathBuf {
    let slug: String = run
        .subject
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let dir = state_dir.join("reviews");
    let stem = format!("{day}-{slug}-{}", run.team);
    let first = dir.join(format!("{stem}.md"));
    if !first.exists() {
        return first;
    }
    (2..1000)
        .map(|n| dir.join(format!("{stem}-{n}.md")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Run {
        let teams = crate::building::defaults::teams();
        Run::new(
            "r1".into(),
            &teams[0],
            "/work/storefront/",
            "work",
            "claude-work",
            " review the sign-in flow ",
            "/run/a.sock",
            1_000,
        )
    }

    /// Every reviewer has its pane, as after the three launches came back.
    fn seated(run: &mut Run) {
        for n in 0..run.reviewers.len() {
            let role = run.reviewers[n].role.clone();
            run.seated(
                &role,
                format!("w1:p{}", n + 2),
                Some(format!("term-{n}")),
                1_000,
            );
        }
    }

    fn reported(role: &str) -> Seen {
        Seen::Reported(format!(
            "{role} report\nFindings: 1 Important, 0 Nit, 0 Pre-existing."
        ))
    }

    const STOPPED: Seen = Seen::Stopped {
        size: 900,
        why: Stop::NoFindings,
    };

    #[test]
    fn a_run_names_itself_after_the_folder_and_starts_with_every_reviewer_out() {
        let run = run();
        assert_eq!(run.name(), "Security review of storefront");
        assert_eq!(run.task, "review the sign-in flow");
        assert_eq!(run.phase, Phase::Reviewing);
        assert_eq!(run.reviewers.len(), 3);
        assert!(run.lead.is_none());
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront 0/3")
        );
        assert!(run.active());
    }

    #[test]
    fn the_lead_starts_when_every_reviewer_has_reported_and_gets_their_reports() {
        let mut run = run();
        seated(&mut run);
        assert_eq!(run.reviewers[1].terminal.as_deref(), Some("term-1"));
        // All at work: nothing to say, and no lead yet.
        assert!(run.step(1_010, &mut |_| Seen::Busy).is_empty());
        assert_eq!(run.take_lead(1_010), None);
        // Two finish: the office says so, once.
        let mut see = |member: &Member| match member.role.as_str() {
            "deps" => Seen::Busy,
            role => reported(role),
        };
        assert_eq!(
            run.step(1_020, &mut see),
            [Effect::Say(
                "Security review of storefront: 2 of 3 reviewers done.".into()
            )]
        );
        assert!(run.step(1_021, &mut see).is_empty());
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront 2/3")
        );
        // The third finishes: the lead is due, with all three reports.
        assert_eq!(
            run.step(1_030, &mut |member| reported(&member.role)),
            [Effect::Say(
                "Security review of storefront: all three done. The lead is merging their reports."
                    .into()
            )]
        );
        assert_eq!(run.phase, Phase::Merging);
        assert!(run.lead_waits());
        // Until it is started, nothing is looked at and no time runs out.
        assert!(run.step(1_500, &mut |_| Seen::Missing).is_empty());
        assert_eq!(run.phase, Phase::Merging);
        let task = run.take_lead(1_500).expect("the lead's task");
        assert!(
            task.starts_with(&format!(
                "{}\n\nWhat was reviewed: review the sign-in flow\n",
                run.merge
            )),
            "{task}"
        );
        for role in ["access", "input", "deps"] {
            assert!(
                task.contains(&format!("--- Report from {role} ---\n{role} report")),
                "{task}"
            );
        }
        // It is given out once: nobody starts a second lead.
        assert_eq!(run.take_lead(1_501), None);
        assert!(!run.lead_waits());
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront: merging")
        );
        // The lead has no pane yet, so nothing it seems to say counts.
        assert!(run.step(1_502, &mut |_| reported("early")).is_empty());
        assert_eq!(run.phase, Phase::Merging);
        // Seated, it reports: the run is ready and the report is kept.
        run.seated("lead", "w1:p9".into(), Some("term-9".into()), 1_505);
        let report = "Merged.\n\n**Findings: 3 Important, 5 Nit, 1 Pre-existing.**";
        assert_eq!(
            run.step(1_510, &mut |_| Seen::Reported(report.into())),
            [
                Effect::Say(
                    "Security review of storefront is ready: 3 Important, 5 Nit, 1 Pre-existing. Read it at the lead's desk."
                        .into()
                ),
                Effect::Save(report.into()),
            ]
        );
        assert_eq!(run.phase, Phase::Ready);
        assert!(!run.active());
        assert_eq!(run.progress(), None);
        // The record lets go of the reports: the file and the transcripts have them.
        assert!(run.reviewers.iter().all(|member| member.report.is_none()));
        assert!(run.step(1_520, &mut |_| Seen::Missing).is_empty());
    }

    #[test]
    fn a_turn_that_ends_without_findings_is_not_a_report_and_is_said_once() {
        let mut run = run();
        seated(&mut run);
        run.step(1_010, &mut |_| Seen::Busy);
        // One reviewer's turn is over without the findings line: it asked
        // something, or was interrupted. It is not counted as done.
        let mut see = |member: &Member| match member.role.as_str() {
            "deps" => STOPPED,
            _ => Seen::Busy,
        };
        assert!(run.step(1_020, &mut see).is_empty());
        assert!(run.step(1_039, &mut see).is_empty());
        assert_eq!(
            run.step(1_040, &mut see),
            [Effect::Say(
                "Security review of storefront: deps has stopped without its findings. Select it and press m to answer it, or close its tab to go on without it."
                    .into()
            )]
        );
        let deps = &run.reviewers[2];
        assert_eq!(deps.state, State::AtWork);
        assert_eq!(deps.checked, 900, "the transcript that was read");
        // Said once, however long it sits there.
        assert!(run.step(1_100, &mut see).is_empty());
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront 0/3")
        );
        // Answered, it works again; stopping again is said again.
        run.step(1_110, &mut |_| Seen::Busy);
        assert!(run.step(1_120, &mut see).is_empty());
        assert_eq!(run.step(1_140, &mut see).len(), 1);
        // A second one stops while the first still waits: one line names
        // both, and neither is said again.
        run.step(1_150, &mut |_| Seen::Busy);
        let mut both = |member: &Member| match member.role.as_str() {
            "input" => Seen::Busy,
            _ => STOPPED,
        };
        assert!(
            run.step(1_160, &mut |member| match member.role.as_str() {
                "deps" => STOPPED,
                _ => Seen::Busy,
            })
            .is_empty()
        );
        assert!(run.step(1_170, &mut both).is_empty());
        assert_eq!(
            run.step(1_180, &mut both),
            [Effect::Say(
                "Security review of storefront: access and deps have stopped without their findings. Select one and press m to answer it, or close its tab to go on without it."
                    .into()
            )]
        );
        assert!(run.step(1_195, &mut both).is_empty());
        run.step(1_198, &mut |_| Seen::Busy);
        // A session with no transcript to its name is given longer, and
        // told apart.
        let mut blind = |member: &Member| match member.role.as_str() {
            "access" => Seen::Stopped {
                size: 0,
                why: Stop::NoTranscript,
            },
            _ => Seen::Busy,
        };
        assert!(run.step(1_200, &mut blind).is_empty());
        assert!(run.step(1_259, &mut blind).is_empty());
        let said = run.step(1_260, &mut blind);
        let [Effect::Say(said)] = &said[..] else {
            panic!("{said:?}");
        };
        assert!(
            said.starts_with(
                "Security review of storefront: access has stopped, but the office can't tell which transcript is its own"
            ),
            "{said}"
        );
    }

    #[test]
    fn herdr_not_answering_says_nothing_about_who_is_gone() {
        let mut run = run();
        seated(&mut run);
        run.step(1_010, &mut |_| Seen::Busy);
        // A minute of silence from the server changes nothing.
        for now in 1_011..1_071 {
            assert!(run.step(now, &mut |_| Seen::Unknown).is_empty());
        }
        assert!(
            run.reviewers
                .iter()
                .all(|member| member.state == State::AtWork && member.missing == 0)
        );
        assert_eq!(run.phase, Phase::Reviewing);
        // A member that was missing before the silence gets its full time
        // again after it.
        assert!(run.step(1_080, &mut |_| Seen::Missing).is_empty());
        assert!(run.step(1_085, &mut |_| Seen::Unknown).is_empty());
        assert!(run.step(1_086, &mut |_| Seen::Missing).is_empty());
        assert!(run.step(1_095, &mut |_| Seen::Missing).is_empty());
        assert!(
            run.reviewers
                .iter()
                .all(|member| member.state == State::AtWork && member.missing == 1_086)
        );
    }

    #[test]
    fn a_reviewer_that_leaves_is_not_waited_for_and_a_run_with_no_report_ends() {
        let mut run = run();
        seated(&mut run);
        run.step(1_010, &mut |_| Seen::Busy);
        // One pane closes; the other two report. One look that misses it is
        // not enough to give up on it.
        let mut see = |member: &Member| match member.role.as_str() {
            "input" => Seen::Missing,
            role => reported(role),
        };
        assert_eq!(
            run.step(1_020, &mut see),
            [Effect::Say(
                "Security review of storefront: 2 of 3 reviewers done.".into()
            )]
        );
        assert!(run.step(1_025, &mut see).is_empty());
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront 2/3")
        );
        assert_eq!(
            run.step(1_020 + GONE_SECONDS, &mut see),
            [Effect::Say(
                "Security review of storefront: 2 of 3 reviewers reported. The lead is merging."
                    .into()
            )]
        );
        let task = run.take_lead(1_031).expect("the lead's task");
        assert!(
            task.contains("--- input left without a report ---"),
            "{task}"
        );
        // The lead's pane closes before it reports.
        run.seated("lead", "w1:p9".into(), None, 1_032);
        run.step(1_040, &mut |_| Seen::Busy);
        assert!(run.step(1_050, &mut |_| Seen::Missing).is_empty());
        // It shows up again: the count starts over.
        run.step(1_055, &mut |_| Seen::Busy);
        assert!(run.step(1_060, &mut |_| Seen::Missing).is_empty());
        assert!(run.step(1_065, &mut |_| Seen::Missing).is_empty());
        assert_eq!(
            run.step(1_060 + GONE_SECONDS, &mut |_| Seen::Missing),
            [Effect::Say(
                "Security review of storefront ended: the lead left before it reported.".into()
            )]
        );
        assert_eq!(run.phase, Phase::Ended);

        // Nobody reports at all.
        let mut empty = super::tests::run();
        seated(&mut empty);
        empty.step(1_010, &mut |_| Seen::Busy);
        assert!(empty.step(1_020, &mut |_| Seen::Missing).is_empty());
        assert_eq!(
            empty.step(1_020 + GONE_SECONDS, &mut |_| Seen::Missing),
            [Effect::Say(
                "Security review of storefront ended: no reviewer reported.".into()
            )]
        );
        assert_eq!(empty.phase, Phase::Ended);
        assert_eq!(empty.take_lead(1_040), None, "no lead for an ended run");
    }

    #[test]
    fn a_reviewer_that_leaves_while_others_work_is_said_by_name() {
        let mut run = run();
        seated(&mut run);
        run.step(1_010, &mut |_| Seen::Busy);
        let mut see = |member: &Member| match member.role.as_str() {
            "input" => Seen::Missing,
            _ => Seen::Busy,
        };
        assert!(run.step(1_011, &mut see).is_empty());
        assert_eq!(
            run.step(1_011 + GONE_SECONDS, &mut see),
            [Effect::Say(
                "Security review of storefront: input left without a report.".into()
            )]
        );
        assert_eq!(
            run.step(1_030, &mut |member| match member.role.as_str() {
                "access" => reported("access"),
                _ => Seen::Busy,
            }),
            [Effect::Say(
                "Security review of storefront: 1 of 3 reviewers done.".into()
            )]
        );
    }

    #[test]
    fn a_run_that_ends_because_nothing_could_start_says_why() {
        // No reviewer could be started, and the office recorded the reason.
        let mut run = run();
        for role in ["access", "input", "deps"] {
            run.failed(
                role,
                format!("Could not start {role}. No such program."),
                1_002,
            );
        }
        assert_eq!(
            run.step(1_005, &mut |_| Seen::Busy),
            [Effect::Say(
                "Security review of storefront ended: no reviewer reported. Could not start deps. No such program."
                    .into()
            )]
        );
        // The reviewers reported, but the lead never got a pane.
        let mut run = super::tests::run();
        seated(&mut run);
        run.step(1_010, &mut |member| reported(&member.role));
        assert_eq!(run.phase, Phase::Merging);
        assert!(run.take_lead(1_010).is_some());
        assert!(
            run.step(1_020, &mut |_| Seen::Busy).is_empty(),
            "it is given time"
        );
        assert_eq!(
            run.step(1_010 + ARRIVAL_SECONDS + 1, &mut |_| Seen::Busy),
            [Effect::Say(
                "Security review of storefront ended: the lead could not be started.".into()
            )]
        );
        assert_eq!(run.phase, Phase::Ended);
    }

    #[test]
    fn the_lead_is_held_without_its_time_running_out_and_said_once() {
        let mut run = run();
        seated(&mut run);
        run.step(1_010, &mut |member| reported(&member.role));
        assert!(run.lead_waits());
        // Something holds it back for five minutes, such as a building
        // file that doesn't load.
        assert!(run.hold_lead(), "said the first time");
        let held = run.clone();
        for now in 1_012..1_312 {
            assert!(!run.hold_lead());
            assert!(run.step(now, &mut |_| Seen::Missing).is_empty());
        }
        assert_eq!(run, held, "nothing to write down while it waits");
        assert_eq!(run.phase, Phase::Merging);
        // Free again, it is started with the same task, and has its full
        // time to arrive.
        let task = run.take_lead(1_312).expect("still on record");
        assert!(task.contains("--- Report from access ---"), "{task}");
        assert!(
            run.step(1_312 + ARRIVAL_SECONDS, &mut |_| Seen::Busy)
                .is_empty()
        );
        assert_eq!(run.phase, Phase::Merging);
    }

    #[test]
    fn a_member_that_has_not_arrived_is_given_time_and_taken_back_if_it_comes_late() {
        let mut run = run();
        // Reviewers start one after another. The first is in; the others
        // get their time from now.
        run.seated("access", "w1:p2".into(), None, 1_080);
        assert!(run.step(1_081, &mut |_| Seen::Busy).is_empty());
        assert!(
            run.step(1_080 + ARRIVAL_SECONDS, &mut |_| Seen::Busy)
                .is_empty()
        );
        assert_eq!(run.reviewers[1].state, State::Starting);
        // Long past the time the next one should have shown up.
        assert_eq!(
            run.step(1_081 + ARRIVAL_SECONDS, &mut |_| Seen::Busy),
            [Effect::Say(
                "Security review of storefront: input and deps left without a report.".into()
            )]
        );
        assert_eq!(run.reviewers[1].state, State::Gone);
        // It comes after all: the review still waits for reviewers, so it
        // is taken back.
        run.seated("input", "w1:p3".into(), Some("term-3".into()), 1_200);
        assert_eq!(run.reviewers[1].state, State::Starting);
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront 1/3")
        );
        // Seated but not yet seen at its desk: it is still starting.
        assert!(run.step(1_230, &mut |_| Seen::Missing).is_empty());
        assert_eq!(run.reviewers[1].state, State::Starting);
        // One that comes after the review has moved on is not.
        let mut moved = super::tests::run();
        moved.seated("access", "w1:p2".into(), None, 1_001);
        moved.step(1_002 + ARRIVAL_SECONDS, &mut |member| {
            reported(&member.role)
        });
        assert_eq!(moved.phase, Phase::Merging);
        moved.seated("input", "w1:p3".into(), None, 1_300);
        assert_eq!(moved.reviewers[1].state, State::Gone);
    }

    #[test]
    fn only_the_findings_line_makes_a_report_and_its_counts_are_read_off_the_end() {
        assert_eq!(
            findings("Report\nFindings: 2 Important, 1 Nit, 0 Pre-existing.").as_deref(),
            Some("2 Important, 1 Nit, 0 Pre-existing")
        );
        assert_eq!(findings("x\n**findings: none**\n").as_deref(), Some("none"));
        assert_eq!(
            findings("## Findings: 1 Important\nmore text after it").as_deref(),
            Some("1 Important")
        );
        // The last one counts.
        assert_eq!(
            findings("Findings: 9 Important\nlater\nFindings: 1 Nit.").as_deref(),
            Some("1 Nit")
        );
        // A heading, or the word in a sentence, is not the line.
        assert_eq!(findings("Findings:"), None);
        assert_eq!(findings("Findings: see below"), None);
        assert_eq!(findings("My findings: 3 problems"), None);
        assert_eq!(findings("No count here."), None);
        assert_eq!(
            findings("é"),
            None,
            "short lines with wide letters are fine"
        );
        assert!(is_report(
            "All good.\nFindings: 0 Important, 0 Nit, 0 Pre-existing."
        ));
        // Turns that end some other way are not reports, question mark or not.
        assert!(!is_report("I'll start by reading the routes."));
        assert!(!is_report("API Error: 529 Overloaded"));
        assert!(!is_report("I looked at three files.\nNothing to fix."));
        assert!(!is_report("Which folder holds the sign-in code?"));
        assert!(!is_report(""));
        // A long report keeps its end, where the findings are.
        let long = format!("{}\nFindings: 1 Important.", "x".repeat(REPORT_CHARS + 50));
        let clipped = clip(&long);
        assert!(clipped.starts_with("[The start of this report was cut for length.]\n"));
        assert!(
            clipped.ends_with("Findings: 1 Important."),
            "the end is what is kept"
        );
        assert!(is_report(&clipped));
        assert_eq!(count(3), "three");
        assert_eq!(count(12), "12");
    }

    #[test]
    fn runs_are_kept_on_disk_privately_and_old_finished_ones_are_dropped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("argus-reviews-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert!(load(&dir).is_empty());
        let mut runs: Vec<Run> = (0..25)
            .map(|n| {
                let mut run = run();
                run.id = format!("old{n}");
                run.phase = Phase::Ready;
                run
            })
            .collect();
        runs.push(run());
        save(&dir, &runs);
        let mode = std::fs::metadata(dir.join("reviews.json"))
            .expect("saved")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "only the owner reads it");
        let loaded = load(&dir);
        assert_eq!(loaded.len(), 21, "twenty finished and the one at work");
        assert_eq!(loaded[0].id, "old5");
        assert!(loaded.last().expect("one").active());
        let path = report_path(&dir, &runs[0], "2026-12-13");
        assert!(
            path.ends_with("reviews/2026-12-13-storefront-security-review.md"),
            "{path:?}"
        );
        // A second and third review that day don't replace the first.
        std::fs::create_dir_all(path.parent().expect("folder")).expect("mkdir");
        write_private(&path, "first").expect("write");
        let second = report_path(&dir, &runs[0], "2026-12-13");
        assert!(
            second.ends_with("reviews/2026-12-13-storefront-security-review-2.md"),
            "{second:?}"
        );
        write_private(&second, "second").expect("write");
        let third = report_path(&dir, &runs[0], "2026-12-13");
        assert!(
            third.ends_with("reviews/2026-12-13-storefront-security-review-3.md"),
            "{third:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_record_written_by_the_first_release_still_loads() {
        // 0.10.0 had `unnamed` and none of the later fields.
        let old = r#"[{"id":"r0","team":"security-review","title":"Security review",
            "subject":"storefront","folder":"/work/storefront","floor":"work",
            "harness":"claude","task":"the sign-in flow","merge":"Merge these.",
            "socket":"/run/a.sock",
            "reviewers":[{"role":"access","pane":"w2:p1","started":1000,"state":"AtWork",
                          "report":null,"missing":0}],
            "lead":null,"phase":"Reviewing","at":1000,"trouble":null,"unnamed":true}]"#;
        let runs: Vec<Run> = serde_json::from_str(old).expect("loads");
        let member = &runs[0].reviewers[0];
        assert_eq!(member.terminal, None);
        assert_eq!(
            (member.stopped, member.stop, member.nudged, member.checked),
            (0, None, false, 0)
        );
        assert_eq!(runs[0].pending_lead, None);
        assert!(!runs[0].held);
    }
}
