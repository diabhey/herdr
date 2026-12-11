//! The room's floor plan in pixels (one column wide, half a row tall): the
//! back wall, rows of two-desk tables on the left, open floor on the right,
//! where furniture stands and idle agents gather. Also where people may walk.

use crate::office::catalog::{self, Kind};
use crate::office::engine::Piece;
use std::collections::VecDeque;

pub const ROOM_W: i32 = 120;
pub const WALL_H: i32 = 10;
/// Feet can't go higher than this, so heads stay off the wall.
pub const WALK_TOP: i32 = WALL_H + 4;

pub const DESK_W: i32 = 10;
pub const TABLE_W: i32 = 2 * DESK_W;
pub const TABLES_PER_ROW: i32 = 3;
pub const DESKS_PER_ROW: i32 = 2 * TABLES_PER_ROW;
const T_X0: i32 = 4;
const T_DX: i32 = 23;
/// The back edge of the first row of tables.
pub const ROW_Y0: i32 = 14;
pub const ROW_DY: i32 = 16;
/// Everything right of this is open floor.
pub const FLOOR_X0: i32 = T_X0 + (TABLES_PER_ROW - 1) * T_DX + TABLE_W + 4;

/// Where new agents walk in.
pub const ENTRY: (i32, i32) = (0, WALK_TOP + 1);

#[derive(Clone, Copy, Debug)]
pub struct Desk {
    /// The desk's middle column.
    pub cx: i32,
    /// The table's back edge.
    pub y: i32,
}

impl Desk {
    pub fn at(index: usize) -> Desk {
        let index = index as i32;
        let row = index / DESKS_PER_ROW;
        let table = (index % DESKS_PER_ROW) / 2;
        let side = index % 2;
        Desk {
            cx: T_X0 + table * T_DX + side * DESK_W + DESK_W / 2,
            y: ROW_Y0 + row * ROW_DY,
        }
    }

    /// Where its agent sits: feet position.
    pub fn seat(self) -> (i32, i32) {
        (self.cx, self.y + 8)
    }

    /// Clickable area: the table half, the chair and the labels.
    pub fn bounds(self) -> (i32, i32, i32, i32) {
        (self.cx - DESK_W / 2, self.y - 4, DESK_W, 16)
    }

    /// The cell row of the name label.
    pub fn label_row(self) -> i32 {
        (self.y + 10) / 2
    }
}

/// The room for this office with this many desks: (desks shown, depth).
/// At least two rows of desks, and as many as the agents need.
pub fn size(level_depth: i32, highest_desk: Option<usize>) -> (usize, i32) {
    let needed = highest_desk.map_or(0, |desk| desk + 1) as i32;
    let rows = ((needed + DESKS_PER_ROW - 1) / DESKS_PER_ROW).max(2);
    let depth = level_depth.max(desk_rows_end(rows as usize * DESKS_PER_ROW as usize) + 4);
    ((rows * DESKS_PER_ROW) as usize, depth)
}

/// Below this, the left side of the room belongs to the desks.
pub fn desk_rows_end(desks: usize) -> i32 {
    let rows = ((desks as i32 + DESKS_PER_ROW - 1) / DESKS_PER_ROW).max(1);
    ROW_Y0 + (rows - 1) * ROW_DY + 14
}

// ---------- furniture ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pose {
    Stand,
    Sit,
    /// Ping-pong, arcade: holding something.
    Play,
}

#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub dx: i32,
    pub dy: i32,
    pub pose: Pose,
}

const fn stand(dx: i32, dy: i32) -> Spot {
    Spot {
        dx,
        dy,
        pose: Pose::Stand,
    }
}
const fn sit(dx: i32, dy: i32) -> Spot {
    Spot {
        dx,
        dy,
        pose: Pose::Sit,
    }
}
const fn play(dx: i32, dy: i32) -> Spot {
    Spot {
        dx,
        dy,
        pose: Pose::Play,
    }
}

