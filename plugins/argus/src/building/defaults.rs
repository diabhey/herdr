//! The building without a `building.toml`: one ground floor, every harness
//! found on this machine, and the built-in personas.

use crate::accounts::Home;
use crate::sessions::Provider;

use super::{Building, Floor, Gate, Harness, Persona, Prompt, Role, Sounds, Team};
use std::collections::BTreeMap;
use std::path::Path;

/// A harness argus knows how to start.
pub struct Kind {
    /// The herdr agent kind.
    pub kind: &'static str,
    pub name: &'static str,
    pub program: &'static str,
    /// Takes the first task as its last argument and stays interactive.
    pub prompt_argument: bool,
}

pub const KINDS: [Kind; 6] = [
    Kind {
        kind: "claude",
        name: "Claude Code",
        program: "claude",
        prompt_argument: true,
    },
    Kind {
        kind: "codex",
        name: "Codex",
        program: "codex",
        prompt_argument: true,
    },
    Kind {
        kind: "cursor",
        name: "Cursor",
        program: "cursor-agent",
        prompt_argument: true,
    },
    Kind {
        kind: "gemini",
        name: "Gemini",
        program: "gemini",
        prompt_argument: false,
    },
    Kind {
        kind: "copilot",
        name: "Copilot",
        program: "copilot",
        prompt_argument: false,
    },
    Kind {
        kind: "opencode",
        name: "opencode",
        program: "opencode",
        prompt_argument: false,
    },
];

/// Whether `program` is an executable on `PATH`.
pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            let candidate = dir.join(program);
            candidate.is_file()
        })
    })
}

