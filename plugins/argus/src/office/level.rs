//! Places in the building. Only local floors index the building file.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    Floor(usize),
    ServerRoom,
    Machine(usize),
}

/// A level under the server room: one machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Under {
    pub name: String,
    /// Its sessions are what it says now, not the last ones known.
    pub current: bool,
    /// A saved machine: a terminal can be opened on it from here.
    pub saved: bool,
    /// A saved machine whose herdr didn't answer the last time it was asked.
    pub unreachable: bool,
}

impl Level {
    pub fn adjacent(self, up: bool, floors: usize, machines: usize) -> Self {
        match (self, up) {
            (Self::Floor(n), true) if n + 1 < floors => Self::Floor(n + 1),
            (Self::Floor(0), false) => Self::ServerRoom,
            (Self::Floor(n), false) => Self::Floor(n - 1),
            (Self::ServerRoom, true) => Self::Floor(0),
            (Self::ServerRoom, false) if machines > 0 => Self::Machine(0),
            (Self::Machine(0), true) => Self::ServerRoom,
            (Self::Machine(n), true) => Self::Machine(n - 1),
            (Self::Machine(n), false) if n + 1 < machines => Self::Machine(n + 1),
            _ => self,
        }
    }
}

/// How the building on screen seats its sessions: what the arrow keys need to
/// move by position.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Seating {
    /// Desks side by side in one row. The same on every level.
    pub per_row: usize,
    /// Desks that fit on each level that is drawn. Sessions past that share
    /// the last desk.
    pub capacity: Vec<(Level, usize)>,
}

impl Seating {
    /// The desk a level's n-th session is drawn at, counted row by row.
    pub fn cell(&self, level: Level, index: usize) -> usize {
        let fits = self
            .capacity
            .iter()
            .find(|(drawn, _)| *drawn == level)
            .map_or(usize::MAX, |(_, fits)| *fits);
        index.min(fits.saturating_sub(1))
    }

    pub fn row(&self, level: Level, index: usize) -> usize {
        self.cell(level, index) / self.per_row.max(1)
    }

    pub fn column(&self, level: Level, index: usize) -> usize {
        self.cell(level, index) % self.per_row.max(1)
    }
}
