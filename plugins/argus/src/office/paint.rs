//! Draws the office into a pixel canvas: wall and floor, desks with laptops,
//! furniture, and the people, back to front.

use crate::office::agent::{Agent, Status};
use crate::office::canvas::{Canvas, Rgb};
use crate::office::catalog::Item;
use crate::office::engine::{Engine, Piece};
use crate::office::people::{FloorSpot, Goal, Person, Scene, hash};
use crate::office::room::{self, DESK_W, Desk, Pose, ROOM_W, WALL_H};
use std::collections::HashMap;

const fn c(hex: u32) -> Rgb {
    Rgb::hex(hex)
}

const DESK: Rgb = c(0xa87444);
const DESK_FRONT: Rgb = c(0x7d5434);
const DESK_EDGE: Rgb = c(0x6b462b);
const PANEL: Rgb = c(0x3d5a80);
const MONITOR: Rgb = c(0x262a35);
const SCREEN: Rgb = c(0x1c1f26);
const CHAIR: Rgb = c(0x3b3f4c);
const ERGO: Rgb = c(0x2d3e5c);
const LEGS: Rgb = c(0x2b2f3a);
const KEYS: Rgb = c(0x9aa0aa);
const GOLD: Rgb = c(0xd4a017);
const WHITE: Rgb = c(0xececec);
const LEAF: Rgb = c(0x4caf50);
const LEAF_DARK: Rgb = c(0x2e7d32);
const POT: Rgb = c(0xb5651d);
const TEXT: Rgb = c(0xe6e6e6);
const MUTED: Rgb = c(0x8a8f98);
const GREEN: Rgb = c(0x7bd88f);
const YELLOW: Rgb = c(0xffd166);
const RED: Rgb = c(0xff6b6b);
const BLUE: Rgb = c(0x8ec5ff);

pub fn floor_colors(style: &str) -> (Rgb, Rgb) {
    match style {
        "carpet" => (c(0x39465a), c(0x3e4c61)),
        "tiles" => (c(0x5b6068), c(0x6b7079)),
        "concrete" => (c(0x545759), c(0x4a4d4f)),
        "garage" => (c(0x6b6b68), c(0x5f5f5c)),
        _ => (c(0x4a4036), c(0x40372e)),
    }
}

fn wall_colors(style: &str) -> (Rgb, Rgb) {
    match style {
        "sage" => (c(0x4b5e51), c(0x3a4a3f)),
        "terracotta" => (c(0x7a4b3c), c(0x5e392d)),
        "cream" => (c(0xb9ae98), c(0x8f8673)),
        "charcoal" => (c(0x2b2b2e), c(0x1c1c1e)),
        _ => (c(0x2f3447), c(0x22252f)),
    }
}

/// What the room shows besides the people and the furniture.
pub struct View<'a> {
    pub engine: &'a Engine,
    pub agents: &'a [Agent],
    pub scene: &'a Scene,
    pub spots: &'a [FloorSpot],
    pub desks: usize,
    pub depth: i32,
    /// The desk the keyboard is on.
    pub cursor: Option<usize>,
    /// A desk item being placed: desks that can take it light up.
    pub placing: Option<&'a Item>,
    /// A piece following the pointer: item, x, y, fits.
    pub ghost: Option<(&'a str, i32, i32, bool)>,
    /// The piece selected while arranging, and whether it is picked up.
    pub selected: Option<u64>,
    pub clock: (u32, u32, u32),
}

