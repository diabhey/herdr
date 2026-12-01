use crate::docker::{accent, muted, panel_block, Operation};
use crate::theme;
use anyhow::{ensure, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::*;

use crate::navigation::{row, Hits, Target};

#[derive(Clone, Copy)]
pub enum FormKind {
    Container,
    Compose,
    Pull,
    Volume,
    Network,
}

impl FormKind {
    fn title(self) -> &'static str {
        match self {
            Self::Container => "Run a container",
            Self::Compose => "Launch a Compose project",
            Self::Pull => "Pull an image",
            Self::Volume => "Create a Docker volume",
            Self::Network => "Create a Docker network",
        }
    }

    fn fields(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Container => &[
                ("Image", "nginx:alpine"),
                ("Name", "optional"),
                ("Publish", "127.0.0.1:8080:80"),
                ("Volume", "my-data:/data"),
                ("Network", "optional"),
                ("Env file", "./.env"),
            ],
            Self::Compose => &[
                ("Compose file", "./compose.yaml"),
                ("Project name", "optional"),
            ],
            Self::Pull => &[("Image", "nginx:alpine")],
            Self::Volume => &[("Name", "app-data"), ("Driver", "local")],
            Self::Network => &[("Name", "app-net"), ("Driver", "bridge")],
        }
    }
}

pub struct Form {
    kind: FormKind,
    values: Vec<String>,
    selected: usize,
    error: Option<String>,
}

pub enum FormAction {
    Close,
    Run(Operation),
}

impl Form {
    pub fn new(kind: FormKind) -> Self {
        let mut values = vec![String::new(); kind.fields().len()];
        if matches!(kind, FormKind::Compose) {
            if let Some(path) = [
                "compose.yaml",
                "compose.yml",
                "docker-compose.yml",
                "docker-compose.yaml",
            ]
            .into_iter()
            .find(|file| std::path::Path::new(file).is_file())
            {
                values[0] = path.into();
            }
        }
        Self {
            kind,
            values,
            selected: 0,
            error: None,
        }
    }

    pub fn handle(&mut self, key: KeyEvent) -> Option<FormAction> {
        self.error = None;
        match key.code {
            KeyCode::Esc => return Some(FormAction::Close),
            KeyCode::Up | KeyCode::BackTab => {
                self.selected = (self.selected + self.values.len() - 1) % self.values.len()
            }
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % self.values.len(),
            KeyCode::Backspace => {
                self.values[self.selected].pop();
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.values[self.selected].clear()
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control() =>
            {
                self.values[self.selected].push(c);
            }
            KeyCode::Enter => match self.operation() {
                Ok(operation) => return Some(FormAction::Run(operation)),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.selected = 0;
                }
            },
            _ => {}
        }
        None
    }

