//! What starting a session runs: the harness's own program, with the
//! account's environment, the persona's arguments and brief, and the task.
//!
//! The office writes this as a small script and has the new pane run it, so
//! the command is the same in every shell and a shell function called
//! `claude` can't swap the account.

use super::{Floor, Harness, Persona, Prompt};
use std::path::Path;

pub struct Order<'a> {
    pub floor: &'a Floor,
    pub harness: &'a Harness,
    pub persona: Option<&'a Persona>,
    pub task: &'a str,
    /// Where the server-room door's stand-ins live. Goes first on `PATH`.
    pub shims: Option<&'a Path>,
}

/// One word, quoted for `sh`.
pub fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl Order<'_> {
    /// The persona's standing instructions, when it has any.
    fn brief(&self) -> Option<&str> {
        self.persona
            .map(|persona| persona.brief.trim())
            .filter(|brief| !brief.is_empty())
    }

    /// The first message: the task, with the brief in front for harnesses
    /// that have no other place for standing instructions.
    fn first_message(&self) -> Option<String> {
        let task = self.task.trim();
        let brief = self.brief().filter(|_| self.harness.kind != "claude");
        let text = match (brief, task.is_empty()) {
            (Some(brief), false) => format!("{brief}\n\n{task}"),
            (Some(brief), true) => brief.to_owned(),
            (None, false) => task.to_owned(),
            (None, true) => return None,
        };
        // A message that starts with a dash would read as an option.
        Some(if text.starts_with('-') {
            format!("Task: {text}")
        } else {
            text
        })
    }

    /// Whether the task has to be typed in the session after it starts.
    pub fn task_is_typed(&self) -> bool {
        self.harness.prompt == Prompt::Typed && self.first_message().is_some()
    }

    /// The program and every argument.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = self.harness.command.clone();
        if let Some(persona) = self.persona {
            argv.extend(
                persona
                    .args
                    .get(&self.harness.kind)
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
        }
        if self.harness.kind == "claude"
            && let Some(brief) = self.brief()
        {
            argv.push("--append-system-prompt".into());
            argv.push(brief.to_owned());
        }
        if let Some(message) = self.first_message() {
            match &self.harness.prompt {
                Prompt::Argument => argv.push(message),
                Prompt::Flag(flag) => {
                    argv.push(flag.clone());
                    argv.push(message);
                }
                Prompt::Typed => {}
            }
        }
        argv
    }

    /// The environment the harness starts with, on top of the pane's own.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("ARGUS_FLOOR".to_owned(), self.floor.id.clone()),
            ("ARGUS_HARNESS".to_owned(), self.harness.id.clone()),
        ];
        if let Some(persona) = self.persona {
            env.push(("ARGUS_PERSONA".to_owned(), persona.id.clone()));
        }
        env.extend(self.harness.env.iter().cloned());
        env
    }

    /// The script the new pane runs. It removes itself first, so the task
    /// doesn't stay on disk.
    pub fn script(&self, sandbox: &[String]) -> String {
        let argv = self.argv();
        let mut lines = vec![
            "#!/bin/sh".to_owned(),
            format!(
                "# Started from the argus office: {} · {}{}",
                self.floor.name,
                self.harness.label(),
                self.persona
                    .map(|persona| format!(" · {}", persona.name))
                    .unwrap_or_default()
            )
            .replace(['\r', '\n'], " "),
            r#"rm -f "$0""#.to_owned(),
        ];
        // Without its own config folder, Claude Code is the default account:
        // one inherited from the shell would start the wrong subscription.
        if self.harness.kind == "claude"
            && !self
                .harness
                .env
                .iter()
                .any(|(name, _)| name == "CLAUDE_CONFIG_DIR")
        {
            lines.push("unset CLAUDE_CONFIG_DIR".to_owned());
        }
        for (name, value) in self.env() {
            lines.push(format!("export {name}={}", sh_quote(&value)));
        }
        if let Some(shims) = self.shims {
            lines.push(format!(
                r#"PATH={}:"$PATH""#,
                sh_quote(&shims.to_string_lossy())
            ));
            lines.push("export PATH".to_owned());
        }
        let program = sh_quote(&argv[0]);
        lines.push(format!(
            r#"command -v {program} >/dev/null 2>&1 || {{ echo "argus: {} is not on PATH in this shell" >&2; exit 127; }}"#,
            argv[0].replace(['"', '$', '`', '\\'], "")
        ));
        lines.push(format!(
            "exec {}",
            sandbox
                .iter()
                .chain(argv.iter())
                .map(|word| sh_quote(word))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        lines.join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::building::parse;

    const BUILDING: &str = r#"
[[floors]]
id = "work"
name = "Work"
roots = ["~/work"]

[[harnesses]]
id = "claude-work"
kind = "claude"
account = "me@work.example"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }

[[harnesses]]
id = "claude"

[[harnesses]]
id = "codex"

[[harnesses]]
id = "gemini"

[[personas]]
id = "reviewer"
name = "Reviewer"
brief = "Review it. Don't edit."
args = { claude = ["--permission-mode", "plan"], codex = ["--sandbox", "read-only"] }
"#;

    fn order<'a>(
        building: &'a crate::building::Building,
        harness: &str,
        persona: bool,
        task: &'a str,
    ) -> Order<'a> {
        Order {
            floor: &building.floors[0],
            harness: building.harness(harness).expect("harness"),
            persona: persona.then(|| &building.personas[0]),
            task,
            shims: Some(Path::new("/state/gate/bin")),
        }
    }

    #[test]
    fn claude_takes_the_brief_as_system_prompt_and_the_task_as_its_argument() {
        let building = parse(BUILDING, Path::new("/home/me")).expect("parses");
        let order = order(
            &building,
            "claude-work",
            true,
            "review the it's-broken branch",
        );
        assert_eq!(
            order.argv(),
            [
                "claude",
                "--permission-mode",
                "plan",
                "--append-system-prompt",
                "Review it. Don't edit.",
                "review the it's-broken branch",
            ]
        );
        let script = order.script(&[]);
        let isolated = order.script(&["/opt/my runner".into(), "--".into()]);
        assert!(isolated.contains("exec '/opt/my runner' '--'"));
        assert!(script.starts_with("#!/bin/sh\n# Started from the argus office: Work · Claude Code · me@work.example · Reviewer\nrm -f \"$0\"\n"));
        assert!(script.contains("PATH='/state/gate/bin':\"$PATH\"\nexport PATH\n"));
        assert!(script.contains("export CLAUDE_CONFIG_DIR='/home/me/.claude-work'\n"));
        assert!(script.contains("export ARGUS_FLOOR='work'\n"));
        assert!(script.contains("export ARGUS_PERSONA='reviewer'\n"));
        assert!(!script.contains("unset CLAUDE_CONFIG_DIR"));
        assert!(script.ends_with(
            "exec 'claude' '--permission-mode' 'plan' '--append-system-prompt' 'Review it. Don'\\''t edit.' 'review the it'\\''s-broken branch'\n"
        ));
    }

    #[test]
    fn the_default_claude_account_drops_an_inherited_config_folder() {
        let building = parse(BUILDING, Path::new("/home/me")).expect("parses");
        let script = order(&building, "claude", false, "").script(&[]);
        assert!(script.contains("\nunset CLAUDE_CONFIG_DIR\n"));
        assert!(script.ends_with("exec 'claude'\n"));
    }

    #[test]
    fn refusing_sandbox_never_falls_back_to_the_harness() {
        let mut building = parse(BUILDING, Path::new("/demo")).expect("building");
        let harness = building
            .harnesses
            .iter_mut()
            .find(|h| h.id == "claude")
            .expect("harness");
        harness.command = vec!["/bin/echo".into(), "would run".into()];
        let dir = std::env::temp_dir().join(format!("argus-runner-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("tempdir");
        let script = dir.join("launch.sh");
        std::fs::write(
            &script,
            order(&building, "claude", false, "").script(&["/usr/bin/false".into()]),
        )
        .expect("script");
        let result = std::process::Command::new("sh")
            .arg(script)
            .output()
            .expect("run");
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        std::fs::remove_dir(dir).expect("script cleaned up");
    }

    #[test]
    fn other_harnesses_get_the_brief_in_front_of_the_task() {
        let building = parse(BUILDING, Path::new("/home/me")).expect("parses");
        assert_eq!(
            order(&building, "codex", true, "look at PR 12").argv(),
            [
                "codex",
                "--sandbox",
                "read-only",
                "Review it. Don't edit.\n\nlook at PR 12"
            ]
        );
        // No task: the brief alone still starts the session in its role.
        assert_eq!(
            order(&building, "codex", true, " ")
                .argv()
                .last()
                .map(String::as_str),
            Some("Review it. Don't edit.")
        );
        assert_eq!(order(&building, "codex", false, "").argv(), ["codex"]);
        assert_eq!(
            order(&building, "codex", false, "--help me").argv()[1],
            "Task: --help me"
        );
    }

    #[test]
    fn a_harness_that_cant_take_a_task_at_launch_says_so() {
        let building = parse(BUILDING, Path::new("/home/me")).expect("parses");
        let typed = order(&building, "gemini", false, "fix the bug");
        assert_eq!(typed.argv(), ["gemini"]);
        assert!(typed.task_is_typed());
        assert!(!order(&building, "gemini", false, "").task_is_typed());
        assert!(!order(&building, "codex", false, "fix the bug").task_is_typed());
    }
}
