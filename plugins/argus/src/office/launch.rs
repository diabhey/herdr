//! The new-session dialog: which folder, which harness, which persona, and
//! the task. The harnesses on offer are the ones the floor has a
//! subscription for, so a session can't start under the wrong account.

use crate::building::Building;
use crate::sessions::tilde;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

const ACCENT: Color = crate::theme::ACCENT;
const MUTED: Color = crate::theme::SUBDUED;
/// Folders offered at most.
const FOLDERS_MAX: usize = 300;
/// Rows of the Folder field: what was typed, then the choices under it.
const FOLDER_ROWS: u16 = 4;
/// The same in a pane with room to spare.
const FOLDER_ROWS_TALL: u16 = 10;
/// Rows of the dialog without the Folder field.
const OTHER_ROWS: u16 = 14;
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
    building: Building,
    /// The floor the dialog was opened on.
    opened: usize,
    /// The floor the chosen folder is on, which is where the session starts.
    pub floor: usize,
    folders: Vec<String>,
    /// What was typed in the Folder field: narrows the list, or names a path.
    filter: String,
    /// The folders on offer for `filter`. Kept, so drawing reads no disk.
    shown: Vec<String>,
    /// The folder last listed and what is in it, so typing a name there
    /// reads a big folder once.
    listed: Option<(PathBuf, Vec<Entry>)>,
    /// The harness left chosen on each floor the choice has passed through.
    left_on: HashMap<usize, usize>,
    /// The choice in `shown`.
    folder: usize,
    /// The rows the choices were drawn on, and the first one in view.
    folder_rows: (Rect, usize),
    /// (index into the building's harnesses, label).
    harnesses: Vec<(usize, String)>,
    harness: usize,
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

/// The harnesses a floor can start: (index into the building's, label).
fn offered(building: &Building, floor: usize) -> Vec<(usize, String)> {
    building
        .floors
        .get(floor)
        .into_iter()
        .flat_map(|floor| floor.harnesses.iter())
        .filter_map(|index| Some((*index, building.harnesses.get(*index)?.label())))
        .collect()
}

fn none_offered(name: &str) -> String {
    format!("No harness can start on {name}. Give the floor a `harnesses` list in building.toml.")
}

/// A typed path as the folder it is in and the start of a name there. None
/// when what was typed is not a path.
fn split_path(typed: &str) -> Option<(PathBuf, &str)> {
    if typed == "~" {
        return Some((crate::paths::expand("~"), ""));
    }
    if !typed.starts_with('/') && !typed.starts_with("~/") {
        return None;
    }
    let (parent, name) = typed.rsplit_once('/')?;
    let parent = if parent.is_empty() { "/" } else { parent };
    let mut parent = crate::paths::expand(parent);
    // `..` goes where the disk says, so going up from there is right too.
    if parent.components().any(|part| part == Component::ParentDir)
        && let Ok(real) = std::fs::canonicalize(&parent)
    {
        parent = real;
    }
    Some((parent, name))
}

/// A folder in a listing: its name in lower case, and its path.
type Entry = (String, String);

/// The folders in `parent` by name, links to folders and hidden ones included.
fn list(parent: &Path) -> std::io::Result<Vec<Entry>> {
    let mut found: Vec<Entry> = std::fs::read_dir(parent)?
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()))
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().to_lowercase(),
                entry.path().to_string_lossy().into_owned(),
            )
        })
        .collect();
    found.sort();
    Ok(found)
}