const COOLER_SPOTS: &[Spot] = &[stand(-3, 7), stand(5, 7)];
const WHITEBOARD_SPOTS: &[Spot] = &[stand(2, 10), stand(6, 11), stand(10, 10)];
const SOFA_SPOTS: &[Spot] = &[sit(3, 4), sit(7, 4), sit(11, 4)];
const BEANBAG_SPOTS: &[Spot] = &[sit(2, 2)];
const COFFEE_SPOTS: &[Spot] = &[stand(2, 12), stand(-3, 10)];
const AQUARIUM_SPOTS: &[Spot] = &[stand(3, 10), stand(8, 10)];
const PINGPONG_SPOTS: &[Spot] = &[play(-3, 4), play(18, 4)];
const ARCADE_SPOTS: &[Spot] = &[play(2, 14)];

pub struct Shape {
    pub w: i32,
    pub h: i32,
    /// People walk over it (rugs).
    pub flat: bool,
    pub spots: &'static [Spot],
}

pub fn shape(item: &str) -> Shape {
    let (w, h, flat, spots): (i32, i32, bool, &'static [Spot]) = match item {
        "bigplant" => (3, 5, false, &[]),
        "floorlamp" => (3, 8, false, &[]),
        "rug" => (14, 6, true, &[]),
        "bookshelf" => (6, 9, false, &[]),
        "cooler" => (3, 7, false, COOLER_SPOTS),
        "whiteboard" => (12, 7, false, WHITEBOARD_SPOTS),
        "sofa" => (14, 5, false, SOFA_SPOTS),
        "beanbag" => (5, 3, false, BEANBAG_SPOTS),
        "coffee" => (5, 9, false, COFFEE_SPOTS),
        "aquarium" => (12, 7, false, AQUARIUM_SPOTS),
        "pingpong" => (16, 5, false, PINGPONG_SPOTS),
        "arcade" => (5, 10, false, ARCADE_SPOTS),
        "clock" => (7, 2, true, &[]),
        "art" => (4, 6, true, &[]),
        _ => (3, 3, false, &[]),
    };
    Shape { w, h, flat, spots }
}

pub fn is_wall(item: &str) -> bool {
    catalog::item_by_id(item).is_some_and(|item| item.kind == Kind::Wall)
}

/// Where wall pieces hang.
pub fn wall_y(item: &str) -> i32 {
    if item == "clock" { 2 } else { 1 }
}

/// Windows (or, in the garage, the roll-up door): wall pieces keep clear.
pub fn windows(garage: bool) -> Vec<(i32, i32)> {
    if garage {
        vec![(88, 26)]
    } else {
        vec![(8, 15), (52, 15), (96, 15)]
    }
}

