//! Draws one floor into a pixel canvas: the wall with its sign, then a pod for
//! every session, with the session at its desk and its agents beside it.
//!
//! What a pod says:
//!
//! | You see | It means |
//! | --- | --- |
//! | Typing, code scrolling up the laptop | Working |
//! | Standing and waving under a blinking `!` | Waiting on you |
//! | Standing under a blinking `▤` | Waiting at the server-room door |
//! | Seated, a `✓` over the desk | Done, with output you haven't read |
//! | Seated, the laptop dark | Idle |
//! | Small figures beside the desk | The agents the session has started |
//! | Lights running along the rail above them | Those agents are writing right now |

use super::canvas::{Canvas, Rgb};
use super::floor::{DESK_W, HUDDLE, Plan, Pod};
use super::session::{Door, Occupant, Status};
use crate::building::Brand;
use crate::sessions::team::Member;

const fn c(hex: u32) -> Rgb {
    Rgb::hex(hex)
}

const DESK: Rgb = c(0xa87444);
const DESK_FRONT: Rgb = c(0x7d5434);
const DESK_EDGE: Rgb = c(0x6b462b);
const PANEL: Rgb = c(0x6a2e4c);
const SCREEN: Rgb = c(0x1f1220);
const LAPTOP: Rgb = c(0x4a4f5a);
const CHAIR: Rgb = c(0x43354a);
const LEGS: Rgb = c(0x2e2233);
const KEYS: Rgb = c(0x9aa0aa);
const WHITE: Rgb = c(0xececec);
const TEXT: Rgb = c(0xedd4d8);
const MUTED: Rgb = c(0xab929f);
const GREEN: Rgb = c(0xdeacc0);
const YELLOW: Rgb = c(0xf08aa5);
const AMBER: Rgb = c(0xeba9c2);
const RED: Rgb = c(0xc2325a);
const BLUE: Rgb = c(0xedd4d8);
const PLATE: Rgb = c(0x241426);
const PANTS: Rgb = c(0x2e2233);

const SKIN: &[u32] = &[0xf2c9a0, 0xe0ac7e, 0xc68b59, 0x8d5b3c, 0xf7d7b5];
const HAIR: &[u32] = &[0x2b1d14, 0x5a3a22, 0xa0643a, 0xd9b25f, 0x1c1c1c, 0x7a7a7a];
/// Shirts follow the harness.
const SHIRTS: &[(&str, u32)] = &[
    ("claude", 0xd97757),
    ("codex", 0x10a37f),
    ("cursor", 0x4b7bec),
    ("gemini", 0x8e75b2),
    ("copilot", 0x6e40c9),
    ("opencode", 0xe5a00d),
];
/// An agent's shirt follows what kind of agent it is.
const AGENT_SHIRTS: &[u32] = &[0x4dd0c4, 0xf06292, 0xffd54f, 0x64b5f6, 0xaed581, 0xf0a04b];
/// Floors look different so you know where you are: (floor, wall).
const STYLES: [(&str, &str); 4] = [
    ("wood", "navy"),
    ("carpet", "sage"),
    ("tiles", "terracotta"),
    ("concrete", "charcoal"),
];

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

fn agent_shirt(kind: &str) -> Rgb {
    Rgb::hex(AGENT_SHIRTS[hash(kind) as usize % AGENT_SHIRTS.len()])
}

fn floor_colors(style: &str) -> (Rgb, Rgb) {
    match style {
        "carpet" => (c(0x4a2a45), c(0x52304c)),
        "tiles" => (c(0x5e4a59), c(0x6a5565)),
        "concrete" => (c(0x4c3f4b), c(0x443843)),
        _ => (c(0x4f3037), c(0x452a31)),
    }
}

