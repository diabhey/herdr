//! Finds transcripts on disk and summarises each one from its head and tail,
//! so a scan never reads a whole file. Summaries are cached by size.

use super::evidence::Evidence;
use super::parse::Parser;
use super::{Kind, Meta, Provider, Session, says_something};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Enough of the start for the cwd and the first prompt.
const HEAD_BYTES: u64 = 1024 * 1024;
/// How far back from the end to look for the latest prompt, nearest first.
/// Claude also rewrites its generated title inside the first window.
const PROMPT_WINDOWS: [u64; 3] = [256 * 1024, 2 * 1024 * 1024, 16 * 1024 * 1024];

pub struct Catalog {
    checks: Vec<String>,
    home: PathBuf,
    cache: HashMap<PathBuf, (u64, Session)>,
}

impl Catalog {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            cache: HashMap::new(),
            checks: Vec::new(),
        }
    }

    pub fn set_checks(&mut self, checks: Vec<String>) {
        if checks != self.checks {
            self.checks = checks;
            self.cache.clear();
        }
    }

    /// Every transcript written since `since`, newest first.
    pub fn scan(&mut self, since: i64) -> Vec<Session> {
        let mut found = Vec::new();
        for (provider, path, project, profile) in files(&self.home) {
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |elapsed| elapsed.as_secs() as i64);
            if modified < since {
                continue;
            }
            let len = metadata.len();
            let session = match self.cache.get(&path) {
                Some((cached_len, session)) if *cached_len == len => session.clone(),
                _ => {
                    let session = summarise(provider, &path, project, modified, &self.checks);
                    self.cache.insert(path.clone(), (len, session.clone()));
                    session
                }
            };
            found.push(Session {
                modified,
                size: len,
                profile,
                ..session
            });
        }
        found.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        found
    }
}

/// `(provider, transcript, project folder, Claude profile)` for every main transcript.
fn files(home: &Path) -> Vec<(Provider, PathBuf, String, String)> {
    let mut out = Vec::new();
    for (profile, root) in super::claude_roots(home) {
        for (project, dir) in subdirs(&root.join("projects")) {
            for file in jsonl_in(&dir) {
                out.push((Provider::Claude, file, project.clone(), profile.clone()));
            }
        }
    }
    // ~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl
    for (_, year) in subdirs(&home.join(".codex/sessions")) {
        for (_, month) in subdirs(&year) {
            for (_, day) in subdirs(&month) {
                for file in jsonl_in(&day) {
                    out.push((Provider::Codex, file, String::new(), String::new()));
                }
            }
        }
    }
    for (project, dir) in subdirs(&home.join(".cursor/projects")) {
        let transcripts = dir.join("agent-transcripts");
        for file in jsonl_in(&transcripts) {
            out.push((Provider::Cursor, file, project.clone(), String::new()));
        }
        for (id, chat) in subdirs(&transcripts) {
            let file = chat.join(format!("{id}.jsonl"));
            if file.is_file() {
                out.push((Provider::Cursor, file, project.clone(), String::new()));
            }
        }
    }
    out
}

fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect()
}

fn jsonl_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect()
}

