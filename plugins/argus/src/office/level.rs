//! Places in the building. Only local floors index the building file.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    Floor(usize),
    ServerRoom,
    Machine(usize),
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