fn wall_colors(style: &str) -> (Rgb, Rgb) {
    match style {
        "sage" => (c(0x5e3f57), c(0x4a3145)),
        "terracotta" => (c(0x7a3550), c(0x5e2940)),
        "charcoal" => (c(0x3a2740), c(0x281a2e)),
        _ => (c(0x4a2037), c(0x381828)),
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

/// Which pods a floor's sessions take: how many are drawn, how many are left
/// over, and where the empty desk for a new session goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seats {
    pub shown: usize,
    /// Sessions that don't fit. The last pod says how many.
    pub more: usize,
    /// The pod with the empty desk, when there is room for one.
    pub empty: Option<usize>,
}

pub fn seats(plan: &Plan, sessions: usize, can_start: bool) -> Seats {
    let capacity = plan.capacity();
    if sessions > capacity {
        let shown = capacity.saturating_sub(1);
        return Seats {
            shown,
            more: sessions - shown,
            empty: None,
        };
    }
    Seats {
        shown: sessions,
        more: 0,
        empty: (can_start && sessions < capacity).then_some(sessions),
    }
}

pub struct View<'a> {
    pub plan: Plan,
    /// `G`, `1`, `2`.
    pub level: &'a str,
    pub name: &'a str,
    /// The floor's index: picks its colours.
    pub style: usize,
    /// The floor's sessions, in the order they sit.
    pub sessions: &'a [&'a Occupant],
    /// The selected session's pane.
    pub selected: Option<&'a str>,
    /// The selection is on this floor.
    pub focused: bool,
    /// Right of the sign: `2 sessions · 3 agents`.
    pub summary: &'a str,
    /// Whether this floor can start a session: it gets an empty desk.
    pub can_start: bool,
    /// What the empty desk says it starts.
    pub start: &'a str,
    pub frame: u64,
    pub now: i64,
    pub clock: (u32, u32, u32),
    /// Signs to hang on this floor's wall: the lobby has the building's.
    pub brands: &'a [Brand],
    /// You, when you are on this floor.
    pub walker: Option<Walker<'a>>,
    /// The lift is moving to or from this floor.
    pub lift_busy: bool,
}

/// The person walking the office: you. Half human, half alien.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Walker<'a> {
    /// Feet, in the floor's pixels.
    pub x: i32,
    pub y: i32,
    /// The name on the tag over their head.
    pub name: &'a str,
    pub moving: bool,
    /// In the lift: only the tag shows.
    pub riding: bool,
}

const ALIEN: Rgb = c(0x7be04a);
const ALIEN_DARK: Rgb = c(0x3f9c2b);
const SUIT: Rgb = c(0x8a5cf6);

/// The lift's doors at the right end of the floor, a light over them.
fn paint_lift(canvas: &mut Canvas, plan: Plan, busy: bool, frame: u64) {
    let Some((x, feet)) = plan.lift() else {
        return;
    };
    let (left, top) = (x - 3, feet - 9);
    canvas.rect(left, top, 7, 10, c(0x4a5060));
    canvas.rect(left + 1, top + 1, 5, 9, c(0x8d95a3));
    // Doors slide apart while the lift is in use.
    let gap = if busy {
        [0, 1, 1, 0][frame as usize % 4]
    } else {
        0
    };
    canvas.rect(
        left + 3 - gap,
        top + 1,
        1 + 2 * gap,
        9,
        if busy { c(0x242536) } else { c(0x4a5060) },
    );
    let light = if busy && (frame / 2).is_multiple_of(2) {
        YELLOW
    } else if busy {
        AMBER
    } else {
        c(0x2a2e36)
    };
    canvas.set(left + 3, top - 1, light);
}

