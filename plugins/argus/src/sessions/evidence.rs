//! What a session did to back up "done": the files it edited since you last
//! asked for something, the checks it ran, and how they came out.
//!
//! It reads the transcript, so it states what ran, not whether the work is
//! right. A session that edited files and ran nothing shows as such; that is
//! the one to read before trusting.

use super::{Event, Kind, says_something};

/// Tools that write files.
pub const EDITORS: &[&str] = &[
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "apply_patch",
    "edit_file",
    "StrReplace",
];
/// Tools that run a command.
pub const SHELLS: &[&str] = &[
    "Bash",
    "shell",
    "exec",
    "Shell",
    "exec_command",
    "run_terminal_cmd",
];

/// Commands that check work, as they appear in a command line. The name is
/// what the office shows.
const CHECKS: &[(&str, &str)] = &[
    ("cargo nextest", "cargo nextest"),
    ("cargo test", "cargo test"),
    ("cargo clippy", "cargo clippy"),
    ("cargo check", "cargo check"),
    ("cargo build", "cargo build"),
    ("just check", "just check"),
    ("just test", "just test"),
    ("just lint", "just lint"),
    ("make test", "make test"),
    ("make check", "make check"),
    ("make lint", "make lint"),
    ("npm test", "npm test"),
    ("npm run test", "npm test"),
    ("npm run lint", "npm lint"),
    ("npm run build", "npm build"),
    ("npm run typecheck", "typecheck"),
    ("pnpm test", "pnpm test"),
    ("pnpm run test", "pnpm test"),
    ("pnpm lint", "pnpm lint"),
    ("pnpm build", "pnpm build"),
    ("pnpm typecheck", "typecheck"),
    ("yarn test", "yarn test"),
    ("yarn lint", "yarn lint"),
    ("yarn build", "yarn build"),
    ("bun test", "bun test"),
    ("bun run test", "bun test"),
    ("vitest", "vitest"),
    ("jest", "jest"),
    ("playwright test", "playwright"),
    ("cypress run", "cypress"),
    ("pytest", "pytest"),
    ("python -m unittest", "unittest"),
    ("tox", "tox"),
    ("ruff check", "ruff"),
    ("mypy", "mypy"),
    ("go test", "go test"),
    ("go vet", "go vet"),
    ("go build", "go build"),
    ("mvn test", "mvn test"),
    ("mvn verify", "mvn verify"),
    ("gradle test", "gradle test"),
    ("gradlew test", "gradle test"),
    ("gradlew check", "gradle check"),
    ("dotnet test", "dotnet test"),
    ("swift test", "swift test"),
    ("rspec", "rspec"),
    ("phpunit", "phpunit"),
    ("ctest", "ctest"),
    ("tsc", "tsc"),
    ("eslint", "eslint"),
    ("biome check", "biome"),
];

/// The check a command line runs, if it runs one. Matches whole words, so
/// `latest` is not `test` and `tsconfig` is not `tsc`.
#[cfg(test)]
fn check_name(command: &str) -> Option<&'static str> {
    match_check(command, &[])
}

fn match_check<'a>(command: &str, extra: &'a [String]) -> Option<&'a str> {
    let boundary =
        |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
    extra
        .iter()
        .map(|name| (name.as_str(), name.as_str()))
        .chain(CHECKS.iter().copied())
        .find_map(|(needle, name)| {
            command.match_indices(needle).find_map(|(at, _)| {
                let before = command[..at].chars().next_back();
                let after = command[at + needle.len()..].chars().next();
                // `./gradlew` and `npx vitest` are fine: a path or a runner in front.
                let starts = boundary(before) || matches!(before, Some('/'));
                (starts && boundary(after)).then_some(name)
            })
        })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Files written since the last ask.
    pub edits: usize,
    /// Checks run since the last ask, in order: the name, and whether it
    /// passed. None: the transcript doesn't say.
    pub checks: Vec<(String, Option<bool>)>,
}

/// How the evidence reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Every check that ran passed.
    Passed,
    /// The last run of some check failed.
    Failed,
    /// Checks ran; the transcript doesn't record how they came out.
    Ran,
    /// Files were edited and nothing was run.
    Unchecked,
}

impl Evidence {
    /// Feed the transcript's events in order.
    #[cfg(test)]
    fn observe(&mut self, event: &Event) {
        self.observe_with(event, &[])
    }
    pub fn observe_with(&mut self, event: &Event, extra: &[String]) {
        // Only the session's own work counts, not what its agents ran.
        if event.actor.is_some() {
            return;
        }
        match event.kind {
            // `yes` or `continue` carries the same piece of work on.
            Kind::Prompt if says_something(&event.text) => *self = Evidence::default(),
            Kind::Tool if EDITORS.contains(&event.label.as_str()) => self.edits += 1,
            Kind::Tool if SHELLS.contains(&event.label.as_str()) => {
                if let Some(name) = match_check(&event.text, extra) {
                    // A re-run replaces the earlier result of the same check.
                    self.checks.retain(|(seen, _)| seen != name);
                    self.checks.push((name.to_owned(), None));
                }
            }
            Kind::Result | Kind::Error => {
                if let Some(name) = match_check(&event.call, extra)
                    && let Some(check) = self.checks.iter_mut().rev().find(|(seen, _)| seen == name)
                {
                    check.1 = Some(event.kind == Kind::Result);
                }
            }
            _ => {}
        }
    }

