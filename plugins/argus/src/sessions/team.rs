//! The agents a session has started. A session is free to spin up as many as
//! it wants; each one writes its own transcript beside the session's, and
//! Claude Code adds a small file saying what the agent is for.
//!
//! | Harness | Where | What says it finished |
//! | --- | --- | --- |
//! | Claude Code | `<session>/subagents/agent-<id>.jsonl` and `.meta.json` | `finished` in the meta file |
//! | Cursor | `<id>/subagents/*.jsonl` | Nothing: it has gone quiet |
//!
//! Codex keeps its agents inside the session's own file, so it has no team here.

use super::{Provider, Session};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// An agent with no word on whether it finished counts as done once its
/// transcript has been quiet this long.
const QUIET_IS_DONE: i64 = 10 * 60;
/// Cursor says nothing at all, so its agents are done sooner.
const CURSOR_QUIET_IS_DONE: i64 = 90;
/// An agent that wrote this recently is talking right now.
pub const TALKING: i64 = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    /// The transcript's file stem: stable for the agent's life.
    pub id: String,
    /// What kind of agent: `Explore`, `general-purpose`, `subagent`.
    pub kind: String,
    /// What the session started it for.
    pub about: String,
    pub model: Option<String>,
    /// When it was started and when it last wrote, seconds since the epoch.
    pub started: i64,
    pub last: i64,
    pub done: bool,
    /// One for an agent the session started; two for an agent's own agent.
    pub depth: u32,
}

impl Member {
    /// Wrote within the last few seconds.
    pub fn talking(&self, now: i64) -> bool {
        !self.done && now - self.last <= TALKING
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    /// Oldest first.
    pub members: Vec<Member>,
}

impl Team {
    pub fn at_work(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|member| !member.done)
    }

    pub fn working(&self) -> usize {
        self.at_work().count()
    }

    pub fn finished(&self) -> usize {
        self.members.len() - self.working()
    }
}

#[derive(Clone, Debug, Default)]
struct Meta {
    kind: Option<String>,
    about: String,
    model: Option<String>,
    finished: bool,
    depth: u32,
}

/// Remembers each meta file by its modification time, so a scan only stats.
#[derive(Default)]
pub struct Scanner {
    metas: HashMap<PathBuf, (i64, Meta)>,
}

fn seconds(time: std::io::Result<SystemTime>) -> Option<i64> {
    time.ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs() as i64)
}

fn subagents_dir(session: &Session) -> Option<PathBuf> {
    match session.provider {
        Provider::Claude => Some(session.path.with_extension("").join("subagents")),
        Provider::Cursor => session.path.parent().map(|dir| dir.join("subagents")),
        Provider::Codex => None,
    }
}

/// Transcripts in `dir` and one level below it, where Claude Code groups the
/// agents of a workflow.
fn transcripts(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            files.push(path);
        } else if kind.is_dir()
            && let Ok(inner) = std::fs::read_dir(&path)
        {
            files.extend(
                inner
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl")),
            );
        }
    }
    files
}

impl Scanner {
    fn meta(&mut self, path: &Path) -> Meta {
        let Ok(metadata) = std::fs::metadata(path) else {
            self.metas.remove(path);
            return Meta::default();
        };
        let modified = seconds(metadata.modified()).unwrap_or(0);
        if let Some((seen, meta)) = self.metas.get(path)
            && *seen == modified
        {
            return meta.clone();
        }
        let value: Value = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        let meta = Meta {
            kind: text("agentType"),
            about: text("description").unwrap_or_default(),
            model: text("model"),
            finished: value["finished"].as_bool() == Some(true),
            depth: value["spawnDepth"].as_u64().unwrap_or(1) as u32,
        };
        self.metas.insert(path.to_owned(), (modified, meta.clone()));
        meta
    }

    /// The agents `session` has started, oldest first.
    pub fn scan(&mut self, session: &Session, now: i64) -> Team {
        let Some(dir) = subagents_dir(session) else {
            return Team::default();
        };
        let mut members = Vec::new();
        for path in transcripts(&dir) {
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let last = seconds(metadata.modified()).unwrap_or(0);
            let started = seconds(metadata.created()).unwrap_or(last).min(last);
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("agent");
            let meta = match session.provider {
                Provider::Claude => self.meta(&path.with_extension("meta.json")),
                _ => Meta::default(),
            };
            let quiet = match session.provider {
                Provider::Cursor => CURSOR_QUIET_IS_DONE,
                _ => QUIET_IS_DONE,
            };
            members.push(Member {
                id: stem.to_owned(),
                kind: meta.kind.unwrap_or_else(|| "subagent".into()),
                about: meta.about,
                model: meta.model.map(|model| short_model(&model)),
                started,
                last,
                done: meta.finished || now - last > quiet,
                depth: meta.depth.max(1),
            });
        }
        members.sort_by(|a, b| a.started.cmp(&b.started).then_with(|| a.id.cmp(&b.id)));
        Team { members }
    }

