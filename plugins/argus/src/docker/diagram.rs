// The layered layout and orthogonal routing follow the LazyDocker network map.
// See LAZYDOCKER-LICENSE.
use ratatui::prelude::*;
use std::collections::{BTreeMap, HashMap};

pub(super) struct Card {
    pub id: String,
    pub name: String,
    pub caption: String,
    pub color: Color,
}

pub(super) struct Wire {
    pub from: String,
    pub to: String,
    pub label: String,
    pub color: Color,
    pub pulse: Option<usize>,
    pub direction: Direction,
    pub dashed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Forward,
    Both,
    Undirected,
}

pub(super) struct Diagram {
    pub lines: Vec<Line<'static>>,
    pub width: usize,
}

impl Diagram {
    fn append(&mut self, canvas: Canvas, viewport: usize) {
        let inset = viewport.saturating_sub(canvas.width) / 2;
        self.width = self.width.max(canvas.width + inset);
        self.lines.extend(canvas.lines(inset));
        self.lines.push(Line::raw(""));
    }
}

pub(super) fn draw(cards: &[Card], wires: &[Wire], width: usize) -> Diagram {
    let ids: HashMap<_, _> = cards
        .iter()
        .enumerate()
        .map(|(i, card)| (card.id.as_str(), i))
        .collect();
    let edges: Vec<_> = wires
        .iter()
        .filter_map(|wire| {
            let (&from, &to) = (ids.get(wire.from.as_str())?, ids.get(wire.to.as_str())?);
            (from != to).then_some((from, to, wire))
        })
        .collect();
    let mut neighbors = vec![vec![]; cards.len()];
    let mut outgoing = vec![vec![]; cards.len()];
    for (i, &(from, to, wire)) in edges.iter().enumerate() {
        neighbors[from].push(i);
        neighbors[to].push(i);
        outgoing[from].push(to);
        if wire.direction == Direction::Both {
            outgoing[to].push(from);
        }
    }

    let mut diagram = Diagram {
        lines: Vec::new(),
        width: 0,
    };
    let mut seen = vec![false; cards.len()];
    let mut idle = Vec::new();
    for root in 0..cards.len() {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        if neighbors[root].is_empty() {
            idle.push(root);
            continue;
        }
        let mut component = Vec::new();
        let mut edge_ids = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            component.push(node);
            for &i in &neighbors[node] {
                let (from, to, _) = edges[i];
                let neighbor = if node == from {
                    edge_ids.push(i);
                    to
                } else {
                    from
                };
                if !seen[neighbor] {
                    seen[neighbor] = true;
                    pending.push(neighbor);
                }
            }
        }
        component.sort_unstable();
        edge_ids.sort_unstable();
        let connections = edge_ids.iter().map(|&i| edges[i]).collect::<Vec<_>>();
        let layers = rank_nodes(&component, &outgoing);
        if let Some(graph) = route(cards, &layers, &connections, width) {
            diagram.append(graph, width);
        } else {
            diagram.lines.push(Line::styled(
                "This group exceeds the diagram size. Press v for endpoints or scope the map.",
                Style::new().fg(crate::theme::WARN),
            ));
        }
    }

    if !idle.is_empty() {
        if !edges.is_empty() {
            diagram
                .lines
                .push(Line::styled("Unconnected containers", super::view::muted()).centered());
        }
        let card_width = width.clamp(16, 29);
        let columns = ((width + 3) / (card_width + 3)).max(1);
        for row in idle.chunks(columns) {
            let mut canvas = Canvas::new(row.len() * (card_width + 3) - 3, 4);
            for (i, &id) in row.iter().enumerate() {
                canvas.card(&cards[id], i * (card_width + 3), 0, card_width, 4);
            }
            diagram.append(canvas, width);
        }
    }
    diagram
}

