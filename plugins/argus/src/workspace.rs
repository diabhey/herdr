//! The Docker screen: inventory, details, the live map and the create forms.

use crate::docker;
use crate::form::{Form, FormAction};
use crate::navigation::{Hits, Target};
use crate::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::prelude::*;
use ratatui::widgets::Block;
use std::process::Command;

pub struct Workspace {
    pub docker: docker::App,
    form: Option<Form>,
    hits: Hits,
}

/// What a key or click on the Docker screen asks of the app.
pub enum Request {
    Stay,
    Quit,
    /// Run this interactively with the terminal handed over, e.g. a container shell.
    Shell(Command),
}

impl Workspace {
    pub fn new() -> Self {
        Self {
            docker: docker::App::new(),
            form: None,
            hits: Hits::default(),
        }
    }

    /// Typing into a form, filter or modal: keys belong to it, not to navigation.
    pub fn editing(&self) -> bool {
        self.form.is_some() || self.docker.is_editing()
    }

    /// Nothing open on the Docker screen, so Esc can leave it.
    pub fn at_top(&self) -> bool {
        self.form.is_none() && self.docker.at_top()
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        frame.render_widget(
            Block::new().style(Style::new().fg(theme::WORK_FG).bg(theme::WORK_BG)),
            area,
        );
        docker::draw(frame, &mut self.docker, area, &mut self.hits);
        if let Some(form) = &self.form {
            self.hits.clear();
            form.draw(
                frame,
                area,
                self.docker.context(),
                self.docker.is_busy(),
                &mut self.hits,
            );
        }
    }

    pub fn handle(&mut self, key: KeyEvent) -> Request {
        let editing = self.editing();
        if let Some(form) = &mut self.form {
            match form.handle(key) {
                Some(FormAction::Close) => self.form = None,
                Some(FormAction::Run(operation)) if !self.docker.is_busy() => {
                    self.form = None;
                    self.docker.run(operation);
                }
                _ => {}
            }
        } else if key.code == KeyCode::Char('q') && !editing {
            return Request::Quit;
        } else if let Some(kind) = self.docker.form_for_key(key.code) {
            self.form = Some(Form::new(kind));
        } else if let Some(shell) = self.docker.handle(key) {
            return Request::Shell(shell);
        }
        Request::Stay
    }

    pub fn mouse(&mut self, mouse: MouseEvent) -> Request {
        let target = self.hits.at(mouse.column, mouse.row);
        let key = match (mouse.kind, target) {
            (MouseEventKind::Down(MouseButton::Left), Some(target)) => match target {
                Target::Category(resource) => {
                    self.docker.open_category(resource);
                    None
                }
                Target::Item(resource, id, name) => {
                    self.docker.click_item(resource, &id, &name);
                    None
                }
                Target::View(view) => {
                    self.docker.choose_view(view);
                    None
                }
                Target::Action(index) => {
                    self.docker.select_action(index);
                    Some(KeyCode::Enter)
                }
                Target::Field(index) => {
                    if let Some(form) = &mut self.form {
                        form.select_field(index);
                    }
                    None
                }
                Target::Key(code) => Some(code),
                Target::Content => None,
            },
            (kind @ (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown), Some(target)) => {
                let delta = if kind == MouseEventKind::ScrollUp {
                    -1
                } else {
                    1
                };
                match target {
                    Target::Category(resource) | Target::Item(resource, ..) => {
                        self.docker.wheel(Some(resource), delta)
                    }
                    Target::Content => self.docker.wheel(None, delta * 3),
                    _ => {}
                }
                None
            }
            _ => None,
        };
        match key {
            Some(code) => self.handle(KeyEvent::new(code, KeyModifiers::NONE)),
            None => Request::Stay,
        }
    }
}
