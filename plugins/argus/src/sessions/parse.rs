//! One JSONL line in, zero or more events out, per provider. `Reader` follows a
//! transcript and its subagent files, reading only what was appended.

use super::{Event, Kind, Meta, Provider, Session, parse_cursor_stamp, parse_rfc3339};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Start a huge transcript this far from its end. Codex rollouts reach
/// hundreds of megabytes; the recent part is what a live view needs.
pub const TAIL_BYTES: u64 = 16 * 1024 * 1024;
/// Longest text kept per event. Tool output can be megabytes.
const KEEP_CHARS: usize = 4000;

pub struct Parser {
    provider: Provider,
    actor: Option<String>,
    /// Tool call id to the tool's name and the call's first line, so results
    /// can say what they answer.
    tools: HashMap<String, (String, String)>,
    /// Cursor only stamps prompts; later events inherit the last stamp.
    last_at: Option<i64>,
    /// A title the user set wins over the generated ones that follow it.
    custom_title: bool,
    /// Keep what the session said whole. Everything else is still cut.
    whole_replies: bool,
}

impl Parser {
    pub fn new(provider: Provider, actor: Option<String>) -> Self {
        Self {
            provider,
            actor,
            tools: HashMap::new(),
            last_at: None,
            custom_title: false,
            whole_replies: false,
        }
    }

    /// Keep replies at their full length. A view shows the start of a long
    /// text; whoever needs how a reply ends, or all of it, asks for this.
    pub fn whole_replies(mut self) -> Self {
        self.whole_replies = true;
        self
    }

