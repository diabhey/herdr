//! The office's server room: argus's Docker screen, and its live map. Every
//! container is a rack, grouped by compose project. Running racks blink green,
//! faster the busier the container is; paused ones glow amber, stopped ones
//! show one red light. Every connection on the live map is a cable: up from
//! the rack into the tray under the ceiling, along it, and down into the rack
//! it talks to, or up to the host switch or the internet uplink on the wall.
//! Packets run along cables carrying traffic. The Docker controls sit beside
//! the room; clicking a rack selects its container.

use super::canvas::{Canvas, Rgb};
use super::paint::hash;
use crate::docker::{Cable, EXTERNAL_END, HOST_END, Rack};
use ratatui::prelude::*;
use std::collections::HashMap;

const fn c(hex: u32) -> Rgb {
    Rgb::hex(hex)
}

const WALL: Rgb = c(0x2a1830);
const WALL_TRIM: Rgb = c(0x1e1122);
const TILE: Rgb = c(0x3f2c42);
const TILE_LINE: Rgb = c(0x352438);
const VENT: Rgb = c(0x4a2e52);
const FRAME: Rgb = c(0x1c1420);
const BAY: Rgb = c(0x100a12);
const LED_OFF: Rgb = c(0x2e2233);
const GREEN: Rgb = c(0x4cd964);
const AMBER: Rgb = c(0xffb340);
const RED: Rgb = c(0xff4d4d);
const BLUE: Rgb = c(0x5ac8fa);
const TEXT: Rgb = c(0xedd4d8);
const MUTED: Rgb = c(0xab929f);
const YELLOW: Rgb = c(0xf08aa5);

const WALL_H: i32 = 8;
const RACK_W: i32 = 7;
const RACK_H: i32 = 12;
/// Rack to rack across, and row to row down (rack, two label rows, a gap).
const PITCH_X: i32 = 11;
const PITCH_Y: i32 = RACK_H + 6;
/// A project's name takes one text row above its racks.
const HEADER_H: i32 = 2;
/// Room left of the first rack for its three cable columns.
const LEFT: i32 = 5;

#[derive(Default)]
pub struct ServerRoom {
    area: Rect,
    scroll: i32,
    /// Animation frame, from the time since the room was first drawn.
    frame: u64,
    started: Option<std::time::Instant>,
    /// Snapshots draw one fixed frame.
    fixed_frame: Option<u64>,
    /// How many times bigger than one pixel per half cell the room is drawn.
    scale: i32,
    hits: Vec<(Rect, String, String)>,
}

/// Where each rack goes, as (rack index, x, y of its top); project headers,
/// as (name, x, cell row); and the room's depth. Racks come sorted by project,
/// then name.
type Floor = (Vec<(usize, i32, i32)>, Vec<(String, i32, i32)>, i32);

/// `lanes`: how deep the ceiling tray is, one pixel row per cable.
fn layout(racks: &[&Rack], width: i32, lanes: i32) -> Floor {
    // A few racks spread out over a wide room, up to twice the usual gap;
    // many pack in at the usual pitch.
    let mut largest = 0;
    let mut run = 0;
    for (index, rack) in racks.iter().enumerate() {
        run = if index > 0 && racks[index - 1].project == rack.project {
            run + 1
        } else {
            1
        };
        largest = largest.max(run);
    }
    let pitch = ((width - LEFT) / largest.max(1)).clamp(PITCH_X, 2 * PITCH_X);
    let per_row = ((width - LEFT) / pitch).max(1);
    // Centre the racks in the room.
    let used = largest.clamp(1, per_row) * pitch;
    let left = LEFT + ((width - LEFT - used) / 2).max(0);
    let mut places = Vec::new();
    let mut headers = Vec::new();
    let mut y = WALL_H + lanes + 2;
    let mut project: Option<&str> = None;
    let mut column = 0;
    for (index, rack) in racks.iter().enumerate() {
        let name = rack.project.as_str();
        if project != Some(name) {
            if project.is_some() {
                y += PITCH_Y;
            }
            project = Some(name);
            column = 0;
            let label = if name.is_empty() { "standalone" } else { name };
            headers.push((label.to_string(), left, y / 2));
            y += HEADER_H;
        } else if column == per_row {
            column = 0;
            y += PITCH_Y;
        }
        places.push((index, left + column * pitch, y));
        column += 1;
    }
    let depth = if racks.is_empty() {
        WALL_H + 10
    } else {
        y + PITCH_Y
    };
    (places, headers, depth)
}

