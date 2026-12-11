//! Agents as people. Working: seated at their own desk, typing. Blocked:
//! standing at the desk, waving. Idle or done: off to the open floor, to a
//! piece of furniture or a chat circle, where they talk in speech bubbles.

use crate::office::agent::{Agent, Status};
use crate::office::canvas::Rgb;
use crate::office::engine::Piece;
use crate::office::room::{self, Desk, Grid, Pose};
use std::collections::{BTreeMap, HashMap, VecDeque};

const SKIN: &[u32] = &[0xf2c9a0, 0xe0ac7e, 0xc68b59, 0x8d5b3c, 0xf7d7b5];
const HAIR: &[u32] = &[0x2b1d14, 0x5a3a22, 0xa0643a, 0xd9b25f, 0x1c1c1c, 0x7a7a7a];
const SHIRTS: &[(&str, u32)] = &[
    ("claude", 0xd97757),
    ("codex", 0x10a37f),
    ("cursor", 0x4b7bec),
    ("gemini", 0x8e75b2),
    ("copilot", 0x6e40c9),
    ("opencode", 0xe5a00d),
];

const CHAT: &[&str] = &[
    "coffee?",
    "who broke main?",
    "tests are green ✓",
    "merge conflicts again…",
    "lgtm",
    "ship it!",
    "rebasing…",
    "lunch?",
    "that diff was huge",
    "naming things is hard",
    "works on my machine",
    "one more refactor",
    "did you read the logs?",
    "TODO: later",
    "it's always DNS",
    "nice PR!",
    "haha",
    "true",
    "same",
    "100%",
    "wait, really?",
    "mhm",
];
const DONE_CHAT: &[&str] = &[
    "finished my task!",
    "all done ✓",
    "waiting for review",
    "pushed it",
];
const IDLE_CHAT: &[&str] = &["anyone got work?", "waiting for a prompt", "bored…"];

/// Frames between new speech bubbles, and how long one stays up.
const BUBBLE_EVERY: u64 = 22;
const BUBBLE_FOR: u64 = 34;
/// Idle people pick a new place to hang out about this often (in frames).
const WANDER_FRAMES: u64 = 450;

#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub skin: Rgb,
    pub hair: Rgb,
    pub shirt: Rgb,
}

pub fn hash(text: &str) -> u32 {
    text.bytes()
        .fold(0u32, |h, byte| h.wrapping_mul(31).wrapping_add(byte as u32))
}

pub fn shirt_for(kind: &str) -> Rgb {
    let kind = kind.to_lowercase();
    SHIRTS
        .iter()
        .find(|(name, _)| kind.contains(name))
        .map_or(Rgb::hex(0x8a93a6), |(_, color)| Rgb::hex(*color))
}

impl Look {
    fn of(agent: &Agent) -> Look {
        let h = hash(&agent.pane_id);
        Look {
            skin: Rgb::hex(SKIN[h as usize % SKIN.len()]),
            hair: Rgb::hex(HAIR[(h >> 3) as usize % HAIR.len()]),
            shirt: shirt_for(&agent.kind),
        }
    }
}

/// A place on the open floor where an idle agent can be.
#[derive(Clone, Debug)]
pub struct FloorSpot {
    pub id: String,
    /// Spots in one group (a piece, a circle) chat together.
    pub group: String,
    /// The piece this spot belongs to, if any.
    pub piece: Option<u64>,
    pub x: i32,
    pub y: i32,
    pub pose: Pose,
}

pub fn floor_spots(pieces: &[&Piece], grid: &Grid, depth: i32) -> Vec<FloorSpot> {
    let mut spots = Vec::new();
    for piece in pieces {
        for (n, spot) in room::shape(&piece.item).spots.iter().enumerate() {
            let (x, y) = (piece.x + spot.dx, piece.y + spot.dy);
            // A seat is inside its piece; a place to stand must be free floor.
            if spot.pose == Pose::Sit || grid.free(x, y) {
                spots.push(FloorSpot {
                    id: format!("p{}-{n}", piece.uid),
                    group: format!("p{}", piece.uid),
                    piece: Some(piece.uid),
                    x,
                    y,
                    pose: spot.pose,
                });
            }
        }
    }
    for (n, (group, x, y)) in room::circle_spots(depth, grid).into_iter().enumerate() {
        spots.push(FloorSpot {
            id: format!("c{n}"),
            group: format!("c{group}"),
            piece: None,
            x,
            y,
            pose: Pose::Stand,
        });
    }
    spots
}