fn overlaps(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

pub fn piece_rect(piece: &Piece) -> (i32, i32, i32, i32) {
    let shape = shape(&piece.item);
    (piece.x, piece.y, shape.w, shape.h)
}

/// Can `item` stand at (x, y) among the other placed pieces?
pub fn fits(
    item: &str,
    x: i32,
    y: i32,
    depth: i32,
    desk_rows_end: i32,
    garage: bool,
    others: &[&Piece],
) -> bool {
    let shape = shape(item);
    let rect = (x, y, shape.w, shape.h);
    if is_wall(item) {
        return y == wall_y(item)
            && x >= 1
            && x + shape.w < ROOM_W
            && windows(garage)
                .iter()
                .all(|(wx, ww)| !overlaps(rect, (*wx - 1, 0, ww + 2, WALL_H)))
            && others
                .iter()
                .filter(|other| is_wall(&other.item))
                .all(|other| !overlaps(rect, grow(piece_rect(other), 1)));
    }
    if x < 1 || x + shape.w > ROOM_W - 1 || y < WALK_TOP - 2 || y + shape.h > depth - 1 {
        return false;
    }
    // Keep clear of the desks, their chairs and the walkway in front of them.
    if x < FLOOR_X0 - 2 && y < desk_rows_end {
        return false;
    }
    // Leave room to use it: its spots must be on the floor.
    for spot in shape.spots {
        let (sx, sy) = (x + spot.dx, y + spot.dy);
        if !(1..ROOM_W - 1).contains(&sx)
            || sy >= depth
            || (sx < FLOOR_X0 - 2 && sy < desk_rows_end)
        {
            return false;
        }
    }
    others
        .iter()
        .filter(|other| !is_wall(&other.item))
        .filter(|other| shape.flat == self::shape(&other.item).flat)
        .all(|other| !overlaps(rect, grow(piece_rect(other), 1)))
}

fn grow(rect: (i32, i32, i32, i32), by: i32) -> (i32, i32, i32, i32) {
    (rect.0 - by, rect.1 - by, rect.2 + 2 * by, rect.3 + 2 * by)
}

/// The first free place for `item`, scanning the open floor (or the wall).
pub fn free_place(
    item: &str,
    depth: i32,
    desk_rows_end: i32,
    garage: bool,
    others: &[&Piece],
) -> Option<(i32, i32)> {
    if is_wall(item) {
        let y = wall_y(item);
        return (1..ROOM_W)
            .find(|x| fits(item, *x, y, depth, desk_rows_end, garage, others))
            .map(|x| (x, y));
    }
    let mut ys: Vec<i32> = (WALK_TOP..depth).step_by(2).collect();
    ys.sort_by_key(|y| *y);
    for y in ys {
        for x in (FLOOR_X0..ROOM_W).step_by(2) {
            if fits(item, x, y, depth, desk_rows_end, garage, others) {
                return Some((x, y));
            }
        }
    }
    for y in (WALK_TOP..depth).step_by(2) {
        for x in (1..ROOM_W).step_by(2) {
            if fits(item, x, y, depth, desk_rows_end, garage, others) {
                return Some((x, y));
            }
        }
    }
    None
}

// ---------- walking ----------

/// Where feet may stand.
pub struct Grid {
    w: i32,
    h: i32,
    blocked: Vec<bool>,
}

impl Grid {
    pub fn new(depth: i32, desks: usize, pieces: &[&Piece]) -> Grid {
        let mut grid = Grid {
            w: ROOM_W,
            h: depth,
            blocked: vec![false; (ROOM_W * depth) as usize],
        };
        grid.block(0, 0, ROOM_W, WALK_TOP);
        grid.block(0, depth - 1, ROOM_W, 1);
        for table in 0..desks.div_ceil(2) {
            let desk = Desk::at(table * 2);
            grid.block(desk.cx - DESK_W / 2 - 2, desk.y - 1, TABLE_W + 4, 7);
        }
        for piece in pieces.iter().filter(|piece| !is_wall(&piece.item)) {
            let shape = shape(&piece.item);
            if !shape.flat {
                // Feet are the bottom of a person: they can stand just above
                // the bottom edge, but not inside or right below the top.
                grid.block(piece.x - 2, piece.y + 2, shape.w + 4, shape.h - 1);
            }
        }
        grid
    }

    fn block(&mut self, x: i32, y: i32, w: i32, h: i32) {
        for py in y.max(0)..(y + h).min(self.h) {
            for px in x.max(0)..(x + w).min(self.w) {
                self.blocked[(py * self.w + px) as usize] = true;
            }
        }
    }

    pub fn free(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.w && y < self.h && !self.blocked[(y * self.w + x) as usize]
    }

    /// A walk from `from` to `to`, one pixel a step, without `from`. Walls are
    /// crossed only at the very start (someone standing in a spot) and end
    /// (a seat inside a sofa). Empty when there is no way.
    pub fn path(&self, from: (i32, i32), to: (i32, i32)) -> VecDeque<(i32, i32)> {
        if from == to || !self.inside(to) {
            return VecDeque::new();
        }
        let index = |(x, y): (i32, i32)| (y * self.w + x) as usize;
        let mut came = vec![u32::MAX; (self.w * self.h) as usize];
        let start = (from.0.clamp(0, self.w - 1), from.1.clamp(0, self.h - 1));
        came[index(start)] = index(start) as u32;
        let mut queue = VecDeque::from([start]);
        // Leaving a blocked start or entering a blocked goal is fine for a few steps.
        let near = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() + (a.1 - b.1).abs() <= 6;
        let start_stuck = !self.free(start.0, start.1);
        let goal_inside = !self.free(to.0, to.1);
        while let Some(at) = queue.pop_front() {
            if at == to {
                let mut path = VecDeque::new();
                let mut step = at;
                while step != start {
                    path.push_front(step);
                    let previous = came[index(step)] as i32;
                    step = (previous % self.w, previous / self.w);
                }
                if start != from {
                    path.push_front(start);
                }
                return path;
            }
            // Prefer straight lines: horizontal first, then vertical.
            let dx = (to.0 - at.0).signum();
            let dy = (to.1 - at.1).signum();
            let mut steps = [(dx, 0), (0, dy), (1, 0), (-1, 0), (0, 1), (0, -1)];
            if (to.1 - at.1).abs() > (to.0 - at.0).abs() {
                steps.swap(0, 1);
            }
            for (sx, sy) in steps {
                if sx == 0 && sy == 0 {
                    continue;
                }
                let next = (at.0 + sx, at.1 + sy);
                if !self.inside(next) || came[index(next)] != u32::MAX {
                    continue;
                }
                let passable = self.free(next.0, next.1)
                    || (goal_inside && near(next, to))
                    || (start_stuck && near(next, start));
                if !passable {
                    continue;
                }
                came[index(next)] = index(at) as u32;
                queue.push_back(next);
            }
        }
        VecDeque::new()
    }

    fn inside(&self, (x, y): (i32, i32)) -> bool {
        x >= 0 && y >= 0 && x < self.w && y < self.h
    }
}

/// Four loose chat circles on the open floor, for idle agents with no
/// furniture to use: (group, x, y) for each place in a circle.
pub fn circle_spots(depth: i32, grid: &Grid) -> Vec<(usize, i32, i32)> {
    let open = ROOM_W - FLOOR_X0;
    let centres = [
        (FLOOR_X0 + open / 4, WALK_TOP + (depth - WALK_TOP) / 4),
        (
            FLOOR_X0 + open * 3 / 4,
            WALK_TOP + (depth - WALK_TOP) / 4 + 2,
        ),
        (
            FLOOR_X0 + open / 4 + 2,
            WALK_TOP + (depth - WALK_TOP) * 2 / 3,
        ),
        (
            FLOOR_X0 + open * 3 / 4,
            WALK_TOP + (depth - WALK_TOP) * 2 / 3 + 2,
        ),
    ];
    let mut spots = Vec::new();
    for (group, (cx, cy)) in centres.into_iter().enumerate() {
        for (dx, dy) in [(-5, 0), (5, 0), (0, -3), (0, 3)] {
            let (x, y) = (cx + dx, cy + dy);
            if grid.free(x, y) && grid.free(x, y - 3) {
                spots.push((group, x, y));
            }
        }
    }
    spots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desks_sit_in_rows_of_three_tables() {
        assert_eq!(Desk::at(0).cx, 9);
        assert_eq!(Desk::at(1).cx, 19);
        assert_eq!(Desk::at(2).cx, 32);
        assert_eq!(Desk::at(6).y, ROW_Y0 + ROW_DY);
        assert!(Desk::at(5).cx + DESK_W / 2 < FLOOR_X0);
    }

    #[test]
    fn rooms_grow_deeper_with_more_agents() {
        assert_eq!(size(48, None), (12, 48));
        let (desks, depth) = size(48, Some(14));
        assert_eq!(desks, 18);
        assert!(depth > 48);
    }

    #[test]
    fn people_walk_around_tables() {
        let grid = Grid::new(46, 12, &[]);
        let path = grid.path(ENTRY, (100, 30));
        assert!(!path.is_empty());
        assert_eq!(path.back(), Some(&(100, 30)));
        assert!(path.iter().all(|(x, y)| grid.free(*x, *y)));
        let seat = Desk::at(7).seat();
        let path = grid.path(ENTRY, seat);
        assert_eq!(path.back(), Some(&seat));
    }

    #[test]
    fn furniture_keeps_off_desks_and_other_pieces() {
        let sofa = Piece {
            uid: 1,
            item: "sofa".into(),
            x: 80,
            y: 20,
            placed: true,
        };
        assert!(fits("sofa", 80, 20, 46, 44, false, &[]));
        assert!(!fits("sofa", 80, 22, 46, 44, false, &[&sofa]));
        assert!(fits("rug", 80, 22, 46, 44, false, &[&sofa]));
        assert!(!fits("sofa", 10, 20, 46, 44, false, &[]));
        assert!(fits("clock", 30, 2, 46, 44, false, &[]));
        assert!(
            !fits("clock", 10, 2, 46, 44, false, &[]),
            "not over a window"
        );
        assert!(free_place("pingpong", 46, 44, false, &[&sofa]).is_some());
    }
}