/// You: a human left half and an alien right half, an antenna on the alien
/// side, and a name tag overhead.
pub fn paint_walker(canvas: &mut Canvas, walker: Walker, frame: u64) {
    let (x, y) = (walker.x, walker.y);
    if !walker.riding {
        let blink = frame % 36 < 2;
        let swing = if walker.moving {
            if (frame / 2).is_multiple_of(2) { 1 } else { -1 }
        } else {
            0
        };
        canvas.set(x - 2, y - 2 + swing, c(0xf2c9a0));
        canvas.set(x + 3, y - 2 - swing, ALIEN);
        canvas.set(x + 2, y - 6, if blink { WHITE } else { ALIEN });
        canvas.set(x + 2, y - 5, ALIEN_DARK);
        canvas.hline(x - 1, y - 4, 2, c(0x5a3a22));
        canvas.hline(x + 1, y - 4, 2, ALIEN);
        canvas.set(x - 1, y - 3, c(0xf2c9a0));
        canvas.set(x, y - 3, c(0xf2c9a0));
        canvas.set(x + 1, y - 3, c(0x101010));
        canvas.set(x + 2, y - 3, ALIEN);
        canvas.hline(x - 1, y - 2, 2, WHITE);
        canvas.hline(x + 1, y - 2, 2, SUIT);
        canvas.hline(x - 1, y - 1, 2, WHITE.darker(0.12));
        canvas.hline(x + 1, y - 1, 2, SUIT.darker(0.15));
        // Two legs, swapping places while walking.
        let stride = walker.moving && (frame / 2).is_multiple_of(2);
        canvas.set(if stride { x } else { x - 1 }, y, PANTS);
        canvas.set(if stride { x + 1 } else { x + 2 }, y, PANTS);
    }
    let tag = format!(" {} ", walker.name);
    let width = tag.chars().count() as i32;
    let tag_x = (x - width / 2 + 1).clamp(0, (canvas.w - width).max(0));
    canvas.bold(
        tag_x,
        (y - 6).div_euclid(2) - 1,
        tag,
        c(0x1c1c1c),
        Some(ALIEN),
    );
}

/// Sign colours for brands that pick none.
const BRAND_COLORS: [u32; 4] = [0xff7aa2, 0x5ac8fa, 0xffd166, 0x7bd88f];

/// Hang the brand signs on `row`, the last one ending at `right`, as many as
/// fit right of `left`. Returns where the leftmost sign begins.
pub fn hang_brands(canvas: &mut Canvas, brands: &[Brand], left: i32, right: i32, row: i32) -> i32 {
    let mut x = right;
    for (index, brand) in brands.iter().enumerate().rev() {
        let sign = format!(" {} ", brand.name);
        let width = sign.chars().count() as i32;
        if x - width < left {
            break;
        }
        x -= width;
        let color = brand.color.map_or_else(
            || c(BRAND_COLORS[index % BRAND_COLORS.len()]),
            |(r, g, b)| Rgb(r, g, b),
        );
        canvas.bold(x, row, sign, c(0x1c1c1c), Some(color));
        x -= 1;
    }
    x + 1
}

pub fn paint(view: &View) -> Canvas {
    let plan = view.plan;
    let (floor_style, wall_style) = STYLES[view.style % STYLES.len()];
    let (floor, _) = floor_colors(floor_style);
    let mut canvas = Canvas::new(plan.width, plan.depth, floor);
    paint_floor(&mut canvas, floor_style, plan);
    paint_wall(&mut canvas, wall_style, view);
    paint_lift(&mut canvas, plan, view.lift_busy, view.frame);
    if let Some((x, feet)) = plan.stairs() {
        for step in 0..5 {
            canvas.vline(x - 2 + step, feet - step, step + 1, c(0x756882));
            canvas.set(x - 2 + step, feet - step, c(0xe5bdcd));
            canvas.set(x - 2 + step, feet - step - 3, c(0xc891aa));
        }
    }

    let seats = seats(&plan, view.sessions.len(), view.can_start);
    for (index, session) in view.sessions.iter().take(seats.shown).enumerate() {
        let pod = plan.pod(index);
        paint_pod(&mut canvas, pod, session, view);
        if view.selected == Some(session.pane_id.as_str()) {
            let (x, y, w, h) = pod.furniture();
            canvas.outline(x, y, w, h, YELLOW);
        }
    }
    if let Some(index) = seats.empty {
        let pod = plan.pod(index);
        paint_desk(&mut canvas, pod, None, view.frame);
        paint_chair(&mut canvas, pod, None, view.frame);
        canvas.text(pod.x + 1, pod.label_row(), view.start, MUTED, None);
        canvas.text(pod.x + 1, pod.label_row() + 1, "n", MUTED, None);
    }
    if seats.more > 0 {
        let pod = plan.pod(seats.shown);
        canvas.bold(
            pod.x + 1,
            pod.label_row() - 3,
            format!("+{} more", seats.more),
            TEXT,
            None,
        );
        canvas.text(
            pod.x + 1,
            pod.label_row() - 2,
            "z shows the floor",
            MUTED,
            None,
        );
    }
    // You are drawn last, in front of the desks you walk past.
    if let Some(walker) = view.walker {
        paint_walker(&mut canvas, walker, view.frame);
    }
    canvas
}