    pub fn line(&mut self, line: &str, meta: &mut Meta, out: &mut Vec<Event>) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match self.provider {
            Provider::Claude => self.claude(&value, meta, out),
            Provider::Codex => self.codex(&value, meta, out),
            Provider::Cursor => self.cursor(&value, out),
        }
    }

    fn push(&self, out: &mut Vec<Event>, at: Option<i64>, kind: Kind, label: &str, text: String) {
        let text = if self.whole_replies && kind == Kind::Reply {
            text.trim().to_owned()
        } else {
            keep(text.trim())
        };
        if text.is_empty() && kind != Kind::Tool {
            return;
        }
        out.push(Event {
            at,
            actor: self.actor.clone(),
            kind,
            label: label.to_owned(),
            text,
            call: String::new(),
        });
    }

    /// Remember a tool call, so its result can name it.
    fn remember(&mut self, id: Option<&str>, name: &str, detail: &str) {
        if let Some(id) = id {
            self.tools.insert(
                id.to_owned(),
                (name.to_owned(), super::first_line(detail, 200)),
            );
        }
    }

    /// A tool's result or error, carrying the call it answers.
    fn push_answer(
        &self,
        out: &mut Vec<Event>,
        at: Option<i64>,
        kind: Kind,
        id: Option<&str>,
        text: String,
    ) {
        let (name, call) = id
            .and_then(|id| self.tools.get(id))
            .cloned()
            .unwrap_or_default();
        let before = out.len();
        self.push(out, at, kind, &name, text);
        if let Some(event) = out.get_mut(before) {
            event.call = call;
        }
    }

    fn claude(&mut self, value: &Value, meta: &mut Meta, out: &mut Vec<Event>) {
        let at = value["timestamp"].as_str().and_then(parse_rfc3339);
        if meta.cwd.is_none() {
            meta.cwd = value["cwd"].as_str().map(str::to_owned);
        }
        match value["type"].as_str().unwrap_or_default() {
            "custom-title" => {
                if let Some(title) = value["customTitle"].as_str() {
                    meta.title = Some(title.to_owned());
                    self.custom_title = true;
                }
            }
            "ai-title" if !self.custom_title => {
                if let Some(title) = value["aiTitle"].as_str() {
                    meta.title = Some(title.to_owned());
                }
            }
            "system" if value["subtype"] == "compact_boundary" => {
                self.push(out, at, Kind::Note, "", "Context compacted".into())
            }
            "user" if value["isMeta"].as_bool() != Some(true) => {
                if value["isCompactSummary"].as_bool() == Some(true) {
                    return self.push(
                        out,
                        at,
                        Kind::Note,
                        "",
                        "Summary of the earlier conversation".into(),
                    );
                }
                match &value["message"]["content"] {
                    Value::String(text) => self.claude_prompt(text, at, out),
                    Value::Array(blocks) => {
                        for block in blocks {
                            match block["type"].as_str() {
                                Some("text") => self.claude_prompt(
                                    block["text"].as_str().unwrap_or_default(),
                                    at,
                                    out,
                                ),
                                Some("tool_result") => {
                                    let kind = if block["is_error"].as_bool() == Some(true) {
                                        Kind::Error
                                    } else {
                                        Kind::Result
                                    };
                                    self.push_answer(
                                        out,
                                        at,
                                        kind,
                                        block["tool_use_id"].as_str(),
                                        flatten(&block["content"]),
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            "assistant" => {
                if let Some(model) = value["message"]["model"].as_str()
                    && !model.starts_with('<')
                {
                    meta.model = Some(model.to_owned());
                }
                let Some(blocks) = value["message"]["content"].as_array() else {
                    return;
                };
                for block in blocks {
                    match block["type"].as_str() {
                        Some("thinking") => self.push(
                            out,
                            at,
                            Kind::Thinking,
                            "",
                            block["thinking"].as_str().unwrap_or_default().to_owned(),
                        ),
                        Some("text") => self.push(
                            out,
                            at,
                            Kind::Reply,
                            "",
                            block["text"].as_str().unwrap_or_default().to_owned(),
                        ),
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or("tool").to_owned();
                            let detail = tool_detail(&block["input"]);
                            self.remember(block["id"].as_str(), &name, &detail);
                            self.push(out, at, Kind::Tool, &name, detail);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Claude wraps slash commands and shell escapes in tags; everything else
    /// that starts with a tag is context the harness injected.
    fn claude_prompt(&self, text: &str, at: Option<i64>, out: &mut Vec<Event>) {
        let text = text.trim();
        if let Some(command) = between(text, "<command-name>", "</command-name>") {
            let args = between(text, "<command-args>", "</command-args>").unwrap_or_default();
            return self.push(out, at, Kind::Prompt, "", format!("{command} {args}"));
        }
        if let Some(command) = between(text, "<bash-input>", "</bash-input>") {
            return self.push(out, at, Kind::Prompt, "", format!("! {command}"));
        }
        if text.starts_with("[Request interrupted") {
            return self.push(out, at, Kind::Note, "", "Interrupted by the user".into());
        }
        if text.starts_with('<') || text.starts_with("Caveat:") {
            return;
        }
        self.push(out, at, Kind::Prompt, "", text.to_owned());
    }

    fn codex(&mut self, value: &Value, meta: &mut Meta, out: &mut Vec<Event>) {
        let at = value["timestamp"].as_str().and_then(parse_rfc3339);
        let payload = &value["payload"];
        match value["type"].as_str().unwrap_or_default() {
            "session_meta" => {
                if let Some(cwd) = payload["cwd"].as_str() {
                    meta.cwd = Some(cwd.to_owned());
                }
            }
            "turn_context" => {
                if let Some(model) = payload["model"].as_str() {
                    meta.model = Some(model.to_owned());
                }
            }
            "compacted" => self.push(out, at, Kind::Note, "", "Context compacted".into()),
            "response_item" => self.codex_item(payload, at, out),
            _ => {}
        }
    }

    fn codex_item(&mut self, item: &Value, at: Option<i64>, out: &mut Vec<Event>) {
        match item["type"].as_str().unwrap_or_default() {
            "message" => {
                let kind = match item["role"].as_str() {
                    Some("user") => Kind::Prompt,
                    Some("assistant") => Kind::Reply,
                    _ => return,
                };
                for block in item["content"].as_array().into_iter().flatten() {
                    let text = block["text"].as_str().unwrap_or_default().trim();
                    // Prompts carry injected context; replies carry keep-alive tags.
                    if (kind == Kind::Prompt && injected(text)) || text.starts_with("<heartbeat") {
                        continue;
                    }
                    self.push(out, at, kind, "", text.to_owned());
                }
            }
            "reasoning" => {
                let text: Vec<&str> = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                self.push(out, at, Kind::Thinking, "", text.join("\n\n"));
            }
            "function_call" | "custom_tool_call" | "local_shell_call" => {
                let name = match (item["namespace"].as_str(), item["name"].as_str()) {
                    (Some(namespace), Some(name)) => format!("{namespace}.{name}"),
                    (None, Some(name)) => name.to_owned(),
                    _ => "shell".to_owned(),
                };
                let detail = match &item["arguments"] {
                    Value::String(raw) => serde_json::from_str::<Value>(raw)
                        .map(|args| tool_detail(&args))
                        .unwrap_or_else(|_| raw.clone()),
                    Value::Null => match &item["input"] {
                        Value::String(input) => {
                            exec_command(input).unwrap_or_else(|| input.clone())
                        }
                        other => tool_detail(&item["action"]).or_if_empty(other.to_string()),
                    },
                    other => tool_detail(other),
                };
                self.remember(item["call_id"].as_str(), &name, &detail);
                self.push(out, at, Kind::Tool, &name, detail);
            }
            "function_call_output" | "custom_tool_call_output" | "local_shell_call_output" => {
                let text = codex_output(&item["output"]);
                let failed = text.contains("Process exited with code ")
                    && !text.contains("Process exited with code 0");
                let kind = if failed { Kind::Error } else { Kind::Result };
                self.push_answer(out, at, kind, item["call_id"].as_str(), text);
            }
            "agent_message" => {
                // A subagent reporting back to its parent.
                let author = item["author"].as_str().unwrap_or("subagent");
                let author = author.rsplit('/').next().unwrap_or(author).to_owned();
                let text = flatten(&item["content"]);
                let text = text
                    .split_once("Payload:\n")
                    .map_or(text.as_str(), |(_, payload)| payload)
                    .to_owned();
                out.push(Event {
                    at,
                    actor: Some(author),
                    kind: Kind::Reply,
                    label: String::new(),
                    text: keep(text.trim()),
                    call: String::new(),
                });
            }
            _ => {}
        }
    }

    fn cursor(&mut self, value: &Value, out: &mut Vec<Event>) {
        let blocks = value["message"]["content"].as_array();
        match value["role"].as_str() {
            Some("user") => {
                for block in blocks.into_iter().flatten() {
                    let text = block["text"].as_str().unwrap_or_default();
                    if let Some(stamp) = between(text, "<timestamp>", "</timestamp>") {
                        self.last_at = parse_cursor_stamp(stamp.trim()).or(self.last_at);
                    }
                    let query = between(text, "<user_query>", "</user_query>")
                        .map(str::to_owned)
                        .unwrap_or_else(|| text.to_owned());
                    if !injected(query.trim()) {
                        self.push(out, self.last_at, Kind::Prompt, "", query);
                    }
                }
            }
            Some("assistant") => {
                for block in blocks.into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => self.push(
                            out,
                            self.last_at,
                            Kind::Reply,
                            "",
                            block["text"].as_str().unwrap_or_default().to_owned(),
                        ),
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or("tool");
                            let input = &block["input"];
                            // Cursor routes some tools through a dispatcher.
                            let (name, input) = match input["toolName"].as_str() {
                                Some(inner) if name.ends_with("DynamicTool") => {
                                    (inner, input.get("arguments").unwrap_or(input))
                                }
                                _ => (name, input),
                            };
                            if name == "GetDynamicTools" {
                                continue;
                            }
                            self.push(out, self.last_at, Kind::Tool, name, tool_detail(input));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

trait OrIfEmpty {
    fn or_if_empty(self, other: String) -> String;
}

impl OrIfEmpty for String {
    fn or_if_empty(self, other: String) -> String {
        if self.is_empty() { other } else { self }
    }
}

/// Codex's `exec` tool takes a script; `cmd:"…"` inside it is the shell command.
fn exec_command(script: &str) -> Option<String> {
    let start = script.find("cmd:\"")? + 5;
    let mut out = String::new();
    let mut chars = script[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Context a harness puts in the user turn: environment blocks, AGENTS.md.
fn injected(text: &str) -> bool {
    text.is_empty() || text.starts_with('<') || text.starts_with("# AGENTS.md")
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(text[start..end].trim())
}

/// The fields that say what a tool call does, in order of usefulness.
pub fn tool_detail(input: &Value) -> String {
    const KEYS: [&str; 14] = [
        "command",
        "cmd",
        "file_path",
        "path",
        "target_file",
        "pattern",
        "glob_pattern",
        "url",
        "query",
        "skill",
        "description",
        "prompt",
        "target_directory",
        "code",
    ];
    for key in KEYS {
        match &input[key] {
            Value::String(text) if !text.is_empty() => return text.clone(),
            Value::Array(parts) if !parts.is_empty() => {
                let words: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                // `["bash", "-lc", "cargo test"]`: the script is what matters.
                return match words.as_slice() {
                    [shell, "-lc" | "-c", script] if shell.ends_with("sh") => (*script).to_owned(),
                    _ => words.join(" "),
                };
            }
            _ => {}
        }
    }
    match input {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        other => other.to_string(),
    }
}

/// Text from a string, or the text blocks of an array.
fn flatten(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str().or_else(|| block.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Codex outputs are plain text, a JSON string of content blocks, or an
/// object with an `output` field.
fn codex_output(value: &Value) -> String {
    match value {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(blocks)) => flatten(&Value::Array(blocks)),
            Ok(Value::Object(map)) => map
                .get("output")
                .and_then(Value::as_str)
                .map_or_else(|| text.clone(), str::to_owned),
            _ => text.clone(),
        },
        other => flatten(other),
    }
}

fn keep(text: &str) -> String {
    if text.len() <= KEEP_CHARS {
        return text.to_owned();
    }
    let mut end = KEEP_CHARS;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Follows one file from a byte offset, keeping a partial last line for later.
struct Tail {
    path: PathBuf,
    offset: u64,
    parser: Parser,
}

impl Tail {
    fn new(path: PathBuf, provider: Provider, actor: Option<String>) -> Self {
        Self {
            path,
            offset: 0,
            parser: Parser::new(provider, actor),
        }
    }

    /// Parse whatever was appended since the last call.
    fn poll(&mut self, meta: &mut Meta, out: &mut Vec<Event>) -> std::io::Result<()> {
        let mut file = File::open(&self.path)?;
        let len = file.metadata()?.len();
        if len < self.offset {
            // Rewritten from scratch: start over.
            self.offset = 0;
        }
        if self.offset == 0 && len > TAIL_BYTES {
            self.offset = len - TAIL_BYTES;
            meta.truncated = true;
            // Skip to the first whole line.
            file.seek(SeekFrom::Start(self.offset))?;
            let mut probe = Vec::new();
            (&mut file).take(1 << 20).read_to_end(&mut probe)?;
            let skip = probe.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
            self.offset += skip as u64;
        }
        if len == self.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buffer = Vec::with_capacity((len - self.offset) as usize);
        file.take(len - self.offset).read_to_end(&mut buffer)?;
        let Some(last_newline) = buffer.iter().rposition(|&b| b == b'\n') else {
            return Ok(());
        };
        for line in buffer[..last_newline].split(|&b| b == b'\n') {
            if let Ok(line) = std::str::from_utf8(line)
                && !line.trim().is_empty()
            {
                self.parser.line(line, meta, out);
            }
        }
        self.offset += last_newline as u64 + 1;
        Ok(())
    }
}

/// A transcript and its subagents, followed as they grow.
pub struct Reader {
    pub session: Session,
    main: Tail,
    subagents: BTreeMap<PathBuf, Tail>,
    pub meta: Meta,
}

impl Reader {
    pub fn new(session: Session) -> Self {
        let main = Tail::new(session.path.clone(), session.provider, None);
        Self {
            session,
            main,
            subagents: BTreeMap::new(),
            meta: Meta::default(),
        }
    }

    /// New events since the last poll, oldest first.
    pub fn poll(&mut self) -> std::io::Result<Vec<Event>> {
        let mut out = Vec::new();
        self.main.poll(&mut self.meta, &mut out)?;
        let provider = self.session.provider;
        for path in subagent_files(&self.session) {
            self.subagents.entry(path.clone()).or_insert_with(|| {
                Tail::new(path.clone(), provider, Some(subagent_name(provider, &path)))
            });
        }
        // Subagents never set the session's title or model.
        let mut scratch = Meta::default();
        for tail in self.subagents.values_mut() {
            // A subagent file that vanished just stops growing.
            let _ = tail.poll(&mut scratch, &mut out);
        }
        out.sort_by_key(|event| event.at.unwrap_or(i64::MAX));
        Ok(out)
    }
}

/// Claude: `<session>/subagents/agent-*.jsonl`. Cursor: `<id>/subagents/*.jsonl`.
fn subagent_files(session: &Session) -> Vec<PathBuf> {
    let dir = match session.provider {
        Provider::Claude => session.path.with_extension("").join("subagents"),
        Provider::Cursor => match session.path.parent() {
            Some(parent) => parent.join("subagents"),
            None => return Vec::new(),
        },
        Provider::Codex => return Vec::new(),
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    files
}

/// Claude writes `agent-<id>.meta.json` beside each subagent transcript.
fn subagent_name(provider: Provider, path: &Path) -> String {
    if provider == Provider::Claude {
        let meta = path.with_extension("meta.json");
        if let Some(kind) = std::fs::read_to_string(meta)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value["agentType"].as_str().map(str::to_owned))
        {
            return kind;
        }
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("agent");
    let stem = stem.trim_start_matches("agent-");
    format!("subagent {}", stem.get(..6).unwrap_or(stem))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn events(provider: Provider, lines: &[&str]) -> (Vec<Event>, Meta) {
        let mut parser = Parser::new(provider, None);
        let mut meta = Meta::default();
        let mut out = Vec::new();
        for line in lines {
            parser.line(line, &mut meta, &mut out);
        }
        (out, meta)
    }

    fn summary(events: &[Event]) -> Vec<(Kind, String, String)> {
        events
            .iter()
            .map(|e| (e.kind, e.label.clone(), e.text.clone()))
            .collect()
    }

    #[test]
    fn claude_lines_become_prompts_thinking_tools_and_results() {
        let (out, meta) = events(
            Provider::Claude,
            &[
                r#"{"type":"user","cwd":"/w","timestamp":"2026-12-08T09:00:00Z","message":{"content":"fix the bug"}}"#,
                r#"{"type":"user","isMeta":true,"message":{"content":"Caveat: hidden"}}"#,
                r#"{"type":"user","message":{"content":"<command-name>/review</command-name><command-args>42</command-args>"}}"#,
                r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"look first"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test","description":"run"}},{"type":"text","text":"Done."}]}}"#,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"1 failed"}]}}"#,
                r#"{"type":"ai-title","aiTitle":"Fix the bug"}"#,
            ],
        );
        assert_eq!(
            summary(&out),
            [
                (Kind::Prompt, "".into(), "fix the bug".into()),
                (Kind::Prompt, "".into(), "/review 42".into()),
                (Kind::Thinking, "".into(), "look first".into()),
                (Kind::Tool, "Bash".into(), "cargo test".into()),
                (Kind::Reply, "".into(), "Done.".into()),
                (Kind::Error, "Bash".into(), "1 failed".into()),
            ]
        );
        assert_eq!(out[0].at, parse_rfc3339("2026-12-08T09:00:00Z"));
        assert_eq!(meta.title.as_deref(), Some("Fix the bug"));
        assert_eq!(meta.cwd.as_deref(), Some("/w"));
        assert_eq!(meta.model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn codex_lines_skip_injected_context_and_pair_outputs_with_calls() {
        let (out, meta) = events(
            Provider::Codex,
            &[
                r#"{"type":"session_meta","payload":{"id":"x","cwd":"/w"}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"},{"type":"input_text","text":"add tests"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"plan it"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{\"command\":[\"bash\",\"-lc\",\"cargo test\"]}"}}"#,
                r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"Process exited with code 101\nfailed"}}"#,
                r#"{"type":"response_item","payload":{"type":"agent_message","author":"/root/reviewer","content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nPayload:\nlooks good"}]}}"#,
            ],
        );
        assert_eq!(
            summary(&out),
            [
                (Kind::Prompt, "".into(), "add tests".into()),
                (Kind::Thinking, "".into(), "plan it".into()),
                (Kind::Tool, "shell".into(), "cargo test".into()),
                (
                    Kind::Error,
                    "shell".into(),
                    "Process exited with code 101\nfailed".into()
                ),
                (Kind::Reply, "".into(), "looks good".into()),
            ]
        );
        assert_eq!(out[4].actor.as_deref(), Some("reviewer"));
        assert_eq!(meta.cwd.as_deref(), Some("/w"));
    }

    #[test]
    fn codex_exec_scripts_show_their_shell_command() {
        assert_eq!(
            exec_command(
                r#"text(await tools.exec_command({workdir:"/w",cmd:"git status && echo \"hi\""}))"#
            ),
            Some(r#"git status && echo "hi""#.into())
        );
        assert_eq!(exec_command("const x = 1;"), None);
    }

    #[test]
    fn cursor_prompts_carry_their_stamp_to_the_reply() {
        let (out, _) = events(
            Provider::Cursor,
            &[
                r#"{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Sunday, Aug 2, 2026, 3:01 PM (UTC+2)</timestamp>\n<user_query>\nreview docs\n</user_query>"}]}}"#,
                r#"{"role":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","name":"GetDynamicTools","input":{}},{"type":"tool_use","name":"CallDynamicTool","input":{"toolName":"Shell","arguments":{"command":"git status"}}}]}}"#,
            ],
        );
        assert_eq!(
            summary(&out),
            [
                (Kind::Prompt, "".into(), "review docs".into()),
                (Kind::Reply, "".into(), "Looking.".into()),
                (Kind::Tool, "Shell".into(), "git status".into()),
            ]
        );
        assert!(out.iter().all(|e| e.at == out[0].at && e.at.is_some()));
    }

    #[test]
    fn the_reader_only_parses_whole_appended_lines() {
        let dir = std::env::temp_dir().join(format!("argus-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s.jsonl");
        let mut file = File::create(&path).expect("create");
        writeln!(file, r#"{{"type":"user","message":{{"content":"one"}}}}"#).expect("write");
        write!(file, r#"{{"type":"user","message":"#).expect("write");
        let session = Session {
            provider: Provider::Claude,
            id: "s".into(),
            path: path.clone(),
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
        };
        let mut reader = Reader::new(session);
        let first = reader.poll().expect("poll");
        assert_eq!(first.len(), 1);
        writeln!(file, r#"{{"content":"two"}}}}"#).expect("write");
        let second = reader.poll().expect("poll");
        assert_eq!(summary(&second), [(Kind::Prompt, "".into(), "two".into())]);
        assert!(reader.poll().expect("poll").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