impl ServerRoom {
    /// Draw this frame every time, for a repeatable snapshot.
    pub fn fix_frame(&mut self, frame: u64) {
        self.fixed_frame = Some(frame);
    }

    /// The width the room would like: a row of racks or two side by side.
    pub fn wanted_width(racks: usize) -> u16 {
        let across = (racks as i32).clamp(3, 6);
        (LEFT + across * PITCH_X + 2) as u16
    }

    pub fn wheel(&mut self, delta: i32) {
        // Scroll by about the same screen distance at any scale.
        self.scroll = (self.scroll + delta * (3 - self.scale.min(2))).max(0);
    }

    /// The container under a click, as (id, name).
    pub fn click(&self, column: u16, row: u16) -> Option<(String, String)> {
        self.hits
            .iter()
            .find(|(rect, _, _)| rect.contains(Position::new(column, row)))
            .map(|(_, id, name)| (id.clone(), name.clone()))
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        racks: &[Rack],
        cables: &[Cable],
        selected: Option<&str>,
        trouble: Option<&str>,
    ) {
        self.area = area;
        self.hits.clear();
        let started = *self.started.get_or_insert_with(std::time::Instant::now);
        self.frame = self
            .fixed_frame
            .unwrap_or_else(|| (started.elapsed().as_millis() / 90) as u64);
        if area.is_empty() {
            return;
        }
        let mut sorted: Vec<&Rack> = racks.iter().collect();
        sorted.sort_by(|a, b| {
            (a.project.is_empty(), &a.project, &a.name).cmp(&(
                b.project.is_empty(),
                &b.project,
                &b.name,
            ))
        });
        // Only cables between things in the room; each gets a tray lane.
        let lanes = cables.len().min(MAX_LANES as usize) as i32;
        // A few containers in a big pane get a bigger room: the biggest scale
        // at which the whole room still fits, drawn that many times larger.
        let (scale, (places, headers, depth)) = (1..=MAX_SCALE)
            .rev()
            .map(|scale| {
                let floor = layout(&sorted, area.width as i32 / scale, lanes);
                (scale, floor)
            })
            .find(|(scale, (_, _, depth))| *scale == 1 || *depth <= area.height as i32 * 2 / scale)
            .expect("scale 1 always fits");
        self.scale = scale;
        let width = area.width as i32 / scale;
        let screen_rows = area.height as i32 / scale;
        let rows = (depth + 1) / 2;
        self.scroll = self.scroll.clamp(0, (rows - screen_rows).max(0));
        // Text keeps its size when the room scales, so it can say more.
        let label_width = ((PITCH_X - 1) * scale) as usize;

        let floor_depth = depth.max(screen_rows * 2);
        let mut canvas = Canvas::new(width, floor_depth, TILE);
        self.paint_room(&mut canvas, floor_depth);
        let running = sorted.iter().filter(|rack| rack.state == "running").count();
        canvas.bold(
            2,
            1,
            format!(" SERVER ROOM  {running}/{} up ", sorted.len()),
            c(0xe8bdc9),
            Some(c(0x241426)),
        );
        for (name, x, row) in &headers {
            canvas.bold(
                *x,
                *row,
                super::paint::truncate(name, (width - x - 1).max(1) as usize),
                TEXT,
                Some(c(0x241426)),
            );
        }
        if sorted.is_empty() {
            canvas.text(
                LEFT,
                (WALL_H + 4) / 2,
                "No containers. The racks are quiet.",
                MUTED,
                None,
            );
        }
        // Cables first: the racks stand in front of them.
        let anchors: HashMap<&str, (i32, i32)> = places
            .iter()
            .map(|(index, x, y)| (sorted[*index].id.as_str(), (*x, *y)))
            .collect();
        let devices = devices(width);
        let mut inbound: HashMap<&str, Vec<&str>> = HashMap::new();
        for (lane, cable) in cables.iter().enumerate() {
            let (Some(from), Some(to)) = (
                end(&anchors, &devices, &cable.from),
                end(&anchors, &devices, &cable.to),
            ) else {
                continue;
            };
            let path = route(from, to, lane as i32 % MAX_LANES);
            self.paint_cable(&mut canvas, &path, cable);
            if cable.open {
                inbound
                    .entry(cable.to.as_str())
                    .or_default()
                    .push(cable.port.as_str());
            }
        }
        self.paint_devices(&mut canvas, &devices, cables);
        if let Some(trouble) = trouble {
            let row = (floor_depth - 2) / 2;
            canvas.text(
                LEFT,
                row,
                super::paint::truncate(
                    &format!("live map: {trouble}"),
                    (width - LEFT - 1) as usize,
                ),
                MUTED,
                None,
            );
        }
        for (index, x, y) in &places {
            let rack = sorted[*index];
            let chosen = selected == Some(rack.id.as_str());
            self.paint_rack(&mut canvas, rack, *x, *y, chosen);
            let label_row = (y + RACK_H + 1) / 2;
            let name = super::paint::truncate(&rack.name, label_width);
            let (name_fg, name_bg) = if chosen {
                (c(0x1c1c1c), Some(YELLOW))
            } else {
                (TEXT, None)
            };
            canvas.bold(*x - 1, label_row, name, name_fg, name_bg);
            let port = inbound
                .get(rack.id.as_str())
                .and_then(|ports| ports.iter().min().copied());
            let (status, color) = match (rack.state.as_str(), rack.cpu) {
                ("running", Some(cpu)) if port.is_some() => {
                    (format!("{cpu:.0}% {}", port.unwrap_or_default()), GREEN)
                }
                ("running", Some(cpu)) => (format!("{cpu:.0}% cpu"), GREEN),
                ("running", None) => ("up".to_string(), GREEN),
                ("paused", _) => ("paused".to_string(), AMBER),
                ("restarting", _) => ("restart".to_string(), AMBER),
                (other, _) => (other.to_string(), RED),
            };
            canvas.text(
                *x - 1,
                label_row + 1,
                super::paint::truncate(&status, label_width),
                color,
                None,
            );

            // The rack and its two label rows, in screen cells.
            let top = (y / 2 - self.scroll) * scale;
            let bottom = (label_row + 1 - self.scroll) * scale + scale - 1;
            if bottom >= 0 && top < area.height as i32 {
                let y0 = top.max(0);
                let y1 = bottom.min(area.height as i32 - 1);
                let x0 = ((*x - 1).max(0) * scale).min(area.width as i32 - 1);
                self.hits.push((
                    Rect::new(
                        area.x + x0 as u16,
                        area.y + y0 as u16,
                        ((PITCH_X - 1) * scale).min(area.width as i32 - x0) as u16,
                        (y1 - y0 + 1) as u16,
                    ),
                    rack.id.clone(),
                    rack.name.clone(),
                ));
            }
        }
        canvas
            .scaled(scale)
            .blit(frame.buffer_mut(), area, self.scroll * scale);
    }

