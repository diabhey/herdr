//! The office: argus's first screen, and the one place to watch.
//!
//! The building is drawn as a cutaway: a strip for every floor, the ground
//! floor lowest, the server room in the basement under them all and the board
//! room on top. Every session has a desk on its floor, with the agents it has
//! started beside it. `z` opens one floor to fill the screen.
//!
//! The pixel art descends from Agent Office by Stefan Dirkse (MIT, see
//! `LICENSE-agent-office`): https://github.com/sdirkse/herdr-agent-office

pub mod basement;
pub mod boardroom;
mod canvas;
pub mod floor;
pub mod launch;
mod paint;
pub mod server_room;
pub mod session;
pub mod snapshot;
mod time;

use crate::boardroom::report::Summary;
use crate::building::Building;
use crate::docker::Rack;
use crate::sessions::spend::money;
use floor::Plan;
use ratatui::prelude::*;
use session::{Door, Occupant};

/// A floor in the building view: a wall of two rows and a row of pods.
const STRIP_ROWS: u16 = ((floor::STRIP_WALL + floor::POD_H) / 2) as u16;

/// Everything the office draws, gathered by the app each frame.
pub struct Scene<'a> {
    pub building: &'a Building,
    /// Every session on this machine, each with its floor.
    pub sessions: &'a [Occupant],
    /// The selected session's pane.
    pub selected: Option<&'a str>,
    /// The floor the selection is on. `building.floors.len()` is the basement.
    pub floor: usize,
    /// The floor opened to fill the screen.
    pub zoom: Option<usize>,
    pub racks: &'a [Rack],
    /// Saved remote machines, for the far end of the server room.
    pub hosts: &'a [basement::Host],
    /// Machines with sessions: each is a level under the server room, with
    /// its name and whether it answered the last time. Its sessions are in
    /// `sessions`, on floor `floors + 1 + index`.
    pub under: &'a [(String, bool)],
    /// Why Docker can't be read, when it can't.
    pub docker_trouble: Option<&'a str>,
    pub docker_context: &'a str,
    /// Door requests from panes that aren't sessions here: name and command.
    pub strays: &'a [(String, String)],
    /// What was spent, once the transcripts have been read.
    pub books: Option<&'a Summary>,
    /// What the board room says about money made.
    pub made: &'a str,
    /// Whether new sessions can be started (the building file is sound).
    pub can_start: bool,
    pub now: i64,
}

/// What a click landed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Session(String),
    /// The empty desk on a floor.
    NewSession(usize),
    Floor(usize),
    Basement,
    Boardroom,
}

/// Where a floor was drawn: into `target`, `skip` rows of it cut off at the top.
struct Drawn {
    target: Rect,
    skip: i32,
    plan: Plan,
}

#[derive(Default)]
pub struct Office {
    /// Animation frame.
    pub frame: u64,
    /// Rows scrolled, when a floor or the building is taller than the screen.
    scroll: i32,
    /// What was shown last, so a change of view starts unscrolled.
    shown: Option<usize>,
    area: Rect,
    hits: Vec<(Rect, Hit)>,
    /// Where you are in the building. None until the first floor is drawn.
    avatar: Option<Avatar>,
}

/// Frames a lift ride between floors takes.
const RIDE_FRAMES: u8 = 4;

/// You, walking the building toward whatever is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Avatar {
    floor: usize,
    /// Feet, in the pixels of the floor you are on.
    x: i32,
    y: i32,
    /// Frames left in the lift.
    riding: u8,
    /// Just stepped out of the lift: stand at this floor's doors first.
    arrived: bool,
    /// The animation frame of the last step.
    frame: u64,
}

fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

/// The floor's sessions in desk order. The order never follows status, so
/// nobody changes desks when they start or stop working.
fn on_floor(sessions: &[Occupant], floor: usize) -> Vec<&Occupant> {
    let mut found: Vec<&Occupant> = sessions
        .iter()
        .filter(|session| session.floor == floor)
        .collect();
    found.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
    found
}

/// The building's signs hang in the lobby: the ground floor's wall.
fn lobby_brands(building: &Building, floor: usize) -> &[crate::building::Brand] {
    if floor == 0 { &building.brands } else { &[] }
}

