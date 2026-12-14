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
mod level;
mod navigation;
mod paint;
pub use level::{Level, Seating, Under};
use navigation::{Navigation, Space};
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
    pub level: Level,
    /// The floor opened to fill the screen.
    pub zoom: Option<usize>,
    pub racks: &'a [Rack],
    /// Saved remote machines, for the far end of the server room.
    pub hosts: &'a [basement::Host],
    /// The machines, saved or reached over ssh: each is a level under the
    /// server room.
    pub under: &'a [Under],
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
    /// The empty desk on a machine's level, counted from the server room down.
    Terminal(usize),
    Floor(usize),
    Basement,
    Boardroom,
}

/// Where a floor was drawn: into `target`, `skip` rows of it cut off at the top.
#[derive(Clone, Copy)]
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
    nav: Navigation,
    /// How the building drawn last seats its sessions. None while no
    /// building is on screen.
    seating: Option<Seating>,
    clock: Option<(u32, u32, u32)>,
}

struct Deck<'a> {
    level: Level,
    geometry: Drawn,
    sessions: Vec<&'a Occupant>,
    can_start: bool,
}

#[derive(Default)]
pub struct View<'a> {
    top: Rect,
    basement: Rect,
    decks: Vec<Deck<'a>>,
    hidden_machines: usize,
    clock: (u32, u32, u32),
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
fn on_floor(sessions: &[Occupant], level: Level) -> Vec<&Occupant> {
    let mut found: Vec<&Occupant> = sessions
        .iter()
        .filter(|session| session.level == level)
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
    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.nav.tick();
    }

    pub fn nudge(&mut self, dx: i32, dy: i32) -> Option<(Level, Option<usize>)> {
        self.nav.nudge(dx, dy)
    }

    pub fn take_stairs(&mut self) {
        self.nav.stairs = true;
    }

    /// The level you are standing on, which trails the selection while you
    /// walk or ride to it.
    pub fn whereabouts(&self) -> Option<Level> {
        self.nav.avatar.map(|person| person.space.level)
    }

    /// How the building on screen seats its sessions.
    pub fn seating(&self) -> Option<&Seating> {
        self.seating.as_ref()
    }

    /// The building is off screen: the arrows have nothing to move in, and
    /// a click where it was is not a click on it.
    pub fn hide(&mut self) {
        self.seating = None;
        self.hits.clear();
        self.area = Rect::default();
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

    /// Compute hit regions and destinations once. A repaint never takes a step.
    pub fn compute_view<'a>(&mut self, area: Rect, scene: &Scene<'a>) -> View<'a> {
        let reset = self.area.width != area.width || self.shown != scene.zoom;
        self.area = area;
        self.hits.clear();
        self.seating = None;
        if area.width < floor::MIN_WIDTH as u16 || area.height < 4 {
            return View::default();
        }
        if self.shown != scene.zoom {
            self.shown = scene.zoom;
            self.scroll = 0;
        }
        let floors = scene.building.floors.len();
        let zoom = scene.zoom.filter(|index| *index < floors);
        let selected = zoom.map(Level::Floor).unwrap_or(scene.level);
        let minimum = STRIP_ROWS * floors.clamp(1, 2) as u16;
        let basement_rows =
            if area.height >= basement::ROWS + STRIP_ROWS || selected == Level::ServerRoom {
                basement::ROWS.min(area.height)
            } else {
                0
            };
        let spare = area.height.saturating_sub(basement_rows + minimum);
        // Levels with sessions come first, all of them or none: they take
        // rows as long as the floors keep their least.
        let occupied: Vec<usize> = (0..scene.under.len())
            .filter(|index| {
                let level = Level::Machine(*index);
                scene.sessions.iter().any(|session| session.level == level)
            })
            .collect();
        let underground =
            zoom.is_none() && basement_rows > 0 && occupied.len() <= (spare / STRIP_ROWS) as usize;
        let mut drawn = if underground {
            occupied.clone()
        } else {
            Vec::new()
        };
        if underground {
            // A level with nothing running is only somewhere to go. It gets
            // rows the building has left over: never the board room's, and
            // never a row of desks a floor needs for its sessions.
            let per_row = Plan::fit(area.width as i32, i32::from(STRIP_ROWS) * 2).per_row;
            let desk_rows = (0..floors)
                .map(|index| {
                    let level = Level::Floor(index);
                    let sessions = scene.sessions.iter().filter(|s| s.level == level);
                    // And the free desk a session starts at.
                    (sessions.count() + 1).div_ceil(per_row)
                })
                .max()
                .unwrap_or(1);
            let floor_rows = (floor::FULL_WALL + desk_rows as i32 * floor::POD_H + 1) / 2;
            let taken = i32::from(basement_rows + boardroom::STRIP_ROWS)
                + (drawn.len() as i32) * i32::from(STRIP_ROWS)
                + floor_rows * floors.max(1) as i32;
            let room_for = (i32::from(area.height) - taken).max(0) / i32::from(STRIP_ROWS);
            drawn.extend(
                (0..scene.under.len())
                    .filter(|index| !occupied.contains(index))
                    .take(room_for as usize),
            );
            drawn.sort_unstable();
        }
        // A level the building has no rows for gets the pane when you walk
        // down to it, one machine at a time.
        let single = match selected {
            Level::Machine(index) if !drawn.contains(&index) && index < scene.under.len() => {
                Some(index)
            }
            _ => None,
        };
        if let Some(index) = single {
            drawn = vec![index];
        }
        let under_rows = if single.is_some() {
            area.height - basement_rows
        } else {
            drawn.len() as u16 * STRIP_ROWS
        };
        let top_rows = if zoom.is_none()
            && basement_rows > 0
            && spare.saturating_sub(under_rows) >= boardroom::STRIP_ROWS
        {
            boardroom::STRIP_ROWS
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
        let mut view = View {
            top,
            basement: below,
            decks: Vec::new(),
            clock: self.clock.unwrap_or_else(time::local_clock),
            hidden_machines: scene.under.len().saturating_sub(drawn.len()),
        };
        if !below.is_empty() {
            self.hits.push((below, Hit::Basement));
        }
        if !top.is_empty() {
            self.hits.push((top, Hit::Boardroom));
        }
        let width = area.width as i32;
        let room = above.height as i32;
        let rows = (room / floors.max(1) as i32).max(STRIP_ROWS as i32);
        let extra = (room - floors as i32 * rows).max(0);
        let top_of = |floor: usize| {
            if floor + 1 == floors {
                0
            } else {
                (floors - 1 - floor) as i32 * rows + extra
            }
        };
        let height = |floor: usize| rows + if floor + 1 == floors { extra } else { 0 };
        if zoom.is_none()
            && let Level::Floor(index) = selected
            && index < floors
        {
            let top = top_of(index);
            self.scroll = self.scroll.min(top).max(top + height(index) - room);
            self.scroll = self
                .scroll
                .clamp(0, (floors as i32 * rows + extra - room).max(0));
        }

        let mut destination = None;
        for index in (0..floors).rev() {
            let level = Level::Floor(index);
            if above.is_empty() || zoom.is_some_and(|floor| floor != index) {
                continue;
            }
            let top = top_of(index) - self.scroll;
            if zoom.is_none() && (top >= room || top + height(index) <= 0) {
                continue;
            }
            let sessions = on_floor(scene.sessions, level);
            let can_start = scene.can_start && !scene.building.harnesses_on(index).is_empty();
            let geometry = if zoom.is_some() {
                let plan = Plan::full(width, sessions.len() + usize::from(can_start), room * 2);
                self.scroll = self.scroll.clamp(0, (plan.depth / 2 - room).max(0));
                if let Some(desk) = sessions
                    .iter()
                    .position(|seat| scene.selected == Some(&seat.pane_id))
                {
                    let (_, y, _, h) = plan.pod(desk).bounds();
                    if y / 2 < self.scroll {
                        self.scroll = (y / 2 - 1).max(0);
                    } else if (y + h) / 2 > self.scroll + room {
                        self.scroll = (y + h) / 2 - room;
                    }
                }
                Drawn {
                    target: above,
                    skip: self.scroll,
                    plan,
                }
            } else {
                let skip = (-top).max(0);
                let visible = (height(index) - skip).min(room - top.max(0));
                Drawn {
                    target: Rect::new(
                        above.x,
                        above.y + top.max(0) as u16,
                        area.width,
                        visible as u16,
                    ),
                    skip,
                    plan: Plan::fit(width, height(index) * 2),
                }
            };
            self.hits.push((geometry.target, Hit::Floor(index)));
            view.decks.push(Deck {
                level,
                sessions,
                geometry,
                can_start,
            });
        }
        for (row, index) in drawn.iter().copied().enumerate() {
            let level = Level::Machine(index);
            let target = if single.is_some() {
                deep
            } else {
                Rect::new(
                    deep.x,
                    deep.y + row as u16 * STRIP_ROWS,
                    deep.width,
                    STRIP_ROWS,
                )
            };
            let plan = Plan::fit(width, i32::from(target.height.max(STRIP_ROWS)) * 2);
            view.decks.push(Deck {
                level,
                sessions: on_floor(scene.sessions, level),
                geometry: Drawn {
                    target,
                    plan,
                    skip: 0,
                },
                // A saved machine keeps a desk free: a terminal opens on it.
                can_start: scene.under.get(index).is_some_and(|under| under.saved),
            });
        }
        // Every level's desks, drawn or not: an arrow can leave for a floor
        // that is scrolled out of view. An opened floor grows to fit its
        // sessions, so there only the drawn one has a limit to record.
        let mut capacity: Vec<(Level, usize)> = view
            .decks
            .iter()
            .map(|deck| (deck.level, deck.geometry.plan.capacity()))
            .collect();
        if zoom.is_none() {
            // A machine's level out of view gets the pane to itself, less the
            // server room when the pane has room for both.
            let alone = area.height
                - if area.height >= basement::ROWS + STRIP_ROWS {
                    basement::ROWS
                } else {
                    0
                };
            let hidden = (0..floors)
                .map(|index| (Level::Floor(index), height(index)))
                .chain(
                    (0..scene.under.len())
                        .map(|index| (Level::Machine(index), i32::from(alone.max(STRIP_ROWS)))),
                )
                .filter(|(level, _)| view.decks.iter().all(|deck| deck.level != *level))
                .map(|(level, rows)| (level, Plan::fit(width, rows * 2).capacity()));
            capacity.extend(hidden);
        }
        self.seating = Some(Seating {
            per_row: view.decks.first().map_or_else(
                || Plan::fit(width, i32::from(STRIP_ROWS) * 2).per_row,
                |deck| deck.geometry.plan.per_row,
            ),
            capacity,
        });
        for deck in &view.decks {
            let plan = deck.geometry.plan;
            let seats = paint::seats(&plan, deck.sessions.len(), deck.can_start);
            self.pod_hits(deck, seats);
            if deck.level == selected {
                let desk = deck
                    .sessions
                    .iter()
                    .position(|seat| scene.selected == Some(&seat.pane_id))
                    .map(|index| index.min(seats.shown));
                destination = Some((
                    Space {
                        level: selected,
                        plan: Some(plan),
                        width,
                        desks: seats.shown,
                    },
                    desk,
                ));
            }
        }
        if selected == Level::ServerRoom {
            destination = Some((
                Space {
                    level: selected,
                    plan: None,
                    width,
                    desks: 0,
                },
                None,
            ));
        }
        if let Some((space, desk)) = destination {
            let gone = self
                .nav
                .avatar
                .is_some_and(|person| match person.space.level {
                    Level::Floor(index) => index >= floors,
                    Level::Machine(index) => index >= scene.under.len(),
                    Level::ServerRoom => false,
                });
            self.nav.aim(space, desk, reset || gone);
        }
        view
    }

    pub fn draw(&self, frame: &mut Frame, scene: &Scene, view: &View) {
        let top = view.top;
        if !top.is_empty() {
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
        }
        if !view.basement.is_empty() {
            self.draw_basement(frame, view.basement, scene);
        }
        let clock = view.clock;
        for deck in &view.decks {
            let Drawn { plan, target, skip } = deck.geometry;
            let (sign, name, style, brands, spent, under) = match deck.level {
                Level::Floor(index) => (
                    Building::level(index),
                    scene.building.floors[index].name.as_str(),
                    index,
                    lobby_brands(scene.building, index),
                    scene
                        .books
                        .and_then(|books| books.floors.get(index).copied()),
                    None,
                ),
                Level::Machine(index) => {
                    let under = &scene.under[index];
                    (
                        format!("U{}", index + 1),
                        under.name.as_str(),
                        index,
                        &[][..],
                        None,
                        Some(under),
                    )
                }
                Level::ServerRoom => continue,
            };
            let mut summary = floor_summary(&deck.sessions, spent);
            match under {
                Some(under) if !under.current => summary.push_str(" · unreachable, last known"),
                // Nothing is known to run there, so that is all there is to say.
                Some(under) if under.unreachable && deck.sessions.is_empty() => {
                    summary = "unreachable".into();
                }
                _ => {}
            }
            let (walker, lift_busy) = self.nav.walker(deck.level, &scene.building.avatar);
            let picture = paint::View {
                plan,
                level: &sign,
                name,
                style,
                sessions: &deck.sessions,
                selected: scene.selected,
                focused: scene.level == deck.level,
                summary: &summary,
                can_start: deck.can_start,
                start: match deck.level {
                    Level::Machine(_) => "+ ssh terminal",
                    _ => "+ new session",
                },
                frame: self.frame,
                now: scene.now,
                clock,
                brands,
                walker,
                lift_busy,
            };
            paint::paint(&picture).blit(frame.buffer_mut(), target, skip);
        }
        if view.hidden_machines > 0 && !view.basement.is_empty() {
            let area = view.basement;
            let note = format!(" {} underground hidden · ↓ visit ", view.hidden_machines);
            let width = (note.chars().count() as u16).min(area.width);
            frame.render_widget(
                ratatui::widgets::Paragraph::new(note).style(Style::new().fg(crate::theme::WARN)),
                Rect::new(area.x + (area.width - width) / 2, area.y + 1, width, 1),
            );
        }
    }

    fn draw_basement(&self, frame: &mut Frame, area: Rect, scene: &Scene) {
        let level = Level::ServerRoom;
        let (walker, _) = self.nav.walker(level, &scene.building.avatar);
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
            focused: scene.level == level,
            frame: self.frame,
            walker,
        };
        basement::paint(&view).blit(frame.buffer_mut(), area, 0);
    }

    /// Click targets for the pods of a floor that was just drawn.
    fn pod_hits(&mut self, deck: &Deck, seats: paint::Seats) {
        let Drawn { target, skip, plan } = deck.geometry;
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
        for (index, session) in deck.sessions.iter().take(seats.shown).enumerate() {
            add(index, Hit::Session(session.pane_id.clone()));
        }
        if let Some(index) = seats.empty {
            match deck.level {
                Level::Floor(floor) => add(index, Hit::NewSession(floor)),
                Level::Machine(level) => add(index, Hit::Terminal(level)),
                Level::ServerRoom => {}
            }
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
        shop.level = Level::Floor(1);
        vec![herdr, shop]
    }

    fn draw(office: &mut Office, scene: &Scene, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let view = office.compute_view(Rect::new(0, 0, width, height), scene);
        terminal
            .draw(|frame| office.draw(frame, scene, &view))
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
            level: Level::Floor(1),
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
    fn repainting_never_moves_the_visitor_and_ticks_need_no_render() {
        let building = parse(TWO_FLOORS, Path::new("/demo")).expect("building");
        let sessions = sessions();
        let mut scene = scene(&building, &sessions);
        let mut office = Office::default();
        let area = Rect::new(0, 0, 100, 40);
        office.compute_view(area, &scene);
        scene.level = Level::Floor(0);
        scene.selected = Some("w1:p1");
        let view = office.compute_view(area, &scene);
        let start = office.nav.avatar;
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        for _ in 0..3 {
            terminal
                .draw(|frame| office.draw(frame, &scene, &view))
                .unwrap();
        }
        assert_eq!(office.nav.avatar, start);
        for _ in 0..80 {
            office.tick();
        }
        let arrived = office.nav.avatar.unwrap();
        assert_eq!(arrived.space.level, Level::Floor(0));
        assert_eq!(arrived.feet, arrived.space.plan.unwrap().beside(0));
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
        let start = office.nav.avatar.expect("you are placed");
        assert_eq!(start.space.level, Level::Floor(1));

        // Select a desk on the ground floor: you walk to the lift, ride
        // down, and walk to the desk.
        scene.selected = Some("w1:p1");
        scene.level = Level::Floor(0);
        draw(&mut office, &scene, 100, 40);
        office.tick();
        draw(&mut office, &scene, 100, 40);
        let leaving = office.nav.avatar.expect("still there");
        assert_eq!(leaving.space.level, Level::Floor(1), "the lift comes first");
        assert!(
            leaving.feet.0 > start.feet.0,
            "the lift is at the right end"
        );
        let mut drawn = String::new();
        for _ in 0..80 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 40);
        }
        let arrived = office.nav.avatar.expect("still there");
        assert_eq!(arrived.space.level, Level::Floor(0));
        assert!(
            line_of(&drawn, " zed ") > line_of(&drawn, " G  Personal "),
            "{drawn}"
        );
        // You stand at the desk and stay there.
        office.tick();
        draw(&mut office, &scene, 100, 40);
        assert_eq!(office.nav.avatar, Some(arrived));
    }

    #[test]
    fn a_machines_sessions_sit_on_a_level_under_the_server_room() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let mut sessions = sessions();
        let mut far = occupant("laptop/w1:p1", Status::Working);
        far.name = "render-farm".into();
        far.level = Level::Machine(0);
        sessions.push(far);
        let under = [Under {
            name: "laptop".into(),
            current: true,
            saved: true,
            unreachable: false,
        }];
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
        scene.level = Level::ServerRoom;
        let mut drawn = String::new();
        for _ in 0..60 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 52);
        }
        assert_eq!(
            office.nav.avatar.map(|you| you.space.level),
            Some(Level::ServerRoom)
        );
        let tag = line_of(&drawn, " zed");
        assert!(
            tag > line_of(&drawn, " B  Server room ") && tag < line_of(&drawn, " U1  laptop "),
            "{drawn}"
        );
        // And on down to the machine's level, to the desk selected there.
        scene.selected = Some("laptop/w1:p1");
        scene.level = Level::Machine(0);
        for _ in 0..60 {
            office.tick();
            drawn = draw(&mut office, &scene, 100, 52);
        }
        assert_eq!(
            office.nav.avatar.map(|you| you.space.level),
            Some(Level::Machine(0))
        );
        assert!(
            line_of(&drawn, " zed") > line_of(&drawn, " U1  laptop "),
            "{drawn}"
        );

        // A short pane follows the visitor, then shows how to get back.
        let drawn = draw(&mut office, &scene, 100, 36);
        assert!(drawn.contains(" U1  laptop "), "{drawn}");
        scene.level = Level::Floor(0);
        scene.selected = None;
        let drawn = draw(&mut office, &scene, 100, 36);
        assert!(drawn.contains("1 underground hidden"), "{drawn}");
        assert!(drawn.contains(" B  Server room "), "{drawn}");
    }

    #[test]
    fn a_machine_with_nothing_running_gets_only_rows_the_building_has_left() {
        let building = parse(TWO_FLOORS, Path::new("/home/me")).expect("parses");
        let sessions = sessions();
        let machine = |name: &str, unreachable| Under {
            name: name.into(),
            current: true,
            saved: true,
            unreachable,
        };
        let under = [machine("studio", false), machine("attic", true)];
        let mut office = Office::default();
        let mut scene = scene(&building, &sessions);
        let rows_of = |drawn: &str, sign: &str| {
            let top = drawn.lines().position(|line| line.contains(sign));
            let server = drawn
                .lines()
                .position(|line| line.contains(" B  Server room "));
            top.zip(server).map(|(top, server)| server - top)
        };

        // In a pane that only just holds the floors and the board room, the
        // machines take nothing from them: the building is drawn as it is
        // without any, and says what is under it.
        let before = draw(&mut office, &scene, 100, 44);
        scene.under = &under;
        let after = draw(&mut office, &scene, 100, 44);
        assert!(
            before.contains("Board room") && after.contains("Board room"),
            "{after}"
        );
        assert_eq!(rows_of(&after, " 1  Work "), rows_of(&before, " 1  Work "));
        assert!(after.contains("2 underground hidden"), "{after}");
        assert!(!after.contains(" U1  studio "), "{after}");
        assert!(
            !office
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::Terminal(_)))
        );

        // Walk down to one and it has the pane, with a free desk that opens
        // a terminal on it.
        scene.level = Level::Machine(0);
        let visiting = draw(&mut office, &scene, 100, 44);
        assert!(visiting.contains(" U1  studio "), "{visiting}");
        assert!(visiting.contains("+ ssh terminal"), "{visiting}");
        assert!(visiting.contains("1 underground hidden"), "{visiting}");
        let (row, line) = visiting
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("+ ssh terminal"))
            .expect("drawn");
        let column = line[..line.find("+ ssh terminal").expect("found")]
            .chars()
            .count();
        assert_eq!(
            office.hit(column as u16 + 1, row as u16),
            Some(Hit::Terminal(0))
        );
        // The other one's herdr doesn't answer, and its level says so.
        scene.level = Level::Machine(1);
        let visiting = draw(&mut office, &scene, 100, 44);
        assert!(visiting.contains(" U2  attic "), "{visiting}");
        assert!(visiting.contains("unreachable"), "{visiting}");

        // A tall pane has rows to spare, so both are part of the building,
        // under the server room, with the board room still on top.
        scene.level = Level::Floor(0);
        let tall = draw(&mut office, &scene, 100, 90);
        assert!(tall.contains("Board room"), "{tall}");
        assert!(
            tall.contains(" U1  studio ") && tall.contains(" U2  attic "),
            "{tall}"
        );
        assert!(!tall.contains("underground hidden"), "{tall}");
        let terminals: Vec<&Hit> = office
            .hits
            .iter()
            .map(|(_, hit)| hit)
            .filter(|hit| matches!(hit, Hit::Terminal(_)))
            .collect();
        assert_eq!(terminals, [&Hit::Terminal(0), &Hit::Terminal(1)]);

        // A host that isn't saved has no terminal to open, and no desk for one.
        let unsaved = [Under {
            saved: false,
            ..machine("workbox", false)
        }];
        scene.under = &unsaved;
        scene.level = Level::Machine(0);
        let drawn = draw(&mut office, &scene, 100, 90);
        assert!(drawn.contains(" U1  workbox "), "{drawn}");
        assert!(!drawn.contains("+ ssh terminal"), "{drawn}");

        // Off screen, a click where the building was is not a click on it.
        scene.under = &under;
        draw(&mut office, &scene, 100, 90);
        assert!(office.contains(10, 10));
        office.hide();
        assert!(!office.contains(10, 10));
        assert_eq!(office.hit(10, 10), None);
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
            scene.level = Level::Floor(floor);
            let drawn = draw(&mut office, &scene, 100, 30);
            assert!(
                drawn.contains(&format!(" {}  Floor {floor} ", Building::level(floor))),
                "floor {floor}:\n{drawn}"
            );
            assert!(drawn.contains(" B  Server room "), "{drawn}");
        }
    }
}
