//! The basement: the server room as a strip under the floors, so it is in
//! view whenever the office is. A rack for every container, its lights
//! showing its state; the door on the left, its light showing who is waiting
//! and who is inside; and at the far end a cabinet for every saved remote
//! machine. The full Docker workspace is the Server room screen.

use super::canvas::{Canvas, Rgb};
use super::paint::{hash, truncate};
use crate::building::Access;
use crate::docker::Rack;

const fn c(hex: u32) -> Rgb {
    Rgb::hex(hex)
}

const WALL: Rgb = c(0x2a1830);
const WALL_TRIM: Rgb = c(0x1e1122);
const TILE: Rgb = c(0x3f2c42);
const TILE_LINE: Rgb = c(0x352438);
const FRAME: Rgb = c(0x1c1420);
const BAY: Rgb = c(0x100a12);
const LED_OFF: Rgb = c(0x2e2233);
const GREEN: Rgb = c(0x4cd964);
const AMBER: Rgb = c(0xffb340);
/// A session at the door, as on the floors: the rack lights keep amber.
const DOOR: Rgb = c(0xeba9c2);
const RED: Rgb = c(0xff4d4d);
const BLUE: Rgb = c(0x5ac8fa);
const TEXT: Rgb = c(0xedd4d8);
const MUTED: Rgb = c(0xab929f);
const YELLOW: Rgb = c(0xf08aa5);
const PLATE: Rgb = c(0x241426);

/// The strip's height in terminal rows.
pub const ROWS: u16 = 7;
const WALL_H: i32 = 4;
const RACK_W: i32 = 5;
const RACK_H: i32 = 7;
const RACK_PITCH: i32 = 7;
/// Racks start right of the door.
const RACKS_X: i32 = 10;

/// A saved remote machine, as the server room shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Host {
    /// The saved machine's id.
    pub key: String,
    pub name: String,
    /// None: not asked yet. Some(false): it didn't answer the last time.
    pub reachable: Option<bool>,
    pub sessions: usize,
    pub working: usize,
    pub waiting: usize,
}

impl Host {
    /// What the machine is doing, in a few words, and how loud to say it.
    pub fn note(&self) -> (String, Rgb) {
        match self.reachable {
            None => ("connecting…".into(), MUTED),
            Some(false) => ("unreachable".into(), RED),
            Some(true) if self.waiting > 0 => (format!("{} waiting on you", self.waiting), YELLOW),
            Some(true) if self.sessions == 0 => ("no sessions".into(), MUTED),
            Some(true) if self.sessions == 1 => ("1 session".into(), TEXT),
            Some(true) => (format!("{} sessions", self.sessions), TEXT),
        }
    }
}

/// A remote machine's cabinet is wider than a container's rack.
const HOST_W: i32 = 7;
/// The longest name and note shown beside a cabinet.
const HOST_TEXT: usize = 18;

pub struct View<'a> {
    pub width: i32,
    pub racks: &'a [Rack],
    /// Saved remote machines.
    pub hosts: &'a [Host],
    /// Why Docker can't be read, when it can't. Never drawn as an empty room.
    pub trouble: Option<&'a str>,
    /// The Docker context being watched.
    pub context: &'a str,
    /// Sessions waiting at the door, longest first: name and what they want to run.
    pub waiting: &'a [(String, String)],
    /// Sessions that were let in.
    pub inside: &'a [String],
    /// The house rule at the door.
    pub rule: Access,
    /// The selection is down here.
    pub focused: bool,
    pub frame: u64,
    /// You, when you have come down here.
    pub walker: Option<super::paint::Walker<'a>>,
}

/// Where you stand in the server room: just inside the door.
pub const VISITOR: (i32, i32) = (RACKS_X - 1, ROWS as i32 * 2 - 3);

/// `7/9 up · cpu 12%`.
pub fn summary(racks: &[Rack]) -> String {
    let running = racks.iter().filter(|rack| rack.state == "running").count();
    let cpu: f64 = racks.iter().filter_map(|rack| rack.cpu).sum();
    let mut text = format!("{running}/{} up", racks.len());
    if racks.iter().any(|rack| rack.cpu.is_some()) {
        text.push_str(&format!(" · cpu {cpu:.0}%"));
    }
    text
}