/// The listed folders whose name holds `name`, the ones that start with it
/// first. Hidden ones show once `name` starts with a dot.
fn narrow(listed: &[Entry], name: &str) -> Vec<String> {
    let wanted = name.to_lowercase();
    let (first, rest): (Vec<&Entry>, Vec<&Entry>) = listed
        .iter()
        .filter(|(own, _)| {
            own.contains(&wanted) && (wanted.starts_with('.') || !own.starts_with('.'))
        })
        .partition(|(own, _)| own.starts_with(&wanted));
    first
        .into_iter()
        .chain(rest)
        .map(|(_, path)| path.clone())
        .collect()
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
        let harnesses = offered(building, floor);
        if harnesses.is_empty() {
            return Err(none_offered(&name));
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
        let mut launcher = Launcher {
            building: building.clone(),
            opened: floor,
            floor,
            folders,
            filter: String::new(),
            shown: Vec::new(),
            listed: None,
            left_on: HashMap::new(),
            folder: 0,
            folder_rows: (Rect::default(), 0),
            harnesses,
            harness,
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
        };
        launcher.refresh();
        Ok(launcher)
    }

    fn floor_name(&self) -> &str {
        self.building
            .floors
            .get(self.floor)
            .map_or("", |floor| &floor.name)
    }

    /// What was typed has changed: list the folders for it again.
    fn refresh(&mut self) {
        self.shown = match self.matches() {
            Ok(shown) => shown,
            Err(why) => {
                self.trouble = Some(why);
                Vec::new()
            }
        };
        self.folder = 0;
        self.follow_folder();
    }

    /// The folder decides the floor, and the floor which harnesses may start,
    /// so a folder of another floor never opens under this one's account.
    fn follow_folder(&mut self) {
        let floor = self.chosen_folder().map_or(self.opened, |folder| {
            self.building.floor_of_real(Path::new(&folder))
        });
        if floor == self.floor {
            return;
        }
        let kind = |index: usize| self.building.harnesses[index].kind.clone();
        let before = self.harnesses.get(self.harness).map(|(at, _)| kind(*at));
        let harnesses = offered(&self.building, floor);
        // Typing a path passes through other floors. Back on one, the
        // account chosen there is still the choice.
        self.left_on.insert(self.floor, self.harness);
        self.harness = self.left_on.get(&floor).copied().unwrap_or_else(|| {
            harnesses
                .iter()
                .position(|(at, _)| Some(kind(*at)) == before)
                .unwrap_or(0)
        });
        self.harnesses = harnesses;
        self.floor = floor;
    }

    /// Browse a folder: it is the first choice, with what is in it below.
    fn open(&mut self, folder: &str) {
        let shown = tilde(folder);
        self.filter = format!("{}/", shown.trim_end_matches('/'));
        self.listed = None;
        self.refresh();
    }

    /// Browse the folder above the one that is open, on the way back out.
    /// From the first list that is the folder the choice is in.
    fn go_up(&mut self) {
        let from = split_path(self.filter.trim())
            .map(|(open, _)| open)
            .or_else(|| self.chosen_folder().map(PathBuf::from));
        let Some(from) = from else { return };
        let Some(parent) = from.parent() else { return };
        self.open(&parent.to_string_lossy());
        let at = self
            .shown
            .iter()
            .position(|folder| Path::new(folder) == from);
        self.folder = match at {
            Some(at) => at,
            // A hidden folder is not in the listing, but you were in it.
            None if from.is_dir() => {
                let at = self.shown.len().min(1);
                self.shown.insert(at, from.to_string_lossy().into_owned());
                at
            }
            None => return,
        };
        self.follow_folder();
    }

    /// The folders that match what was typed. For a path that is the folder
    /// it names, then the folders it could go on to, anywhere on the disk.
    fn matches(&mut self) -> Result<Vec<String>, String> {
        let filter = self.filter.clone();
        let typed = filter.trim();
        if typed.is_empty() {
            return Ok(self.folders.clone());
        }
        let mut found = Vec::new();
        if let Some((parent, name)) = split_path(typed) {
            let named = if name.is_empty() {
                parent.clone()
            } else {
                parent.join(name)
            };
            if named.is_dir() {
                found.push(named.to_string_lossy().into_owned());
            }
            if !parent.is_dir() {
                return Ok(found);
            }
            if self.listed.as_ref().is_none_or(|(at, _)| *at != parent) {
                match list(&parent) {
                    Ok(entries) => self.listed = Some((parent.clone(), entries)),
                    // The folder itself can still be started in.
                    Err(_) if !found.is_empty() => return Ok(found),
                    Err(why) => return Err(format!("Cannot list {}: {why}", parent.display())),
                }
            }
            if let Some((_, entries)) = &self.listed {
                found.extend(
                    narrow(entries, name)
                        .into_iter()
                        .filter(|folder| Path::new(folder) != named),
                );
            }
            return Ok(found);
        }
        let terms: Vec<String> = typed
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        for folder in &self.folders {
            let shown = tilde(folder).to_lowercase();
            if terms.iter().all(|term| shown.contains(term)) {
                found.push(folder.clone());
            }
        }
        Ok(found)
    }

    fn chosen_folder(&self) -> Option<String> {
        self.shown.get(self.folder).cloned()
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
                let last = self.shown.len().saturating_sub(1);
                self.folder = (self.folder as isize + step).clamp(0, last as isize) as usize;
                self.follow_folder();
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
        // Start where the folder really is, which is what chose the floor.
        let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
        let Some((harness, _)) = self.harnesses.get(self.harness) else {
            self.field = Field::Folder;
            self.trouble = Some(none_offered(self.floor_name()));
            return Step::Stay;
        };
        let harness = *harness;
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
            if self.building.harnesses[harness].kind != "claude" {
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
            harness,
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
                self.refresh();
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
            KeyCode::Right if self.field == Field::Folder => {
                if let Some(folder) = self.chosen_folder() {
                    self.open(&folder);
                }
            }
            KeyCode::Left if self.field == Field::Folder => self.go_up(),
            KeyCode::Char('u') if control => match self.field {
                Field::Folder => {
                    self.filter.clear();
                    self.refresh();
                }
                Field::Task => self.task.clear(),
                _ => {}
            },
            KeyCode::Backspace => match self.field {
                Field::Folder => {
                    self.filter.pop();
                    self.refresh();
                }
                Field::Task => {
                    self.task.pop();
                }
                _ => {}
            },
            KeyCode::Char(c) if !control => match self.field {
                Field::Folder => {
                    self.filter.push(c);
                    self.refresh();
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

    /// A click focuses the field it lands on. On a folder it chooses it, and
    /// on the chosen folder it opens it. Returns whether it hit the dialog.
    pub fn click(&mut self, column: u16, row: u16) -> bool {
        let hit = self
            .hits
            .iter()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, field)| *field);
        if let Some(field) = hit {
            let focused = self.field == field;
            self.field = field;
            let (rows, first) = self.folder_rows;
            if field == Field::Folder && rows.contains(Position::new(column, row)) {
                let at = first + (row - rows.y) as usize;
                if let Some(folder) = self.shown.get(at).cloned() {
                    self.trouble = None;
                    if focused && at == self.folder {
                        self.open(&folder);
                    } else {
                        self.folder = at;
                        self.follow_folder();
                    }
                }
            }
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
        let room = area.height.saturating_sub(2);
        let folder_height = room
            .saturating_sub(OTHER_ROWS)
            .clamp(FOLDER_ROWS, FOLDER_ROWS_TALL);
        let height = room.min(OTHER_ROWS + folder_height);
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
                format!(
                    " New session · {} {} ",
                    Building::level(self.floor),
                    self.floor_name()
                ),
                Style::new().fg(ACCENT).bold(),
            ));
        let inner = block.inner(popup).inner(Margin::new(1, 0));
        frame.render_widget(block, popup);

        // A short pane gives up the blank rows and the persona's description,
        // so there are always folders to choose from.
        let short = height < OTHER_ROWS + FOLDER_ROWS;
        let (blank, persona_rows, task_rows) = if short { (0, 1, 1) } else { (1, 2, 2) };
        let folder_height = if short {
            inner.height.saturating_sub(6).min(FOLDER_ROWS)
        } else {
            folder_height
        };
        let [_, folder, harness, persona, task, _, hint, keys] = Layout::vertical([
            Constraint::Length(blank),
            Constraint::Length(folder_height),
            Constraint::Length(1),
            Constraint::Length(persona_rows),
            Constraint::Min(task_rows),
            Constraint::Length(blank),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .areas(inner);

        let folder_note = format!(
            "{} of {}",
            (self.folder + 1).min(self.shown.len()),
            self.shown.len()
        );
        // A long path keeps its end, which is the part that tells folders apart.
        let room = (inner.width as usize)
            .saturating_sub(LABEL_WIDTH as usize + folder_note.chars().count() + 2)
            .max(8);
        let mut folder_lines: Vec<Line> = Vec::new();
        if !self.filter.is_empty() {
            let cursor = if self.field == Field::Folder {
                "▏"
            } else {
                ""
            };
            folder_lines.push(Line::styled(
                tail(&format!("{}{cursor}", self.filter), room),
                Style::new().fg(ACCENT),
            ));
        }
        let above = folder_lines.len() as u16;
        // A short pane squeezes the field, so count the rows it really got.
        let rows = folder.height.saturating_sub(above).max(1) as usize;
        // Keep the choice in view, with what follows it under it.
        let first = self
            .folder
            .saturating_sub(rows - 1)
            .min(self.shown.len().saturating_sub(rows));
        self.folder_rows = (
            Rect::new(
                folder.x,
                folder.y + above,
                folder.width,
                folder.height.saturating_sub(above),
            ),
            first,
        );
        if self.shown.is_empty() {
            folder_lines.push(Line::styled(
                "no folder matches",
                Style::new().fg(crate::theme::DANGER),
            ));
        }
        folder_lines.extend(self.shown.iter().enumerate().skip(first).take(rows).map(
            |(index, folder)| {
                let style = if index == self.folder {
                    Style::new().bold()
                } else {
                    Style::new().fg(MUTED)
                };
                Line::styled(tail(&tilde(folder), room), style)
            },
        ));
        self.field_rows(
            frame,
            folder,
            Field::Folder,
            "Folder",
            folder_lines,
            &folder_note,
        );

        let harness_note = format!(
            "{} of {}",
            (self.harness + 1).min(self.harnesses.len()),
            self.harnesses.len()
        );
        let harness_line = match self.harnesses.get(self.harness) {
            Some((_, label)) => Line::styled(label.clone(), Style::new().bold()),
            None => Line::styled(
                format!("none on {}", self.floor_name()),
                Style::new().fg(crate::theme::DANGER),
            ),
        };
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
            (None, _) if self.floor != self.opened && self.field == Field::Folder => Line::styled(
                format!(
                    "This folder is on {}, so the session starts there, with that floor's harnesses.",
                    self.floor_name()
                ),
                Style::new().fg(MUTED),
            ),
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
        let mut help = vec![
            Span::styled("⏎", key),
            Span::styled(" start   ", text),
            Span::styled("tab", key),
            Span::styled(" next field   ", text),
            Span::styled("↑↓", key),
            Span::styled(" choose   ", text),
        ];
        if self.field == Field::Folder {
            help.extend([
                Span::styled("→", key),
                Span::styled(" open   ", text),
                Span::styled("←", key),
                Span::styled(" up   ", text),
            ]);
        }
        help.extend([Span::styled("esc", key), Span::styled(" cancel", text)]);
        frame.render_widget(Line::from(help), keys);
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
        assert_eq!(dialog.shown, [at("code/site")]);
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
        assert_eq!(dialog.shown, [root.join("work/api").to_string_lossy()]);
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

    #[test]
    fn any_folder_can_be_reached_by_browsing() {
        let root = tree("browse");
        std::fs::create_dir_all(root.join("code/herdr/plugins/argus")).expect("mkdir");
        std::fs::write(root.join("code/herdr/plugins/notes.txt"), "x").expect("write");
        let building = building(&root);
        let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let list = folders(&building, 0, &[], &[]);
        let mut dialog = Launcher::new(&building, 0, list, None).expect("opens");
        // In: the open folder is the first choice, and files are left out.
        dialog.key(key(KeyCode::Right));
        assert_eq!(dialog.shown, [at("code/herdr"), at("code/herdr/plugins")]);
        dialog.key(key(KeyCode::Down));
        dialog.key(key(KeyCode::Right));
        assert_eq!(
            dialog.shown,
            [at("code/herdr/plugins"), at("code/herdr/plugins/argus")]
        );
        // Out: the folder you came from stays chosen.
        dialog.key(key(KeyCode::Left));
        assert_eq!(dialog.chosen_folder(), Some(at("code/herdr/plugins")));
        dialog.key(key(KeyCode::Left));
        assert_eq!(dialog.chosen_folder(), Some(at("code/herdr")));
        assert_eq!(
            dialog.shown,
            [at("code"), at("code/herdr"), at("code/site")]
        );
        // A dot shows the hidden ones, and part of a name narrows.
        dialog.key(key(KeyCode::Char('.')));
        assert!(dialog.shown.contains(&at("code/.cache")));
        dialog.key(key(KeyCode::Backspace));
        dialog.key(key(KeyCode::Char('S')));
        assert_eq!(dialog.shown, [at("code/site")]);
        let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
            panic!("it starts");
        };
        assert_eq!(request.folder, root.join("code/site"));
        // All the way up is the root of the disk, and it stops there.
        for _ in 0..40 {
            dialog.key(key(KeyCode::Left));
        }
        assert_eq!(dialog.filter, "/");
        assert_eq!(dialog.shown[0], "/");
        assert!(dialog.shown.len() > 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_folder_of_another_floor_starts_there_under_its_account() {
        let root = tree("follow");
        let building = building(&root);
        let list = folders(&building, 0, &[], &[]);
        let mut dialog = Launcher::new(&building, 0, list, None).expect("opens");
        dialog.paste(&root.join("work/shop").to_string_lossy());
        let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
            panic!("it starts");
        };
        assert_eq!(request.floor, 1);
        assert_eq!(building.harnesses[request.harness].id, "claude-work");
        // Clearing the path goes back to the floor it was opened on.
        dialog.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(dialog.floor, 0);
        assert_eq!(building.harnesses[dialog.harnesses[0].0].id, "claude");
        // A floor with no harness draws, and refuses with the reason.
        std::fs::create_dir_all(root.join("attic/box")).expect("mkdir");
        dialog.paste(&root.join("attic/box").to_string_lossy());
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).expect("terminal");
        terminal
            .draw(|frame| dialog.draw(frame, frame.area()))
            .expect("draw");
        assert_eq!(dialog.key(key(KeyCode::Enter)), Step::Stay);
        assert!(
            dialog
                .trouble
                .as_deref()
                .is_some_and(|why| why.contains("No harness can start on attic")),
            "{:?}",
            dialog.trouble
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_click_chooses_a_folder_and_a_second_click_opens_it() {
        let root = tree("click");
        let building = building(&root);
        let at = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let list = folders(&building, 0, &[], &[]);
        for size in [(80, 14), (80, 24), (120, 50)] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(size.0, size.1))
                    .expect("terminal");
            let mut dialog = Launcher::new(&building, 0, list.clone(), None).expect("opens");
            let mut draw = |dialog: &mut Launcher| {
                terminal
                    .draw(|frame| dialog.draw(frame, frame.area()))
                    .expect("draw");
            };
            draw(&mut dialog);
            let (rows, _) = dialog.folder_rows;
            assert!(dialog.click(rows.x + 12, rows.y + 1));
            assert_eq!(dialog.chosen_folder(), Some(at("code/site")));
            dialog.click(rows.x + 12, rows.y + 1);
            assert_eq!(dialog.shown, [at("code/site")]);
            // The choices moved down a row, under what is typed.
            draw(&mut dialog);
            assert_eq!(dialog.folder_rows.0.y, rows.y + 1);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_link_or_dots_cannot_put_a_folder_under_another_floors_account() {
        let root = tree("links");
        let building = building(&root);
        std::os::unix::fs::symlink(root.join("code/site"), root.join("work/site")).expect("link");
        for way in ["work/site", "work/../code/site"] {
            let mut dialog = Launcher::new(&building, 1, Vec::new(), None).expect("opens");
            dialog.paste(&root.join(way).to_string_lossy());
            let Step::Start(request) = dialog.key(key(KeyCode::Enter)) else {
                panic!("it starts");
            };
            assert_eq!(request.floor, 0, "{way}");
            assert_eq!(building.harnesses[request.harness].id, "claude", "{way}");
            assert_eq!(request.folder, root.join("code/site"), "{way}");
        }
        // A floor whose root is itself a link keeps its folders.
        std::fs::create_dir_all(root.join("disk/box")).expect("mkdir");
        std::os::unix::fs::symlink(root.join("disk"), root.join("attic")).expect("link");
        assert_eq!(building.floor_of_real(&root.join("attic/box")), 2);
        assert_eq!(building.floor_of_real(&root.join("disk/box")), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_chosen_account_survives_a_path_through_another_floor() {
        let root = tree("account");
        let building = building(&root);
        let mut dialog = Launcher::new(&building, 0, Vec::new(), None).expect("opens");
        dialog.key(key(KeyCode::Tab));
        dialog.key(key(KeyCode::Down));
        dialog.key(key(KeyCode::BackTab));
        dialog.paste(&root.join("work/shop").to_string_lossy());
        assert_eq!(
            building.harnesses[dialog.harnesses[dialog.harness].0].id,
            "claude-work"
        );
        dialog.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        dialog.paste(&root.join("code/site").to_string_lossy());
        assert_eq!(
            building.harnesses[dialog.harnesses[dialog.harness].0].id,
            "codex"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn going_up_from_a_hidden_folder_keeps_it_chosen() {
        let root = tree("hidden");
        let building = building(&root);
        let mut dialog = Launcher::new(&building, 0, Vec::new(), None).expect("opens");
        let hidden = root.join("code/.cache");
        dialog.paste(&format!("{}//", hidden.display()));
        dialog.key(key(KeyCode::Left));
        assert_eq!(dialog.chosen_folder().map(PathBuf::from), Some(hidden));
        let _ = std::fs::remove_dir_all(root);
    }
}