// ---------- the room ----------

fn paint_floor(canvas: &mut Canvas, style: &str, plan: Plan) {
    let (base, line) = floor_colors(style);
    for y in plan.wall..plan.depth {
        for x in 0..plan.width {
            let row = y - plan.wall;
            let seam = match style {
                "carpet" => row % 2 == 1 && (x + row) % 4 == 0,
                "tiles" => row % 4 == 3 || x % 8 == 7,
                "concrete" => row % 16 == 15 || x % 30 == 29,
                // Planks: a seam every 3 rows, joints staggered per plank.
                _ => row % 3 == 2 || (x + (row / 3) * 7) % 16 == 0,
            };
            canvas.set(x, y, if seam { line } else { base });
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

fn paint_wall(canvas: &mut Canvas, style: &str, view: &View) {
    let plan = view.plan;
    let (base, trim) = wall_colors(style);
    canvas.rect(0, 0, plan.width, plan.wall, base);
    let tall = plan.wall > 4;
    canvas.rect(
        0,
        plan.wall - if tall { 2 } else { 1 },
        plan.width,
        if tall { 2 } else { 1 },
        trim,
    );

    // The sign: which floor this is. The floor with the selection lights up.
    let sign = format!(" {}  {} ", view.level, view.name);
    let sign_row = if tall { 1 } else { 0 };
    let (sign_fg, sign_bg) = if view.focused {
        (c(0x1c1c1c), YELLOW)
    } else {
        (TEXT, PLATE)
    };
    let sign_width = sign.chars().count() as i32;
    canvas.bold(1, sign_row, sign, sign_fg, Some(sign_bg));
    // What is on the floor, at the right: beside the sign on a low wall, and
    // on the skirting of a tall one, which leaves the wall to the windows.
    let summary_width = view.summary.chars().count() as i32;
    let summary_x = (plan.width - summary_width - 1).max(if tall { 1 } else { sign_width + 3 });
    let summary_row = if tall { plan.wall / 2 - 1 } else { sign_row };
    if summary_x + summary_width <= plan.width {
        canvas.text(summary_x, summary_row, view.summary, MUTED, None);
    }

    // The lobby's signs, at the right of the wall beside the floor's own.
    let signs_right = if tall { plan.width - 1 } else { summary_x - 2 };
    let signs_left = hang_brands(canvas, view.brands, sign_width + 4, signs_right, sign_row);

    // Windows along the rest of the wall.
    let (sky, night) = sky(view.clock.0);
    let frame_color = c(0xcfd6e0);
    let (window_w, window_h, top) = if tall { (15, 6, 1) } else { (6, 2, 1) };
    let first = sign_width + 5;
    let last = if tall {
        plan.width - window_w - 3
    } else {
        summary_x - window_w - 3
    }
    .min(signs_left - window_w - 2);
    let mut x = first;
    while x <= last {
        canvas.rect(x, top, window_w, window_h, sky);
        if tall {
            canvas.outline(x, top, window_w, window_h, frame_color);
            canvas.vline(x + window_w / 2, top, window_h, frame_color);
            if night {
                canvas.set(x + 3, top + 1, WHITE);
                canvas.set(x + window_w - 4, top + 3, WHITE);
            } else {
                canvas.hline(x + 2, top + 2, 3, WHITE);
                canvas.hline(x + window_w - 6, top + 3, 3, WHITE);
            }
        }
        x += window_w + if tall { 29 } else { 14 };
    }
}

// ---------- a pod ----------

/// A line of code on a laptop screen: (indent, length) out of `width`.
fn code_line(n: u64, width: i32) -> (i32, i32) {
    let h = hash(&n.to_string());
    let indent = (h % 3) as i32;
    (
        indent.min(width - 1),
        (2 + (h >> 3) as i32 % (width - 1)).min(width - indent),
    )
}

fn standing(session: &Occupant) -> bool {
    session.needs_you()
}

fn paint_pod(canvas: &mut Canvas, pod: Pod, session: &Occupant, view: &View) {
    let frame = view.frame;
    paint_desk(canvas, pod, Some(session), frame);
    if standing(session) {
        paint_standing(canvas, pod, session, frame);
    } else {
        paint_chair(canvas, pod, Some(session), frame);
    }
    paint_team(canvas, pod, session, view);

    // What the session needs, over the desk's corner.
    let blink = (frame / 4).is_multiple_of(2);
    let mark = match (&session.door, session.status) {
        (Door::Asking { .. }, _) => Some(("▤", if blink { AMBER } else { YELLOW })),
        (_, Status::Blocked) => Some(("!", if blink { YELLOW } else { RED })),
        (_, Status::Done) => Some(("✓", BLUE)),
        _ => None,
    };
    if let Some((mark, color)) = mark {
        canvas.bold(pod.cx() + 4, (pod.y - 2) / 2, mark, color, None);
    }

    let width = pod.text_width();
    let row = pod.label_row();
    let chosen = view.selected == Some(session.pane_id.as_str());
    let (name_fg, name_bg) = if chosen {
        (c(0x1c1c1c), Some(YELLOW))
    } else {
        (TEXT, None)
    };
    canvas.bold(
        pod.x + 1,
        row,
        truncate(&session.name, width),
        name_fg,
        name_bg,
    );
    let note_color = match (&session.door, session.status) {
        (Door::Asking { .. }, _) => AMBER,
        (_, Status::Working) => GREEN,
        (_, Status::Blocked) => YELLOW,
        (_, Status::Done) => BLUE,
        (_, Status::Idle) => MUTED,
    };
    canvas.text(
        pod.x + 1,
        row + 1,
        truncate(&session.note(), width),
        note_color,
        None,
    );
    for (n, (line, color)) in detail_lines(session, view.plan.detail, view.now)
        .into_iter()
        .enumerate()
    {
        canvas.text(
            pod.x + 1,
            row + 2 + n as i32,
            truncate(&line, width),
            color,
            None,
        );
    }
}

/// The lines under an opened floor's desk: what the session was asked, then
/// each agent it has at work and what that agent is for. An agent writing
/// right now is lit.
fn detail_lines(session: &Occupant, lines: usize, now: i64) -> Vec<(String, Rgb)> {
    let mut out = Vec::new();
    if lines == 0 {
        return out;
    }
    if let Some(ask) = &session.ask {
        out.push((format!("❯ {ask}"), MUTED));
    }
    let room = lines - out.len();
    // More agents than lines: the last line says how many more.
    let shown = if session.team.len() > room {
        room.saturating_sub(1)
    } else {
        session.team.len()
    };
    for member in session.team.iter().take(shown) {
        let color = if member.talking(now) { GREEN } else { TEXT };
        let about = if member.about.is_empty() {
            String::new()
        } else {
            format!("  {}", member.about)
        };
        out.push((format!("∿ {}{about}", member.kind), color));
    }
    if session.team.len() > shown {
        out.push((
            format!("+{} more at work", session.team.len() - shown),
            MUTED,
        ));
    } else if session.finished > 0 && out.len() < lines {
        out.push((format!("✓ {} finished", session.finished), MUTED));
    }
    out
}

fn paint_desk(canvas: &mut Canvas, pod: Pod, session: Option<&Occupant>, frame: u64) {
    let x0 = pod.x + 1;
    let (cx, y) = (pod.cx(), pod.y);

    // Cubicle panel at the back, the table, its front edge and legs.
    canvas.hline(x0, y - 1, DESK_W, PANEL);
    canvas.rect(x0, y, DESK_W, 3, DESK);
    canvas.hline(x0, y + 3, DESK_W, DESK_FRONT);
    canvas.set(x0, y + 4, DESK_EDGE);
    canvas.set(x0 + DESK_W - 1, y + 4, DESK_EDGE);

    // The laptop. Its screen says what the session is doing.
    let sx = cx - 2;
    canvas.rect(sx - 1, y - 3, 6, 4, LAPTOP);
    canvas.rect(sx, y - 2, 4, 3, SCREEN);
    canvas.hline(sx - 1, y + 1, 6, KEYS);
    let Some(session) = session else {
        return;
    };
    let blink = (frame / 4).is_multiple_of(2);
    match (&session.door, session.status) {
        (Door::Asking { .. }, _) if blink => canvas.rect(sx + 1, y - 2, 2, 3, AMBER.darker(0.2)),
        (Door::Asking { .. }, _) => {}
        (_, Status::Working) => {
            // Code scrolls up as it is typed.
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
                    c(0xeba9c2)
                } else if n.is_multiple_of(5) {
                    c(0xf5cfd2)
                } else {
                    MUTED
                };
                canvas.hline(sx + indent, y - 2 + row, shown, ink);
            }
        }
        (_, Status::Blocked) if blink => canvas.rect(sx + 1, y - 2, 2, 3, YELLOW.darker(0.2)),
        (_, Status::Done) => {
            // A tick on the screen.
            canvas.set(sx, y - 1, GREEN);
            canvas.set(sx + 1, y, GREEN);
            canvas.set(sx + 2, y - 1, GREEN);
            canvas.set(sx + 3, y - 2, GREEN);
        }
        _ => {}
    }
}

struct Look {
    skin: Rgb,
    hair: Rgb,
    shirt: Rgb,
}

fn look(session: &Occupant) -> Look {
    let h = hash(&session.pane_id);
    Look {
        skin: Rgb::hex(SKIN[h as usize % SKIN.len()]),
        hair: Rgb::hex(HAIR[(h >> 3) as usize % HAIR.len()]),
        shirt: shirt_for(&session.kind),
    }
}

/// The chair, with the session in it, back to you.
fn paint_chair(canvas: &mut Canvas, pod: Pod, session: Option<&Occupant>, frame: u64) {
    let (cx, y) = (pod.cx(), pod.y);
    if let Some(session) = session {
        let look = look(session);
        canvas.hline(cx - 1, y + 3, 3, look.hair);
        canvas.hline(cx - 1, y + 4, 3, look.hair);
        canvas.hline(cx - 1, y + 5, 3, look.shirt);
        canvas.hline(cx - 1, y + 6, 3, look.shirt.darker(0.15));
        if session.status == Status::Working {
            // Typing: one arm out, then the other.
            let arm = if (frame / 2 + hash(&session.pane_id) as u64).is_multiple_of(2) {
                cx - 2
            } else {
                cx + 2
            };
            canvas.set(arm, y + 4, look.shirt);
        }
    }
    canvas.hline(cx - 1, y + 7, 3, CHAIR);
    canvas.set(cx, y + 8, LEGS);
    canvas.set(cx - 1, y + 9, LEGS);
    canvas.set(cx + 1, y + 9, LEGS);
}

/// The session on its feet beside the desk, facing you, one hand up.
fn paint_standing(canvas: &mut Canvas, pod: Pod, session: &Occupant, frame: u64) {
    let look = look(session);
    let (x, y) = pod.seat();
    canvas.hline(x - 1, y - 4, 3, look.hair);
    canvas.hline(x - 1, y - 3, 3, look.skin);
    canvas.set(x - 1, y - 3, look.hair);
    canvas.hline(x - 1, y - 2, 3, look.shirt);
    canvas.hline(x - 1, y - 1, 3, look.shirt.darker(0.15));
    canvas.set(x - 1, y, PANTS);
    canvas.set(x + 1, y, PANTS);
    let up = (frame / 3).is_multiple_of(2);
    canvas.set(x + 2, if up { y - 4 } else { y - 3 }, look.skin);
    canvas.set(x + 2, y - 2, look.shirt);
}

/// The agents the session has started, beside its desk, and the rail they
/// and the session talk over.
fn paint_team(canvas: &mut Canvas, pod: Pod, session: &Occupant, view: &View) {
    let team = &session.team;
    if team.is_empty() {
        return;
    }
    let (frame, now) = (view.frame, view.now);
    let (rail_from, rail_to, rail_y) = pod.rail();
    let length = (rail_to - rail_from + 1).max(1) as u64;
    for x in (rail_from..=rail_to).step_by(2) {
        canvas.set(x, rail_y, c(0x6b7280));
    }
    // More agents than places: the last place says how many more.
    let drawn = if team.len() > HUDDLE {
        HUDDLE - 1
    } else {
        team.len()
    };
    for (n, member) in team.iter().take(drawn).enumerate() {
        paint_agent(canvas, pod, n, member, frame, now);
        // A light on the rail: out to an agent just started, back from one writing.
        let offset = (frame + n as u64 * 5) % length;
        if now - member.started <= 8 {
            canvas.set(rail_from + offset as i32, rail_y, WHITE);
        } else if member.talking(now) {
            canvas.set(
                rail_to - offset as i32,
                rail_y,
                agent_shirt(&member.kind).mix(WHITE, 0.4),
            );
        }
    }
    if team.len() > drawn {
        let (x, y) = pod.agent(drawn);
        canvas.bold(
            x,
            (y - 2) / 2,
            format!("+{}", team.len() - drawn),
            TEXT,
            None,
        );
    }
}

/// One agent: a figure two pixels wide. It bobs while it writes.
fn paint_agent(canvas: &mut Canvas, pod: Pod, n: usize, member: &Member, frame: u64, now: i64) {
    let (x, feet) = pod.agent(n);
    let lift = (member.talking(now) && (frame / 3 + n as u64).is_multiple_of(2)) as i32;
    let y = feet - lift;
    let h = hash(&member.id);
    canvas.hline(x, y - 3, 2, Rgb::hex(HAIR[h as usize % HAIR.len()]));
    canvas.hline(x, y - 2, 2, Rgb::hex(SKIN[(h >> 3) as usize % SKIN.len()]));
    canvas.hline(x, y - 1, 2, agent_shirt(&member.kind));
    canvas.hline(x, y, 2, PANTS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::session::{member, occupant};

    fn view<'a>(plan: Plan, sessions: &'a [&'a Occupant]) -> View<'a> {
        View {
            plan,
            level: "1",
            name: "Work",
            style: 1,
            sessions,
            selected: None,
            focused: false,
            summary: "2 sessions",
            can_start: true,
            start: "+ new session",
            frame: 0,
            now: 1_000,
            clock: (10, 0, 0),
            brands: &[],
            walker: None,
            lift_busy: false,
        }
    }

    #[test]
    fn sessions_fill_pods_then_one_empty_desk_then_a_count() {
        let plan = Plan::strip(120);
        assert_eq!(
            seats(&plan, 2, true),
            Seats {
                shown: 2,
                more: 0,
                empty: Some(2)
            }
        );
        assert_eq!(seats(&plan, 2, false).empty, None);
        assert_eq!(
            seats(&plan, 4, true).empty,
            None,
            "no room for an empty desk"
        );
        assert_eq!(
            seats(&plan, 9, true),
            Seats {
                shown: 2,
                more: 7,
                empty: None
            }
        );
    }

    #[test]
    fn a_working_session_types_and_its_agents_stand_beside_the_desk() {
        let plan = Plan::strip(120);
        let mut lead = occupant("w1:p1", Status::Working);
        lead.team = vec![member("a", "Explore", 999), member("b", "Plan", 10)];
        let sessions = [&lead];
        let canvas = paint(&view(plan, &sessions));
        let pod = plan.pod(0);
        // The seated session's shirt, and both agents' shirts.
        assert_eq!(canvas.get(pod.cx(), pod.y + 5), Some(shirt_for("claude")));
        let (ax, ay) = pod.agent(0);
        // The first agent wrote a second ago: it is mid-bob on frame 0.
        assert_eq!(canvas.get(ax, ay - 2), Some(agent_shirt("Explore")));
        let (bx, by) = pod.agent(1);
        assert_eq!(canvas.get(bx, by - 1), Some(agent_shirt("Plan")));
        // A light is on the rail for the agent that is writing.
        let (from, to, rail_y) = pod.rail();
        let lit = (from..=to)
            .filter(|x| canvas.get(*x, rail_y) == Some(agent_shirt("Explore").mix(WHITE, 0.4)))
            .count();
        assert_eq!(lit, 1);
    }

    #[test]
    fn a_session_that_needs_you_stands_up() {
        let plan = Plan::strip(120);
        let waiting = occupant("w1:p1", Status::Blocked);
        let mut knocking = occupant("w1:p2", Status::Working);
        knocking.door = Door::Asking {
            command: "docker compose up".into(),
            since: 0,
        };
        let idle = occupant("w1:p3", Status::Idle);
        let sessions = [&waiting, &knocking, &idle];
        let canvas = paint(&view(plan, &sessions));
        for (index, on_feet) in [(0, true), (1, true), (2, false)] {
            let (x, y) = plan.pod(index).seat();
            // Standing shows a face; seated shows the back of a head.
            let face = canvas.get(x, y - 3);
            let look = look(sessions[index]);
            assert_eq!(face == Some(look.skin), on_feet, "session {index}");
        }
    }

    #[test]
    fn an_opened_floor_says_what_each_session_and_agent_is_doing() {
        let mut lead = occupant("w1:p1", Status::Working);
        lead.ask = Some("redesign the office".into());
        lead.team = vec![member("a", "Explore", 999), member("b", "Plan", 10)];
        lead.finished = 3;
        let lines = detail_lines(&lead, 6, 1_000);
        let text: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            text,
            [
                "❯ redesign the office",
                "∿ Explore  Explore work",
                "∿ Plan  Plan work",
                "✓ 3 finished"
            ]
        );
        // The agent writing right now is lit; the quiet one is not.
        assert_eq!((lines[1].1, lines[2].1), (GREEN, TEXT));
        // In the building view a pod has no such lines.
        assert!(detail_lines(&lead, 0, 1_000).is_empty());
        // Too many agents for the lines there are: the last says how many more.
        lead.team = (0..9)
            .map(|n| member(&format!("m{n}"), "Explore", 10))
            .collect();
        let lines = detail_lines(&lead, 6, 1_000);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5].0, "+5 more at work");
    }

    #[test]
    fn more_agents_than_places_show_as_a_count() {
        let plan = Plan::strip(120);
        let mut lead = occupant("w1:p1", Status::Working);
        lead.team = (0..11)
            .map(|n| member(&format!("m{n}"), "Explore", 10))
            .collect();
        let sessions = [&lead];
        // Seven figures and "+4": it paints without running off the pod.
        let canvas = paint(&view(plan, &sessions));
        let (x, y) = plan.pod(0).agent(HUDDLE - 2);
        assert_eq!(canvas.get(x, y - 1), Some(agent_shirt("Explore")));
        let (x, y) = plan.pod(0).agent(HUDDLE - 1);
        assert_ne!(canvas.get(x, y - 1), Some(agent_shirt("Explore")));
    }
}