fn summarise(
    provider: Provider,
    path: &Path,
    project: String,
    modified: i64,
    checks: &[String],
) -> Session {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    // Codex names files `rollout-<date>-<uuid>`; the uuid is the session id.
    let id = match provider {
        Provider::Codex if stem.len() > 36 => &stem[stem.len() - 36..],
        _ => stem,
    }
    .to_owned();
    let mut meta = Meta::default();
    let mut parser = Parser::new(provider, None);
    let mut first_prompt = None;
    for line in lines(path, 0, HEAD_BYTES) {
        let mut events = Vec::new();
        parser.line(&line, &mut meta, &mut events);
        if first_prompt.is_none() {
            first_prompt = events
                .into_iter()
                .find(|event| event.kind == Kind::Prompt)
                .map(|event| super::first_line(&event.text, 120));
        }
        if first_prompt.is_some() && meta.cwd.is_some() {
            break;
        }
    }
    let len = std::fs::metadata(path).map_or(0, |m| m.len());
    let mut tail_meta = Meta::default();
    let mut last_prompt = None;
    let mut last_reply = None;
    let mut evidence = Evidence::default();
    let mut at_work = None;
    // Long tool output can bury the last prompt, so look further back until
    // one turns up. The title only needs the first, nearest window.
    for (step, window) in PROMPT_WINDOWS.into_iter().enumerate() {
        // Whole replies: how a long one ends is past where a view cuts it.
        let mut parser = Parser::new(provider, None).whole_replies();
        let mut meta = Meta::default();
        // The widest window read is the one that reaches the last ask, so its
        // evidence is the one that counts.
        evidence = Evidence::default();
        last_reply = None;
        for line in lines(path, len.saturating_sub(window), window) {
            if provider == Provider::Codex {
                at_work = turn_open(&line).or(at_work);
            }
            let mut events = Vec::new();
            parser.line(&line, &mut meta, &mut events);
            for event in &events {
                evidence.observe_with(event, checks);
                // What it said last stands until you say something back.
                match event.kind {
                    Kind::Prompt => last_reply = None,
                    Kind::Reply if event.actor.is_none() => {
                        last_reply = Some(super::closing_lines(&event.text, 3, 400))
                            .filter(|reply| !reply.is_empty());
                    }
                    _ => {}
                }
            }
            if let Some(prompt) = events
                .iter()
                .rev()
                .find(|event| event.kind == Kind::Prompt && says_something(&event.text))
            {
                last_prompt = Some(super::first_line(&prompt.text, 120));
            }
        }
        if step == 0 {
            tail_meta = meta;
        }
        if last_prompt.is_some() || window >= len {
            break;
        }
    }
    if provider == Provider::Claude {
        meta.title = tail_meta.title.or(meta.title);
    }
    let cwd = meta.cwd.or_else(|| {
        (provider == Provider::Cursor && !project.is_empty()).then(|| cursor_folder(&project))
    });
    Session {
        provider,
        id,
        path: path.to_owned(),
        cwd,
        title: meta.title.or(first_prompt.clone()),
        last_prompt: last_prompt.or(first_prompt.filter(|p| says_something(p))),
        last_reply,
        modified,
        project,
        size: 0,
        profile: String::new(),
        at_work,
        evidence,
    }
}

/// Whether a line of a Codex transcript opens a turn or ends one.
fn turn_open(line: &str) -> Option<bool> {
    // Most lines are neither, and some are megabytes long.
    if !line.contains("\"task_") && !line.contains("\"turn_aborted\"") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value["type"] != "event_msg" {
        return None;
    }
    match value["payload"]["type"].as_str()? {
        "task_started" => Some(true),
        "task_complete" | "turn_aborted" => Some(false),
        _ => None,
    }
}

/// Cursor names a project folder by its path with `/` and `.` turned into
/// dashes, so `work-gradebook-v2` could be several paths. Walk the disk and
/// take the one that exists; fall back to every dash as a slash.
fn cursor_folder(project: &str) -> String {
    let parts: Vec<&str> = project.split('-').collect();
    fn walk(base: &Path, parts: &[&str]) -> Option<PathBuf> {
        if parts.is_empty() {
            return Some(base.to_owned());
        }
        // Longest component first, so `gradebook-v2` beats `gradebook/v2`.
        for take in (1..=parts.len()).rev() {
            let joined = parts[..take].join("-");
            for name in [joined.clone(), joined.replace('-', ".")] {
                let candidate = base.join(&name);
                if candidate.is_dir()
                    && let Some(found) = walk(&candidate, &parts[take..])
                {
                    return Some(found);
                }
            }
        }
        None
    }
    walk(Path::new("/"), &parts)
        .and_then(|path| path.to_str().map(str::to_owned))
        .unwrap_or_else(|| format!("/{}", project.replace('-', "/")))
}