    /// Forget meta files of sessions that are no longer watched.
    pub fn keep(&mut self, sessions: &[Session]) {
        let dirs: Vec<PathBuf> = sessions.iter().filter_map(subagents_dir).collect();
        self.metas
            .retain(|path, _| dirs.iter().any(|dir| path.starts_with(dir)));
    }
}

/// `claude-haiku-5-5` as `haiku`, `claude-fable-5-2` as `fable`; other names as they are.
pub fn short_model(model: &str) -> String {
    let name = model.strip_prefix("claude-").unwrap_or(model);
    match name.split('-').next() {
        Some(family @ ("haiku" | "sonnet" | "opus" | "fable" | "mythos")) => family.to_owned(),
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(provider: Provider, path: PathBuf) -> Session {
        Session {
            provider,
            id: "s".into(),
            path,
            cwd: None,
            title: None,
            last_prompt: None,
            last_reply: None,
            modified: 0,
            project: String::new(),
            size: 0,
            profile: String::new(),
            at_work: None,
            evidence: Default::default(),
        }
    }

    fn age(path: &Path, seconds_ago: u64) {
        let time = SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(time))
            .expect("set time");
    }

    fn now() -> i64 {
        seconds(Ok(SystemTime::now())).expect("now")
    }

    #[test]
    fn claude_agents_carry_their_purpose_and_say_when_they_finish() {
        let root = std::env::temp_dir().join(format!("argus-team-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("abc/subagents");
        std::fs::create_dir_all(dir.join("workflows")).expect("mkdir");
        std::fs::write(root.join("abc.jsonl"), "").expect("write");
        let write = |name: &str, meta: Option<&str>| {
            std::fs::write(dir.join(format!("{name}.jsonl")), "{}\n").expect("write");
            if let Some(meta) = meta {
                std::fs::write(dir.join(format!("{name}.meta.json")), meta).expect("write");
            }
        };
        write(
            "agent-a1",
            Some(
                r#"{"agentType":"Explore","description":"Index the blog","model":"claude-haiku-5-5","spawnDepth":1,"finished":true}"#,
            ),
        );
        write(
            "agent-b2",
            Some(
                r#"{"agentType":"general-purpose","description":"Read the posts","model":"claude-fable-5-2","spawnDepth":2}"#,
            ),
        );
        write("agent-c3", None);
        age(&dir.join("agent-c3.jsonl"), 3600);
        std::fs::write(dir.join("workflows/agent-d4.jsonl"), "{}\n").expect("write");

        let session = session(Provider::Claude, root.join("abc.jsonl"));
        let mut scanner = Scanner::default();
        let team = scanner.scan(&session, now());
        let by_id = |id: &str| {
            team.members
                .iter()
                .find(|member| member.id == id)
                .expect("member")
        };
        assert_eq!(team.members.len(), 4);
        let explore = by_id("agent-a1");
        assert_eq!(
            (explore.kind.as_str(), explore.about.as_str(), explore.done),
            ("Explore", "Index the blog", true)
        );
        assert_eq!(explore.model.as_deref(), Some("haiku"));
        let reader = by_id("agent-b2");
        assert!(!reader.done && reader.talking(now()));
        assert_eq!(reader.depth, 2);
        // No meta file and an hour of silence: it is done.
        assert!(by_id("agent-c3").done);
        assert_eq!(by_id("agent-d4").kind, "subagent");
        assert_eq!((team.working(), team.finished()), (2, 2));

        // The meta file is read again once it changes.
        std::fs::write(
            dir.join("agent-b2.meta.json"),
            r#"{"agentType":"general-purpose","finished":true}"#,
        )
        .expect("write");
        age(&dir.join("agent-b2.meta.json"), 100);
        assert!(
            scanner
                .scan(&session, now())
                .members
                .iter()
                .any(|member| member.id == "agent-b2" && member.done)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cursor_agents_are_done_once_quiet_and_codex_has_no_team() {
        let root = std::env::temp_dir().join(format!("argus-team-cursor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("chat/subagents");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(root.join("chat/chat.jsonl"), "").expect("write");
        std::fs::write(dir.join("one.jsonl"), "{}\n").expect("write");
        std::fs::write(dir.join("two.jsonl"), "{}\n").expect("write");
        age(&dir.join("two.jsonl"), 600);
        let mut scanner = Scanner::default();
        let team = scanner.scan(
            &session(Provider::Cursor, root.join("chat/chat.jsonl")),
            now(),
        );
        assert_eq!((team.working(), team.finished()), (1, 1));
        let codex = scanner.scan(&session(Provider::Codex, root.join("x.jsonl")), now());
        assert!(codex.members.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn model_names_shorten_to_their_family() {
        assert_eq!(short_model("claude-haiku-5-5"), "haiku");
        assert_eq!(short_model("claude-fable-5-2"), "fable");
        assert_eq!(short_model("gpt-5.5-codex"), "gpt-5.5-codex");
    }
}