    pub fn standing(&self) -> Option<Standing> {
        if self.checks.iter().any(|(_, passed)| *passed == Some(false)) {
            Some(Standing::Failed)
        } else if self.checks.iter().any(|(_, passed)| passed.is_none()) {
            Some(Standing::Ran)
        } else if !self.checks.is_empty() {
            Some(Standing::Passed)
        } else if self.edits > 0 {
            Some(Standing::Unchecked)
        } else {
            None
        }
    }

    /// `cargo test ✓`, `pytest ✗`, `2 checks ✓`, `3 edits, no checks`.
    pub fn summary(&self) -> Option<String> {
        let standing = self.standing()?;
        let failed: Vec<&str> = self
            .checks
            .iter()
            .filter(|(_, passed)| *passed == Some(false))
            .map(|(name, _)| name.as_str())
            .collect();
        Some(match standing {
            Standing::Unchecked => format!(
                "{} edit{}, no checks",
                self.edits,
                if self.edits == 1 { "" } else { "s" }
            ),
            Standing::Failed if failed.len() == 1 => format!("{} ✗", failed[0]),
            Standing::Failed => format!("{} checks ✗", failed.len()),
            Standing::Passed | Standing::Ran => {
                let mark = if standing == Standing::Passed {
                    " ✓"
                } else {
                    ""
                };
                match self.checks.as_slice() {
                    [(name, _)] => format!("{name}{mark}"),
                    many => format!("{} checks{mark}", many.len()),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: Kind, label: &str, text: &str, call: &str) -> Event {
        Event {
            at: None,
            actor: None,
            kind,
            label: label.into(),
            text: text.into(),
            call: call.into(),
        }
    }

    #[test]
    fn check_names_match_whole_commands_only() {
        assert_eq!(check_name("cargo test --locked"), Some("cargo test"));
        assert_eq!(
            check_name("cd api && npm run test -- --ci"),
            Some("npm test")
        );
        assert_eq!(check_name("./gradlew test"), Some("gradle test"));
        assert_eq!(check_name("npx vitest run"), Some("vitest"));
        assert_eq!(check_name("uv run pytest -q"), Some("pytest"));
        assert_eq!(check_name("cat tsconfig.json"), None);
        assert_eq!(check_name("docker pull node:latest"), None);
        assert_eq!(check_name("echo pytest-cov"), None);
        assert_eq!(check_name("git status"), None);
        let extra = vec!["just verify".to_owned()];
        assert_eq!(
            match_check("cd api && just verify", &extra),
            Some("just verify")
        );
        assert_eq!(match_check("just verify-logs", &extra), None);
    }

    #[test]
    fn evidence_covers_the_work_since_the_last_ask() {
        let mut evidence = Evidence::default();
        assert_eq!(evidence.summary(), None);
        for event in [
            event(Kind::Prompt, "", "fix the login page", ""),
            event(Kind::Tool, "Edit", "src/login.rs", ""),
            event(Kind::Tool, "Bash", "cargo test", ""),
            event(Kind::Error, "Bash", "1 failed", "cargo test"),
        ] {
            evidence.observe(&event);
        }
        assert_eq!(evidence.standing(), Some(Standing::Failed));
        assert_eq!(evidence.summary().as_deref(), Some("cargo test ✗"));

        // The fix and a passing re-run replace the failure.
        evidence.observe(&event(Kind::Tool, "Edit", "src/login.rs", ""));
        evidence.observe(&event(Kind::Tool, "Bash", "cargo test", ""));
        evidence.observe(&event(Kind::Result, "Bash", "ok", "cargo test"));
        evidence.observe(&event(Kind::Tool, "Bash", "cargo clippy", ""));
        evidence.observe(&event(Kind::Result, "Bash", "", "cargo clippy"));
        assert_eq!(evidence.edits, 2);
        assert_eq!(evidence.summary().as_deref(), Some("2 checks ✓"));

        // A new ask starts the count again.
        evidence.observe(&event(Kind::Prompt, "", "now rename it", ""));
        evidence.observe(&event(Kind::Tool, "Write", "src/auth.rs", ""));
        assert_eq!(evidence.standing(), Some(Standing::Unchecked));
        assert_eq!(evidence.summary().as_deref(), Some("1 edit, no checks"));
    }

    #[test]
    fn a_check_with_no_recorded_result_just_ran_and_agents_dont_count() {
        let mut evidence = Evidence::default();
        evidence.observe(&event(Kind::Tool, "Shell", "pnpm test", ""));
        assert_eq!(evidence.standing(), Some(Standing::Ran));
        assert_eq!(evidence.summary().as_deref(), Some("pnpm test"));
        let mut from_agent = event(Kind::Tool, "Edit", "x.rs", "");
        from_agent.actor = Some("Explore".into());
        evidence.observe(&from_agent);
        assert_eq!(evidence.edits, 0);
    }
}