/// How far back to read for what a session said.
const SAID_TAIL: u64 = 2 * 1024 * 1024;

/// Everything the session itself said, at full length, as far back as the
/// end of its transcript reaches: its report, when the session is a
/// reviewer. What it was asked in between is left out, so a report stays
/// whole when you answer a question or ask for something more. None when it
/// has said nothing.
pub fn said(provider: Provider, path: &Path) -> Option<String> {
    let len = std::fs::metadata(path).map_or(0, |meta| meta.len());
    let mut parser = Parser::new(provider, None).whole_replies();
    let mut meta = Meta::default();
    let mut said: Vec<String> = Vec::new();
    for line in lines(path, len.saturating_sub(SAID_TAIL), SAID_TAIL) {
        let mut events = Vec::new();
        parser.line(&line, &mut meta, &mut events);
        said.extend(
            events
                .into_iter()
                .filter(|event| event.kind == Kind::Reply && event.actor.is_none())
                .map(|event| event.text),
        );
    }
    (!said.is_empty()).then(|| said.join("\n\n"))
}

/// The whole lines inside `[start, start + max)`. A start mid-line skips to
/// the next line.
fn lines(path: &Path, start: u64, max: u64) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buffer = Vec::new();
    if file.take(max).read_to_end(&mut buffer).is_err() {
        return Vec::new();
    }
    let mut chunks: Vec<&[u8]> = buffer.split(|&b| b == b'\n').collect();
    // The last piece is partial unless the read ended on a newline.
    chunks.pop();
    if start > 0 && !chunks.is_empty() {
        chunks.remove(0);
    }
    chunks
        .into_iter()
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_turn_is_open_until_it_completes_or_is_stopped() {
        let event = |kind: &str| {
            turn_open(&format!(
                r#"{{"type":"event_msg","payload":{{"type":"{kind}"}}}}"#
            ))
        };
        assert_eq!(event("task_started"), Some(true));
        assert_eq!(event("task_complete"), Some(false));
        assert_eq!(event("turn_aborted"), Some(false));
        assert_eq!(event("token_count"), None);
        // A session that talks about the events doesn't make one.
        assert_eq!(
            turn_open(r#"{"type":"response_item","payload":{"type":"task_started"}}"#),
            None
        );
    }

    #[test]
    fn the_latest_prompt_skips_commands_and_one_word_replies() {
        let path = std::env::temp_dir().join(format!("argus-prompt-{}.jsonl", std::process::id()));
        let user = |text: &str| {
            format!("{{\"type\":\"user\",\"cwd\":\"/w\",\"message\":{{\"content\":{text:?}}}}}\n")
        };
        let text = [
            user("fix the login page"),
            user("now add a test for it"),
            user("/clear"),
            user("exit"),
        ]
        .concat();
        std::fs::write(&path, text).expect("write");
        let session = summarise(Provider::Claude, &path, String::new(), 0, &[]);
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            session.last_prompt.as_deref(),
            Some("now add a test for it")
        );
        assert!(says_something("how to test"));
        assert!(!says_something("yes"));
    }

    #[test]
    fn what_it_said_last_stands_until_you_say_something_back() {
        let path = std::env::temp_dir().join(format!("argus-reply-{}.jsonl", std::process::id()));
        let user = |text: &str| {
            format!("{{\"type\":\"user\",\"cwd\":\"/w\",\"message\":{{\"content\":{text:?}}}}}\n")
        };
        let assistant = |text: &str| {
            format!(
                "{{\"type\":\"assistant\",\"cwd\":\"/w\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":{text:?}}}]}}}}\n"
            )
        };
        let asked = [
            user("fix the returns flow"),
            assistant("Looking at the label code."),
            assistant("The labels come from one place.\n\nDo split shipments need their own return label?"),
        ]
        .concat();
        std::fs::write(&path, &asked).expect("write");
        let session = summarise(Provider::Claude, &path, String::new(), 0, &[]);
        assert_eq!(
            session.last_reply.as_deref(),
            Some(
                "The labels come from one place.\nDo split shipments need their own return label?"
            )
        );
        assert_eq!(
            crate::sessions::question(session.last_reply.as_deref().unwrap_or_default()),
            "Do split shipments need their own return label?"
        );
        // Answered: the question no longer stands.
        std::fs::write(&path, format!("{asked}{}", user("one each"))).expect("write");
        let session = summarise(Provider::Claude, &path, String::new(), 0, &[]);
        let _ = std::fs::remove_file(&path);
        assert_eq!(session.last_reply, None);
        assert_eq!(session.last_prompt.as_deref(), Some("one each"));
        // Only the end of a long reply is kept, and a reply with no question
        // is shown by its last line.
        let long = "one\n\ntwo\nthree\nfour";
        assert_eq!(
            crate::sessions::closing_lines(long, 3, 400),
            "two\nthree\nfour"
        );
        assert_eq!(
            crate::sessions::closing_lines("abcdefgh", 3, 4)
                .chars()
                .count(),
            4
        );
        assert_eq!(
            crate::sessions::question("Done.\nAll tests pass."),
            "All tests pass."
        );
        assert_eq!(crate::sessions::question(""), "");
    }

    #[test]
    fn what_a_session_said_is_read_whole_and_across_what_it_was_asked() {
        let path = std::env::temp_dir().join(format!("argus-said-{}.jsonl", std::process::id()));
        let user = |text: &str| {
            format!("{{\"type\":\"user\",\"cwd\":\"/w\",\"message\":{{\"content\":{text:?}}}}}\n")
        };
        let assistant = |text: &str| {
            format!(
                "{{\"type\":\"assistant\",\"cwd\":\"/w\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":{text:?}}}]}}}}\n"
            )
        };
        // Asked, and nothing said yet.
        std::fs::write(&path, user("review the sign-in flow")).expect("write");
        assert_eq!(said(Provider::Claude, &path), None);
        // Two replies in the same turn come back in order.
        let turn = [
            user("review the sign-in flow"),
            assistant("I read the routes first."),
            assistant("The link stays valid. auth/magic.ts:58\nWhich mail service sends it?"),
        ]
        .concat();
        std::fs::write(&path, &turn).expect("write");
        assert_eq!(
            said(Provider::Claude, &path).as_deref(),
            Some(
                "I read the routes first.\n\nThe link stays valid. auth/magic.ts:58\nWhich mail service sends it?"
            )
        );
        // Answered, it goes on: what it said before the answer is still
        // part of its report, and the answer itself is not.
        let report = format!(
            "{}\nFindings: 1 Important, 0 Nit, 0 Pre-existing.",
            "The token is logged in clear. auth/magic.ts:71\n".repeat(200)
        );
        assert!(report.len() > 8_000, "longer than a view keeps");
        std::fs::write(
            &path,
            format!("{turn}{}{}", user("the in-house one"), assistant(&report)),
        )
        .expect("write");
        let all = said(Provider::Claude, &path).expect("it said something");
        assert!(all.starts_with("I read the routes first.\n\n"), "{all}");
        assert!(!all.contains("the in-house one"));
        // The long reply is whole: its last line is where the findings are.
        assert!(
            all.ends_with("Findings: 1 Important, 0 Nit, 0 Pre-existing."),
            "{}",
            &all[all.len() - 80..]
        );
        assert_eq!(all.matches("The token is logged in clear.").count(), 200);
        // The list reads how a long reply ends from its real end too.
        let session = summarise(Provider::Claude, &path, String::new(), 0, &[]);
        assert_eq!(
            crate::sessions::question(session.last_reply.as_deref().unwrap_or_default()),
            "Findings: 1 Important, 0 Nit, 0 Pre-existing."
        );
        let _ = std::fs::remove_file(&path);
        assert_eq!(said(Provider::Claude, &path), None);
    }

    #[test]
    fn scan_finds_all_three_providers_with_titles_and_folders() {
        let home = std::env::temp_dir().join(format!("argus-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let write = |rel: &str, body: &str| {
            let path = home.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, body).expect("write");
        };
        write(
            ".claude/projects/-w/aaaaaaaa-1111.jsonl",
            "{\"type\":\"user\",\"cwd\":\"/w\",\"message\":{\"content\":\"first ask\"}}\n{\"type\":\"ai-title\",\"aiTitle\":\"Named\"}\n",
        );
        write(
            ".codex/sessions/2026/12/01/rollout-2026-12-01T13-34-53-01a23199-d0cf-79b1-9087-71f2c7fb5776.jsonl",
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/w\"}}\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"codex ask\"}]}}\n",
        );
        write(
            ".cursor/projects/Users-me-app/agent-transcripts/cid/cid.jsonl",
            "{\"role\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"<user_query>cursor ask</user_query>\"}]}}\n",
        );
        let mut catalog = Catalog::new(home.clone());
        let mut found: Vec<_> = catalog
            .scan(0)
            .into_iter()
            .map(|s| (s.provider, s.id, s.cwd, s.title))
            .collect();
        found.sort_by_key(|(provider, ..)| *provider);
        assert_eq!(
            found,
            [
                (
                    Provider::Claude,
                    "aaaaaaaa-1111".into(),
                    Some("/w".into()),
                    Some("Named".into())
                ),
                (
                    Provider::Codex,
                    "01a23199-d0cf-79b1-9087-71f2c7fb5776".into(),
                    Some("/w".into()),
                    Some("codex ask".into())
                ),
                (
                    Provider::Cursor,
                    "cid".into(),
                    Some("/Users/me/app".into()), // not on disk: dashes become slashes
                    Some("cursor ask".into())
                ),
            ]
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn claude_profiles_beside_the_default_one_are_scanned_and_named() {
        let home = std::env::temp_dir().join(format!("argus-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let write = |rel: &str| {
            let path = home.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(
                path,
                "{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n",
            )
            .expect("write");
        };
        write(".claude/projects/-w/home-1.jsonl");
        write(".claude-work/projects/-w/work-1.jsonl");
        // A backup folder without its own `projects/` is not a profile.
        write(".claude-backup/20260216/projects/-w/old-1.jsonl");
        let mut found: Vec<_> = Catalog::new(home.clone())
            .scan(0)
            .into_iter()
            .map(|s| (s.id.clone(), s.agent()))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("home-1".to_owned(), "claude".to_owned()),
                ("work-1".to_owned(), "claude work".to_owned()),
            ]
        );
        let _ = std::fs::remove_dir_all(home);
    }
}