fn floor_summary(sessions: &[&Occupant], spent: Option<f64>) -> String {
    let agents: usize = sessions.iter().map(|session| session.team.len()).sum();
    let mut parts = vec![plural(sessions.len(), "session")];
    if agents > 0 {
        parts.push(format!("{} at work", plural(agents, "agent")));
    }
    if let Some(spent) = spent.filter(|spent| *spent >= 0.005) {
        parts.push(format!("{} today", money(spent)));
    }
    parts.join(" · ")
}

impl Office {
    /// Take you a step toward the selection, and say how to draw you on
    /// `floor`: where you are there, and whether its lift is in use. The
    /// selection is desk `desk` on `target_floor`, or that floor's lift.
    fn step_avatar<'a>(
        &mut self,
        floor: usize,
        plan: &Plan,
        target_floor: usize,
        desk: Option<usize>,
        name: &'a str,
    ) -> (Option<paint::Walker<'a>>, bool) {
        let now = self.frame;
        let lift = plan.lift().unwrap_or_else(|| plan.beside(0));
        let home = match desk {
            Some(index) if target_floor == floor => plan.beside(index),
            _ => lift,
        };
        let avatar = match &mut self.avatar {
            Some(avatar) => avatar,
            // The first time, you are simply there.
            None if floor == target_floor => self.avatar.insert(Avatar {
                floor,
                x: home.0,
                y: home.1,
                riding: 0,
                arrived: false,
                frame: now,
            }),
            None => return (None, false),
        };
        if avatar.floor != floor {
            return (None, avatar.riding > 0 && floor == target_floor);
        }
        let steps = now.saturating_sub(avatar.frame).min(3) as i32;
        avatar.frame = now;
        if avatar.arrived {
            (avatar.x, avatar.y) = lift;
            avatar.arrived = false;
        }
        if avatar.riding > 0 {
            avatar.riding = avatar.riding.saturating_sub(steps as u8);
            if avatar.riding == 0 {
                avatar.floor = target_floor;
                avatar.arrived = true;
            }
            let walker = paint::Walker {
                x: lift.0,
                y: lift.1,
                name,
                moving: false,
                riding: true,
            };
            return (Some(walker), true);
        }
        let dest = if target_floor == floor { home } else { lift };
        // A stride is three pixels; a long way is covered at a run.
        let toward = |from: i32, to: i32, least: i32| {
            let gap = to - from;
            let stride = (gap.abs() / 5).max(least) * steps;
            from + gap.signum() * stride.min(gap.abs())
        };
        avatar.x = toward(avatar.x, dest.0, 3);
        avatar.y = toward(avatar.y, dest.1, 2);
        let moving = (avatar.x, avatar.y) != dest;
        if !moving && target_floor != floor {
            avatar.riding = RIDE_FRAMES;
        }
        let walker = paint::Walker {
            x: avatar.x,
            y: avatar.y,
            name,
            moving,
            riding: false,
        };
        (Some(walker), false)
    }

    /// One animation frame.
    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    pub fn contains(&self, column: u16, row: u16) -> bool {
        self.area.contains(Position::new(column, row))
    }

    pub fn hit(&self, column: u16, row: u16) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(Position::new(column, row)))
            .map(|(_, hit)| hit.clone())
    }

    pub fn wheel(&mut self, delta: i32) {
        self.scroll = (self.scroll + delta * 2).max(0);
    }

    pub fn page(&mut self, delta: i32) {
        self.scroll = (self.scroll + delta * 8).max(0);
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, scene: &Scene) {
        self.area = area;
        self.hits.clear();
        if area.width < floor::MIN_WIDTH as u16 || area.height < 4 {
            return;
        }
        if self.shown != scene.zoom {
            self.shown = scene.zoom;
            self.scroll = 0;
        }
        // The server room stays in view under whatever is above it.
        let basement_rows = if area.height >= basement::ROWS + STRIP_ROWS {
            basement::ROWS
        } else {
            0
        };
        // The board room sits on top of the building when every floor still
        // gets a strip; an opened floor has the screen to itself.
        let strips = scene.building.floors.len().clamp(1, 2) as u16;
        let top_rows = if scene.zoom.is_none()
            && basement_rows > 0
            && area.height >= basement_rows + boardroom::STRIP_ROWS + STRIP_ROWS * strips
        {
            boardroom::STRIP_ROWS
        } else {
            0
        };
        // Under the server room, a level for every machine with sessions,
        // while the floors above still get their strips.
        let under_rows = STRIP_ROWS * scene.under.len() as u16;
        let under_rows = if scene.zoom.is_none()
            && basement_rows > 0
            && area.height >= basement_rows + under_rows + STRIP_ROWS * strips
        {
            under_rows
        } else {
            0
        };
        let top_rows = if area.height >= top_rows + basement_rows + under_rows + STRIP_ROWS * strips
        {
            top_rows
        } else {
            0
        };
        let [top, above, below, deep] = Layout::vertical([
            Constraint::Length(top_rows),
            Constraint::Min(0),
            Constraint::Length(basement_rows),
            Constraint::Length(under_rows),
        ])
        .areas(area);
        if basement_rows > 0 {
            self.draw_basement(frame, below, scene);
        }
        if under_rows > 0 {
            self.draw_underground(frame, deep, scene);
        }
        if top_rows > 0 {
            let view = boardroom::Strip {
                width: top.width as i32,
                books: scene.books,
                made: scene.made,
                live: scene
                    .sessions
                    .iter()
                    .any(|session| session.status == session::Status::Working),
                frame: self.frame,
                brands: &scene.building.brands,
            };
            boardroom::strip(&view).blit(frame.buffer_mut(), top, 0);
            self.hits.push((top, Hit::Boardroom));
        }
        match scene
            .zoom
            .filter(|floor| *floor < scene.building.floors.len())
        {
            Some(floor) => self.draw_floor(frame, above, scene, floor),
            None => self.draw_building(frame, above, scene),
        }
    }

    /// A strip for each machine with sessions, the first just under the
    /// server room: the machine's sessions at their desks, as on any floor.
    fn draw_underground(&mut self, frame: &mut Frame, area: Rect, scene: &Scene) {
        let floors = scene.building.floors.len();
        let clock = time::local_clock();
        let target_desk = scene.selected.and_then(|pane| {
            on_floor(scene.sessions, scene.floor)
                .iter()
                .position(|session| session.pane_id == pane)
        });
        for (index, (name, reachable)) in scene.under.iter().enumerate() {
            let level = floors + 1 + index;
            let sessions = on_floor(scene.sessions, level);
            let plan = Plan::fit(area.width as i32, STRIP_ROWS as i32 * 2);
            let shown = paint::seats(&plan, sessions.len(), false).shown;
            let (walker, lift_busy) = self.step_avatar(
                level,
                &plan,
                scene.floor,
                target_desk.map(|desk| desk.min(shown)),
                &scene.building.avatar,
            );
            let mut summary = floor_summary(&sessions, None);
            if !reachable {
                summary.push_str(" · unreachable, last known");
            }
            let view = paint::View {
                plan,
                level: &format!("U{}", index + 1),
                name,
                style: level,
                sessions: &sessions,
                selected: scene.selected,
                focused: scene.floor == level,
                summary: &summary,
                can_start: false,
                frame: self.frame,
                now: scene.now,
                clock,
                brands: &[],
                walker,
                lift_busy,
            };
            let target = Rect::new(
                area.x,
                area.y + index as u16 * STRIP_ROWS,
                area.width,
                STRIP_ROWS,
            )
            .intersection(area);
            if target.is_empty() {
                continue;
            }
            paint::paint(&view).blit(frame.buffer_mut(), target, 0);
            let drawn = Drawn {
                target,
                skip: 0,
                plan,
            };
            self.pod_hits(drawn, &sessions, false, level);
        }
    }

    /// You in the server room: you stand just inside the door, and leave by
    /// the lift when the selection is somewhere else.
    fn step_avatar_basement<'a>(
        &mut self,
        level: usize,
        target: usize,
        name: &'a str,
    ) -> Option<paint::Walker<'a>> {
        let now = self.frame;
        let (x, y) = basement::VISITOR;
        let avatar = match &mut self.avatar {
            Some(avatar) => avatar,
            None if target == level => self.avatar.insert(Avatar {
                floor: level,
                x,
                y,
                riding: 0,
                arrived: false,
                frame: now,
            }),
            None => return None,
        };
        if avatar.floor != level {
            return None;
        }
        let steps = now.saturating_sub(avatar.frame).min(3) as u8;
        avatar.frame = now;
        avatar.arrived = false;
        if target == level {
            avatar.riding = 0;
        } else if avatar.riding == 0 {
            avatar.riding = RIDE_FRAMES;
        } else {
            avatar.riding = avatar.riding.saturating_sub(steps);
            if avatar.riding == 0 {
                avatar.floor = target;
                avatar.arrived = true;
            }
        }
        Some(paint::Walker {
            x,
            y,
            name,
            moving: false,
            riding: target != level,
        })
    }

    fn draw_basement(&mut self, frame: &mut Frame, area: Rect, scene: &Scene) {
        let level = scene.building.floors.len();
        let walker = self.step_avatar_basement(level, scene.floor, &scene.building.avatar);
        let mut waiting: Vec<(String, String, i64)> = scene
            .sessions
            .iter()
            .filter_map(|session| match &session.door {
                Door::Asking { command, since } => {
                    Some((session.name.clone(), command.clone(), *since))
                }
                _ => None,
            })
            .collect();
        waiting.sort_by_key(|(_, _, since)| *since);
        let mut waiting: Vec<(String, String)> = waiting
            .into_iter()
            .map(|(name, command, _)| (name, command))
            .collect();
        waiting.extend(scene.strays.iter().cloned());
        let inside: Vec<String> = scene
            .sessions
            .iter()
            .filter(|session| session.door == Door::Inside)
            .map(|session| session.name.clone())
            .collect();
        let view = basement::View {
            width: area.width as i32,
            racks: scene.racks,
            hosts: scene.hosts,
            trouble: scene.docker_trouble,
            context: scene.docker_context,
            waiting: &waiting,
            inside: &inside,
            rule: scene.building.server_room.access,
            focused: scene.floor == level,
            frame: self.frame,
            walker,
        };
        basement::paint(&view).blit(frame.buffer_mut(), area, 0);
        self.hits.push((area, Hit::Basement));
    }

    /// Every floor as a strip, the ground floor lowest. The floors share the
    /// height there is, the top floor taking what doesn't divide; a building
    /// too tall for the screen scrolls.
    fn draw_building(&mut self, frame: &mut Frame, area: Rect, scene: &Scene) {
        let floors = scene.building.floors.len();
        let room = area.height as i32;
        let strip_rows = (room / floors.max(1) as i32).max(STRIP_ROWS as i32);
        let extra = (room - floors as i32 * strip_rows).max(0);
        let content = floors as i32 * strip_rows + extra;
        let rows_of = |floor: usize| strip_rows + if floor + 1 == floors { extra } else { 0 };
        // Strip `n` from the top is floor `floors - 1 - n`.
        let top_of = |floor: usize| {
            if floor + 1 == floors {
                0
            } else {
                (floors - 1 - floor) as i32 * strip_rows + extra
            }
        };
        // Keep the floor with the selection in view when they don't all fit.
        let focused = scene.floor.min(floors.saturating_sub(1));
        if top_of(focused) < self.scroll {
            self.scroll = top_of(focused);
        } else if top_of(focused) + rows_of(focused) > self.scroll + room {
            self.scroll = top_of(focused) + rows_of(focused) - room;
        }
        self.scroll = self.scroll.clamp(0, (content - room).max(0));
        let clock = time::local_clock();
        // Where the selection is: a desk on its floor, or the floor's lift.
        let target_desk = scene.selected.and_then(|pane| {
            on_floor(scene.sessions, scene.floor)
                .iter()
                .position(|session| session.pane_id == pane)
        });
        for floor in (0..floors).rev() {
            let top = top_of(floor) - self.scroll;
            let sessions = on_floor(scene.sessions, floor);
            let plan = Plan::fit(area.width as i32, rows_of(floor) * 2);
            let can_start = scene.can_start && !scene.building.harnesses_on(floor).is_empty();
            // You keep walking on a floor that is scrolled out of view.
            let shown = paint::seats(&plan, sessions.len(), can_start).shown;
            let (walker, lift_busy) = self.step_avatar(
                floor,
                &plan,
                scene.floor,
                target_desk.map(|desk| desk.min(shown)),
                &scene.building.avatar,
            );
            if top + rows_of(floor) <= 0 || top >= room {
                continue;
            }
            let spent = scene
                .books
                .and_then(|books| books.floors.get(floor).copied());
            let summary = floor_summary(&sessions, spent);
            let view = paint::View {
                plan,
                level: &Building::level(floor),
                name: &scene.building.floors[floor].name,
                style: floor,
                sessions: &sessions,
                selected: scene.selected,
                focused: scene.floor == floor,
                summary: &summary,
                can_start,
                frame: self.frame,
                now: scene.now,
                clock,
                brands: lobby_brands(scene.building, floor),
                walker,
                lift_busy,
            };
            let canvas = paint::paint(&view);
            // A strip cut off at the top or bottom shows the rows that fit.
            let skip = (-top).max(0);
            let y = area.y as i32 + top.max(0);
            let rows = (rows_of(floor) - skip).min(area.bottom() as i32 - y);
            if rows <= 0 {
                continue;
            }
            let target = Rect::new(area.x, y as u16, area.width, rows as u16);
            canvas.blit(frame.buffer_mut(), target, skip);
            self.hits.push((target, Hit::Floor(floor)));
            let drawn = Drawn { target, skip, plan };
            self.pod_hits(drawn, &sessions, can_start, floor);
        }
    }

    /// One floor, filling the screen: each session's pod has room under its
    /// desk for what it was asked and what its agents are doing.
    fn draw_floor(&mut self, frame: &mut Frame, area: Rect, scene: &Scene, floor: usize) {
        let sessions = on_floor(scene.sessions, floor);
        let can_start = scene.can_start && !scene.building.harnesses_on(floor).is_empty();
        let pods = sessions.len() + usize::from(can_start);
        let plan = Plan::full(area.width as i32, pods, area.height as i32 * 2);
        let rows = plan.depth / 2;
        self.scroll = self.scroll.clamp(0, (rows - area.height as i32).max(0));
        // Follow the selection onto the screen.
        if let Some(index) = sessions
            .iter()
            .position(|session| scene.selected == Some(session.pane_id.as_str()))
        {
            let (_, y, _, h) = plan.pod(index).bounds();
            let (top, bottom) = (y / 2, (y + h) / 2);
            if top < self.scroll {
                self.scroll = top.saturating_sub(1).max(0);
            } else if bottom > self.scroll + area.height as i32 {
                self.scroll = bottom - area.height as i32;
            }
        }
        let spent = scene
            .books
            .and_then(|books| books.floors.get(floor).copied());
        let summary = floor_summary(&sessions, spent);
        // An opened floor is the only one there is: you are on it.
        if let Some(avatar) = &mut self.avatar
            && avatar.floor != floor
        {
            avatar.floor = floor;
            avatar.riding = 0;
            avatar.arrived = true;
        }
        let desk = scene
            .selected
            .and_then(|pane| sessions.iter().position(|session| session.pane_id == pane));
        let (walker, lift_busy) =
            self.step_avatar(floor, &plan, floor, desk, &scene.building.avatar);
        let view = paint::View {
            plan,
            level: &Building::level(floor),
            name: &scene.building.floors[floor].name,
            style: floor,
            sessions: &sessions,
            selected: scene.selected,
            focused: true,
            summary: &summary,
            can_start,
            frame: self.frame,
            now: scene.now,
            clock: time::local_clock(),
            brands: lobby_brands(scene.building, floor),
            walker,
            lift_busy,
        };
        paint::paint(&view).blit(frame.buffer_mut(), area, self.scroll);
        self.hits.push((area, Hit::Floor(floor)));
        let drawn = Drawn {
            target: area,
            skip: self.scroll,
            plan,
        };
        self.pod_hits(drawn, &sessions, can_start, floor);
    }

    /// Click targets for the pods of a floor that was just drawn.
    fn pod_hits(&mut self, drawn: Drawn, sessions: &[&Occupant], can_start: bool, floor: usize) {
        let Drawn { target, skip, plan } = drawn;
        let seats = paint::seats(&plan, sessions.len(), can_start);
        let mut add = |index: usize, hit: Hit| {
            let (x, y, w, h) = plan.pod(index).bounds();
            let top = target.y as i32 + y / 2 - skip;
            let bottom = top + h / 2;
            let rect = Rect::new(
                target.x.saturating_add(x.max(0) as u16),
                top.max(target.y as i32) as u16,
                w as u16,
                (bottom - top.max(target.y as i32)).max(0) as u16,
            )
            .intersection(target);
            if !rect.is_empty() {
                self.hits.push((rect, hit));
            }
        };
        for (index, session) in sessions.iter().take(seats.shown).enumerate() {
            add(index, Hit::Session(session.pane_id.clone()));
        }
        if let Some(index) = seats.empty {
            add(index, Hit::NewSession(floor));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::building::parse;
    use ratatui::backend::TestBackend;
    use session::{Status, member, occupant};
    use std::path::Path;

    const TWO_FLOORS: &str = r#"
name = "HQ"
brands = ["example.com", "acme.io"]
avatar = "zed"
[[floors]]
id = "personal"
name = "Personal"
roots = ["~/code"]
[[floors]]
id = "work"
name = "Work"
roots = ["~/work"]
[[harnesses]]
id = "codex"
"#;

    fn sessions() -> Vec<Occupant> {
        let mut herdr = occupant("w1:p1", Status::Working);
        herdr.name = "herdr".into();
        herdr.team = vec![member("a", "Explore", 0)];
        let mut shop = occupant("w2:p1", Status::Blocked);
        shop.name = "storefront".into();
        shop.floor = 1;
        vec![herdr, shop]
    }

    fn draw(office: &mut Office, scene: &Scene, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| office.draw(frame, frame.area(), scene))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// $1.25 spent today on the first floor, $41.25 over the week.
    fn books() -> &'static Summary {
        static BOOKS: std::sync::OnceLock<Summary> = std::sync::OnceLock::new();
        BOOKS.get_or_init(|| Summary {
            today: 1.25,
            week: 41.25,
            floors: vec![0.0, 1.25],
            days: vec![0.0; crate::boardroom::report::STRIP_DAYS],
            ..Summary::default()
        })
    }

    fn scene<'a>(building: &'a Building, sessions: &'a [Occupant]) -> Scene<'a> {
        Scene {
            building,
            sessions,
            selected: Some("w2:p1"),
            floor: 1,
            zoom: None,
            racks: &[],
            hosts: &[],
            under: &[],
            docker_trouble: None,
            docker_context: "default",
            strays: &[],
            books: Some(books()),
            made: "made: nothing recorded yet",
            can_start: true,
            now: 1_000,
        }
    }

    #[test]
    fn the_building_stacks_its_floors_over_the_server_room() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let sessions = sessions();
        let mut office = Office::default();
        let drawn = draw(&mut office, &scene(&building, &sessions), 100, 40);
        let line = |needle: &str| {
            drawn
                .lines()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle:?} is not drawn:\n{drawn}"))
        };
        // Top to bottom: the board room, the first floor, the ground floor,
        // the basement.
        assert!(line(" $  Board room ") < line(" 1  Work "));
        assert!(drawn.contains("$1.25 today · $41.25 in 7 days"), "{drawn}");
        assert!(drawn.contains("made: nothing recorded yet"), "{drawn}");
        assert!(line(" 1  Work ") < line(" G  Personal "));
        assert!(line(" G  Personal ") < line(" B  Server room "));
        assert!(line("storefront") < line(" G  Personal "));
        assert!(line("herdr") > line(" G  Personal "));
        assert!(drawn.contains("◌ waiting on you"), "{drawn}");
        assert!(drawn.contains("∿ working · 1 agent"), "{drawn}");
        assert!(drawn.contains("1 session · 1 agent at work"), "{drawn}");
        // The building's names hang in the lobby and in the board room, and
        // on no other floor.
        assert_eq!(
            drawn.matches(" example.com   acme.io").count(),
            2,
            "{drawn}"
        );
        let lobby = drawn
            .lines()
            .position(|line| line.contains(" G  Personal "))
            .expect("the lobby");
        assert!(
            drawn
                .lines()
                .nth(lobby)
                .is_some_and(|line| line.contains(" acme.io")),
            "{drawn}"
        );
        // Each floor says what it spent today, once it spent anything.
        assert!(drawn.contains("1 session · $1.25 today"), "{drawn}");
        assert!(drawn.contains("+ new session"), "{drawn}");

        // A pane too short for the board room and every floor leaves it out;
        // it is still a screen of its own.
        let drawn = draw(&mut office, &scene(&building, &sessions), 100, 30);
        assert!(!drawn.contains(" $  Board room "), "{drawn}");
        assert!(drawn.contains(" 1  Work "), "{drawn}");
        // Before the transcripts are read nothing is said to be zero.
        let mut unread = scene(&building, &sessions);
        unread.books = None;
        let drawn = draw(&mut office, &unread, 100, 40);
        assert!(drawn.contains("reading the transcripts…"), "{drawn}");
        assert!(!drawn.contains("$0.00"), "{drawn}");
    }

    #[test]
    fn you_walk_to_the_selection_and_take_the_lift_between_floors() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let sessions = sessions();
        let mut office = Office::default();
        let mut scene = scene(&building, &sessions);
        let line_of = |drawn: &str, needle: &str| {
            drawn
                .lines()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle:?} is not drawn:\n{drawn}"))
        };
        // The selection is on the first floor, so that is where you start,
        // your name over your head.
        let drawn = draw(&mut office, &scene, 100, 40);
        let (tag, work, ground) = (
            line_of(&drawn, " zed "),
            line_of(&drawn, " 1  Work "),
            line_of(&drawn, " G  Personal "),
        );
        assert!(work < tag && tag < ground, "{drawn}");
        let start = office.avatar.expect("you are placed");
        assert_eq!(start.floor, 1);

        // Select a desk on the ground floor: you walk to the lift, ride
        // down, and walk to the desk.
        scene.selected = Some("w1:p1");
        scene.floor = 0;
        office.tick();
        draw(&mut office, &scene, 100, 40);
        let leaving = office.avatar.expect("still there");
        assert_eq!(leaving.floor, 1, "the lift comes first");
        assert!(leaving.x > start.x, "the lift is at the right end");
        let mut drawn = String::new();
        for _ in 0..80 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 40);
        }
        let arrived = office.avatar.expect("still there");
        assert_eq!((arrived.floor, arrived.riding), (0, 0));
        assert!(
            line_of(&drawn, " zed ") > line_of(&drawn, " G  Personal "),
            "{drawn}"
        );
        // You stand at the desk and stay there.
        office.tick();
        draw(&mut office, &scene, 100, 40);
        assert_eq!(
            office.avatar,
            Some(Avatar {
                frame: office.frame,
                ..arrived
            })
        );
    }

    #[test]
    fn a_machines_sessions_sit_on_a_level_under_the_server_room() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let mut sessions = sessions();
        let mut far = occupant("laptop/w1:p1", Status::Working);
        far.name = "render-farm".into();
        far.floor = 3;
        sessions.push(far);
        let under = [("laptop".to_owned(), true)];
        let mut office = Office::default();
        let mut scene = scene(&building, &sessions);
        scene.under = &under;
        let line_of = |drawn: &str, needle: &str| {
            drawn
                .lines()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle:?} is not drawn:\n{drawn}"))
        };
        let drawn = draw(&mut office, &scene, 100, 52);
        // Top to bottom: the floors, the server room, then the machine.
        assert!(line_of(&drawn, " B  Server room ") < line_of(&drawn, " U1  laptop "));
        assert!(line_of(&drawn, "render-farm") > line_of(&drawn, " U1  laptop "));
        let (row, line) = drawn
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("render-farm"))
            .expect("drawn");
        let column = line[..line.find("render-farm").expect("found")]
            .chars()
            .count();
        assert_eq!(
            office.hit(column as u16 + 1, row as u16),
            Some(Hit::Session("laptop/w1:p1".into()))
        );

        // You may go into the server room: the lift takes you down, and you
        // stand just inside the door.
        scene.selected = None;
        scene.floor = 2;
        let mut drawn = String::new();
        for _ in 0..60 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 52);
        }
        assert_eq!(office.avatar.map(|you| you.floor), Some(2));
        let tag = line_of(&drawn, " zed");
        assert!(
            tag > line_of(&drawn, " B  Server room ") && tag < line_of(&drawn, " U1  laptop "),
            "{drawn}"
        );
        // And on down to the machine's level, to the desk selected there.
        scene.selected = Some("laptop/w1:p1");
        scene.floor = 3;
        for _ in 0..60 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 52);
        }
        assert_eq!(office.avatar.map(|you| you.floor), Some(3));
        assert!(
            line_of(&drawn, " zed") > line_of(&drawn, " U1  laptop "),
            "{drawn}"
        );

        // A pane too short for it keeps the floors and the server room.
        let drawn = draw(&mut office, &scene, 100, 36);
        assert!(!drawn.contains(" U1  laptop "), "{drawn}");
        assert!(drawn.contains(" B  Server room "), "{drawn}");
    }

    #[test]
    fn clicks_land_on_sessions_empty_desks_floors_and_the_basement() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let sessions = sessions();
        let mut office = Office::default();
        let drawn = draw(&mut office, &scene(&building, &sessions), 100, 40);
        // The cell just inside where `needle` starts.
        let find = |needle: &str| {
            let (row, line) = drawn
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle:?} is not drawn"));
            let column = line[..line.find(needle).expect("found")].chars().count();
            (column as u16 + 1, row as u16)
        };
        let (x, y) = find("storefront");
        assert_eq!(office.hit(x, y), Some(Hit::Session("w2:p1".into())));
        let (x, y) = find("herdr");
        assert_eq!(office.hit(x, y), Some(Hit::Session("w1:p1".into())));
        let (x, y) = find(" G  Personal ");
        assert_eq!(office.hit(x, y), Some(Hit::Floor(0)));
        let (x, y) = find(" B  Server room ");
        assert_eq!(office.hit(x, y), Some(Hit::Basement));
        let (x, y) = find(" $  Board room ");
        assert_eq!(office.hit(x, y), Some(Hit::Boardroom));
        let new_desks: Vec<_> = drawn
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains("+ new session"))
            .map(|(row, line)| {
                let column = line[..line.find("+ new session").expect("found")]
                    .chars()
                    .count();
                office.hit(column as u16 + 1, row as u16)
            })
            .collect();
        assert_eq!(
            new_desks,
            [Some(Hit::NewSession(1)), Some(Hit::NewSession(0))]
        );
    }

    #[test]
    fn a_floor_opened_fills_the_screen_and_keeps_the_server_room_below() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let sessions = sessions();
        let mut office = Office::default();
        let mut scene = scene(&building, &sessions);
        scene.zoom = Some(1);
        let drawn = draw(&mut office, &scene, 100, 40);
        assert!(drawn.contains(" 1  Work "), "{drawn}");
        assert!(!drawn.contains(" G  Personal "), "{drawn}");
        assert!(drawn.contains(" B  Server room "), "{drawn}");
        assert!(drawn.contains("1 session · $1.25 today"), "{drawn}");
        assert!(!drawn.contains(" $  Board room "), "{drawn}");
    }

    #[test]
    fn a_building_taller_than_the_screen_keeps_the_selected_floor_in_view() {
        let text = (0..6)
            .map(|n| {
                format!("[[floors]]\nid = \"f{n}\"\nname = \"Floor {n}\"\nroots = [\"/r{n}\"]\n")
            })
            .collect::<String>()
            + "[[harnesses]]\nid = \"codex\"\n";
        let building = parse(&text, Path::new("/home/me")).expect("parses");
        let mut office = Office::default();
        let mut scene = scene(&building, &[]);
        scene.selected = None;
        for floor in [5, 0, 3] {
            scene.floor = floor;
            let drawn = draw(&mut office, &scene, 100, 30);
            assert!(
                drawn.contains(&format!(" {}  Floor {floor} ", Building::level(floor))),
                "floor {floor}:\n{drawn}"
            );
            assert!(drawn.contains(" B  Server room "), "{drawn}");
        }
    }
}