/// Where a harness of this kind keeps its sign-in with this environment.
pub fn sign_in(kind: &str, env: &[(String, String)], user: &Path) -> Option<Home> {
    let provider = Provider::from_agent(kind)?;
    let var = |name: &str| {
        env.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    Some(Home::with(provider, var, user))
}

fn harness(
    user: &Path,
    kind: &Kind,
    id: String,
    account: Option<String>,
    env: Vec<(String, String)>,
) -> Harness {
    Harness {
        home: sign_in(kind.kind, &env, user),
        signed_in: None,
        id,
        name: kind.name.to_owned(),
        kind: kind.kind.to_owned(),
        account,
        plan: None,
        monthly: None,
        command: vec![kind.program.to_owned()],
        env,
        prompt: if kind.prompt_argument {
            Prompt::Argument
        } else {
            Prompt::Typed
        },
    }
}

/// Every harness installed here. Claude gets one per account: `~/.claude`,
/// and each `~/.claude-<name>` that holds sessions.
pub fn harnesses(home: &Path, installed: &dyn Fn(&str) -> bool) -> Vec<Harness> {
    let mut found = Vec::new();
    for kind in &KINDS {
        if !installed(kind.program) {
            continue;
        }
        if kind.kind != "claude" {
            found.push(harness(home, kind, kind.kind.to_owned(), None, Vec::new()));
            continue;
        }
        for (profile, root) in crate::sessions::claude_roots(home) {
            let valid = profile
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
            if profile.is_empty() {
                found.push(harness(home, kind, "claude".into(), None, Vec::new()));
            } else if valid && root.starts_with(home) {
                found.push(harness(
                    home,
                    kind,
                    format!("claude-{profile}"),
                    Some(profile),
                    vec![(
                        "CLAUDE_CONFIG_DIR".to_owned(),
                        root.to_string_lossy().into_owned(),
                    )],
                ));
            }
        }
    }
    found
}

pub fn ground_floor(harnesses: usize) -> Floor {
    Floor {
        id: "ground".into(),
        name: "Ground floor".into(),
        roots: Vec::new(),
        harnesses: (0..harnesses).collect(),
        done_sound: None,
        request_sound: None,
        server_room: None,
    }
}

pub fn building(home: &Path) -> Building {
    let harnesses = harnesses(home, &on_path);
    Building {
        warning: None,
        budget_30d: None,
        checks: Vec::new(),
        name: "Office".into(),
        floors: vec![ground_floor(harnesses.len())],
        harnesses,
        personas: personas(),
        teams: teams(),
        server_room: Gate::default(),
        sounds: Sounds::default(),
        prices: Vec::new(),
        brands: Vec::new(),
        avatar: super::DEFAULT_AVATAR.into(),
        source: None,
    }
}

fn args(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    pairs
        .iter()
        .map(|(kind, args)| {
            (
                (*kind).to_owned(),
                args.iter().map(|arg| (*arg).to_owned()).collect(),
            )
        })
        .collect()
}

/// What every persona is told about the server room, so a session waits at
/// the door instead of looking for a way round it.
const DOOR: &str = "Docker sits behind the office's server-room door: a command may wait for approval. If it is refused, say so and carry on without it; don't look for another way in.";

/// The built-in personas. Each is a charter, not a character: what the session
/// may touch, what counts as done, and when it must stop and ask.
pub fn personas() -> Vec<Persona> {
    let persona =
        |id: &str, name: &str, about: &str, brief: &str, args: BTreeMap<String, Vec<String>>| {
            Persona {
                id: id.into(),
                name: name.into(),
                about: about.into(),
                brief: format!("{brief} {DOOR}"),
                args,
                server_room: None,
            }
        };
    vec![
        persona(
            "builder",
            "Builder",
            "Owns one task end to end. Done means it ran.",
            "You own this task end to end, in this folder. Done means the change runs: run the check that proves it and show the command and its output. Don't report success without that. If the same check still fails after three rounds, stop and say what you tried. Before anything hard to undo (a data migration, a force push, deleting files outside the task, a release), stop and give the options with your recommendation.",
            args(&[]),
        ),
        persona(
            "scout",
            "Scout",
            "Reads, searches and explains. Changes nothing.",
            "You are here to find out, not to change. Read, search and run read-only commands; don't edit files. Answer with the file and line behind each claim, and say plainly what you could not determine.",
            args(&[
                ("claude", &["--permission-mode", "plan"]),
                ("codex", &["--sandbox", "read-only"]),
                ("cursor", &["--mode", "ask"]),
            ]),
        ),
        persona(
            "reviewer",
            "Reviewer",
            "Reviews a change with fresh eyes. Changes nothing.",
            "Review the change you are pointed at as someone who did not write it. Don't edit files. Start with a count of findings. Mark each one Important (wrong results, lost data, or anything that blocks a rollback), Nit (five at most) or Pre-existing, and give the file and line as evidence, not a guess from a name. If there is nothing to fix, say so in one line.",
            args(&[
                ("claude", &["--permission-mode", "plan"]),
                ("codex", &["--sandbox", "read-only"]),
                ("cursor", &["--mode", "plan"]),
            ]),
        ),
        persona(
            "verifier",
            "Verifier",
            "Proves a change works by running it.",
            "Prove the change works, or show where it breaks. Start the app or the service, drive the flow that changed, and run the tests that cover it. Change no product code; a missing test is yours to add. Report the steps you ran and what you saw, and don't report success without them. A flaky test is a finding: don't skip it, add sleeps or retry until it passes.",
            args(&[]),
        ),
        persona(
            "lead",
            "Lead",
            "Splits work too big for one context and keeps the decisions.",
            "This work is bigger than one context. Split it by the context each part needs, hand the reading, searching and log-reading to agents of your own on smaller models, and keep the edits and the judgment calls yourself. Every part comes back with the check that proves it. Before anything hard to undo, stop and give the options with your recommendation.",
            args(&[]),
        ),
    ]
}

/// The built-in review teams. A team is for reviewing, where several fresh
/// readers find more than one: each reviewer looks for one kind of problem
/// and none of them can change anything.
pub fn teams() -> Vec<Team> {
    let role = |id: &str, looks_for: &str| Role {
        id: id.into(),
        looks_for: looks_for.into(),
    };
    vec![Team {
        id: "security-review".into(),
        name: "Security review team".into(),
        about: "Three read-only reviewers and a lead who merges. 4 sessions.".into(),
        title: "Security review".into(),
        reviewers: vec![
            role(
                "access",
                "Look at who can reach what: sign-in, sessions, permissions and tokens, and how secrets and personal data are stored, logged and sent.",
            ),
            role(
                "input",
                "Look at what untrusted input can do. Follow every value that arrives in a request, a file, a message or from the network to where it is used: queries, commands, paths, templates, redirects and parsing.",
            ),
            role(
                "deps",
                "Look at what the code stands on: dependencies and their versions, configuration and defaults, cryptography, and the build and deploy files.",
            ),
        ],
        charter: Persona {
            id: "security-review".into(),
            name: "Security review".into(),
            about: String::new(),
            brief: format!(
                "You are part of a security review done by several sessions: reviewers that each look at one side of the work, and a lead that merges their reports. Do the part you are given, as someone who did not write the code. Don't edit files. A finding needs the file and line behind it, not a guess from a name. Findings are marked Important (it can be exploited, or it exposes data), Nit (five at most from one reviewer) or Pre-existing (it was there before this work). Don't ask questions: if something is unclear, say so in your report and do what you can. Say little along the way: everything you say is handed on with your report. Your report is your last message: write it as plain text, not as a plan to approve. Only that last line makes it a report, so end with one line in exactly this form: Findings: 2 Important, 1 Nit, 0 Pre-existing. {DOOR}"
            ),
            args: args(&[
                ("claude", &["--permission-mode", "plan"]),
                ("codex", &["--sandbox", "read-only"]),
                ("cursor", &["--mode", "plan"]),
            ]),
            server_room: None,
        },
        merge: "Several reviewers each looked at one side of this. Their reports are below. Merge them into one report. Drop duplicates, keep the file and line of every finding, and put Important first, then Nit, then Pre-existing. Add no findings of your own, run nothing and edit no files. If a reviewer left without a report, say which. End with one line in exactly this form: Findings: 3 Important, 5 Nit, 1 Pre-existing.".into(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_security_review_team_keeps_every_member_read_only() {
        let teams = teams();
        let team = &teams[0];
        let roles: Vec<&str> = team.reviewers.iter().map(|role| role.id.as_str()).collect();
        assert_eq!(roles, ["access", "input", "deps"]);
        // Every harness that has a read-only mode is started in it.
        assert_eq!(team.charter.args["claude"], ["--permission-mode", "plan"]);
        assert_eq!(team.charter.args["codex"], ["--sandbox", "read-only"]);
        assert!(team.charter.brief.contains("Don't edit files."));
        // A reviewer is told its part and the subject; all are told how to end.
        let brief = team.brief(&team.reviewers[1], " the sign-in flow ");
        assert!(
            brief.starts_with("Security review, your part: input.\n"),
            "{brief}"
        );
        assert!(
            brief.ends_with("What to review: the sign-in flow"),
            "{brief}"
        );
        assert!(
            team.charter
                .brief
                .contains("Findings: 2 Important, 1 Nit, 0 Pre-existing.")
        );
        assert!(
            team.merge
                .contains("Findings: 3 Important, 5 Nit, 1 Pre-existing.")
        );
    }

    #[test]
    fn claude_gets_a_harness_for_every_account_folder() {
        let home = std::env::temp_dir().join(format!("argus-defaults-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".claude-work/projects")).expect("mkdir");
        std::fs::create_dir_all(home.join(".claude-backup/2026")).expect("mkdir");
        let installed = |program: &str| matches!(program, "claude" | "cursor-agent");
        let found = harnesses(&home, &installed);
        let ids: Vec<&str> = found.iter().map(|harness| harness.id.as_str()).collect();
        assert_eq!(ids, ["claude", "claude-work", "cursor"]);
        assert_eq!(found[1].label(), "Claude Code · work");
        assert_eq!(found[1].env[0].0, "CLAUDE_CONFIG_DIR");
        assert!(found[1].env[0].1.ends_with(".claude-work"));
        assert_eq!(found[2].command, ["cursor-agent"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_built_in_building_is_one_floor_that_takes_everything() {
        let building = building(Path::new("/nonexistent-home"));
        assert_eq!(building.floors.len(), 1);
        assert_eq!(building.floor_of(Some("/anywhere/at/all")), 0);
        assert_eq!(building.source, None);
        let ids: Vec<&str> = building
            .personas
            .iter()
            .map(|persona| persona.id.as_str())
            .collect();
        assert_eq!(ids, ["builder", "scout", "reviewer", "verifier", "lead"]);
        // Every persona is told about the door, so none looks for a way round it.
        assert!(
            building
                .personas
                .iter()
                .all(|persona| persona.brief.contains("server-room door"))
        );
    }
}