#[cfg(test)]
mod real {
    use super::*;
    use crate::sessions::parse::Reader;

    #[test]
    #[ignore = "reads this machine's transcripts"]
    fn print_real_sessions() {
        let home = dirs::home_dir().expect("home");
        let started = std::time::Instant::now();
        let mut catalog = Catalog::new(home);
        let sessions = catalog.scan(0);
        println!(
            "scan: {} sessions in {:?}",
            sessions.len(),
            started.elapsed()
        );
        let again = std::time::Instant::now();
        catalog.scan(0);
        println!("rescan: {:?}", again.elapsed());
        for provider in [Provider::Claude, Provider::Codex, Provider::Cursor] {
            let Some(session) = sessions.iter().find(|s| s.provider == provider) else {
                continue;
            };
            println!(
                "\n{} {} {:?} {:?}",
                provider.label(),
                session.short_id(),
                session.cwd,
                session.title
            );
            let started = std::time::Instant::now();
            let mut reader = Reader::new(session.clone());
            let events = reader.poll().expect("poll");
            println!(
                "  {} events in {:?}, meta {:?}",
                events.len(),
                started.elapsed(),
                reader.meta
            );
            for event in events.iter().take(8) {
                println!(
                    "  {:?} {:?} {} {}",
                    event.kind,
                    event.actor,
                    event.label,
                    crate::sessions::first_line(&event.text, 90)
                );
            }
        }
    }
}