/// The line under the racks: who is at the door, who is inside, or the rule.
fn door_line(view: &View) -> (String, Rgb) {
    if let Some((name, command)) = view.waiting.first() {
        let others = match view.waiting.len() - 1 {
            0 => String::new(),
            more => format!(" (+{more})"),
        };
        return (format!("▤ at the door: {name}{others} · {command}"), DOOR);
    }
    if !view.inside.is_empty() {
        return (format!("inside: {}", view.inside.join(", ")), GREEN);
    }
    match view.rule {
        Access::Ask => ("door closed: sessions ask first".into(), MUTED),
        Access::Allow => ("door open: every docker command is logged".into(), MUTED),
        Access::Deny => ("door locked: no session may change anything".into(), MUTED),
    }
}

pub fn paint(view: &View) -> Canvas {
    let width = view.width;
    let depth = ROWS as i32 * 2;
    let mut canvas = Canvas::new(width, depth, TILE);
    for y in WALL_H..depth {
        for x in 0..width {
            if x % 6 == 5 || (y - WALL_H) % 4 == 3 {
                canvas.set(x, y, TILE_LINE);
            }
        }
    }
    canvas.rect(0, 0, width, WALL_H, WALL);
    canvas.hline(0, WALL_H - 1, width, WALL_TRIM);

    let sign = " B  Server room ";
    let (sign_fg, sign_bg) = if view.focused {
        (c(0x1c1c1c), YELLOW)
    } else {
        (c(0xe8bdc9), PLATE)
    };
    canvas.bold(1, 0, sign, sign_fg, Some(sign_bg));
    let right = match view.trouble {
        Some(_) => format!("docker unreachable · {}", view.context),
        None => format!("{} · {}", summary(view.racks), view.context),
    };
    let right_width = right.chars().count() as i32;
    let right_x = width - right_width - 1;
    if right_x > sign.chars().count() as i32 + 2 {
        let color = if view.trouble.is_some() { RED } else { MUTED };
        canvas.text(right_x, 0, right, color, None);
    }

    paint_door(&mut canvas, view);
    // Remote machines stand at the far end; the racks get what is left.
    let racks_right = paint_hosts(&mut canvas, view);
    let label_row = ROWS as i32 - 1;
    match view.trouble {
        Some(trouble) => {
            // An unreadable engine is said, not drawn as a quiet room.
            canvas.text(
                RACKS_X,
                (WALL_H + 2) / 2,
                truncate(trouble, (racks_right - RACKS_X).max(1) as usize),
                RED,
                None,
            );
        }
        None if view.racks.is_empty() => {
            canvas.text(RACKS_X, (WALL_H + 2) / 2, "no containers", MUTED, None);
        }
        None => paint_racks(&mut canvas, view, racks_right),
    }
    if let Some(walker) = view.walker {
        super::paint::paint_walker(&mut canvas, walker, view.frame);
    }
    let (line, color) = door_line(view);
    canvas.text(
        1,
        label_row,
        truncate(&line, (width - 2).max(1) as usize),
        color,
        None,
    );
    canvas
}

fn paint_door(canvas: &mut Canvas, view: &View) {
    let (x, y) = (2, WALL_H);
    canvas.rect(x, y, 6, 8, c(0x4a5060));
    canvas.rect(x + 1, y + 1, 4, 7, c(0x23272f));
    canvas.set(x + 4, y + 4, c(0x9aa0aa));
    let blink = (view.frame / 4).is_multiple_of(2);
    let light = if !view.waiting.is_empty() {
        if blink { AMBER } else { LED_OFF }
    } else if !view.inside.is_empty() || view.rule == Access::Allow {
        GREEN
    } else if view.rule == Access::Deny {
        RED
    } else {
        c(0x6b7280)
    };
    canvas.set(x + 2, y - 1, light);
    canvas.set(x + 3, y - 1, light);
}

