//! The new-session dialog: which folder, which harness, which persona, and
//! the task. The harnesses on offer are the ones the floor has a
//! subscription for, so a session can't start under the wrong account.

use crate::building::Building;
use crate::sessions::tilde;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use std::path::{Path, PathBuf};

const ACCENT: Color = crate::theme::ACCENT;
const MUTED: Color = crate::theme::SUBDUED;
/// Folders offered at most.
const FOLDERS_MAX: usize = 300;
/// Folder choices in view under the field.
const FOLDER_ROWS: usize = 4;
/// The column of field labels.
const LABEL_WIDTH: u16 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Folder,
    Harness,
    Persona,
    Task,
}

const FIELDS: [Field; 4] = [Field::Folder, Field::Harness, Field::Persona, Field::Task];

/// What the Persona field holds: nothing, a persona for one session, or a
/// team that reviews together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Plain,
    Persona(usize),
    Team(usize),
}

/// What to start, as the dialog was filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub floor: usize,
    pub folder: PathBuf,
    /// Index into the building's harnesses.
    pub harness: usize,
    /// Index into the building's personas.
    pub persona: Option<usize>,
    /// Index into the building's teams: start a review by that team.
    pub team: Option<usize>,
    pub task: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    Cancel,
    Start(Request),
}

pub struct Launcher {
    pub floor: usize,
    title: String,
    folders: Vec<String>,
    /// What was typed in the Folder field: narrows the list, or names a path.
    filter: String,
    folder: usize,
    /// (index into the building's harnesses, label).
    harnesses: Vec<(usize, String)>,
    harness: usize,
    /// Whether each harness on offer is Claude Code, which a team needs.
    claude: Vec<bool>,
    /// (what it is, name, about). The first is no persona; teams come last.
    personas: Vec<(Pick, String, String)>,
    persona: usize,
    /// How many reviewers each of the building's teams has.
    reviewers: Vec<usize>,
    /// Whether this office can run a review: the popup can't, since it is
    /// the office tab that starts the lead.
    pub runs_reviews: bool,
    task: String,
    field: Field,
    trouble: Option<String>,
    hits: Vec<(Rect, Field)>,
}

/// The folders a floor can start a session in: where its sessions already
/// are, where they recently were, then every folder under the floor's roots.
pub fn folders(
    building: &Building,
    floor: usize,
    live: &[String],
    recent: &[String],
) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |folder: &str| {
        let folder = folder.trim_end_matches('/');
        if !folder.is_empty()
            && found.len() < FOLDERS_MAX
            && !found.iter().any(|seen| seen == folder)
            && Path::new(folder).is_dir()
        {
            found.push(folder.to_owned());
        }
    };
    for folder in live.iter().chain(recent.iter().take(40)) {
        if building.floor_of(Some(folder)) == floor {
            add(folder);
        }
    }
    for root in building
        .floors
        .get(floor)
        .map_or(&[][..], |floor| &floor.roots)
    {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            add(&child.to_string_lossy());
        }
        add(&root.to_string_lossy());
    }
    found
}