    fn paint_cable(&self, canvas: &mut Canvas, path: &[(i32, i32)], cable: &Cable) {
        // Every cable into one container shares a colour.
        let hue = CABLE_COLORS[hash(&cable.to) as usize % CABLE_COLORS.len()];
        let color = match (cable.open, cable.busy) {
            (true, true) => hue,
            (true, false) => hue.mix(TILE, 0.55),
            _ => CABLE_CLOSED,
        };
        for (n, (x, y)) in path.iter().enumerate() {
            // A closed link is a dashed line: it was there, it isn't now.
            if !cable.open && n % 3 == 2 {
                continue;
            }
            canvas.set(*x, *y, color);
        }
        if cable.open && cable.busy && path.len() > 4 {
            // Packets: faster on busier cables.
            let speed = 1 + (64 - cable.rate.max(1).leading_zeros() as u64).saturating_sub(10) / 2;
            let len = path.len() as u64;
            for packet in 0..(len / 14).max(1) {
                let at = ((self.frame * speed + packet * 14) % len) as usize;
                let (x, y) = path[at];
                canvas.set(x, y, PACKET);
            }
        }
    }

    fn paint_devices(&self, canvas: &mut Canvas, devices: &Devices, cables: &[Cable]) {
        let busy = |end: &str| {
            cables
                .iter()
                .any(|cable| cable.busy && (cable.from == end || cable.to == end))
        };
        // The host's switch: ports that flicker with traffic.
        let (hx, hy) = devices.host;
        canvas.rect(hx - 4, hy - 3, 9, 3, c(0x2d323c));
        for port in 0..4 {
            let lit = busy(HOST_END) && (self.frame + port).is_multiple_of(2);
            canvas.set(
                hx - 3 + port as i32 * 2,
                hy - 2,
                if lit { GREEN } else { c(0x4a5060) },
            );
        }
        canvas.text(hx - 3, (hy - 3) / 2, "host", MUTED, None);
        // The internet uplink: a little antenna.
        let (ex, ey) = devices.external;
        canvas.rect(ex - 2, ey - 3, 5, 3, c(0x2d323c));
        canvas.vline(ex, ey - 6, 3, c(0x8a93a6));
        let lit = busy(EXTERNAL_END) && (self.frame / 3).is_multiple_of(2);
        canvas.set(ex, ey - 7, if lit { BLUE } else { c(0x3a6ea5) });
        canvas.text(ex + 2, (ey - 6) / 2, "net", MUTED, None);
    }

