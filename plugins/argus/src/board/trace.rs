//! The right side of the Agents screen: one session's transcript as a
//! scrollable trace. Holds what the reader sent, the filters, and the laid-out
//! lines for the current width.

use crate::sessions::{self, Event, Kind, Meta, Session};
use crate::theme;
use ratatui::prelude::*;
use std::path::PathBuf;

/// New transcript lines for the selected session, from the reader thread.
#[derive(Debug)]
pub struct TraceUpdate {
    pub path: PathBuf,
    /// Replace everything: the reader started this file from the top.
    pub reset: bool,
    pub meta: Meta,
    pub events: Vec<Event>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    All,
    /// Prompts and replies: the default, so the trace reads as a conversation.
    #[default]
    Talk,
    Tools,
    Thinking,
}

impl Filter {
    pub fn next(self) -> Self {
        match self {
            Self::Talk => Self::All,
            Self::All => Self::Tools,
            Self::Tools => Self::Thinking,
            Self::Thinking => Self::Talk,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "everything",
            Self::Talk => "conversation",
            Self::Tools => "tools",
            Self::Thinking => "thinking",
        }
    }

    fn keeps(self, kind: Kind) -> bool {
        match self {
            Self::All => true,
            Self::Talk => matches!(kind, Kind::Prompt | Kind::Reply | Kind::Note),
            Self::Tools => matches!(kind, Kind::Prompt | Kind::Tool | Kind::Result | Kind::Error),
            Self::Thinking => matches!(kind, Kind::Prompt | Kind::Thinking),
        }
    }
}

/// Whose events to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Actor {
    #[default]
    Everyone,
    Main,
    Sub(String),
}

#[derive(Default)]
pub struct Trace {
    pub session: Option<Session>,
    pub meta: Meta,
    pub events: Vec<Event>,
    pub error: Option<String>,
    pub loaded: bool,
    pub filter: Filter,
    pub actor: Actor,
    pub expanded: bool,
    pub search: String,
    pub searching: bool,
    /// Lines up from the bottom. Zero follows new output.
    pub scroll: usize,
    generation: u64,
    cache: Option<(CacheKey, Vec<Line<'static>>)>,
}

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    generation: u64,
    width: u16,
    filter: Filter,
    actor: Actor,
    expanded: bool,
    search: String,
}

impl Trace {
    /// Point the trace at a session. The same file keeps its events and scroll.
    pub fn open(&mut self, session: Option<Session>) {
        let same = match (&self.session, &session) {
            (Some(a), Some(b)) => a.path == b.path,
            (None, None) => true,
            _ => false,
        };
        if same {
            // Titles and times refresh as the catalog rescans.
            self.session = session;
            return;
        }
        *self = Self {
            filter: self.filter,
            expanded: self.expanded,
            generation: self.generation + 1,
            session,
            ..Self::default()
        };
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.session.as_ref().map(|s| &s.path)
    }

    pub fn ingest(&mut self, update: TraceUpdate) {
        if self.path() != Some(&update.path) {
            return;
        }
        if update.reset {
            self.events = update.events;
        } else if !update.events.is_empty() {
            let resort = match (self.events.last(), update.events.first()) {
                (Some(last), Some(first)) => first.at.is_some() && first.at < last.at,
                _ => false,
            };
            self.events.extend(update.events);
            if resort {
                self.events
                    .sort_by_key(|event| event.at.unwrap_or(i64::MAX));
            }
        }
        self.meta = update.meta;
        self.error = update.error;
        self.loaded = true;
        self.generation += 1;
    }

    pub fn actors(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for name in self.events.iter().filter_map(|e| e.actor.as_ref()) {
            if !seen.contains(name) {
                seen.push(name.clone());
            }
        }
        seen
    }

    pub fn cycle_actor(&mut self) {
        let actors = self.actors();
        self.actor = match &self.actor {
            _ if actors.is_empty() => Actor::Everyone,
            Actor::Everyone => Actor::Main,
            Actor::Main => Actor::Sub(actors[0].clone()),
            Actor::Sub(name) => match actors.iter().position(|a| a == name) {
                Some(i) if i + 1 < actors.len() => Actor::Sub(actors[i + 1].clone()),
                _ => Actor::Everyone,
            },
        };
        self.scroll = 0;
    }

    pub fn actor_label(&self) -> String {
        match &self.actor {
            Actor::Everyone => "every agent".into(),
            Actor::Main => "main agent".into(),
            Actor::Sub(name) => name.clone(),
        }
    }