#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    Desk(usize),
    Spot(String),
    /// Nowhere free: stay put.
    Here,
}

pub struct Person {
    pub x: i32,
    pub y: i32,
    pub look: Look,
    pub status: Status,
    pub goal: Goal,
    path: VecDeque<(i32, i32)>,
    goal_at: (i32, i32),
    wander_at: u64,
    pub steps: u32,
    pub bubble: Option<(String, u64)>,
}

impl Person {
    pub fn arrived(&self) -> bool {
        self.path.is_empty() && (self.x, self.y) == self.goal_at
    }

    pub fn walking(&self) -> bool {
        !self.path.is_empty()
    }
}

pub struct Scene {
    pub people: BTreeMap<String, Person>,
    pub frame: u64,
    rng: u64,
}

impl Scene {
    pub fn new(seed: u64) -> Scene {
        Scene {
            people: BTreeMap::new(),
            frame: 0,
            rng: seed | 1,
        }
    }

    pub fn random(&mut self, below: usize) -> usize {
        // xorshift64
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % below.max(1) as u64) as usize
    }

    /// Everyone walks in afresh (after moving offices).
    pub fn clear(&mut self) {
        self.people.clear();
    }

    /// Who is where at spots, by spot id, once arrived.
    pub fn occupied(&self) -> HashMap<&str, &Person> {
        self.people
            .values()
            .filter(|person| person.arrived())
            .filter_map(|person| match &person.goal {
                Goal::Spot(id) => Some((id.as_str(), person)),
                _ => None,
            })
            .collect()
    }

    /// One animation frame: pick goals, walk a step, take turns talking.
    pub fn step(
        &mut self,
        agents: &[Agent],
        desks: &HashMap<String, usize>,
        grid: &Grid,
        spots: &[FloorSpot],
    ) {
        self.frame += 1;
        let frame = self.frame;
        self.people
            .retain(|pane, _| agents.iter().any(|agent| &agent.pane_id == pane));
        for agent in agents {
            let person = self
                .people
                .entry(agent.pane_id.clone())
                .or_insert_with(|| Person {
                    x: room::ENTRY.0,
                    y: room::ENTRY.1,
                    look: Look::of(agent),
                    status: agent.status,
                    goal: Goal::Here,
                    path: VecDeque::new(),
                    goal_at: room::ENTRY,
                    wander_at: 0,
                    steps: 0,
                    bubble: None,
                });
            person.status = agent.status;
            person.look.shirt = shirt_for(&agent.kind);
        }

        // Goals: desks for the busy, floor spots for the rest.
        let panes: Vec<String> = self.people.keys().cloned().collect();
        for pane in &panes {
            let (at_desk, current, wander_at, here) = {
                let person = &self.people[pane];
                (
                    person.status.at_desk(),
                    person.goal.clone(),
                    person.wander_at,
                    (person.x, person.y),
                )
            };
            let wanted = match (at_desk, desks.get(pane)) {
                (true, Some(desk)) => Some(Goal::Desk(*desk)),
                _ => {
                    let keep = match &current {
                        Goal::Spot(id) => {
                            frame < wander_at
                                && spots.iter().any(|spot| &spot.id == id)
                                && !self.taken_by_other(pane, id)
                        }
                        _ => false,
                    };
                    (!keep).then(|| self.pick_spot(pane, spots))
                }
            };
            if let Some(goal) = wanted {
                let at = match &goal {
                    Goal::Desk(desk) => Desk::at(*desk).seat(),
                    Goal::Spot(id) => spots
                        .iter()
                        .find(|spot| &spot.id == id)
                        .map_or(here, |spot| (spot.x, spot.y)),
                    Goal::Here => here,
                };
                let wander = WANDER_FRAMES + self.random(WANDER_FRAMES as usize) as u64;
                let person = self.people.get_mut(pane).expect("person exists");
                if person.goal != goal || person.goal_at != at {
                    person.goal = goal;
                    person.goal_at = at;
                    person.wander_at = frame + wander;
                    person.path = grid.path((person.x, person.y), at);
                    if person.path.is_empty() && (person.x, person.y) != at {
                        // No way there (boxed in after a rearrange): just appear.
                        (person.x, person.y) = at;
                    }
                }
            }
        }

        for person in self.people.values_mut() {
            if let Some((x, y)) = person.path.pop_front() {
                if x != person.x {
                    person.steps += 1;
                }
                if y != person.y {
                    person.steps += 1;
                }
                (person.x, person.y) = (x, y);
            }
            if person
                .bubble
                .as_ref()
                .is_some_and(|(_, until)| frame >= *until)
            {
                person.bubble = None;
            }
        }

        if frame.is_multiple_of(BUBBLE_EVERY) {
            self.chat(spots);
        }
    }

    fn taken_by_other(&self, pane: &str, spot: &str) -> bool {
        self.people
            .iter()
            .any(|(other, person)| other != pane && person.goal == Goal::Spot(spot.to_string()))
    }

    fn pick_spot(&mut self, pane: &str, spots: &[FloorSpot]) -> Goal {
        let free: Vec<&FloorSpot> = spots
            .iter()
            .filter(|spot| !self.taken_by_other(pane, &spot.id))
            .collect();
        if free.is_empty() {
            return Goal::Here;
        }
        // Furniture is more fun than standing around: try it first, mostly.
        let furniture: Vec<&&FloorSpot> = free.iter().filter(|spot| spot.piece.is_some()).collect();
        let pick = if !furniture.is_empty() && self.random(3) > 0 {
            furniture[self.random(furniture.len())].id.clone()
        } else {
            free[self.random(free.len())].id.clone()
        };
        Goal::Spot(pick)
    }

    /// Someone on the floor says something; a lone agent mutters to itself.
    fn chat(&mut self, spots: &[FloorSpot]) {
        let talking = self
            .people
            .values()
            .filter(|person| person.bubble.is_some())
            .count();
        if talking >= 2 {
            return;
        }
        let group_of = |person: &Person| match &person.goal {
            Goal::Spot(id) => spots
                .iter()
                .find(|spot| &spot.id == id)
                .map(|spot| spot.group.clone()),
            _ => None,
        };
        let candidates: Vec<(String, Option<String>, Status)> = self
            .people
            .iter()
            .filter(|(_, person)| {
                !person.status.at_desk() && person.arrived() && person.bubble.is_none()
            })
            .map(|(pane, person)| (pane.clone(), group_of(person), person.status))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let (pane, group, status) = candidates[self.random(candidates.len())].clone();
        let company = group.is_some()
            && self.people.iter().any(|(other, person)| {
                *other != pane && person.arrived() && group_of(person) == group
            });
        let lines = match (status, company) {
            (Status::Done, _) if self.random(2) == 0 => DONE_CHAT,
            (_, true) => CHAT,
            _ => IDLE_CHAT,
        };
        let line = lines[self.random(lines.len())].to_string();
        let until = self.frame + BUBBLE_FOR;
        if let Some(person) = self.people.get_mut(&pane) {
            person.bubble = Some((line, until));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(pane: &str, status: Status) -> Agent {
        Agent {
            pane_id: pane.into(),
            name: pane.into(),
            kind: "codex".into(),
            status,
        }
    }

    #[test]
    fn workers_walk_to_their_desk_and_idlers_to_the_floor() {
        let grid = Grid::new(48, 12, &[]);
        let spots = floor_spots(&[], &grid, 48);
        let agents = [agent("a", Status::Working), agent("b", Status::Idle)];
        let desks = HashMap::from([("a".to_string(), 3), ("b".to_string(), 0)]);
        let mut scene = Scene::new(7);
        for _ in 0..400 {
            scene.step(&agents, &desks, &grid, &spots);
        }
        let worker = &scene.people["a"];
        assert!(worker.arrived());
        assert_eq!((worker.x, worker.y), Desk::at(3).seat());
        let idler = &scene.people["b"];
        assert!(matches!(idler.goal, Goal::Spot(_)));
        assert!(idler.arrived());
        assert!(idler.x >= room::FLOOR_X0);
        assert_eq!(worker.look.shirt, Rgb::hex(0x10a37f));
    }

    #[test]
    fn two_people_never_share_a_spot() {
        let grid = Grid::new(48, 12, &[]);
        let spots = floor_spots(&[], &grid, 48);
        let agents: Vec<Agent> = (0..20)
            .map(|n| agent(&format!("p{n}"), Status::Idle))
            .collect();
        let mut scene = Scene::new(3);
        scene.step(&agents, &HashMap::new(), &grid, &spots);
        let mut goals: Vec<&Goal> = scene
            .people
            .values()
            .map(|person| &person.goal)
            .filter(|goal| matches!(goal, Goal::Spot(_)))
            .collect();
        let before = goals.len();
        goals.dedup();
        goals.sort_by_key(|goal| format!("{goal:?}"));
        goals.dedup();
        assert_eq!(goals.len(), before);
    }
}