    fn paint_room(&self, canvas: &mut Canvas, depth: i32) {
        let width = canvas.w;
        // Raised floor tiles, with a cold-air vent tile here and there.
        for y in WALL_H..depth {
            for x in 0..width {
                let (tx, ty) = (x / 6, (y - WALL_H) / 4);
                let line = x % 6 == 5 || (y - WALL_H) % 4 == 3;
                let vent = (tx * 7 + ty * 3) % 11 == 0;
                let color = match (line, vent) {
                    (true, _) => TILE_LINE,
                    (false, true) if (x + y) % 2 == 0 => VENT,
                    _ => TILE,
                };
                canvas.set(x, y, color);
            }
        }
        canvas.rect(0, 0, width, WALL_H, WALL);
        canvas.rect(0, WALL_H - 2, width, 2, WALL_TRIM);
        // A cable tray along the wall, and the air conditioner with its fan.
        canvas.hline(0, WALL_H - 3, width, c(0x3d4250));
        if let Some(ac_x) = devices(width).air_conditioner {
            canvas.rect(ac_x, 1, 10, 4, c(0xd9dde3));
            canvas.hline(ac_x + 1, 2, 8, c(0xaab0ba));
            let blade = (self.frame / 2 % 2) as i32;
            canvas.set(ac_x + 2 + blade, 3, c(0x6b7280));
            canvas.set(ac_x + 6 + blade, 3, c(0x6b7280));
            canvas.set(
                ac_x + 8,
                1,
                if self.frame % 20 < 10 {
                    BLUE
                } else {
                    c(0x3a6ea5)
                },
            );
        }
    }

    fn paint_rack(&self, canvas: &mut Canvas, rack: &Rack, x: i32, y: i32, chosen: bool) {
        canvas.rect(x, y, RACK_W, RACK_H, FRAME);
        canvas.rect(x + 1, y + 1, RACK_W - 2, RACK_H - 2, BAY);
        canvas.hline(x, y, RACK_W, c(0x2c313b));
        // Feet.
        canvas.set(x, y + RACK_H, c(0x111111));
        canvas.set(x + RACK_W - 1, y + RACK_H, c(0x111111));
        let seed = hash(&rack.id) as u64;
        // Five server units, each a slab with two lights.
        for unit in 0..5 {
            let uy = y + 1 + unit * 2;
            canvas.hline(x + 1, uy, RACK_W - 2, c(0x23272f));
            let lights = match rack.state.as_str() {
                "running" => {
                    // Busier containers blink faster.
                    let cpu = rack.cpu.unwrap_or(5.0).clamp(0.0, 400.0);
                    let period = (14.0 - cpu / 8.0).clamp(2.0, 14.0) as u64;
                    let phase = seed.wrapping_add(unit as u64 * 5);
                    let on = (self.frame + phase) % period < period / 2 + 1;
                    let activity = (self.frame + phase * 3).is_multiple_of(period + 3);
                    [
                        if on { GREEN } else { LED_OFF },
                        if activity { BLUE } else { c(0x24563a) },
                    ]
                }
                "paused" => [AMBER, LED_OFF],
                "restarting" => {
                    let on = (self.frame / 3 + unit as u64).is_multiple_of(2);
                    [if on { AMBER } else { LED_OFF }, LED_OFF]
                }
                _ => [if unit == 0 { RED } else { LED_OFF }, LED_OFF],
            };
            canvas.set(x + RACK_W - 3, uy, lights[0]);
            canvas.set(x + RACK_W - 2, uy, lights[1]);
            canvas.set(x + 1, uy, c(0x3a3f4a));
        }
        if chosen {
            canvas.outline(x - 1, y - 1, RACK_W + 2, RACK_H + 3, YELLOW);
        }
    }
}