    fn shows(&self, event: &Event) -> bool {
        if !self.filter.keeps(event.kind) {
            return false;
        }
        let actor_ok = match &self.actor {
            Actor::Everyone => true,
            Actor::Main => event.actor.is_none(),
            Actor::Sub(name) => event.actor.as_ref() == Some(name),
        };
        if !actor_ok {
            return false;
        }
        if self.search.is_empty() {
            return true;
        }
        let needle = self.search.to_lowercase();
        event.text.to_lowercase().contains(&needle) || event.label.to_lowercase().contains(&needle)
    }

    pub fn shown(&self) -> usize {
        self.events.iter().filter(|e| self.shows(e)).count()
    }

    pub fn scroll_by(&mut self, delta: isize) {
        self.scroll = self.scroll.saturating_add_signed(delta);
    }

    /// The laid-out lines for `width`, rebuilt only when something changed.
    pub fn lines(&mut self, width: u16) -> &[Line<'static>] {
        let key = CacheKey {
            generation: self.generation,
            width,
            filter: self.filter,
            actor: self.actor.clone(),
            expanded: self.expanded,
            search: self.search.clone(),
        };
        if self.cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let lines = self.build(width as usize);
            self.cache = Some((key, lines));
        }
        self.cache
            .as_ref()
            .map_or(&[], |(_, lines)| lines.as_slice())
    }

    fn build(&self, width: usize) -> Vec<Line<'static>> {
        let muted = Style::new().fg(theme::SUBDUED);
        let mut lines = Vec::new();
        let mut last_clock = String::new();
        for event in self.events.iter().filter(|e| self.shows(e)) {
            let clock = event.at.map(sessions::clock).unwrap_or_default();
            let stamp = if !clock.is_empty() && clock != last_clock {
                last_clock = clock.clone();
                format!("{clock} ")
            } else {
                " ".repeat(6)
            };
            let mut head = vec![Span::styled(stamp, muted)];
            if let Some(actor) = &event.actor {
                head.push(Span::styled(
                    format!("[{actor}] "),
                    Style::new().fg(theme::WARN),
                ));
            }
            let full = self.expanded;
            let (mark, mark_style, body_style, limit) = match event.kind {
                Kind::Prompt => (
                    "> ",
                    Style::new().fg(theme::WAITING).bold(),
                    Style::new().bold(),
                    if full { 400 } else { 8 },
                ),
                Kind::Reply => ("  ", Style::new(), Style::new(), if full { 400 } else { 6 }),
                Kind::Thinking => (
                    "∴ ",
                    muted,
                    muted.add_modifier(Modifier::ITALIC),
                    if full { 400 } else { 1 },
                ),
                Kind::Tool => (
                    "● ",
                    Style::new().fg(theme::WAITING),
                    Style::new(),
                    if full { 20 } else { 1 },
                ),
                Kind::Result => ("  ⎿ ", muted, muted, if full { 20 } else { 1 }),
                Kind::Error => (
                    "  ✗ ",
                    Style::new().fg(theme::DANGER),
                    Style::new().fg(theme::DANGER),
                    if full { 20 } else { 2 },
                ),
                Kind::Note => ("── ", muted, muted, 1),
            };
            head.push(Span::styled(mark, mark_style));
            if event.kind == Kind::Tool {
                head.push(Span::styled(
                    format!("{} ", event.label),
                    Style::new().fg(theme::ACCENT).bold(),
                ));
            }
            let text = if event.kind == Kind::Tool && event.text.is_empty() {
                String::new()
            } else {
                event.text.clone()
            };
            // A blank line before each ask, so turns read like a chat.
            if event.kind == Kind::Prompt && !lines.is_empty() {
                lines.push(Line::default());
            }
            wrap_into(&mut lines, head, &text, body_style, limit, width);
        }
        lines
    }
}

