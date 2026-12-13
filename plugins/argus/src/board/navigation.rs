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

    /// Walk along the floor: to the next desk (`+1`) or the one before
    /// (`-1`). Past the last desk is the lift, where the floor is selected.
    pub(super) fn walk(&mut self, step: isize) {
        let floor = self.selected_level();
        // Nothing to walk to in the server room.
        if floor == Level::ServerRoom {
            return;
        }
        let desks = self.desks_on(floor);
        let at = self
            .selected_pane()
            .and_then(|pane| desks.iter().position(|desk| desk == pane));
        let next = match (at, step > 0) {
            (Some(index), true) => (index + 1 < desks.len()).then_some(index + 1),
            (Some(index), false) => Some(index.saturating_sub(1)),
            (None, true) => None,
            (None, false) => desks.len().checked_sub(1),
        };
        match next {
            Some(index) => {
                self.select_pane(&desks[index]);
            }
            None => self.stand_on(floor, None),
        }
    }

    pub(super) fn floor_step(&mut self, step: isize) {
        let next = self.selected_level().adjacent(
            step > 0,
            self.building.floors.len(),
            self.machine_levels.len(),
        );
        if self.zoom.is_some() {
            self.set_zoom(match next {
                Level::Floor(index) => Some(index),
                _ => None,
            });
        }
        self.stand_on(next, matches!(next, Level::Machine(_)).then_some(0));
    }
}