const CABLE_COLORS: [Rgb; 6] = [
    c(0xf0a04b),
    c(0x4dd0c4),
    c(0xf06292),
    c(0xffd54f),
    c(0x64b5f6),
    c(0xaed581),
];
const CABLE_CLOSED: Rgb = c(0x4d5361);
/// The room is drawn at most this many times bigger.
const MAX_SCALE: i32 = 2;
/// The ceiling tray is at most this many lanes deep.
const MAX_LANES: i32 = 6;
const PACKET: Rgb = c(0xfff1c1);

/// Where the host switch and the internet uplink hang: the point a cable
/// reaches them at, just under the wall.
struct Devices {
    host: (i32, i32),
    external: (i32, i32),
    /// Left edge of the air conditioner, in a room wide enough for it.
    air_conditioner: Option<i32>,
}

fn devices(width: i32) -> Devices {
    // The title takes the wall's left; the host switch, the uplink and the
    // air conditioner share the rest without overlapping.
    let air_conditioner = (width >= 64).then_some(width - 12);
    let external = air_conditioner.map_or(width - 6, |ac| ac - 6);
    Devices {
        host: ((width / 2 + 4).min(external - 12), WALL_H),
        external: (external, WALL_H),
        air_conditioner,
    }
}

/// Where a cable plugs in: the top of a rack, or a wall device.
fn end(anchors: &HashMap<&str, (i32, i32)>, devices: &Devices, id: &str) -> Option<End> {
    match id {
        HOST_END => Some(End::Wall(devices.host)),
        EXTERNAL_END => Some(End::Wall(devices.external)),
        _ => anchors.get(id).map(|(x, y)| End::Rack(*x, *y)),
    }
}

#[derive(Clone, Copy)]
enum End {
    /// A rack's top-left corner.
    Rack(i32, i32),
    Wall((i32, i32)),
}

/// The tray under the ceiling, a few lanes deep so cables don't all overlap.
const TRAY: i32 = WALL_H;

