//! Selection and movement between desks, floors and machines.
use super::*;
impl Board {
    /// What the office calls a session's desk: the pane's id here, and the
    /// lane's own id on another machine, where pane ids repeat.
    pub(super) fn desk_key(lane: &Lane) -> &str {
        if lane.session.starts_with(MACHINE) {
            &lane.id
        } else {
            &lane.pane_id
        }
    }

    /// The levels under the server room, top down: what each is called and
    /// whether its sessions are current.
    pub fn underground_levels(&self) -> Vec<(String, bool)> {
        self.machine_levels
            .keys()
            .map(|key| {
                let stale = self.remotes.get(key).is_some_and(Remote::stale);
                (self.machine_label(key), !stale)
            })
            .collect()
    }

    pub(super) fn level_of(&self, lane: &Lane) -> Option<Level> {
        if let Some(floor) = lane.floor {
            return Some(Level::Floor(floor));
        }
        self.machine_levels
            .get(lane.under.as_deref()?)
            .copied()
            .map(Level::Machine)
    }

    pub fn selected_level(&self) -> Level {
        match &self.selected {
            Some(Selected::Floor(floor)) => Some(Level::Floor(*floor)),
            Some(Selected::Knock(_) | Selected::ServerRoom) => Some(Level::ServerRoom),
            Some(Selected::Machine(id)) => self.machine_levels.get(id).copied().map(Level::Machine),
            Some(Selected::Past(_)) => self
                .selected_past()
                .map(|session| Level::Floor(self.building.floor_of(session.cwd.as_deref()))),
            Some(Selected::Lane(_)) => self.selected_lane().and_then(|lane| self.level_of(lane)),
            None => None,
        }
        .unwrap_or_else(|| Level::Floor(self.zoom.unwrap_or_else(|| self.building.default_floor())))
    }

    /// Keep a free walker on the same machine even when the polling order changes.
    pub fn stand_on(&mut self, level: Level, desk: Option<usize>) {
        if let Some(index) = desk
            && let Some(pane) = self.desks_on(level).get(index)
        {
            self.select_pane(pane);
            return;
        }
        match level {
            Level::Floor(index) => self.select_floor(index),
            Level::ServerRoom => self.select(Selected::ServerRoom),
            Level::Machine(index) => {
                if let Some(id) = self.machine_levels.keys().nth(index) {
                    self.select(Selected::Machine(id.clone()));
                }
            }
        }
    }

    /// The floor's sessions in desk order, as the office seats them.
    pub(super) fn desks_on(&self, floor: Level) -> Vec<String> {
        let mut panes: Vec<String> = self
            .lanes
            .iter()
            .filter(|lane| lane.live.is_some() && self.level_of(lane) == Some(floor))
            .map(|lane| Self::desk_key(lane).to_owned())
            .collect();
        panes.sort();
        panes.dedup();
        panes
    }

    /// Where the selection stands on its level: the level's desks, and
    /// which of them is selected. None of them at the lift.
    fn whereabouts(&self) -> (Level, Vec<String>, Option<usize>) {
        let level = self.selected_level();
        let desks = self.desks_on(level);
        let at = self
            .selected_pane()
            .and_then(|pane| desks.iter().position(|desk| desk == pane));
        (level, desks, at)
    }

    /// One arrow press in the building: to the desk on that side, or to the
    /// row above or below. Past a row's right end is the lift, and past the
    /// top or bottom row is the next floor. A short row ends at its last
    /// desk, as a short line does in an editor.
    pub fn step(&mut self, way: Way) {
        let Some(seating) = self.seating.clone() else {
            return;
        };
        let (level, desks, at) = self.whereabouts();
        let row = |index: usize| seating.row(level, index);
        let last = desks.len().saturating_sub(1);
        let next = match (way, at) {
            (Way::Right, Some(index)) => {
                (index < last && row(index + 1) == row(index)).then_some(index + 1)
            }
            // The lift is against the right wall.
            (Way::Right, None) => return,
            (Way::Left, Some(index)) => {
                Some(index - usize::from(index > 0 && row(index - 1) == row(index)))
            }
            // Stepping out of the lift, the nearest desk ends the top row.
            (Way::Left, None) => desks.len().min(seating.per_row).checked_sub(1),
            (Way::Up, Some(index)) if row(index) > 0 => {
                Some(seating.cell(level, index) - seating.per_row)
            }
            (Way::Down, Some(index)) if row(index) < row(last) => {
                Some((seating.cell(level, index) + seating.per_row).min(seating.cell(level, last)))
            }
            (Way::Up | Way::Down, _) => return self.change_level(way == Way::Up),
        };
        match next {
            Some(index) => {
                self.select_pane(&desks[index]);
            }
            None => self.stand_on(level, None),
        }
    }

    /// To the level above or below. You arrive in the column you left, in
    /// the row nearest where you came from, or at the lift when you left
    /// from the lift. Without a building on screen it is the level itself.
    pub fn change_level(&mut self, up: bool) {
        let (level, here, at) = self.whereabouts();
        let next = level.adjacent(up, self.building.floors.len(), self.machine_levels.len());
        if next == level {
            return;
        }
        if self.zoom.is_some() {
            self.set_zoom(match next {
                Level::Floor(index) => Some(index),
                _ => None,
            });
        }
        let desks = self.desks_on(next).len();
        let column = self
            .seating
            .as_ref()
            .zip(at)
            .map(|(seating, index)| seating.column(level, index))
            // A level without desks has no column of its own.
            .or(self.column.filter(|_| here.is_empty()))
            // A machine's level is only its sessions: start at the first.
            .or(matches!(next, Level::Machine(_)).then_some(0));
        let desk = match (&self.seating, column) {
            (Some(seating), Some(column)) if desks > 0 => {
                let last = seating.cell(next, desks - 1);
                let row = if up { seating.row(next, desks - 1) } else { 0 };
                Some((row * seating.per_row + column).min(last))
            }
            (_, column) => column.filter(|_| desks > 0),
        };
        self.stand_on(next, desk);
        self.column = column;
    }
}

/// The way an arrow key points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Way {
    Left,
    Right,
    Up,
    Down,
}