// Reverse DFS finish order gives a consistent ordering even when the network
// contains cycles. Backward edges point left in the drawn graph.
fn rank_nodes(component: &[usize], outgoing: &[Vec<usize>]) -> Vec<usize> {
    let mut entered = vec![false; outgoing.len()];
    let mut finished = Vec::new();
    for &root in component {
        if entered[root] {
            continue;
        }
        let mut stack = vec![(root, 0)];
        entered[root] = true;
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&peer) = outgoing[*node].get(*next) {
                *next += 1;
                if !entered[peer] {
                    entered[peer] = true;
                    stack.push((peer, 0));
                }
            } else {
                finished.push(*node);
                stack.pop();
            }
        }
    }
    finished.reverse();
    finished
}

#[derive(Default)]
struct Vertex {
    node: Option<usize>,
    order: usize,
    top: usize,
    height: usize,
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
}

struct Segment {
    left: usize,
    right: usize,
    wire: usize,
    first: bool,
    last: bool,
    start_row: usize,
    end_row: usize,
}

fn route(
    cards: &[Card],
    ranked: &[usize],
    edges: &[(usize, usize, &Wire)],
    viewport: usize,
) -> Option<Canvas> {
    let order: HashMap<_, _> = ranked
        .iter()
        .enumerate()
        .map(|(i, &node)| (node, i))
        .collect();
    let ordered: Vec<_> = edges
        .iter()
        .map(|&(from, to, wire)| {
            let (from, to) = (order[&from], order[&to]);
            (from.min(to), from.max(to), from > to, wire)
        })
        .collect();

    let mut depths = vec![0; ranked.len()];
    let mut peers = vec![vec![]; ranked.len()];
    for &(left, right, _, _) in &ordered {
        peers[left].push(right);
    }
    for (left, targets) in peers.into_iter().enumerate() {
        for target in targets {
            depths[target] = depths[target].max(depths[left] + 1);
        }
    }
    let columns = depths.iter().copied().max()? + 1;
    let mut layers = vec![Vec::new(); columns];
    let mut vertices: Vec<_> = ranked
        .iter()
        .enumerate()
        .map(|(i, &node)| {
            layers[depths[i]].push(i);
            Vertex {
                node: Some(node),
                order: i,
                ..Default::default()
            }
        })
        .collect();
    let mut segments: Vec<Segment> = Vec::new();
    let mut gaps = vec![vec![]; columns - 1];
    let extras: usize = ordered
        .iter()
        .map(|&(left, right, _, _)| depths[right] - depths[left] - 1)
        .sum();
    if extras > 8192 {
        return None;
    }
    for (wire, &(left, right, _, _)) in ordered.iter().enumerate() {
        let mut prev = left;
        for layer in depths[left] + 1..=depths[right] {
            let dest = if layer == depths[right] {
                right
            } else {
                let dest = vertices.len();
                vertices.push(Vertex {
                    order: left,
                    ..Default::default()
                });
                layers[layer].push(dest);
                dest
            };
            let index = segments.len();
            segments.push(Segment {
                left: prev,
                right: dest,
                wire,
                first: prev == left,
                last: dest == right,
                start_row: 0,
                end_row: 0,
            });
            gaps[layer - 1].push(index);
            vertices[prev].outgoing.push(index);
            vertices[dest].incoming.push(index);
            prev = dest;
        }
    }

    for sweep in 0..4 {
        for step in 0..columns {
            let forward = sweep % 2 == 0;
            let col = if forward { step } else { columns - 1 - step };
            layers[col].sort_by_cached_key(|&i| {
                let vertex = &vertices[i];
                let links = if forward {
                    &vertex.incoming
                } else {
                    &vertex.outgoing
                };
                if links.is_empty() {
                    return vertex.order * 100;
                }
                let sum: usize = links
                    .iter()
                    .map(|&s| {
                        let peer = if forward {
                            segments[s].left
                        } else {
                            segments[s].right
                        };
                        vertices[peer].order
                    })
                    .sum();
                sum * 100 / links.len()
            });
            for (row, &v) in layers[col].iter().enumerate() {
                vertices[v].order = row;
            }
        }
    }

    let mut positions = Vec::with_capacity(columns);
    let mut card_widths = Vec::with_capacity(columns);
    let mut height = 0;
    let mut x = 0;
    let min_card = if viewport < 65 { 15 } else { 19 };
    let max_card = if viewport < 65 { 18 } else { 30 };
    for (i, layer) in layers.iter().enumerate() {
        positions.push(x);
        let width = layer
            .iter()
            .filter_map(|&node| {
                let card = &cards[vertices[node].node?];
                Some(Line::raw(&card.name).width() + 4)
            })
            .max()
            .unwrap_or(min_card)
            .clamp(min_card, max_card);
        card_widths.push(width);
        x += width;
        if let Some(gap) = gaps.get(i) {
            x += gap.len() + if viewport < 65 { 13 } else { 19 };
        }
        let mut y = 0;
        for &v in layer {
            let vertex = &mut vertices[v];
            vertex.top = y;
            vertex.height = if vertex.node.is_none() {
                1
            } else {
                vertex.incoming.len().max(vertex.outgoing.len()).max(2) + 2
            };
            y += vertex.height + 1;
        }
        height = height.max(y.saturating_sub(1));
    }
    if x.saturating_mul(height) > 400_000 {
        return None;
    }
    for layer in &layers {
        let tail = &vertices[*layer.last()?];
        let offset = (height - tail.top - tail.height) / 2;
        for &v in layer {
            vertices[v].top += offset;
        }
    }
    for vertex in &vertices {
        for (outgoing, adjacent) in [(true, &vertex.outgoing), (false, &vertex.incoming)] {
            let mut adjacent = adjacent.clone();
            adjacent.sort_by_key(|&index| {
                let segment = &segments[index];
                let peer = if outgoing {
                    &vertices[segment.right]
                } else {
                    &vertices[segment.left]
                };
                peer.top + peer.height / 2
            });
            let slots = vertex.height.saturating_sub(2);
            let count = adjacent.len();
            for (i, index) in adjacent.into_iter().enumerate() {
                let row = vertex.top
                    + if vertex.node.is_some() {
                        1 + (i * slots + slots / 2) / count
                    } else {
                        0
                    };
                if outgoing {
                    segments[index].start_row = row;
                } else {
                    segments[index].end_row = row;
                }
            }
        }
    }

    let mut canvas = Canvas::new(x, height);
    for (col, layer) in layers.iter().enumerate() {
        for &v in layer {
            let vertex = &vertices[v];
            if let Some(node) = vertex.node {
                canvas.card(
                    &cards[node],
                    positions[col],
                    vertex.top,
                    card_widths[col],
                    vertex.height,
                );
            }
        }
    }

    // Render labels after all connector paths so an intersecting route can't cover a label.
    let mut arrows = Vec::new();
    let mut labels = Vec::new();
    let mut pulses = Vec::new();
    for (col, gap) in gaps.iter_mut().enumerate() {
        gap.sort_by_key(|&i| (segments[i].start_row, segments[i].end_row));
        let left = positions[col] + card_widths[col];
        let right = positions[col + 1] - 1;
        let spacing = right - left + 1;
        for (lane, &index) in gap.iter().enumerate() {
            let segment = &segments[index];
            let (_, _, flipped, wire) = ordered[segment.wire];
            let channel = left + (spacing - gap.len()) / 2 + lane;
            let (start, end) = (segment.start_row, segment.end_row);
            let from_card = vertices[segment.left].node.is_some();
            let to_card = vertices[segment.right].node.is_some();
            let a = if from_card { left } else { positions[col] };
            canvas.horizontal(a, channel, start, wire.color, wire.dashed);
            canvas.vertical(channel, start, end, wire.color, wire.dashed);
            canvas.horizontal(channel, right, end, wire.color, wire.dashed);
            if from_card {
                canvas.port(left - 1, start, '├');
                if segment.first
                    && wire.direction != Direction::Undirected
                    && (flipped || wire.direction == Direction::Both)
                {
                    arrows.push((left, start, '◀', wire.color));
                }
            }
            if to_card {
                canvas.port(right + 1, end, '┤');
                if segment.last
                    && wire.direction != Direction::Undirected
                    && (!flipped || wire.direction == Direction::Both)
                {
                    arrows.push((right, end, '▶', wire.color));
                }
            }
            let label_width = if start == end {
                spacing.saturating_sub(4)
            } else if flipped {
                channel.saturating_sub(left + 3)
            } else {
                right.saturating_sub(channel + 3)
            };
            if (segment.last && !flipped) || (segment.first && flipped) {
                let label = if Line::raw(&wire.label).width() + 2 <= label_width
                    && !wire.label.is_empty()
                {
                    format!(" {} ", wire.label)
                } else {
                    clipped(&wire.label, label_width)
                };
                if !label.is_empty() {
                    let size = Line::raw(&label).width();
                    let at = if start == end {
                        left + (spacing - size) / 2
                    } else if flipped {
                        left + 2
                    } else {
                        right - size - 1
                    };
                    labels.push((at, if flipped { start } else { end }, label, wire.color));
                }
            }
            if let Some(step) = wire.pulse {
                let span = right - left;
                let progress = step % span.max(1);
                let px = if flipped {
                    right - progress
                } else {
                    left + progress
                };
                let row = if px <= channel { start } else { end };
                pulses.push((px, row, wire.color));
            }
        }
    }
    for (x, y, color) in pulses {
        let cell = canvas.cell(x, y);
        if cell.rune.is_none() && cell.directions == (LEFT | RIGHT) {
            canvas.put(x, y, '●', color);
        }
    }
    for (x, y, label, color) in labels {
        canvas.text(x, y, &label, color);
    }
    for (x, y, arrow, color) in arrows {
        canvas.put(x, y, arrow, color);
    }
    Some(canvas)
}