/// A cable's pixels from one end to the other: up out of the rack, along the
/// gap beside it to the ceiling tray, across, and down into the other end.
fn route(from: End, to: End, lane: i32) -> Vec<(i32, i32)> {
    let tray = TRAY + lane;
    // Down the gap left of a rack, in a column of its own when it can.
    let column = 1 + lane % 3;
    let mut points = Vec::new();
    // From an end up to the tray, as a list of corners.
    let climb = |end: End| -> Vec<(i32, i32)> {
        match end {
            End::Rack(x, y) => {
                let gap = x - column;
                vec![(x + 3, y - 1), (x + 3, y - 2), (gap, y - 2), (gap, tray)]
            }
            End::Wall((x, y)) => vec![(x, y - 1), (x, tray)],
        }
    };
    let up = climb(from);
    let mut down = climb(to);
    down.reverse();
    let corners: Vec<(i32, i32)> = up.into_iter().chain(down).collect();
    for pair in corners.windows(2) {
        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
        let steps = (x1 - x0).abs().max((y1 - y0).abs());
        for step in 0..steps {
            let x = x0 + (x1 - x0).signum() * step.min((x1 - x0).abs());
            let y = y0 + (y1 - y0).signum() * step.min((y1 - y0).abs());
            if x0 == x1 || y0 == y1 {
                points.push((x, y));
            }
        }
    }
    if let Some(last) = corners.last() {
        points.push(*last);
    }
    points.dedup();
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rack(name: &str, project: &str) -> Rack {
        Rack {
            id: format!("id-{name}"),
            name: name.into(),
            project: project.into(),
            state: "running".into(),
            cpu: Some(3.0),
        }
    }

    #[test]
    fn cables_climb_to_the_tray_and_drop_into_the_other_rack() {
        let path = route(End::Rack(2, 20), End::Rack(24, 40), 1);
        assert_eq!(path.first(), Some(&(5, 19)));
        assert_eq!(path.last(), Some(&(27, 39)));
        assert!(
            path.iter().any(|(_, y)| *y == TRAY + 1),
            "it runs along its tray lane"
        );
        assert!(
            path.contains(&(0, 15)),
            "it climbs the gap left of its rack, in its own column"
        );
        // One pixel a step: no gaps, no diagonals.
        for pair in path.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert_eq!((a.0 - b.0).abs() + (a.1 - b.1).abs(), 1, "{a:?} -> {b:?}");
        }
        let wall = route(End::Rack(2, 20), End::Wall((40, WALL_H)), 0);
        assert_eq!(
            wall.last(),
            Some(&(40, WALL_H - 1)),
            "it plugs into the wall device"
        );
    }

    #[test]
    fn wall_devices_never_overlap() {
        for width in 30..120 {
            let devices = devices(width);
            let (host, external) = (devices.host.0, devices.external.0);
            // The switch spans host-4..host+4, the uplink and its label external-2..external+4.
            assert!(host + 5 < external - 2, "width {width}");
            assert!(external + 5 <= width, "width {width}");
            if let Some(ac) = devices.air_conditioner {
                assert!(external + 5 < ac, "width {width}");
            }
        }
    }

    fn drawn(racks: &[Rack], width: u16, height: u16) -> ServerRoom {
        let mut room = ServerRoom::default();
        room.fix_frame(0);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| room.draw(frame, frame.area(), racks, &[], None, None))
            .unwrap();
        room
    }

    #[test]
    fn a_few_racks_fill_a_big_pane_and_many_pack_in() {
        let few = [rack("a", "shop"), rack("b", "shop")];
        let room = drawn(&few, 150, 50);
        assert_eq!(room.scale, MAX_SCALE);
        // A click on the middle of a scaled rack still finds it.
        let (rect, id, _) = &room.hits[0];
        let middle = (rect.x + rect.width / 2, rect.y + rect.height / 2);
        assert_eq!(
            room.click(middle.0, middle.1).map(|(id, _)| id),
            Some(id.clone())
        );
        assert!(rect.width >= ((PITCH_X - 1) * MAX_SCALE) as u16 - 1);

        let many: Vec<Rack> = (0..60).map(|n| rack(&format!("r{n}"), "big")).collect();
        assert_eq!(drawn(&many, 150, 50).scale, 1);
    }

    #[test]
    fn a_few_racks_spread_out_in_a_wide_room() {
        let racks = [rack("a", "shop"), rack("b", "shop")];
        let sorted: Vec<&Rack> = racks.iter().collect();
        let (places, _, _) = layout(&sorted, 200, 0);
        assert_eq!(places[1].1 - places[0].1, 2 * PITCH_X);
        let (places, _, _) = layout(&sorted, LEFT + 2 * PITCH_X + 1, 0);
        assert_eq!(places[1].1 - places[0].1, PITCH_X);
    }

    #[test]
    fn racks_group_by_project_and_wrap() {
        let racks = [
            rack("a", "shop"),
            rack("b", "shop"),
            rack("c", "shop"),
            rack("d", ""),
        ];
        let sorted: Vec<&Rack> = racks.iter().collect();
        // Room for two racks a row.
        let (places, headers, depth) = layout(&sorted, LEFT + 2 * PITCH_X + 1, 0);
        assert_eq!(headers.len(), 2);
        assert_eq!(places[0].2, places[1].2, "a and b share a row");
        assert!(places[2].2 > places[1].2, "c wraps to the next row");
        assert!(
            places[3].2 > places[2].2,
            "another project starts a new row"
        );
        assert!(depth > places[3].2 + RACK_H);
    }
}