    fn operation(&self) -> Result<Operation> {
        let value = |index: usize| self.values[index].trim();
        let target = value(0);
        let mut args = Vec::<String>::new();
        let label = match self.kind {
            FormKind::Container => {
                ensure!(
                    !target.is_empty()
                        && !target.starts_with('-')
                        && !target.contains(char::is_whitespace),
                    "Enter an image reference such as nginx:alpine."
                );
                args.extend(["run", "--detach"].map(str::to_owned));
                for (index, flag) in ["--name", "--publish", "--volume", "--network", "--env-file"]
                    .iter()
                    .enumerate()
                {
                    let content = value(index + 1);
                    if !content.is_empty() {
                        args.push(format!("{flag}={content}"));
                    }
                }
                args.push(target.into());
                format!(
                    "Run {}",
                    if value(1).is_empty() {
                        target
                    } else {
                        value(1)
                    }
                )
            }
            FormKind::Compose => {
                ensure!(
                    !target.is_empty() && target != "-",
                    "Enter a Compose file path."
                );
                args.extend(["compose".into(), format!("--file={target}")]);
                if !value(1).is_empty() {
                    args.push(format!("--project-name={}", value(1)));
                }
                args.extend(["up", "--detach"].map(str::to_owned));
                format!(
                    "Launch Compose {}",
                    if value(1).is_empty() {
                        target
                    } else {
                        value(1)
                    }
                )
            }
            FormKind::Pull => {
                ensure!(
                    !target.is_empty()
                        && !target.starts_with('-')
                        && !target.contains(char::is_whitespace),
                    "Enter an image reference such as nginx:alpine."
                );
                args.extend(["image".into(), "pull".into(), target.into()]);
                format!("Pull {target}")
            }
            FormKind::Volume | FormKind::Network => {
                ensure!(
                    !target.is_empty()
                        && !target.starts_with('-')
                        && !target.contains(char::is_whitespace),
                    "Enter a Docker resource name."
                );
                let resource = if matches!(self.kind, FormKind::Volume) {
                    "volume"
                } else {
                    "network"
                };
                args.extend([resource, "create"].map(str::to_owned));
                if !value(1).is_empty() {
                    args.push(format!("--driver={}", value(1)));
                }
                args.push(target.into());
                format!("Create {resource} {target}")
            }
        };
        Ok(Operation::new(label, args))
    }

    pub fn select_field(&mut self, field: usize) {
        if field < self.values.len() {
            self.selected = field;
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, context: &str, busy: bool, hits: &mut Hits) {
        let height = (self.values.len() as u16 * 2 + 7).min(area.height);
        let width = 72.min(area.width);
        let rect = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        let block = panel_block(self.kind.title(), theme::ACCENT);
        let inner = block.inner(rect);
        frame.render_widget(Clear, rect);
        frame.render_widget(block, rect);
        let [inner, mut buttons] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
        let columns = usize::from(inner.width.saturating_sub(16));
        let mut lines = vec![
            Line::styled(format!("Docker context  {context}"), muted()),
            Line::raw(""),
        ];
        let mut cursor = None;
        let scroll = (3 + self.selected * 2).saturating_sub(usize::from(inner.height));
        for (index, ((label, placeholder), value)) in
            self.kind.fields().iter().zip(&self.values).enumerate()
        {
            if index == self.selected && columns > 0 {
                let tail = visible_tail(value, columns.saturating_sub(1));
                let x = 16 + Line::raw(tail).width() as u16;
                let y = lines.len().saturating_sub(scroll) as u16;
                if x < inner.width && y < inner.height {
                    cursor = Some((inner.x + x, inner.y + y));
                }
            }
            if let Some(y) = lines.len().checked_sub(scroll) {
                hits.add(row(inner, y), Target::Field(index));
            }
            let label_style = if index == self.selected {
                accent()
            } else {
                muted()
            };
            let value_span = if value.is_empty() {
                Span::styled(*placeholder, muted())
            } else {
                Span::raw(visible_tail(value, columns.saturating_sub(1)))
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{label:<16}"), label_style),
                value_span,
            ]));
            lines.push(Line::raw(""));
        }
        if let Some(error) = &self.error {
            lines.push(Line::styled(error, Style::new().fg(theme::DANGER)));
        } else if busy {
            lines.push(Line::styled(
                "Another Docker operation is running.",
                Style::new().fg(theme::WARN),
            ));
        }
        hits.button(
            frame,
            &mut buttons,
            " Enter Submit ",
            theme::selected(),
            Target::Key(KeyCode::Enter),
        );
        hits.button(
            frame,
            &mut buttons,
            " Esc Cancel ",
            muted(),
            Target::Key(KeyCode::Esc),
        );
        frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), inner);
        if let Some(cursor) = cursor {
            frame.set_cursor_position(cursor);
        }
    }
}

fn visible_tail(value: &str, width: usize) -> &str {
    let mut start = 0;
    while Line::raw(&value[start..]).width() > width {
        start += value[start..].chars().next().unwrap().len_utf8();
    }
    &value[start..]
}