impl Launcher {
    /// The dialog for `floor`. `prefer` is a harness kind to start on, such
    /// as the selected session's.
    pub fn new(
        building: &Building,
        floor: usize,
        folders: Vec<String>,
        prefer: Option<&str>,
    ) -> Result<Launcher, String> {
        let name = building
            .floors
            .get(floor)
            .map(|floor| floor.name.clone())
            .ok_or("That floor is gone.")?;
        let harnesses: Vec<(usize, String)> = building
            .floors
            .get(floor)
            .into_iter()
            .flat_map(|floor| floor.harnesses.iter())
            .filter_map(|index| Some((*index, building.harnesses.get(*index)?.label())))
            .collect();
        if harnesses.is_empty() {
            return Err(format!(
                "No harness can start on {name}. Give the floor a `harnesses` list in building.toml."
            ));
        }
        let harness = prefer
            .and_then(|kind| {
                harnesses
                    .iter()
                    .position(|(index, _)| building.harnesses[*index].kind == kind)
            })
            .unwrap_or(0);
        let mut personas = vec![(Pick::Plain, "None".to_owned(), "a plain session".to_owned())];
        personas.extend(
            building
                .personas
                .iter()
                .enumerate()
                .map(|(index, persona)| {
                    (
                        Pick::Persona(index),
                        persona.name.clone(),
                        persona.about.clone(),
                    )
                }),
        );
        personas.extend(
            building
                .teams
                .iter()
                .enumerate()
                .map(|(index, team)| (Pick::Team(index), team.name.clone(), team.about.clone())),
        );
        let claude = harnesses
            .iter()
            .map(|(index, _)| building.harnesses[*index].kind == "claude")
            .collect();
        Ok(Launcher {
            floor,
            title: format!(" New session · {} {name} ", Building::level(floor)),
            folders,
            filter: String::new(),
            folder: 0,
            harnesses,
            harness,
            claude,
            personas,
            persona: 0,
            reviewers: building
                .teams
                .iter()
                .map(|team| team.reviewers.len())
                .collect(),
            runs_reviews: true,
            task: String::new(),
            field: Field::Folder,
            trouble: None,
            hits: Vec::new(),
        })
    }

    /// The folders that match what was typed. A typed path that exists comes first.
    fn matches(&self) -> Vec<String> {
        let typed = self.filter.trim();
        if typed.is_empty() {
            return self.folders.clone();
        }
        let mut found = Vec::new();
        if typed.starts_with('/') || typed.starts_with('~') {
            let path = crate::paths::expand(typed.trim_end_matches('/'));
            if path.is_dir() {
                found.push(path.to_string_lossy().into_owned());
            }
        }
        let terms: Vec<String> = typed
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        for folder in &self.folders {
            let shown = tilde(folder).to_lowercase();
            if terms.iter().all(|term| shown.contains(term)) && !found.contains(folder) {
                found.push(folder.clone());
            }
        }
        found
    }

    fn chosen_folder(&self) -> Option<String> {
        let matches = self.matches();
        matches
            .get(self.folder.min(matches.len().saturating_sub(1)))
            .cloned()
    }

    fn move_field(&mut self, step: isize) {
        let at = FIELDS
            .iter()
            .position(|field| *field == self.field)
            .unwrap_or(0) as isize;
        self.field = FIELDS[(at + step).rem_euclid(FIELDS.len() as isize) as usize];
    }

    fn move_choice(&mut self, step: isize) {
        let wrap =
            |at: usize, len: usize| (at as isize + step).rem_euclid(len.max(1) as isize) as usize;
        match self.field {
            Field::Folder => {
                let len = self.matches().len();
                self.folder = (self.folder.min(len.saturating_sub(1)) as isize + step)
                    .clamp(0, len.saturating_sub(1) as isize)
                    as usize;
            }
            Field::Harness => self.harness = wrap(self.harness, self.harnesses.len()),
            Field::Persona => self.persona = wrap(self.persona, self.personas.len()),
            Field::Task => self.move_field(step.signum()),
        }
    }

    fn submit(&mut self) -> Step {
        let Some(folder) = self.chosen_folder().map(PathBuf::from) else {
            self.field = Field::Folder;
            self.trouble = Some(if self.filter.trim().is_empty() {
                "Type a folder to start in.".into()
            } else {
                format!(
                    "No folder matches {:?}. Type a path that exists.",
                    self.filter.trim()
                )
            });
            return Step::Stay;
        };
        if !folder.is_dir() {
            self.trouble = Some(format!("{} is not a folder.", folder.display()));
            return Step::Stay;
        }
        let pick = self.personas[self.persona].0;
        if matches!(pick, Pick::Team(_)) {
            // Said here, while what was typed is still in the dialog.
            if !self.runs_reviews {
                self.field = Field::Persona;
                self.trouble = Some(
                    "Start a review team from the office tab, not the popup: the office tab is what starts the lead."
                        .into(),
                );
                return Step::Stay;
            }
            // A review needs a subject, and reports the lead can be handed.
            if self.task.trim().is_empty() {
                self.field = Field::Task;
                self.trouble = Some("Say what the team should review.".into());
                return Step::Stay;
            }
            if !self.claude[self.harness] {
                self.field = Field::Harness;
                self.trouble = Some(
                    "A review team needs Claude Code: it tells herdr which transcript each session writes, and the reports are read from there."
                        .into(),
                );
                return Step::Stay;
            }
        }
        Step::Start(Request {
            floor: self.floor,
            folder,
            harness: self.harnesses[self.harness].0,
            persona: match pick {
                Pick::Persona(index) => Some(index),
                Pick::Plain | Pick::Team(_) => None,
            },
            team: match pick {
                Pick::Team(index) => Some(index),
                Pick::Plain | Pick::Persona(_) => None,
            },
            task: self.task.trim().to_owned(),
        })
    }