const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const UP: u8 = 4;
const DOWN: u8 = 8;
const WIRES: [char; 16] = [
    ' ', '─', '─', '─', '│', '┘', '└', '┴', '│', '┐', '┌', '┬', '│', '┤', '├', '┼',
];

#[derive(Clone, Copy, Default)]
struct Cell {
    rune: Option<char>,
    directions: u8,
    dashed: bool,
    color: Color,
}

struct Canvas {
    width: usize,
    rows: Vec<BTreeMap<usize, Cell>>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            rows: vec![BTreeMap::new(); height],
        }
    }

    fn cell(&mut self, x: usize, y: usize) -> &mut Cell {
        self.rows[y].entry(x).or_default()
    }

    fn put(&mut self, x: usize, y: usize, rune: char, color: Color) {
        let cell = self.cell(x, y);
        cell.rune = Some(rune);
        cell.color = color;
    }

    fn port(&mut self, x: usize, y: usize, rune: char) {
        self.cell(x, y).rune = Some(rune);
    }

    fn text(&mut self, mut x: usize, y: usize, value: &str, color: Color) {
        for rune in value.chars() {
            let width = Span::raw(rune.to_string()).width();
            if width > 0 {
                self.put(x, y, rune, color);
                x += width;
            }
        }
    }

    fn horizontal(&mut self, from: usize, to: usize, row: usize, color: Color, dashed: bool) {
        for x in from..=to {
            let cell = self.cell(x, row);
            cell.directions |= if x > from { LEFT } else { 0 } | if x < to { RIGHT } else { 0 };
            cell.color = color;
            cell.dashed = dashed;
        }
    }

    fn vertical(&mut self, col: usize, from: usize, to: usize, color: Color, dashed: bool) {
        let (start, end) = (from.min(to), from.max(to));
        for y in start..=end {
            let cell = self.cell(col, y);
            cell.directions |= if y > start { UP } else { 0 } | if y < end { DOWN } else { 0 };
            cell.color = color;
            cell.dashed = dashed;
        }
    }

    fn card(&mut self, card: &Card, x: usize, y: usize, width: usize, height: usize) {
        let right = x + width - 1;
        let bottom = y + height - 1;
        for (row, left, end) in [(y, '╭', '╮'), (bottom, '╰', '╯')] {
            self.put(x, row, left, card.color);
            self.put(right, row, end, card.color);
            for col in x + 1..right {
                self.put(col, row, '─', card.color);
            }
        }
        for row in y + 1..bottom {
            self.put(x, row, '│', card.color);
            self.put(right, row, '│', card.color);
        }
        self.text(
            x + 2,
            y + 1,
            &clipped(&card.name, width - 4),
            crate::theme::WORK_FG,
        );
        self.text(
            x + 2,
            y + 2,
            &clipped(&card.caption, width - 4),
            crate::theme::WORK_MUTED,
        );
    }

    fn lines(self, inset: usize) -> Vec<Line<'static>> {
        self.rows
            .into_iter()
            .map(|row| {
                let mut x = 0;
                let mut spans = vec![Span::raw(" ".repeat(inset))];
                let mut text = String::new();
                let mut color = Color::Reset;
                for (at, cell) in row {
                    let wire = WIRES[cell.directions as usize];
                    let rune = cell.rune.unwrap_or(match (wire, cell.dashed) {
                        ('─', true) => '┄',
                        ('│', true) => '┆',
                        _ => wire,
                    });
                    if at < x {
                        continue;
                    } // A wide glyph occupies the following column.
                    if at != x || cell.color != color {
                        if !text.is_empty() {
                            spans.push(Span::styled(
                                std::mem::take(&mut text),
                                Style::new().fg(color),
                            ));
                        }
                        if at != x {
                            spans.push(Span::raw(" ".repeat(at - x)));
                        }
                        color = cell.color;
                    }
                    text.push(rune);
                    // Connection and border glyphs are all one column wide.
                    x = at
                        + if rune.is_ascii() {
                            1
                        } else {
                            Span::raw(rune.to_string()).width()
                        };
                }
                if !text.is_empty() {
                    spans.push(Span::styled(text, Style::new().fg(color)));
                }
                Line::from(spans)
            })
            .collect()
    }
}