enum Drawable<'a> {
    Desk(usize),
    Chair(usize),
    Piece(&'a Piece),
    PieceFront(&'a Piece),
    Person(&'a Person),
}

pub fn paint(view: &View) -> Canvas {
    let engine = view.engine;
    let garage = engine.level().garage;
    let floor_style = if garage {
        "garage"
    } else {
        engine.state.office.floor.as_str()
    };
    let (floor, _) = floor_colors(floor_style);
    let mut canvas = Canvas::new(ROOM_W, view.depth, floor);
    paint_floor(&mut canvas, floor_style, view.depth);
    if garage {
        paint_garage_wall(&mut canvas);
    } else {
        paint_wall(&mut canvas, &engine.state.office.wall, view.clock.0);
    }

    let placed: Vec<&Piece> = engine.placed().collect();
    let hidden = view.ghost.and(view.selected);
    for piece in placed.iter().filter(|piece| Some(piece.uid) != hidden) {
        if room::is_wall(&piece.item) {
            paint_wall_piece(&mut canvas, piece, view.clock);
        } else if room::shape(&piece.item).flat {
            paint_piece(&mut canvas, piece, &Use::default(), view.scene.frame);
        }
    }

    // Who uses what: furniture only comes alive with someone at it.
    let mut uses: HashMap<u64, Use> = HashMap::new();
    for (spot_id, person) in view.scene.occupied() {
        if let Some(spot) = view.spots.iter().find(|spot| spot.id == spot_id)
            && let Some(uid) = spot.piece
        {
            let entry = uses.entry(uid).or_default();
            entry.count += 1;
            entry.people.push((person.x, person.y));
        }
    }

    let mut drawables: Vec<(i32, Drawable)> = Vec::new();
    for desk in 0..view.desks {
        let at = Desk::at(desk);
        drawables.push((at.y * 4 + 16, Drawable::Desk(desk)));
        drawables.push((at.y * 4 + 37, Drawable::Chair(desk)));
    }
    for piece in placed.iter().filter(|piece| Some(piece.uid) != hidden) {
        let shape = room::shape(&piece.item);
        if room::is_wall(&piece.item) || shape.flat {
            continue;
        }
        drawables.push(((piece.y + shape.h - 1) * 4 - 2, Drawable::Piece(piece)));
        if matches!(piece.item.as_str(), "sofa" | "beanbag") {
            // Seated people sink into the cushions: the front goes over them.
            drawables.push(((piece.y + shape.h - 1) * 4 + 1, Drawable::PieceFront(piece)));
        }
    }
    for person in view.scene.people.values() {
        let seated = seated_at(person).is_some();
        if seated {
            continue; // drawn with the chair
        }
        let sit = spot_pose(person, view.spots) == Some(Pose::Sit);
        let key = if sit { person.y * 4 } else { person.y * 4 + 2 };
        drawables.push((key, Drawable::Person(person)));
    }
    drawables.sort_by_key(|(key, _)| *key);

    let seated: HashMap<usize, &Person> = view
        .scene
        .people
        .values()
        .filter_map(|person| seated_at(person).map(|desk| (desk, person)))
        .collect();
    let blocked_at: Vec<usize> = view
        .scene
        .people
        .values()
        .filter(|person| person.arrived() && person.status == Status::Blocked)
        .filter_map(|person| match person.goal {
            Goal::Desk(desk) => Some(desk),
            _ => None,
        })
        .collect();

    for (_, drawable) in &drawables {
        match drawable {
            Drawable::Desk(desk) => paint_desk(&mut canvas, view, *desk, seated.get(desk).copied()),
            Drawable::Chair(desk) => {
                if !blocked_at.contains(desk) {
                    paint_chair(&mut canvas, view, *desk, seated.get(desk).copied());
                }
            }
            Drawable::Piece(piece) => paint_piece(
                &mut canvas,
                piece,
                uses.get(&piece.uid).unwrap_or(&Use::default()),
                view.scene.frame,
            ),
            Drawable::PieceFront(piece) => paint_piece_front(&mut canvas, piece),
            Drawable::Person(person) => {
                paint_person(&mut canvas, person, view.spots, view.scene.frame)
            }
        }
    }

    // Ping-pong: a ball between two players.
    for piece in placed.iter().filter(|piece| piece.item == "pingpong") {
        if uses.get(&piece.uid).is_some_and(|used| used.count >= 2) {
            let t = (view.scene.frame % 28) as i32;
            let along = if t < 14 { t } else { 27 - t };
            let x = piece.x + 1 + along;
            let y = piece.y + 1 + (along % 7 == 3) as i32;
            canvas.set(x, y, WHITE);
        }
    }

    paint_labels(&mut canvas, view);
    for person in view.scene.people.values() {
        if let Some((line, _)) = &person.bubble {
            canvas.centered(
                person.x,
                (person.y - 4) / 2 - 1,
                format!(" {line} "),
                c(0x222222),
                Some(WHITE),
            );
        }
        if person.status == Status::Blocked && person.arrived() {
            let blink = (view.scene.frame / 4).is_multiple_of(2);
            canvas.bold(
                person.x,
                (person.y - 4) / 2 - 1,
                "!",
                if blink { YELLOW } else { RED },
                None,
            );
        }
    }

    if let Some((item, x, y, fits)) = view.ghost {
        canvas.ghost = Some(0.55);
        let piece = Piece {
            uid: 0,
            item: item.to_string(),
            x,
            y,
            placed: true,
        };
        if room::is_wall(item) {
            paint_wall_piece(&mut canvas, &piece, view.clock);
        } else {
            paint_piece(&mut canvas, &piece, &Use::default(), view.scene.frame);
        }
        canvas.ghost = None;
        let shape = room::shape(item);
        canvas.outline(
            x - 1,
            y - 1,
            shape.w + 2,
            shape.h + 2,
            if fits { GREEN } else { RED },
        );
    } else if let Some(uid) = view.selected
        && let Some(piece) = placed.iter().find(|piece| piece.uid == uid)
    {
        let shape = room::shape(&piece.item);
        canvas.outline(piece.x - 1, piece.y - 1, shape.w + 2, shape.h + 2, YELLOW);
    }
    canvas
}

#[derive(Default)]
struct Use {
    count: usize,
    people: Vec<(i32, i32)>,
}

fn seated_at(person: &Person) -> Option<usize> {
    match person.goal {
        Goal::Desk(desk) if person.arrived() && person.status == Status::Working => Some(desk),
        _ => None,
    }
}

fn spot_pose(person: &Person, spots: &[FloorSpot]) -> Option<Pose> {
    match &person.goal {
        Goal::Spot(id) if person.arrived() => spots
            .iter()
            .find(|spot| &spot.id == id)
            .map(|spot| spot.pose),
        _ => None,
    }
}

// ---------- the room ----------

fn paint_floor(canvas: &mut Canvas, style: &str, depth: i32) {
    let (base, line) = floor_colors(style);
    for y in WALL_H..depth {
        for x in 0..ROOM_W {
            let row = y - WALL_H;
            let seam = match style {
                "carpet" => row % 2 == 1 && (x + row) % 4 == 0,
                "tiles" => row % 4 == 3 || x % 8 == 7,
                "concrete" => row % 16 == 15 || x % 30 == 29,
                "garage" => row % 12 == 11 || x % 24 == 23,
                // Planks: a seam every 3 rows, joints staggered per plank.
                _ => row % 3 == 2 || (x + (row / 3) * 7) % 16 == 0,
            };
            canvas.set(x, y, if seam { line } else { base });
        }
    }
    if style == "garage" {
        // Oil stains.
        for (sx, sy) in [(84, 30), (101, 40), (95, 22)] {
            let stain = base.darker(0.35);
            canvas.rect(sx, sy, 4, 2, stain);
            canvas.rect(sx + 1, sy - 1, 2, 4, stain);
        }
    }
}

fn sky(hour: u32) -> (Rgb, bool) {
    match hour {
        6 | 7 | 18 | 19 => (c(0xe9a46a), false),
        8..=17 => (c(0x8ec5ff), false),
        _ => (c(0x1b2a4a), true),
    }
}

fn paint_wall(canvas: &mut Canvas, style: &str, hour: u32) {
    let (base, trim) = wall_colors(style);
    canvas.rect(0, 0, ROOM_W, WALL_H, base);
    canvas.rect(0, WALL_H - 2, ROOM_W, 2, trim);
    let (sky, night) = sky(hour);
    for (wx, ww) in room::windows(false) {
        let frame = c(0xcfd6e0);
        canvas.rect(wx, 1, ww, 6, sky);
        canvas.outline(wx, 1, ww, 6, frame);
        canvas.vline(wx + ww / 2, 1, 6, frame);
        canvas.hline(wx - 1, 7, ww + 2, frame.darker(0.15));
        if night {
            canvas.set(wx + 3, 2, WHITE);
            canvas.set(wx + ww - 4, 4, WHITE);
        } else {
            canvas.hline(wx + 2, 3, 3, WHITE);
            canvas.hline(wx + ww - 6, 4, 3, WHITE);
        }
    }
}

fn paint_garage_wall(canvas: &mut Canvas) {
    let block = c(0x8f8b84);
    let mortar = c(0x77736d);
    for y in 0..WALL_H {
        for x in 0..ROOM_W {
            let course = y / 3;
            let joint = y % 3 == 2 || (x + course * 4) % 8 == 0;
            canvas.set(x, y, if joint { mortar } else { block });
        }
    }
    // Breeze blocks: the holes.
    for x in (24..64).step_by(8) {
        canvas.set(x + 3, 1, c(0x4d4a45));
        canvas.set(x + 5, 1, c(0x4d4a45));
    }
    // The roll-up door.
    let (door_x, door_w) = room::windows(true)[0];
    canvas.rect(door_x - 1, 0, door_w + 2, WALL_H, c(0x3b3b3b));
    for y in 1..WALL_H {
        canvas.hline(
            door_x,
            y,
            door_w,
            if y % 2 == 0 { c(0xa7a9ab) } else { c(0x8d8f91) },
        );
    }
    canvas.hline(door_x + door_w / 2 - 2, WALL_H - 2, 4, c(0x555555));
    // A bare bulb on a cord.
    canvas.vline(66, 0, 3, c(0x222222));
    canvas.set(66, 3, c(0xffe58a));
}

fn paint_wall_piece(canvas: &mut Canvas, piece: &Piece, (hour, minute, second): (u32, u32, u32)) {
    match piece.item.as_str() {
        "clock" => {
            canvas.rect(piece.x, piece.y, 7, 2, c(0x120b0b));
            let colon = if second.is_multiple_of(2) { ':' } else { ' ' };
            if canvas.ghost.is_none() {
                canvas.bold(
                    piece.x + 1,
                    piece.y / 2,
                    format!("{hour:02}{colon}{minute:02}"),
                    c(0xff4d3d),
                    Some(c(0x120b0b)),
                );
            }
        }
        _ => {
            let h = hash(&piece.uid.to_string());
            let frame = c(0xc9a46a);
            let palette = [
                c(0xe76f51),
                c(0x2a9d8f),
                c(0xe9c46a),
                c(0x264653),
                c(0xf4a261),
                c(0x8ab17d),
            ];
            canvas.outline(piece.x, piece.y, 4, 6, frame);
            canvas.rect(piece.x + 1, piece.y + 1, 2, 4, c(0xf1ebe0));
            let a = palette[h as usize % palette.len()];
            let b = palette[(h >> 4) as usize % palette.len()];
            match h % 3 {
                0 => {
                    canvas.rect(piece.x + 1, piece.y + 1, 2, 2, a);
                    canvas.set(piece.x + 2, piece.y + 4, b);
                }
                1 => {
                    canvas.vline(piece.x + 1, piece.y + 2, 3, a);
                    canvas.set(piece.x + 2, piece.y + 1, b);
                }
                _ => {
                    canvas.hline(piece.x + 1, piece.y + 3, 2, a);
                    canvas.rect(piece.x + 1, piece.y + 4, 2, 1, b);
                }
            }
        }
    }
}

// ---------- desks ----------

/// A line of code on a laptop screen: (indent, length) out of `width`.
fn code_line(n: u64, width: i32) -> (i32, i32) {
    let h = hash(&n.to_string());
    let indent = (h % 3) as i32;
    (
        indent.min(width - 1),
        (2 + (h >> 3) as i32 % (width - 1)).min(width - indent),
    )
}

fn paint_desk(canvas: &mut Canvas, view: &View, desk: usize, seated: Option<&Person>) {
    let at = Desk::at(desk);
    let x0 = at.cx - DESK_W / 2;
    let y = at.y;
    let engine = view.engine;
    let frame = view.scene.frame;
    let working = seated.is_some();

    // Cubicle panel at the back, the table, its front edge and legs.
    canvas.hline(x0, y - 1, DESK_W, PANEL);
    canvas.rect(x0, y, DESK_W, 3, DESK);
    canvas.hline(x0, y + 3, DESK_W, DESK_FRONT);
    canvas.set(x0, y + 4, DESK_EDGE);
    canvas.set(x0 + DESK_W - 1, y + 4, DESK_EDGE);

    // Extra monitors at the back corners.
    for n in 0..engine.count_at(desk, "monitor") as i32 {
        let mx = if n == 0 { x0 } else { x0 + DESK_W - 3 };
        canvas.rect(mx, y - 3, 3, 2, MONITOR);
        canvas.set(mx + 1, y - 1, MONITOR);
        if working {
            canvas.set(mx + 1, y - 3, c(0x3a6ea5));
            canvas.set(mx + (frame / 6 % 2) as i32 * 2, y - 2, c(0x5a8ec5));
        }
    }

    // The laptop: a screen of code that scrolls while its agent types.
    let gold = engine.count_at(desk, "gold") > 0;
    let sx = at.cx - 2;
    canvas.rect(sx - 1, y - 3, 6, 4, if gold { GOLD } else { c(0x4a4f5a) });
    canvas.rect(sx, y - 2, 4, 3, SCREEN);
    canvas.hline(
        sx - 1,
        y + 1,
        6,
        if gold { GOLD.darker(0.15) } else { KEYS },
    );
    if working {
        let line = frame / 7;
        let typed = (frame % 7) as i32;
        for row in 0..3 {
            let n = line + row as u64;
            let (indent, length) = code_line(n, 4);
            let shown = if row == 2 {
                (length * typed / 6).max(1)
            } else {
                length
            };
            let ink = if n.is_multiple_of(4) {
                c(0x7aa2f7)
            } else if n.is_multiple_of(5) {
                c(0x9ece6a)
            } else {
                MUTED
            };
            canvas.hline(sx + indent, y - 2 + row, shown, ink);
        }
    } else if view
        .scene
        .people
        .values()
        .any(|person| person.goal == Goal::Desk(desk) && person.status == Status::Blocked)
        && (frame / 4).is_multiple_of(2)
    {
        canvas.rect(sx + 1, y - 2, 2, 3, YELLOW.darker(0.2));
    }

    // Desk things.
    if engine.count_at(desk, "plant") > 0 {
        canvas.set(x0 + 1, y, LEAF);
        canvas.set(x0 + 1, y + 1, LEAF_DARK);
        canvas.set(x0 + 1, y + 2, POT);
    }
    if engine.count_at(desk, "mug") > 0 {
        canvas.set(x0 + 8, y + 2, WHITE);
    }
    if engine.count_at(desk, "lamp") > 0 {
        canvas.set(x0 + 9, y + 1, LEGS);
        canvas.set(x0 + 9, y, if working { c(0xffe58a) } else { c(0x9a8a5a) });
    }

    // Highlights: the keyboard cursor, and desks that can take the item being placed.
    let fits = view
        .placing
        .is_some_and(|item| engine.fits_desk(item, desk));
    let cursor = view.cursor == Some(desk);
    if cursor || fits {
        let (bx, by, bw, bh) = at.bounds();
        canvas.outline(bx, by, bw, bh - 2, if cursor { YELLOW } else { GREEN });
    }
}

fn paint_chair(canvas: &mut Canvas, view: &View, desk: usize, seated: Option<&Person>) {
    let at = Desk::at(desk);
    let (cx, y) = (at.cx, at.y);
    let frame = view.scene.frame;
    if let Some(person) = seated {
        // Back to us, typing: hair, then shoulders whose arms move.
        canvas.hline(cx - 1, y + 3, 3, person.look.hair);
        canvas.hline(cx - 1, y + 4, 3, person.look.hair);
        canvas.hline(cx - 1, y + 5, 3, person.look.shirt);
        canvas.hline(cx - 1, y + 6, 3, person.look.shirt.darker(0.15));
        let arm = if (frame / 2 + desk as u64).is_multiple_of(2) {
            cx - 2
        } else {
            cx + 2
        };
        canvas.set(arm, y + 4, person.look.shirt);
    }
    let ergonomic = view.engine.count_at(desk, "chair") > 0;
    let color = if ergonomic { ERGO } else { CHAIR };
    if ergonomic {
        canvas.set(cx, y + 6, color.darker(0.2));
    }
    canvas.hline(cx - 1, y + 7, 3, color);
    canvas.set(cx, y + 8, LEGS);
    canvas.set(cx - 1, y + 9, LEGS);
    canvas.set(cx + 1, y + 9, LEGS);
}

fn paint_labels(canvas: &mut Canvas, view: &View) {
    let engine = view.engine;
    for desk in 0..view.desks {
        let at = Desk::at(desk);
        let x0 = at.cx - DESK_W / 2;
        let row = at.label_row();
        let cursor = view.cursor == Some(desk);
        let bonus = engine.bonus_at(desk);
        let badge = (bonus > 0.0).then(|| format!("+{}%", (bonus * 100.0).round() as u32));
        let room_for_name = LABEL_W - badge.as_ref().map_or(0, |badge| badge.len() + 1);
        let agent = engine
            .agent_at(desk)
            .and_then(|pane| view.agents.iter().find(|agent| agent.pane_id == pane));
        let (name, name_color) = match agent {
            Some(agent) => (truncate(&agent.name, room_for_name), TEXT),
            None => ("vacant".to_string(), MUTED),
        };
        let name_bg = cursor.then_some(YELLOW);
        let name_fg = if cursor { c(0x1c1c1c) } else { name_color };
        canvas.bold(x0, row, name, name_fg, name_bg);
        if let Some(badge) = badge {
            canvas.bold(
                x0 + LABEL_W as i32 - badge.len() as i32,
                row,
                badge,
                GREEN,
                None,
            );
        }
        if let Some(agent) = agent {
            let (word, color) = match agent.status {
                Status::Working => ("▶", GREEN),
                Status::Blocked => ("!", YELLOW),
                Status::Idle => ("·", MUTED),
                Status::Done => ("✓", BLUE),
            };
            let earned = short_money(engine.earned_by(&agent.pane_id));
            canvas.text(
                x0,
                row + 1,
                truncate(&format!("{word} {earned}"), LABEL_W),
                color,
                None,
            );
        }
    }
}

pub fn short_money(amount: f64) -> String {
    if amount >= 1000.0 {
        format!("${:.1}k", amount / 1000.0)
    } else {
        format!("${amount:.2}")
    }
}

pub fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---------- people ----------

/// Labels leave a column between neighbouring desks.
const LABEL_W: usize = DESK_W as usize - 1;

const PANTS: Rgb = c(0x2b2f3a);

fn paint_person(canvas: &mut Canvas, person: &Person, spots: &[FloorSpot], frame: u64) {
    let (x, y) = (person.x, person.y);
    let look = person.look;
    match spot_pose(person, spots) {
        Some(Pose::Sit) => {
            canvas.hline(x - 1, y - 3, 3, look.hair);
            canvas.hline(x - 1, y - 2, 3, look.skin);
            canvas.hline(x - 1, y - 1, 3, look.shirt);
            canvas.set(x - 1, y, PANTS);
            canvas.set(x + 1, y, PANTS);
        }
        pose => {
            canvas.hline(x - 1, y - 4, 3, look.hair);
            canvas.hline(x - 1, y - 3, 3, look.skin);
            canvas.set(x - 1, y - 3, look.hair);
            canvas.hline(x - 1, y - 2, 3, look.shirt);
            canvas.hline(x - 1, y - 1, 3, look.shirt.darker(0.15));
            if person.walking() && person.steps % 2 == 1 {
                canvas.set(x, y, PANTS);
            } else {
                canvas.set(x - 1, y, PANTS);
                canvas.set(x + 1, y, PANTS);
            }
            if pose == Some(Pose::Play) {
                // A paddle or a joystick in hand.
                let hand = if x < room::FLOOR_X0 + 40 {
                    x + 2
                } else {
                    x - 2
                };
                canvas.set(hand, y - 2, look.skin);
                canvas.set(hand, y - 3, RED);
            }
            if person.arrived() && person.status == Status::Blocked {
                // Waving.
                let up = (frame / 3).is_multiple_of(2);
                canvas.set(x + 2, if up { y - 4 } else { y - 3 }, look.skin);
                canvas.set(x + 2, y - 2, look.shirt);
            }
        }
    }
}

// ---------- furniture ----------

fn paint_piece(canvas: &mut Canvas, piece: &Piece, used: &Use, frame: u64) {
    let (x, y) = (piece.x, piece.y);
    let active = used.count > 0;
    let h = hash(&piece.uid.to_string());
    match piece.item.as_str() {
        "bigplant" => {
            canvas.hline(x, y, 3, LEAF);
            canvas.set(x + 1, y, LEAF_DARK);
            canvas.hline(x, y + 1, 3, LEAF_DARK);
            canvas.set(x + 1, y + 2, LEAF);
            canvas.rect(x, y + 3, 3, 2, POT);
        }
        "floorlamp" => {
            canvas.hline(x, y, 3, c(0xf3e3b5));
            canvas.hline(x, y + 1, 3, c(0xe0c98d));
            canvas.vline(x + 1, y + 2, 5, c(0x333333));
            canvas.hline(x, y + 7, 3, c(0x333333));
        }
        "rug" => {
            let colors = [c(0x7a3b3b), c(0x3b5a7a), c(0x5a7a3b)];
            let base = colors[h as usize % colors.len()];
            canvas.rect(x, y, 14, 6, base);
            canvas.outline(x, y, 14, 6, base.darker(0.3));
            canvas.outline(x + 2, y + 2, 10, 2, c(0xd9c9a3).mix(base, 0.4));
        }
        "bookshelf" => {
            let wood = c(0x6b4a2b);
            canvas.rect(x, y, 6, 9, wood);
            let books = [
                c(0xc0392b),
                c(0x2980b9),
                c(0xf1c40f),
                c(0x27ae60),
                c(0x8e44ad),
                c(0xecf0f1),
            ];
            for shelf in 0..3 {
                for slot in 0..4 {
                    let book = books[(h as usize + shelf * 5 + slot * 3) % books.len()];
                    canvas.vline(x + 1 + slot as i32, y + 1 + shelf as i32 * 3, 2, book);
                }
            }
        }
        "cooler" => {
            canvas.hline(x, y, 3, c(0x9fd3ff));
            canvas.hline(x, y + 1, 3, c(0x7ab8f0));
            canvas.rect(x, y + 2, 3, 5, c(0xdfe4ea));
            canvas.set(x + 1, y + 3, c(0x5577aa));
        }
        "whiteboard" => {
            canvas.rect(x, y, 12, 5, WHITE);
            canvas.outline(x, y, 12, 5, c(0x9aa0aa));
            canvas.hline(x + 2, y + 1, 6, c(0x4b7bec));
            canvas.hline(x + 2, y + 2, 4, c(0xe76f51));
            canvas.hline(x + 2, y + 3, 7, c(0x2a9d8f));
            canvas.set(x + 2, y + 5, c(0x666666));
            canvas.set(x + 9, y + 5, c(0x666666));
            canvas.set(x + 2, y + 6, c(0x666666));
            canvas.set(x + 9, y + 6, c(0x666666));
        }
        "sofa" => {
            let cloth = c(0x4b4f8c);
            canvas.rect(x, y, 14, 2, cloth.darker(0.15));
            canvas.rect(x, y + 2, 14, 2, cloth);
            canvas.vline(x, y + 1, 3, cloth.darker(0.25));
            canvas.vline(x + 13, y + 1, 3, cloth.darker(0.25));
            paint_piece_front(canvas, piece);
        }
        "beanbag" => {
            let colors = [c(0x3a7bd5), c(0x16a085), c(0xd35400), c(0x8e44ad)];
            let cloth = colors[h as usize % colors.len()];
            canvas.hline(x + 1, y, 3, cloth.mix(WHITE, 0.15));
            canvas.hline(x, y + 1, 5, cloth);
            paint_piece_front(canvas, piece);
        }
        "coffee" => {
            canvas.rect(x, y, 5, 9, c(0x1e1e1e));
            canvas.hline(x, y, 5, c(0x555555));
            canvas.hline(
                x + 1,
                y + 2,
                3,
                if active { c(0xffa94d) } else { c(0x2ecc71) },
            );
            canvas.rect(x + 1, y + 5, 3, 2, c(0x333333));
            if active {
                canvas.set(x + 2, y + 6, WHITE);
                let puff = (frame / 3 % 3) as i32;
                canvas.set(x + 2 + (puff == 1) as i32, y - 1 - puff.min(1), c(0xcccccc));
            }
        }
        "aquarium" => {
            canvas.rect(x, y, 12, 5, c(0x2e86c1));
            canvas.outline(x, y, 12, 5, c(0x9ad0ec));
            canvas.hline(x + 1, y + 4, 10, c(0xd4b483));
            canvas.vline(x + 2, y + 2, 2, LEAF);
            canvas.vline(x + 9, y + 1, 3, LEAF_DARK);
            for (n, color) in [c(0xff8c42), c(0xff4d6d)].into_iter().enumerate() {
                let span = 8;
                let t = ((frame / 3) as i32 + n as i32 * 5) % (2 * span);
                let fx = if t < span { t } else { 2 * span - 1 - t };
                canvas.set(x + 2 + fx, y + 1 + n as i32 * 2, color);
            }
            canvas.rect(x, y + 5, 12, 2, c(0x2b2f3a));
        }
        "pingpong" => {
            let table = c(0x2e8b57);
            canvas.rect(x, y, 16, 3, table);
            canvas.outline(x, y, 16, 3, WHITE);
            canvas.vline(x + 8, y - 1, 4, c(0xdddddd));
            canvas.set(x + 1, y + 3, LEGS);
            canvas.set(x + 14, y + 3, LEGS);
            canvas.set(x + 1, y + 4, LEGS);
            canvas.set(x + 14, y + 4, LEGS);
        }
        "arcade" => {
            let body = c(0x6a3fb5);
            canvas.rect(x, y, 5, 10, body);
            canvas.hline(x, y, 5, c(0xffcc00));
            canvas.rect(x + 1, y + 2, 3, 3, c(0x111111));
            if active {
                let palette = [c(0xff4d6d), c(0x4dd0e1), c(0xffd166), c(0x7bd88f)];
                for (n, (px, py)) in [(1, 2), (3, 3), (2, 4)].into_iter().enumerate() {
                    canvas.set(
                        x + px,
                        y + py,
                        palette[(frame as usize / 2 + n) % palette.len()],
                    );
                }
            }
            canvas.hline(x, y + 6, 5, body.darker(0.3));
            canvas.set(x + 1, y + 6, RED);
        }
        _ => canvas.rect(x, y, 3, 3, MUTED),
    }
}

/// The front of a seat, drawn over whoever sits in it.
fn paint_piece_front(canvas: &mut Canvas, piece: &Piece) {
    let (x, y) = (piece.x, piece.y);
    match piece.item.as_str() {
        "sofa" => {
            let cloth = c(0x4b4f8c);
            canvas.hline(x, y + 4, 14, cloth.darker(0.3));
            canvas.vline(x, y + 2, 3, cloth.darker(0.25));
            canvas.vline(x + 13, y + 2, 3, cloth.darker(0.25));
        }
        "beanbag" => {
            let colors = [c(0x3a7bd5), c(0x16a085), c(0xd35400), c(0x8e44ad)];
            let cloth = colors[hash(&piece.uid.to_string()) as usize % colors.len()];
            canvas.hline(x, y + 2, 5, cloth.darker(0.2));
        }
        _ => {}
    }
}