    /// Text pasted into the dialog. Line breaks stay in a task and end a folder.
    pub fn paste(&mut self, text: &str) {
        self.trouble = None;
        match self.field {
            Field::Task => self.task.push_str(text.trim_end_matches(['\n', '\r'])),
            Field::Folder => {
                self.filter
                    .push_str(text.lines().next().unwrap_or_default().trim());
                self.folder = 0;
            }
            _ => {}
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Step {
        self.trouble = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return Step::Cancel,
            KeyCode::Enter => return self.submit(),
            KeyCode::Tab => self.move_field(1),
            KeyCode::BackTab => self.move_field(-1),
            KeyCode::Down => self.move_choice(1),
            KeyCode::Up => self.move_choice(-1),
            KeyCode::Char('u') if control => match self.field {
                Field::Folder => self.filter.clear(),
                Field::Task => self.task.clear(),
                _ => {}
            },
            KeyCode::Backspace => match self.field {
                Field::Folder => {
                    self.filter.pop();
                    self.folder = 0;
                }
                Field::Task => {
                    self.task.pop();
                }
                _ => {}
            },
            KeyCode::Char(c) if !control => match self.field {
                Field::Folder => {
                    self.filter.push(c);
                    self.folder = 0;
                }
                Field::Task => self.task.push(c),
                // A letter jumps to the first choice that starts with it.
                Field::Harness => {
                    if let Some(at) = starts_with(self.harnesses.iter().map(|(_, label)| label), c)
                    {
                        self.harness = at;
                    }
                }
                Field::Persona => {
                    if let Some(at) = starts_with(self.personas.iter().map(|(_, name, _)| name), c)
                    {
                        self.persona = at;
                    }
                }
            },
            _ => {}
        }
        Step::Stay
    }

    /// A click focuses the field it lands on. Returns whether it hit the dialog.
    pub fn click(&mut self, column: u16, row: u16) -> bool {
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, field)| *field);
        if let Some(field) = hit {
            self.field = field;
        }
        hit.is_some()
    }

    pub fn wheel(&mut self, delta: isize) {
        if self.field != Field::Task {
            self.move_choice(delta);
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let width = area.width.saturating_sub(4).min(78);
        let height = area.height.saturating_sub(2).min(18);
        if width < 30 || height < 10 {
            return;
        }
        let popup = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, popup);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(ACCENT))
            .title(Span::styled(
                self.title.clone(),
                Style::new().fg(ACCENT).bold(),
            ));
        let inner = block.inner(popup).inner(Margin::new(1, 0));
        frame.render_widget(block, popup);

        let [_, folder, harness, persona, task, _, hint, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(FOLDER_ROWS as u16),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .areas(inner);

        let matches = self.matches();
        self.folder = self.folder.min(matches.len().saturating_sub(1));
        let folder_note = if self.filter.is_empty() {
            format!("{} of {}", self.folder + 1, matches.len().max(1))
        } else {
            format!("/{}▏", self.filter)
        };
        // A long path keeps its end, which is the part that tells folders apart.
        let room = (inner.width as usize)
            .saturating_sub(LABEL_WIDTH as usize + folder_note.chars().count() + 2)
            .max(8);
        let folder_lines: Vec<Line> = if matches.is_empty() {
            vec![Line::styled(
                format!("no folder matches {:?}", self.filter.trim()),
                Style::new().fg(crate::theme::DANGER),
            )]
        } else {
            // Keep the choice in view, with what follows it under it.
            let first = self
                .folder
                .saturating_sub(FOLDER_ROWS - 1)
                .min(matches.len().saturating_sub(FOLDER_ROWS));
            matches
                .iter()
                .enumerate()
                .skip(first)
                .take(FOLDER_ROWS)
                .map(|(index, folder)| {
                    let style = if index == self.folder {
                        Style::new().bold()
                    } else {
                        Style::new().fg(MUTED)
                    };
                    Line::styled(tail(&tilde(folder), room), style)
                })
                .collect()
        };
        self.field_rows(
            frame,
            folder,
            Field::Folder,
            "Folder",
            folder_lines,
            &folder_note,
        );

        let harness_note = format!("{} of {}", self.harness + 1, self.harnesses.len());
        let harness_line =
            Line::styled(self.harnesses[self.harness].1.clone(), Style::new().bold());
        self.field_rows(
            frame,
            harness,
            Field::Harness,
            "Harness",
            vec![harness_line],
            &harness_note,
        );

        let (_, name, about) = &self.personas[self.persona];
        let persona_lines = vec![
            Line::styled(name.clone(), Style::new().bold()),
            Line::styled(about.clone(), Style::new().fg(MUTED)),
        ];
        let persona_note = format!("{} of {}", self.persona + 1, self.personas.len());
        self.field_rows(
            frame,
            persona,
            Field::Persona,
            "Persona",
            persona_lines,
            &persona_note,
        );

        let cursor = if self.field == Field::Task { "▏" } else { "" };
        let team = match self.personas[self.persona].0 {
            Pick::Team(index) => self.reviewers.get(index).copied(),
            Pick::Plain | Pick::Persona(_) => None,
        };
        let task_line = if self.task.is_empty() && self.field != Field::Task {
            Line::styled(
                if team.is_some() {
                    "what the team should review"
                } else {
                    "optional: leave empty to type it in the session"
                },
                Style::new().fg(MUTED),
            )
        } else {
            Line::raw(format!("{}{cursor}", self.task.replace('\n', " ⏎ ")))
        };
        self.field_rows(frame, task, Field::Task, "Task", vec![task_line], "");

        let hint_text = match (&self.trouble, team) {
            (Some(trouble), _) => {
                Line::styled(trouble.clone(), Style::new().fg(crate::theme::DANGER))
            }
            (None, Some(reviewers)) => Line::styled(
                format!(
                    "One review, {} sessions. The {} reviewers start now, and the lead starts when they are done.",
                    crate::reviews::count(reviewers + 1),
                    crate::reviews::count(reviewers)
                ),
                Style::new().fg(MUTED),
            ),
            (None, None) => Line::styled(
                "One task, one session. Say what's wrong, what done looks like, and the command that proves it.",
                Style::new().fg(MUTED),
            ),
        };
        frame.render_widget(Paragraph::new(hint_text).wrap(Wrap { trim: true }), hint);
        let key = Style::new().fg(ACCENT).bold();
        let text = Style::new().fg(MUTED);
        frame.render_widget(
            Line::from(vec![
                Span::styled("⏎", key),
                Span::styled(" start   ", text),
                Span::styled("tab", key),
                Span::styled(" next field   ", text),
                Span::styled("↑↓", key),
                Span::styled(" choose   ", text),
                Span::styled("esc", key),
                Span::styled(" cancel", text),
            ]),
            keys,
        );
    }

    /// One field: its label on the left, its lines, and a note on the right
    /// of the first line.
    fn field_rows(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        field: Field,
        label: &str,
        lines: Vec<Line<'static>>,
        note: &str,
    ) {
        let focused = self.field == field;
        self.hits.push((area, field));
        let [label_area, body] =
            Layout::horizontal([Constraint::Length(LABEL_WIDTH), Constraint::Min(1)]).areas(area);
        let label_style = if focused {
            Style::new().fg(ACCENT).bold()
        } else {
            Style::new().fg(MUTED)
        };
        frame.render_widget(
            Line::styled(
                format!("{}{label}", if focused { "▸ " } else { "  " }),
                label_style,
            ),
            label_area,
        );
        // Only the task wraps: a folder or a harness is one line each.
        let text = Paragraph::new(lines);
        if field == Field::Task {
            frame.render_widget(text.wrap(Wrap { trim: false }), body);
        } else {
            frame.render_widget(text, body);
        }
        let note_width = note.chars().count() as u16;
        if focused && note_width > 0 && body.width > note_width + 12 {
            frame.render_widget(
                Line::styled(note.to_owned(), Style::new().fg(MUTED)),
                Rect::new(body.right() - note_width, body.y, note_width, 1),
            );
        }
    }
}