fn clipped(value: &str, width: usize) -> String {
    if Line::raw(value).width() <= width {
        return value.to_owned();
    }
    if width < 4 {
        return String::new();
    }
    let mut text = String::new();
    let mut used = 0;
    for rune in value.chars() {
        let cells = Span::raw(rune.to_string()).width();
        if used + cells >= width {
            break;
        }
        text.push(rune);
        used += cells;
    }
    text.push('…');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    fn cards() -> Vec<Card> {
        ["browser", "gateway", "service"]
            .into_iter()
            .map(|name| Card {
                id: name.into(),
                name: name.into(),
                caption: "project".into(),
                color: theme::WORK_BORDER,
            })
            .collect()
    }

    fn wire(from: &str, to: &str, direction: Direction) -> Wire {
        Wire {
            from: from.into(),
            to: to.into(),
            label: ":8080".into(),
            color: theme::INFO,
            pulse: None,
            direction,
            dashed: direction == Direction::Undirected,
        }
    }

    fn plain(graph: Diagram) -> String {
        graph
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn routes_a_cycle_across_layers_without_duplicating_containers() {
        let graph = draw(
            &cards(),
            &[
                wire("browser", "gateway", Direction::Forward),
                wire("gateway", "service", Direction::Forward),
                wire("service", "browser", Direction::Forward),
            ],
            100,
        );
        let text = plain(graph);
        assert_eq!(text.matches("browser").count(), 1);
        assert_eq!(text.matches("gateway").count(), 1);
        assert_eq!(text.matches("service").count(), 1);
        assert_eq!(text.matches('▶').count(), 2);
        assert_eq!(text.matches('◀').count(), 1);
        assert_eq!(text.matches(":8080").count(), 3);
    }

    #[test]
    fn distinguishes_membership_from_a_bidirectional_connection() {
        let membership = plain(draw(
            &cards(),
            &[wire("browser", "gateway", Direction::Undirected)],
            48,
        ));
        assert!(membership.contains('┄'));
        assert!(!membership.contains(['◀', '▶']));
        let traffic = plain(draw(
            &cards(),
            &[wire("browser", "gateway", Direction::Both)],
            48,
        ));
        assert!(traffic.contains('◀'));
        assert!(traffic.contains('▶'));
    }
}
