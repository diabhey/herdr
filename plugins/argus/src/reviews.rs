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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// The name of its tab: `access`, `lead`.
    pub role: String,
    /// The pane it runs in, once it has one.
    pub pane: Option<String>,
    pub started: i64,
    pub state: State,
    pub report: Option<String>,
    /// When it was first not found at its desk, in the current run of
    /// looks that missed it. Zero while it is there.
    #[serde(default)]
    pub missing: i64,
}

impl Member {
    fn new(role: &str, now: i64) -> Member {
        Member {
            role: role.to_owned(),
            pane: None,
            started: now,
            state: State::Starting,
            report: None,
            missing: 0,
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
    /// Whether it was already said that herdr names no transcript for a
    /// member, so its report can't be read.
    #[serde(default)]
    pub unnamed: bool,
}

/// What the office sees of a member right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// No session in its pane.
    Missing,
    /// At its desk, not finished.
    Busy,
    /// Its turn is over and this is how it ended.
    Reported(String),
}

/// What the office is asked to do after a look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Say(String),
    /// Start the lead with this task.
    StartLead(String),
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

/// The counts a report ends with: `3 Important, 5 Nit, 1 Pre-existing`.
pub fn findings(report: &str) -> Option<String> {
    report.lines().rev().find_map(|line| {
        let line = line
            .trim()
            .trim_matches(|c| c == '*' || c == '`' || c == '_');
        let rest = line.strip_prefix("Findings:").or_else(|| {
            line.to_ascii_lowercase()
                .starts_with("findings:")
                .then(|| &line["findings:".len()..])
        })?;
        let rest = rest
            .trim()
            .trim_matches(|c| c == '*' || c == '`' || c == '_')
            .trim_end_matches('.')
            .trim();
        (!rest.is_empty()).then(|| rest.to_owned())
    })
}

/// Whether a reply is a report and not a question back to you: it ends with
/// its findings, or at least asks nothing in its last lines.
pub fn is_report(reply: &str) -> bool {
    if findings(reply).is_some() {
        return true;
    }
    let closing: Vec<&str> = reply
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(3)
        .collect();
    !closing.is_empty() && !closing.iter().any(|line| line.contains('?'))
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
            unnamed: false,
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

    /// The member in `pane`, to record what the office learns about it.
    pub fn member_mut(&mut self, role: &str) -> Option<&mut Member> {
        if role == "lead" {
            return self.lead.as_mut();
        }
        self.reviewers.iter_mut().find(|member| member.role == role)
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
    /// only a limit on how long that may take.
    fn observe(member: &mut Member, now: i64, see: &mut dyn FnMut(&Member) -> Seen) {
        if member.settled() {
            return;
        }
        let late = now - member.started > ARRIVAL_SECONDS;
        if member.pane.is_none() {
            if late {
                member.state = State::Gone;
            }
            return;
        }
        match see(member) {
            Seen::Reported(reply) => {
                member.missing = 0;
                member.report = Some(clip(&reply));
                member.state = State::Reported;
            }
            Seen::Busy => {
                member.missing = 0;
                member.state = State::AtWork;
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
                for member in &mut self.reviewers {
                    if member.settled() {
                        continue;
                    }
                    Self::observe(member, now, see);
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
                        said.push(format!("{} left without a report.", left.join(" and ")));
                    }
                    if newly_reported {
                        said.push(format!("{reported} of {total} reviewers done."));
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
                    effects.push(Effect::StartLead(self.lead_task()));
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
                let Some(lead) = &mut self.lead else {
                    self.phase = Phase::Ended;
                    return effects;
                };
                Self::observe(lead, now, see);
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
        && std::fs::write(&tmp, text).is_ok()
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

    fn seated(run: &mut Run) {
        for (n, member) in run.reviewers.iter_mut().enumerate() {
            member.pane = Some(format!("w1:p{}", n + 2));
        }
    }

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
        // All at work: nothing to say.
        assert!(run.step(1_010, &mut |_| Seen::Busy).is_empty());
        // Two finish: the office says so, once.
        let mut see = |member: &Member| match member.role.as_str() {
            "deps" => Seen::Busy,
            role => Seen::Reported(format!(
                "{role} report\nFindings: 1 Important, 0 Nit, 0 Pre-existing."
            )),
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
        // The third finishes: the lead is started with all three reports.
        let effects = run.step(1_030, &mut |member| {
            Seen::Reported(format!("{} report", member.role))
        });
        assert_eq!(run.phase, Phase::Merging);
        let [Effect::StartLead(task), Effect::Say(said)] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(
            said,
            "Security review of storefront: all three done. The lead is merging their reports."
        );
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
        assert_eq!(
            run.progress().as_deref(),
            Some("security review of storefront: merging")
        );
        // The lead has no pane yet, so nothing it seems to say counts.
        assert!(
            run.step(1_031, &mut |_| Seen::Reported("early".into()))
                .is_empty()
        );
        assert_eq!(run.phase, Phase::Merging);
        // Seated, it reports: the run is ready and the report is kept.
        run.member_mut("lead").expect("lead").pane = Some("w1:p9".into());
        let report = "Merged.\n\n**Findings: 3 Important, 5 Nit, 1 Pre-existing.**";
        assert_eq!(
            run.step(1_040, &mut |_| Seen::Reported(report.into())),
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
        assert!(run.step(1_050, &mut |_| Seen::Missing).is_empty());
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
            role => Seen::Reported(format!("{role} report")),
        };
        assert_eq!(
            run.step(1_020, &mut see),
            [Effect::Say(
                "Security review of storefront: 2 of 3 reviewers done.".into()
            )]
        );
        assert!(run.step(1_025, &mut see).is_empty());
        let effects = run.step(1_020 + GONE_SECONDS, &mut see);
        let [Effect::StartLead(task), Effect::Say(said)] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(
            said,
            "Security review of storefront: 2 of 3 reviewers reported. The lead is merging."
        );
        assert!(
            task.contains("--- input left without a report ---"),
            "{task}"
        );
        // The lead's pane closes before it reports.
        run.member_mut("lead").expect("lead").pane = Some("w1:p9".into());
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
        // Another reports in the same look as the last one leaves the count.
        assert_eq!(
            run.step(1_030, &mut |member| match member.role.as_str() {
                "access" => Seen::Reported("access report".into()),
                _ => Seen::Busy,
            }),
            [Effect::Say(
                "Security review of storefront: 1 of 3 reviewers done.".into()
            )]
        );
    }

    #[test]
    fn a_run_that_ends_because_nothing_could_start_says_why() {
        // No reviewer ever got a pane, and the office recorded the reason.
        let mut run = run();
        for member in &mut run.reviewers {
            member.state = State::Gone;
        }
        run.trouble = Some("Could not start deps. No such program.".into());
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
        run.step(1_010, &mut |member| {
            Seen::Reported(format!("{} report", member.role))
        });
        assert_eq!(run.phase, Phase::Merging);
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
    fn a_member_that_has_not_arrived_is_given_time_before_it_counts_as_gone() {
        let mut run = run();
        seated(&mut run);
        // Not at its desk yet: still starting.
        assert!(run.step(1_030, &mut |_| Seen::Missing).is_empty());
        assert!(
            run.reviewers
                .iter()
                .all(|member| member.state == State::Starting)
        );
        // Long past the time it should have shown up.
        run.step(1_000 + ARRIVAL_SECONDS + 1, &mut |_| Seen::Missing);
        assert!(
            run.reviewers
                .iter()
                .all(|member| member.state == State::Gone)
        );
        assert_eq!(run.phase, Phase::Ended);
    }

    #[test]
    fn a_report_is_told_from_a_question_and_its_counts_are_read_off_the_end() {
        assert_eq!(
            findings("Report\nFindings: 2 Important, 1 Nit, 0 Pre-existing.").as_deref(),
            Some("2 Important, 1 Nit, 0 Pre-existing")
        );
        assert_eq!(findings("x\n**findings: none**\n").as_deref(), Some("none"));
        assert_eq!(findings("No count here."), None);
        assert_eq!(findings("Findings:"), None);
        assert!(is_report(
            "All good.\nFindings: 0 Important, 0 Nit, 0 Pre-existing."
        ));
        assert!(is_report("I looked at three files.\nNothing to fix."));
        assert!(!is_report("Which folder holds the sign-in code?"));
        assert!(!is_report(""));
        // A long report is cut, and says so.
        let long = format!("{}\nFindings: 1 Important.", "x".repeat(REPORT_CHARS + 50));
        let clipped = clip(&long);
        assert!(clipped.starts_with("[The start of this report was cut for length.]\n"));
        assert!(
            clipped.ends_with("Findings: 1 Important."),
            "the end is what is kept"
        );
        assert_eq!(count(3), "three");
        assert_eq!(count(12), "12");
    }

    #[test]
    fn runs_are_kept_on_disk_and_old_finished_ones_are_dropped() {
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
        std::fs::write(&path, "first").expect("write");
        let second = report_path(&dir, &runs[0], "2026-12-13");
        assert!(
            second.ends_with("reviews/2026-12-13-storefront-security-review-2.md"),
            "{second:?}"
        );
        std::fs::write(&second, "second").expect("write");
        let third = report_path(&dir, &runs[0], "2026-12-13");
        assert!(
            third.ends_with("reviews/2026-12-13-storefront-security-review-3.md"),
            "{third:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