/// The remote machines, from the right wall inwards: a cabinet with an
/// uplink light, then the machine's name and what it is doing. Returns where
/// the racks have to stop.
fn paint_hosts(canvas: &mut Canvas, view: &View) -> i32 {
    let mut right = view.width - 1;
    // Leave the racks room for at least three containers.
    let floor = RACKS_X + 3 * RACK_PITCH;
    for host in view.hosts.iter().rev() {
        let (note, note_color) = host.note();
        let name = truncate(&host.name, HOST_TEXT);
        let text_w = name.chars().count().max(note.chars().count()) as i32;
        let x = right - text_w - 1 - HOST_W;
        if x < floor {
            break;
        }
        let y = WALL_H + 1;
        canvas.rect(x, y, HOST_W, RACK_H, FRAME);
        canvas.rect(x + 1, y + 1, HOST_W - 2, RACK_H - 2, BAY);
        let blink = (view.frame / 5).is_multiple_of(2);
        // The uplink on top: lit while the machine answers.
        let uplink = match host.reachable {
            Some(true) => BLUE,
            Some(false) => RED,
            None if blink => AMBER,
            None => LED_OFF,
        };
        canvas.vline(x + HOST_W / 2, y - 2, 2, FRAME);
        canvas.set(x + HOST_W / 2, y - 3, uplink);
        for unit in 0..3 {
            let uy = y + 1 + unit * 2;
            canvas.hline(x + 1, uy, HOST_W - 2, c(0x23272f));
            let light = match host.reachable {
                Some(false) => {
                    if unit == 0 {
                        RED
                    } else {
                        LED_OFF
                    }
                }
                None => LED_OFF,
                // One light a session, up to three; busy ones blink.
                Some(true) if (unit as usize) < host.sessions => {
                    if host.waiting > unit as usize {
                        AMBER
                    } else if host.working > unit as usize && blink {
                        GREEN.darker(0.5)
                    } else {
                        GREEN
                    }
                }
                Some(true) => LED_OFF,
            };
            canvas.set(x + HOST_W - 2, uy, light);
        }
        canvas.bold(x + HOST_W + 1, (y + 1) / 2, name, TEXT, None);
        canvas.text(x + HOST_W + 1, (y + 1) / 2 + 1, note, note_color, None);
        right = x - 3;
    }
    right
}

fn paint_racks(canvas: &mut Canvas, view: &View, right: i32) {
    let mut racks: Vec<&Rack> = view.racks.iter().collect();
    racks.sort_by(|a, b| {
        (a.project.is_empty(), &a.project, &a.name).cmp(&(
            b.project.is_empty(),
            &b.project,
            &b.name,
        ))
    });
    let fit = ((right - RACKS_X) / RACK_PITCH).max(1) as usize;
    // More containers than room: the last place says how many more.
    let drawn = if racks.len() > fit {
        fit.saturating_sub(1)
    } else {
        racks.len()
    };
    for (n, rack) in racks.iter().take(drawn).enumerate() {
        paint_rack(
            canvas,
            rack,
            RACKS_X + n as i32 * RACK_PITCH,
            WALL_H + 1,
            view.frame,
        );
    }
    if racks.len() > drawn {
        canvas.bold(
            RACKS_X + drawn as i32 * RACK_PITCH,
            (WALL_H + 3) / 2,
            format!("+{}", racks.len() - drawn),
            TEXT,
            None,
        );
    }
}

