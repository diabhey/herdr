//! Movement runs on fixed simulation ticks. Drawing only reads the current pose.
use super::{Level, Plan, basement, paint};

type Point = (i32, i32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Space {
    pub level: Level,
    pub plan: Option<Plan>,
    pub width: i32,
    pub desks: usize,
}

impl Space {
    fn landing(self, stairs: bool) -> Point {
        match self.plan {
            None => basement::VISITOR,
            Some(plan) => {
                let (x, y) = plan.lift().unwrap_or((self.width - 3, plan.wall + 12));
                (
                    if stairs {
                        plan.stairs().map_or(x, |p| p.0)
                    } else {
                        x
                    },
                    y + 1,
                )
            }
        }
    }

    fn destination(self, desk: Option<usize>) -> Point {
        match (self.plan, desk) {
            (Some(plan), Some(index)) => plan.beside(index),
            _ => self.landing(false),
        }
    }

    // Feet stay in the aisle in front of each row, the gap beside each desk,
    // which runs from the top row to the bottom one, or the side passage.
    // Each step is checked, even on a repeated key.
    fn walkable(self, (x, y): Point) -> bool {
        if !(2..=self.width - 3).contains(&x) {
            return false;
        }
        let Some(plan) = self.plan else {
            return y == basement::VISITOR.1;
        };
        let row = (y - plan.wall).div_euclid(plan.pod_h);
        let last = plan.pod(plan.capacity() - 1).seat().1 + 1;
        if y < plan.wall + 8 || y > last {
            return false;
        }
        let offset = (y - plan.wall) % plan.pod_h;
        if x == self.width - 3 || offset == 13 {
            return true;
        }
        // Keep clear of the chair, desk and the group of agents.
        let pod = plan.pod(row as usize * plan.per_row + plan.column(x));
        x >= pod.x + 23
    }

    fn nearby(self, (x, y): Point) -> Option<usize> {
        let plan = self.plan?;
        let row = (y - plan.wall).div_euclid(plan.pod_h).max(0) as usize;
        let index = row * plan.per_row + plan.column(x);
        let pod = plan.pod(index);
        (index < self.desks
            && (pod.x + 1..pod.x + super::floor::POD_W - 2).contains(&x)
            && (y - pod.seat().1).abs() <= 2)
            .then_some(index)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Motion {
    #[default]
    Still,
    Walking,
    Free,
    Waiting,
    Riding(u8),
    Climbing(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Avatar {
    pub space: Space,
    pub feet: Point,
    motion: Motion,
}

#[derive(Default)]
pub(super) struct Navigation {
    pub avatar: Option<Avatar>,
    goal: Option<(Space, Option<usize>)>,
    pub stairs: bool,
    stride_ticks: u8,
}

impl Navigation {
    pub fn aim(&mut self, space: Space, desk: Option<usize>, reset: bool) {
        let goal = (space, desk);
        if reset || self.avatar.is_none() {
            self.avatar = Some(Avatar {
                space,
                feet: space.destination(desk),
                motion: Motion::Still,
            });
            self.stairs = false;
        } else if let Some(person) = &mut self.avatar {
            if person.space.level == space.level {
                if person.space.plan != space.plan {
                    person.feet = space.destination(desk);
                    person.motion = Motion::Still;
                }
                person.space = space;
                if matches!(
                    person.motion,
                    Motion::Riding(_) | Motion::Climbing(_) | Motion::Waiting
                ) {
                    person.motion = Motion::Still;
                }
                self.stairs = false;
            }
            if person.motion == Motion::Free && self.goal != Some(goal) {
                person.motion = Motion::Still;
            }
        }
        self.goal = Some(goal);
    }

    pub fn nudge(&mut self, dx: i32, dy: i32) -> Option<(Level, Option<usize>)> {
        let person = self.avatar.as_mut()?;
        if matches!(person.motion, Motion::Riding(_) | Motion::Climbing(_)) {
            return None;
        }
        let start = person.feet;
        for _ in 0..3 {
            let next = (person.feet.0 + dx, person.feet.1 + dy);
            if !person.space.walkable(next) {
                break;
            }
            person.feet = next;
        }
        self.stride_ticks = if start == person.feet { 0 } else { 3 };
        person.motion = Motion::Free;
        let desk = person.space.nearby(person.feet);
        self.goal = Some((person.space, desk));
        Some((person.space.level, desk))
    }

    pub fn in_transit(&self) -> bool {
        self.avatar
            .is_some_and(|person| matches!(person.motion, Motion::Riding(_) | Motion::Climbing(_)))
    }

    pub fn tick(&mut self) {
        self.stride_ticks = self.stride_ticks.saturating_sub(1);
        let (Some(person), Some((target, desk))) = (&mut self.avatar, self.goal) else {
            return;
        };
        let transfer = person.space.level != target.level;
        match person.motion {
            Motion::Free => return,
            Motion::Waiting => {
                person.motion = Motion::Riding(4);
                return;
            }
            Motion::Riding(1) | Motion::Climbing(1) => {
                person.space = target;
                person.feet = target.landing(self.stairs);
                person.motion = Motion::Still;
                self.stairs = false;
                return;
            }
            Motion::Riding(n) => {
                person.motion = Motion::Riding(n - 1);
                return;
            }
            Motion::Climbing(n) => {
                person.motion = Motion::Climbing(n - 1);
                return;
            }
            _ => {}
        }
        let (tx, ty) = if transfer {
            person.space.landing(self.stairs)
        } else {
            target.destination(desk)
        };
        let (x, y) = person.feet;
        // To change rows, walk along the aisle to the gap the destination is
        // in, then straight up or down it.
        let waypoint = match person.space.plan {
            Some(plan) if y != ty => {
                let aisle = plan.wall + ((y - plan.wall) / plan.pod_h) * plan.pod_h + 13;
                if x == tx {
                    (x, ty)
                } else if y != aisle {
                    (x, aisle)
                } else {
                    (tx, y)
                }
            }
            _ => (tx, ty),
        };
        let stride = |from: i32, to: i32| from + (to - from).clamp(-5, 5);
        person.feet = (stride(x, waypoint.0), stride(y, waypoint.1));
        person.motion = if person.feet != (tx, ty) {
            Motion::Walking
        } else if !transfer {
            Motion::Still
        } else if self.stairs {
            Motion::Climbing(6)
        } else {
            Motion::Waiting
        };
    }

    pub fn walker<'a>(&self, level: Level, name: &'a str) -> (Option<paint::Walker<'a>>, bool) {
        let Some(person) = self.avatar else {
            return (None, false);
        };
        let riding = matches!(person.motion, Motion::Riding(_));
        let busy = riding
            && (level == person.space.level
                || self.goal.is_some_and(|(target, _)| target.level == level));
        let walker = (person.space.level == level).then(|| {
            let (mut x, mut y) = person.feet;
            if let Motion::Climbing(remaining) = person.motion {
                x += (6 - remaining as i32) / 2;
                y -= (6 - remaining as i32) / 2;
            }
            paint::Walker {
                x,
                y,
                name,
                moving: matches!(person.motion, Motion::Walking | Motion::Climbing(_))
                    || (person.motion == Motion::Free && self.stride_ticks > 0),
                riding,
            }
        });
        (walker, busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor(level: usize) -> Space {
        Space {
            level: Level::Floor(level),
            plan: Some(Plan::full(120, 6, 40)),
            width: 120,
            desks: 6,
        }
    }

    #[test]
    fn auto_walk_changes_rows_by_the_gap_beside_the_desk_and_stays_out_of_furniture() {
        let space = floor(0);
        let per_row = space.plan.unwrap().per_row;
        assert!((2..6).contains(&per_row), "the floor has rows to change");
        let mut nav = Navigation::default();
        nav.aim(space, Some(0), false);
        let walk = |nav: &mut Navigation, desk: Option<usize>| {
            nav.aim(space, desk, false);
            let mut path = vec![nav.avatar.unwrap().feet];
            for _ in 0..100 {
                nav.tick();
                let feet = nav.avatar.unwrap().feet;
                assert!(space.walkable(feet), "{feet:?}");
                path.push(feet);
            }
            assert_eq!(nav.avatar.unwrap().feet, space.destination(desk));
            path
        };
        // The desk below: straight down, never sideways.
        let below = walk(&mut nav, Some(per_row));
        assert!(below.iter().all(|feet| feet.0 == below[0].0), "{below:?}");
        // The far desk in the row above: along the aisle, then up its gap,
        // without going out to the side passage.
        let across = walk(&mut nav, Some(per_row - 1));
        assert!(
            across.iter().all(|feet| feet.0 < space.width - 3),
            "{across:?}"
        );
        // The lift from a lower row, and back.
        walk(&mut nav, Some(per_row));
        walk(&mut nav, None);
        walk(&mut nav, Some(per_row + 1));
    }

    #[test]
    fn free_walking_stops_at_furniture_and_persists_without_a_selection() {
        let space = floor(0);
        let mut nav = Navigation::default();
        nav.aim(space, Some(0), false);
        nav.nudge(-1, 0);
        assert!(nav.walker(space.level, "guest").0.expect("walker").moving);
        for _ in 0..3 {
            nav.tick();
        }
        assert!(!nav.walker(space.level, "guest").0.expect("walker").moving);
        let feet = nav.avatar.unwrap().feet;
        assert!(!space.walkable((feet.0, feet.1 - 1)));
        nav.nudge(0, -1);
        assert_eq!(nav.avatar.unwrap().feet, feet);
        for _ in 0..4 {
            nav.nudge(1, 0);
        }
        let away = nav.avatar.unwrap().feet;
        assert_eq!(space.nearby(away), None);
        nav.aim(space, None, false);
        for _ in 0..40 {
            nav.tick();
        }
        assert_eq!(nav.avatar.unwrap().feet, away);
        for _ in 0..8 {
            nav.nudge(1, 0);
        }
        assert_eq!(space.nearby(nav.avatar.unwrap().feet), Some(1));
    }

    #[test]
    fn reversing_a_ride_cancels_it_and_stairs_use_their_own_landing() {
        let mut nav = Navigation::default();
        nav.aim(floor(0), None, false);
        nav.aim(floor(1), None, false);
        nav.tick();
        nav.tick();
        assert!(nav.walker(Level::Floor(0), "you").0.unwrap().riding);
        nav.aim(floor(0), None, false);
        nav.tick();
        assert!(!nav.in_transit());
        nav.stairs = true;
        nav.aim(floor(1), None, false);
        for _ in 0..10 {
            nav.tick();
            if nav.in_transit() {
                break;
            }
        }
        let visitor = nav.avatar.unwrap();
        assert!(matches!(visitor.motion, Motion::Climbing(_)));
        assert_ne!(visitor.feet, floor(0).landing(false));
        for _ in 0..6 {
            nav.tick();
        }
        assert_eq!(nav.avatar.unwrap().space.level, Level::Floor(1));
    }

    #[test]
    fn the_server_room_has_a_walkable_aisle_with_walls() {
        let room = Space {
            level: Level::ServerRoom,
            plan: None,
            width: 90,
            desks: 0,
        };
        let mut nav = Navigation::default();
        nav.aim(room, None, false);
        for _ in 0..50 {
            nav.nudge(1, 0);
        }
        nav.nudge(0, -1);
        assert_eq!(nav.avatar.unwrap().feet, (87, basement::VISITOR.1));
    }
}