/// The end of `text` that fits in `width`, with `…` where the start was cut.
fn tail(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - width.saturating_sub(1)).collect();
    format!("…{kept}")
}

fn starts_with<'a>(labels: impl Iterator<Item = &'a String>, letter: char) -> Option<usize> {
    let letter = letter.to_ascii_lowercase();
    labels
        .enumerate()
        .find(|(_, label)| {
            label
                .chars()
                .next()
                .is_some_and(|first| first.to_ascii_lowercase() == letter)
        })
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::building::parse;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn building(root: &Path) -> Building {
        let text = format!(
            r#"
[[floors]]
id = "personal"
name = "Personal"
roots = ["{0}/code"]
harnesses = ["claude", "codex"]

[[floors]]
id = "work"
name = "Work"
roots = ["{0}/work"]
harnesses = ["claude-work"]

[[floors]]
id = "attic"
roots = ["{0}/attic"]
harnesses = []

[[harnesses]]
id = "claude"
account = "me@example.com"

[[harnesses]]
id = "claude-work"
kind = "claude"
account = "me@work.example"

[[harnesses]]
id = "codex"
"#,
            root.display()
        );
        parse(&text, Path::new("/home/me")).expect("parses")
    }

    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("argus-launch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "code/herdr",
            "code/site",
            "code/.cache",
            "work/shop",
            "work/api",
        ] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        std::fs::canonicalize(&root).expect("canonical")
    }

    #[test]
    fn a_floor_offers_its_own_folders_with_live_ones_first() {
        let root = tree("folders");
        let building = building(&root);
        let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let live = [at("code/site"), at("work/shop")];
        let recent = [at("code/herdr"), at("code/gone")];
        assert_eq!(
            folders(&building, 0, &live, &recent),
            [at("code/site"), at("code/herdr"), at("code")]
        );
        assert_eq!(
            folders(&building, 1, &live, &recent),
            [at("work/shop"), at("work/api"), at("work")]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_dialog_only_offers_the_floors_subscriptions() {
        let root = tree("harness");
        let building = building(&root);
        let work = Launcher::new(&building, 1, Vec::new(), None).expect("opens");
        assert_eq!(work.harnesses.len(), 1);
        assert_eq!(work.harnesses[0].1, "Claude Code · me@work.example");
        let personal = Launcher::new(&building, 0, Vec::new(), Some("codex")).expect("opens");
        assert_eq!(personal.harnesses[personal.harness].1, "Codex");
        let attic = Launcher::new(&building, 2, Vec::new(), None)
            .err()
            .expect("refuses");
        assert!(attic.contains("No harness can start on attic"), "{attic}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn typing_narrows_folders_and_enter_starts_what_was_chosen() {
        let root = tree("typing");
        let building = building(&root);
        let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let list = folders(&building, 0, &[], &[]);
        let mut dialog = Launcher::new(&building, 0, list, None).expect("opens");
        for c in "site".chars() {
            dialog.key(key(KeyCode::Char(c)));
        }
        assert_eq!(dialog.matches(), [at("code/site")]);
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Down));
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Char('r')));
        dialog.key(key(KeyCode::Tab));
        dialog.paste("fix the header\nand show the test output\n");
        let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
            panic!("it starts");
        };
        assert_eq!(request.folder, root.join("code/site"));
        assert_eq!(building.harnesses[request.harness].id, "codex");
        assert_eq!(
            request
                .persona
                .map(|index| building.personas[index].id.as_str()),
            Some("reviewer")
        );
        assert_eq!(request.task, "fix the header\nand show the test output");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_team_is_picked_where_a_persona_is_and_needs_a_subject_and_claude() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let root = tree("team");
        let building = building(&root);
        let list = folders(&building, 0, &[], &[]);
        let mut dialog = Launcher::new(&building, 0, list, Some("codex")).expect("opens");
        // Up from "None" wraps to the last choice, which is the team.
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Up));
        assert_eq!(dialog.personas[dialog.persona].1, "Security review team");
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).expect("terminal");
        terminal
            .draw(|frame| dialog.draw(frame, frame.area()))
            .expect("draw");
        let drawn: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(drawn.contains("One review, four sessions."), "{drawn}");
        assert!(drawn.contains("what the team should review"), "{drawn}");
        // Without a subject it says so and waits in the Task field.
        assert_eq!(dialog.key(key(KeyCode::Enter)), Step::Stay);
        assert_eq!(
            dialog.trouble.as_deref(),
            Some("Say what the team should review.")
        );
        assert_eq!(dialog.field, Field::Task);
        dialog.paste("the sign-in flow");
        // Codex doesn't tell herdr which transcript is whose.
        assert_eq!(dialog.key(key(KeyCode::Enter)), Step::Stay);
        assert!(
            dialog
                .trouble
                .as_deref()
                .is_some_and(|trouble| trouble.contains("needs Claude Code")),
            "{:?}",
            dialog.trouble
        );
        assert_eq!(dialog.field, Field::Harness);
        dialog.key(key(KeyCode::Up));
        let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
            panic!("it starts");
        };
        assert_eq!(building.harnesses[request.harness].id, "claude");
        assert_eq!(request.team, Some(0));
        assert_eq!(request.persona, None);
        assert_eq!(request.task, "the sign-in flow");
        // The popup can't run a review. It says so with the dialog still
        // open, so what was typed is not lost.
        let list = folders(&building, 0, &[], &[]);
        let mut popup = Launcher::new(&building, 0, list, None).expect("opens");
        popup.runs_reviews = false;
        popup.key(key(KeyCode::Tab));
        popup.key(key(KeyCode::Tab));
        popup.key(key(KeyCode::Up));
        popup.key(key(KeyCode::Tab));
        popup.paste("the sign-in flow");
        assert_eq!(popup.key(key(KeyCode::Enter)), Step::Stay);
        assert!(
            popup
                .trouble
                .as_deref()
                .is_some_and(|trouble| trouble.contains("from the office tab")),
            "{:?}",
            popup.trouble
        );
        assert_eq!(popup.task, "the sign-in flow");
        // A persona still starts one session, with no team.
        let mut dialog = Launcher::new(
            &building,
            0,
            vec![root.join("code/site").to_string_lossy().into_owned()],
            None,
        )
        .expect("opens");
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Down));
        let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
            panic!("it starts");
        };
        assert_eq!(request.team, None);
        assert!(request.persona.is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_long_folder_keeps_its_end() {
        assert_eq!(tail("~/code/herdr", 20), "~/code/herdr");
        assert_eq!(tail("/a/very/long/path/to/shop", 10), "…h/to/shop");
        assert_eq!(tail("/a/very/long/path/to/shop", 10).chars().count(), 10);
    }

    #[test]
    fn a_typed_path_that_exists_is_offered_and_a_wrong_one_is_refused() {
        let root = tree("path");
        let building = building(&root);
        let mut dialog = Launcher::new(&building, 0, Vec::new(), None).expect("opens");
        assert_eq!(dialog.key(key(KeyCode::Enter)), Step::Stay);
        assert_eq!(
            dialog.trouble.as_deref(),
            Some("Type a folder to start in.")
        );
        dialog.paste(&root.join("work/api").to_string_lossy());
        assert_eq!(dialog.matches(), [root.join("work/api").to_string_lossy()]);
        dialog.key(key(KeyCode::Char('x')));
        assert_eq!(dialog.key(key(KeyCode::Enter)), Step::Stay);
        assert!(
            dialog
                .trouble
                .as_deref()
                .is_some_and(|t| t.starts_with("No folder matches"))
        );
        assert_eq!(dialog.key(key(KeyCode::Esc)), Step::Cancel);
        let _ = std::fs::remove_dir_all(root);
    }
}