fn paint_rack(canvas: &mut Canvas, rack: &Rack, x: i32, y: i32, frame: u64) {
    canvas.rect(x, y, RACK_W, RACK_H, FRAME);
    canvas.rect(x + 1, y + 1, RACK_W - 2, RACK_H - 2, BAY);
    let seed = hash(&rack.id) as u64;
    for unit in 0..3 {
        let uy = y + 1 + unit * 2;
        canvas.hline(x + 1, uy, RACK_W - 2, c(0x23272f));
        let lights = match rack.state.as_str() {
            "running" => {
                // Busier containers blink faster.
                let cpu = rack.cpu.unwrap_or(5.0).clamp(0.0, 400.0);
                let period = (14.0 - cpu / 8.0).clamp(2.0, 14.0) as u64;
                let phase = seed.wrapping_add(unit as u64 * 5);
                let on = (frame + phase) % period < period / 2 + 1;
                let activity = (frame + phase * 3).is_multiple_of(period + 3);
                [
                    if on { GREEN } else { LED_OFF },
                    if activity { BLUE } else { c(0x24563a) },
                ]
            }
            "paused" => [AMBER, LED_OFF],
            "restarting" => {
                let on = (frame / 3 + unit as u64).is_multiple_of(2);
                [if on { AMBER } else { LED_OFF }, LED_OFF]
            }
            _ => [if unit == 0 { RED } else { LED_OFF }, LED_OFF],
        };
        canvas.set(x + RACK_W - 3, uy, lights[0]);
        canvas.set(x + RACK_W - 2, uy, lights[1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rack(name: &str, state: &str, cpu: Option<f64>) -> Rack {
        Rack {
            id: format!("id-{name}"),
            name: name.into(),
            project: "shop".into(),
            state: state.into(),
            cpu,
        }
    }

    fn view<'a>(racks: &'a [Rack]) -> View<'a> {
        View {
            width: 100,
            racks,
            hosts: &[],
            trouble: None,
            context: "desktop-linux",
            waiting: &[],
            inside: &[],
            rule: Access::Ask,
            focused: false,
            frame: 0,
            walker: None,
        }
    }

    fn text(canvas: &Canvas) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, ROWS))
            .expect("terminal");
        terminal
            .draw(|frame| {
                let area = frame.area();
                canvas.blit(frame.buffer_mut(), area, 0)
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..ROWS)
            .map(|y| {
                (0..100)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_sign_counts_what_is_up_and_the_door_says_its_rule() {
        let racks = [
            rack("api", "running", Some(8.0)),
            rack("db", "running", Some(4.0)),
            rack("worker", "exited", None),
        ];
        assert_eq!(summary(&racks), "2/3 up · cpu 12%");
        let drawn = text(&paint(&view(&racks)));
        assert!(drawn.contains(" B  Server room "), "{drawn}");
        assert!(
            drawn.contains("2/3 up · cpu 12% · desktop-linux"),
            "{drawn}"
        );
        assert!(drawn.contains("door closed: sessions ask first"), "{drawn}");
    }

    #[test]
    fn remote_machines_stand_at_the_far_end_and_say_how_they_are() {
        let racks = [rack("api", "running", Some(8.0))];
        let hosts = [
            Host {
                name: "build-box".into(),
                reachable: Some(true),
                sessions: 3,
                working: 1,
                ..Host::default()
            },
            Host {
                name: "old-laptop".into(),
                reachable: Some(false),
                ..Host::default()
            },
        ];
        let mut view = view(&racks);
        view.hosts = &hosts;
        let drawn = text(&paint(&view));
        assert!(drawn.contains("build-box"), "{drawn}");
        assert!(drawn.contains("3 sessions"), "{drawn}");
        assert!(drawn.contains("old-laptop"), "{drawn}");
        // A machine that doesn't answer is said, never drawn as idle.
        assert!(drawn.contains("unreachable"), "{drawn}");
        assert!(drawn.find("build-box") < drawn.find("old-laptop"));
        let waiting = Host {
            reachable: Some(true),
            sessions: 2,
            waiting: 1,
            ..Host::default()
        };
        assert_eq!(waiting.note().0, "1 waiting on you");
        assert_eq!(Host::default().note().0, "connecting…");
        // A pane too narrow for them keeps the racks and leaves machines out.
        view.width = 40;
        assert!(!text(&paint(&view)).contains("old-laptop"));
    }

    #[test]
    fn whoever_waits_at_the_door_is_named_with_what_they_want() {
        let waiting = [
            ("herdr".to_owned(), "docker compose up -d".to_owned()),
            ("shop".to_owned(), "docker run alpine".to_owned()),
        ];
        let inside = ["api-tests".to_owned()];
        let mut view = view(&[]);
        view.waiting = &waiting;
        view.inside = &inside;
        let drawn = text(&paint(&view));
        assert!(
            drawn.contains("▤ at the door: herdr (+1) · docker compose up -d"),
            "{drawn}"
        );
        view.waiting = &[];
        assert!(text(&paint(&view)).contains("inside: api-tests"));
    }

    #[test]
    fn an_engine_that_cant_be_read_is_not_an_empty_room() {
        let mut view = view(&[]);
        assert!(text(&paint(&view)).contains("no containers"));
        view.trouble = Some("Cannot connect to the Docker daemon");
        let drawn = text(&paint(&view));
        assert!(drawn.contains("docker unreachable"), "{drawn}");
        assert!(
            drawn.contains("Cannot connect to the Docker daemon"),
            "{drawn}"
        );
        assert!(!drawn.contains("no containers"), "{drawn}");
    }
}