/// Lay `text` out after `head`, wrapping on words, continuation lines
/// indented under the text. At most `limit` lines; a cut ends with `…`.
fn wrap_into(
    out: &mut Vec<Line<'static>>,
    head: Vec<Span<'static>>,
    text: &str,
    style: Style,
    limit: usize,
    width: usize,
) {
    let indent = head.iter().map(|span| span.width()).sum::<usize>();
    let room = width.saturating_sub(indent).max(10);
    let mut rows: Vec<String> = Vec::new();
    let mut cut = false;
    'outer: for paragraph in text.lines() {
        let mut row = String::new();
        for word in paragraph.split(' ') {
            let word_len = word.chars().count();
            let row_len = row.chars().count();
            if row_len > 0 && row_len + 1 + word_len > room {
                rows.push(std::mem::take(&mut row));
                if rows.len() >= limit {
                    cut = true;
                    break 'outer;
                }
            }
            if !row.is_empty() {
                row.push(' ');
            }
            // A single word longer than the room is hard-split.
            let mut word = word.to_owned();
            while word.chars().count() > room {
                let split: String = word.chars().take(room).collect();
                word = word.chars().skip(room).collect();
                if !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                }
                rows.push(split);
                if rows.len() >= limit {
                    cut = true;
                    break 'outer;
                }
            }
            row.push_str(&word);
        }
        if rows.len() >= limit {
            cut = true;
            break;
        }
        if !row.trim().is_empty() || rows.is_empty() {
            rows.push(row);
        }
    }
    if rows.len() > limit {
        rows.truncate(limit);
        cut = true;
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    let last = rows.len() - 1;
    for (index, row) in rows.into_iter().enumerate() {
        let mut spans = if index == 0 {
            head.clone()
        } else {
            vec![Span::raw(" ".repeat(indent))]
        };
        spans.push(Span::styled(row, style));
        if cut && index == last {
            spans.push(Span::styled(" …", Style::new().fg(theme::SUBDUED)));
        }
        out.push(Line::from(spans));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Provider;

    fn event(kind: Kind, actor: Option<&str>, text: &str) -> Event {
        Event {
            at: Some(60 * 60 * 10),
            actor: actor.map(str::to_owned),
            kind,
            label: if kind == Kind::Tool {
                "Bash".into()
            } else {
                String::new()
            },
            text: text.into(),
            call: String::new(),
        }
    }

    fn trace() -> Trace {
        let session = Session {
            provider: Provider::Claude,
            id: "s".into(),
            path: "/t/s.jsonl".into(),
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
        let mut trace = Trace::default();
        trace.open(Some(session));
        trace.ingest(TraceUpdate {
            path: "/t/s.jsonl".into(),
            reset: true,
            meta: Meta::default(),
            events: vec![
                event(Kind::Prompt, None, "fix the bug"),
                event(Kind::Thinking, None, "think\nmore"),
                event(Kind::Tool, None, "cargo test"),
                event(Kind::Reply, Some("Explore"), "found it"),
            ],
            error: None,
        });
        trace
    }

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn filters_actors_and_search_narrow_the_trace() {
        let mut trace = trace();
        trace.filter = Filter::All;
        assert_eq!(trace.shown(), 4);
        trace.filter = Filter::Tools;
        assert_eq!(trace.shown(), 2);
        trace.filter = Filter::All;
        trace.cycle_actor();
        assert_eq!(trace.actor, Actor::Main);
        assert_eq!(trace.shown(), 3);
        trace.cycle_actor();
        assert_eq!(trace.actor, Actor::Sub("Explore".into()));
        assert_eq!(trace.shown(), 1);
        trace.cycle_actor();
        assert_eq!(trace.actor, Actor::Everyone);
        trace.search = "CARGO".into();
        assert_eq!(trace.shown(), 1);
    }

    #[test]
    fn lines_wrap_under_their_text_and_compact_thinking_to_one_line() {
        let mut trace = trace();
        trace.filter = Filter::All;
        let lines = text(trace.lines(40));
        assert!(
            lines.iter().any(|l| l.ends_with("> fix the bug")),
            "{lines:#?}"
        );
        assert!(lines.iter().any(|l| l.contains("∴ think …")), "{lines:#?}");
        assert!(
            lines.iter().any(|l| l.contains("● Bash cargo test")),
            "{lines:#?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("[Explore]   found it")),
            "{lines:#?}"
        );
        trace.expanded = true;
        let lines = text(trace.lines(40));
        assert!(lines.iter().any(|l| l.trim() == "more"), "{lines:#?}");
    }

    #[test]
    fn opening_another_session_clears_events_but_keeps_the_filter() {
        let mut trace = trace();
        trace.filter = Filter::Talk;
        trace.open(None);
        assert!(trace.events.is_empty());
        assert_eq!(trace.filter, Filter::Talk);
        assert!(!trace.loaded);
    }

    #[test]
    fn wrap_cuts_long_text_with_an_ellipsis() {
        let mut out = Vec::new();
        wrap_into(
            &mut out,
            vec![Span::raw("> ")],
            "aa bb cc dd ee ff",
            Style::new(),
            2,
            17,
        );
        assert_eq!(text(&out), ["> aa bb cc dd ee", "  ff"]);
        let mut out = Vec::new();
        wrap_into(
            &mut out,
            vec![Span::raw("> ")],
            "aa bb cc dd ee ff",
            Style::new(),
            1,
            10,
        );
        assert_eq!(text(&out), ["> aa bb cc …"]);
    }
}
