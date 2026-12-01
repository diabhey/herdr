use crate::docker::Resource;
use crossterm::event::KeyCode;
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;

#[derive(Clone)]
pub(crate) enum Target {
    Category(Resource),
    Item(Resource, String, String),
    View(char),
    Action(usize),
    Field(usize),
    Key(KeyCode),
    Content,
}

#[derive(Default)]
pub(crate) struct Hits(Vec<(Rect, Target)>);

impl Hits {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn add(&mut self, area: Rect, target: Target) {
        if !area.is_empty() {
            self.0.push((area, target));
        }
    }

    pub fn at(&self, x: u16, y: u16) -> Option<Target> {
        self.0
            .iter()
            .rev()
            .find(|(area, _)| area.contains(Position::new(x, y)))
            .map(|(_, target)| target.clone())
    }

    pub fn button(
        &mut self,
        frame: &mut Frame,
        remaining: &mut Rect,
        label: &str,
        style: Style,
        target: Target,
    ) {
        let line = Line::styled(label, style);
        let width = line.width() as u16;
        if width > remaining.width || remaining.height == 0 {
            return;
        }
        let area = Rect::new(remaining.x, remaining.y, width, 1);
        frame.render_widget(Paragraph::new(line), area);
        self.add(area, target);
        remaining.x += width;
        remaining.width -= width;
    }
}

pub(crate) fn row(area: Rect, index: usize) -> Rect {
    if index < usize::from(area.height) {
        Rect::new(area.x, area.y + index as u16, area.width, 1)
    } else {
        Rect::default()
    }
}
