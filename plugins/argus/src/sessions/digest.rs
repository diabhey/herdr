//! A markdown hand-off for a session: what was asked, what ran, what changed,
//! and where it stopped. Paste it into a new session to carry on.

use super::{clock, first_line, truncate, Event, Kind, Meta, Session};
use std::collections::BTreeSet;
use std::fmt::Write;

const PROMPTS: usize = 30;
const THOUGHTS: usize = 5;
const COMMANDS: usize = 60;
const ERRORS: usize = 15;

/// Tools that write files, and the input field that names the file.
const EDITORS: &[&str] = &[
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "apply_patch",
    "edit_file",
    "StrReplace",
];
const SHELLS: &[&str] = &[
    "Bash",
    "shell",
    "exec",
    "Shell",
    "exec_command",
    "run_terminal_cmd",
];

pub fn render(session: &Session, meta: &Meta, events: &[Event]) -> String {
    let mut out = String::new();
    let title = meta
        .title
        .clone()
        .or_else(|| session.title.clone())
        .unwrap_or_else(|| "Untitled session".into());
    let _ = writeln!(out, "# {title}\n");
    let _ = writeln!(
        out,
        "- **Agent:** {} session `{}`",
        session.agent(),
        session.id
    );
    if let Some(cwd) = meta.cwd.as_ref().or(session.cwd.as_ref()) {
        let _ = writeln!(out, "- **Folder:** `{cwd}`");
    }
    if let Some(model) = &meta.model {
        let _ = writeln!(out, "- **Model:** {model}");
    }
    let times: Vec<i64> = events.iter().filter_map(|e| e.at).collect();
    if let (Some(first), Some(last)) = (times.iter().min(), times.iter().max()) {
        let _ = writeln!(
            out,
            "- **Span:** {} to {} ({} min)",
            clock(*first),
            clock(*last),
            (last - first) / 60
        );
    }
    if meta.truncated {
        let _ = writeln!(
            out,
            "- **Note:** very large transcript; this covers its most recent part"
        );
    }

    let prompts: Vec<&Event> = main(events).filter(|e| e.kind == Kind::Prompt).collect();
    section(&mut out, "What was asked");
    for event in skip_to_last(&prompts, PROMPTS) {
        let _ = writeln!(out, "1. {}", truncate(&one_line(&event.text), 400));
    }

    let mut thoughts: Vec<&Event> = events.iter().filter(|e| e.kind == Kind::Thinking).collect();
    thoughts.sort_by_key(|e| std::cmp::Reverse(e.text.len()));
    thoughts.truncate(THOUGHTS);
    if !thoughts.is_empty() {
        section(&mut out, "Key reasoning");
        for event in thoughts {
            let _ = writeln!(out, "> {}\n", truncate(&one_line(&event.text), 600));
        }
    }

    let commands: Vec<&Event> = events
        .iter()
        .filter(|e| e.kind == Kind::Tool && SHELLS.contains(&e.label.as_str()))
        .collect();
    if !commands.is_empty() {
        section(&mut out, "Commands run");
        out.push_str("```sh\n");
        for event in skip_to_last(&commands, COMMANDS) {
            let _ = writeln!(out, "{}", first_line(&event.text, 200));
        }
        out.push_str("```\n");
    }

    let files: BTreeSet<String> = events
        .iter()
        .filter(|e| e.kind == Kind::Tool && EDITORS.contains(&e.label.as_str()))
        .filter_map(|e| edited_file(&e.text))
        .collect();
    if !files.is_empty() {
        section(&mut out, "Files changed");
        for file in files {
            let _ = writeln!(out, "- `{file}`");
        }
    }

    let errors: Vec<&Event> = events.iter().filter(|e| e.kind == Kind::Error).collect();
    if !errors.is_empty() {
        section(&mut out, "Errors");
        for event in skip_to_last(&errors, ERRORS) {
            let _ = writeln!(
                out,
                "- **{}:** {}",
                event.label,
                first_line(&event.text, 200)
            );
        }
    }

    section(&mut out, "Where it left off");
    if let Some(prompt) = prompts.last() {
        let _ = writeln!(
            out,
            "**Last ask:** {}\n",
            truncate(&one_line(&prompt.text), 800)
        );
    }
    if let Some(reply) = main(events).rev().find(|e| e.kind == Kind::Reply) {
        let _ = writeln!(
            out,
            "**Last reply:**\n\n{}\n",
            truncate(reply.text.trim(), 2000)
        );
    }
    if let Some(thinking) = main(events).rev().find(|e| e.kind == Kind::Thinking) {
        let _ = writeln!(
            out,
            "**Last reasoning:** {}",
            truncate(&one_line(&thinking.text), 800)
        );
    }
    out
}

fn main(events: &[Event]) -> impl DoubleEndedIterator<Item = &Event> {
    events.iter().filter(|e| e.actor.is_none())
}

fn section(out: &mut String, title: &str) {
    let _ = write!(out, "\n## {title}\n\n");
}

fn skip_to_last<'a>(events: &'a [&'a Event], keep: usize) -> &'a [&'a Event] {
    &events[events.len().saturating_sub(keep)..]
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Edit tools put the path first; an apply_patch names it on a header line.
fn edited_file(detail: &str) -> Option<String> {
    for line in detail.lines() {
        for marker in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
            if let Some(path) = line.strip_prefix(marker) {
                return Some(path.trim().to_owned());
            }
        }
    }
    let first = detail.lines().next()?.trim();
    (first.starts_with('/') || first.starts_with('~') || first.contains('.'))
        .then(|| first.to_owned())
        .filter(|path| !path.contains(' '))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Provider;

    fn event(kind: Kind, label: &str, text: &str) -> Event {
        Event {
            at: Some(1_000),
            actor: None,
            kind,
            label: label.into(),
            text: text.into(),
        }
    }

    #[test]
    fn digest_lists_asks_commands_files_errors_and_the_last_turn() {
        let session = Session {
            provider: Provider::Claude,
            id: "abc".into(),
            path: "/t/abc.jsonl".into(),
            cwd: Some("/w".into()),
            title: None,
            last_prompt: None,
            modified: 0,
            project: String::new(),
            size: 0,
            profile: String::new(),
        };
        let meta = Meta {
            title: Some("Fix login".into()),
            ..Meta::default()
        };
        let events = [
            event(Kind::Prompt, "", "fix the login bug"),
            event(Kind::Tool, "Bash", "cargo test"),
            event(Kind::Error, "Bash", "1 failed\nmore"),
            event(Kind::Tool, "Edit", "/w/src/login.rs"),
            event(
                Kind::Tool,
                "apply_patch",
                "*** Begin Patch\n*** Update File: src/a.rs\n",
            ),
            event(Kind::Reply, "", "Fixed it."),
        ];
        let digest = render(&session, &meta, &events);
        for needle in [
            "# Fix login",
            "1. fix the login bug",
            "cargo test",
            "- `/w/src/login.rs`",
            "- `src/a.rs`",
            "- **Bash:** 1 failed",
            "**Last ask:** fix the login bug",
            "Fixed it.",
        ] {
            assert!(digest.contains(needle), "missing {needle:?} in\n{digest}");
        }
    }
}
