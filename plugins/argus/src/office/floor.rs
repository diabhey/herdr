//! A floor's plan in pixels (one column wide, half a row tall): the wall at
//! the top, then rows of pods. A pod is one session: its desk on the left and,
//! beside it, room for the agents it has started.
//!
//! In the building view a pod is as small as it can be. On a floor opened to
//! fill the screen it is wider and deeper, with lines under the desk for what
//! the session was asked and what each of its agents is doing.

/// A desk and the space beside it for the session's agents.
pub const POD_W: i32 = 27;
/// From one row of pods to the next: desk, chair and two lines of labels.
pub const POD_H: i32 = 18;
pub const DESK_W: i32 = 10;
const MARGIN: i32 = 2;
/// The lift at the right end of every floor: the way between floors.
pub const LIFT_W: i32 = 9;
/// Room kept for the stairs, between the last desk and the lift.
pub const STAIRS_W: i32 = 11;
/// A strip in the building view has a low wall; a floor with height to spare
/// has a full one.
pub const STRIP_WALL: i32 = 4;
pub const FULL_WALL: i32 = 10;
/// Agents drawn beside a desk: two rows of four. More show as a count.
pub const HUDDLE: usize = 8;
/// A floor narrower than this can't fit a pod.
pub const MIN_WIDTH: i32 = MARGIN + POD_W;
/// A pod on an opened floor, when the floor is wide enough for it.
const WIDE_POD_W: i32 = 48;
/// Lines under an opened floor's desk: what was asked, then its agents.
pub const DETAIL_LINES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub width: i32,
    /// Pixels from the top of the wall to the bottom of the floor.
    pub depth: i32,
    pub wall: i32,
    pub per_row: usize,
    pub rows: usize,
    pub pod_w: i32,
    pub pod_h: i32,
    /// Lines of detail under each desk's labels.
    pub detail: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pod {
    /// The pod's left edge.
    pub x: i32,
    /// The desk's back edge.
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Plan {
    fn per_row(width: i32, pod_w: i32) -> usize {
        // The lift and the stairs have their own strip at the far end, so no
        // width puts a desk where the stairs go.
        ((width - MARGIN - LIFT_W - STAIRS_W) / pod_w).max(1) as usize
    }

    /// Where someone stands in the lift: their feet. None on a floor too
    /// narrow to have one beside its desks.
    pub fn lift(&self) -> Option<(i32, i32)> {
        (self.width >= MARGIN + self.pod_w + LIFT_W)
            .then(|| (self.width - LIFT_W / 2 - 2, self.wall + 12))
    }

    pub fn column(&self, x: i32) -> usize {
        ((x - MARGIN).max(0) / self.pitch()).min(self.per_row as i32 - 1) as usize
    }

    /// Where someone stands on the stairs, between the last desk and the
    /// lift. None only on a floor too narrow for one desk, stairs and a lift.
    pub fn stairs(&self) -> Option<(i32, i32)> {
        let (x, y) = self.lift()?;
        (self.pod(self.per_row - 1).x + self.pod_w <= x - STAIRS_W).then_some((x - 9, y))
    }

    /// The foreground aisle, clear of the laptop and the desk labels.
    pub fn beside(&self, index: usize) -> (i32, i32) {
        let pod = self.pod(index.min(self.capacity().saturating_sub(1)));
        (pod.x + 23, pod.seat().1 + 1)
    }

    /// One row of pods under a low wall: the least a floor can be drawn in.
    #[cfg(test)]
    pub fn strip(width: i32) -> Plan {
        Self::fit(width, STRIP_WALL + POD_H)
    }

    /// A floor drawn into `depth` pixels, as in the building view: a full
    /// wall once there is room for one, and as many rows of pods as fit.
    pub fn fit(width: i32, depth: i32) -> Plan {
        let wall = if depth >= FULL_WALL + POD_H {
            FULL_WALL
        } else {
            STRIP_WALL
        };
        Plan {
            width,
            depth: depth + depth % 2,
            wall,
            per_row: Self::per_row(width, POD_W),
            rows: ((depth - wall) / POD_H).max(1) as usize,
            pod_w: POD_W,
            pod_h: POD_H,
            detail: 0,
        }
    }

    /// A floor opened to fill the screen: as many rows as `pods` need, at
    /// least `min_depth` deep, each pod with lines of detail under its desk.
    pub fn full(width: i32, pods: usize, min_depth: i32) -> Plan {
        // Wide pods only where the lift and the stairs still fit beside one.
        let pod_w = if width >= MARGIN + WIDE_POD_W + LIFT_W + STAIRS_W {
            WIDE_POD_W
        } else {
            POD_W
        };
        let pod_h = POD_H + 2 * DETAIL_LINES as i32;
        let per_row = Self::per_row(width, pod_w);
        let rows = pods.div_ceil(per_row).max(1);
        let depth = (FULL_WALL + rows as i32 * pod_h + 2).max(min_depth);
        Plan {
            width,
            depth: depth + depth % 2,
            wall: FULL_WALL,
            per_row,
            rows,
            pod_w,
            pod_h,
            detail: DETAIL_LINES,
        }
    }

    /// How many pods fit.
    pub fn capacity(&self) -> usize {
        self.per_row * self.rows
    }

    /// Pods spread across the width, so a wide floor doesn't crowd its left.
    fn pitch(&self) -> i32 {
        ((self.width - 2 * MARGIN - LIFT_W - STAIRS_W) / self.per_row as i32).max(self.pod_w)
    }

    pub fn pod(&self, index: usize) -> Pod {
        let column = (index % self.per_row) as i32;
        let row = (index / self.per_row) as i32;
        Pod {
            x: MARGIN + column * self.pitch(),
            y: self.wall + 4 + row * self.pod_h,
            w: self.pod_w,
            h: self.pod_h,
        }
    }
}

impl Pod {
    /// The desk's middle column.
    pub fn cx(&self) -> i32 {
        self.x + 1 + DESK_W / 2
    }

    /// Where the session sits: its feet.
    pub fn seat(&self) -> (i32, i32) {
        (self.cx(), self.y + 8)
    }

    /// Where the session's n-th agent stands: its left foot. Two rows of
    /// four beside the desk, the back row first.
    pub fn agent(&self, n: usize) -> (i32, i32) {
        let column = (n % 4) as i32;
        let row = (n / 4).min(1) as i32;
        (self.x + DESK_W + 3 + column * 3, self.y + 3 + row * 5)
    }

    /// The rail the session and its agents talk over: from the laptop's edge
    /// to the far end of the huddle, just above the desk.
    pub fn rail(&self) -> (i32, i32, i32) {
        (self.cx() + 4, self.x + POD_W - 3, self.y - 2)
    }

    /// The cell row of the name; the note sits on the row under it.
    pub fn label_row(&self) -> i32 {
        (self.y + 10) / 2
    }

    /// Characters a line of text under the desk has room for.
    pub fn text_width(&self) -> usize {
        (self.w - 2).max(1) as usize
    }

    /// The desk and the huddle, without the lines of text under them.
    pub fn furniture(&self) -> (i32, i32, i32, i32) {
        (self.x, self.y - 4, POD_W - 1, 14)
    }

    /// The pod's whole area. (x, y, width, height).
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        (self.x, self.y - 4, self.w - 1, self.h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strip_is_one_row_and_a_floor_grows_with_its_sessions() {
        let strip = Plan::strip(120);
        assert_eq!((strip.per_row, strip.rows, strip.depth), (3, 1, 22));
        // With height to spare a floor gets its full wall, then a second row.
        let roomy = Plan::fit(120, 40);
        assert_eq!((roomy.wall, roomy.rows, roomy.depth), (FULL_WALL, 1, 40));
        assert_eq!(Plan::fit(120, 26).wall, STRIP_WALL);
        assert_eq!(Plan::fit(120, 46).rows, 2);
        // Even a sliver of a floor shows one pod.
        assert_eq!(Plan::strip(10).per_row, 1);

        // An opened floor has wider, deeper pods with lines of detail.
        let floor = Plan::full(120, 5, 40);
        assert_eq!(
            (floor.per_row, floor.rows, floor.detail),
            (2, 3, DETAIL_LINES)
        );
        assert!(floor.depth >= FULL_WALL + 3 * floor.pod_h);
        assert_eq!(floor.depth % 2, 0);
        assert!(floor.pod(0).text_width() > Plan::strip(120).pod(0).text_width());
        // A big room stays as deep as the screen; a narrow one keeps small pods.
        assert_eq!(Plan::full(120, 1, 180).depth, 180);
        assert_eq!(Plan::full(40, 1, 0).pod_w, POD_W);
    }

    #[test]
    fn every_floor_wide_enough_has_stairs_clear_of_its_desks_and_lift() {
        // The stairs used to appear only where a width left room by chance.
        for width in MARGIN + POD_W + LIFT_W + STAIRS_W..=420 {
            for plan in [Plan::fit(width, 46), Plan::full(width, 9, 0)] {
                let (lift, _) = plan.lift().expect("a lift");
                let (stairs, _) = plan
                    .stairs()
                    .unwrap_or_else(|| panic!("no stairs at width {width}"));
                let last = plan.pod(plan.per_row - 1);
                // Drawn from two left of where you stand to two right of it.
                assert!(
                    last.x + last.w <= stairs - 2,
                    "width {width}: desk under the stairs"
                );
                assert!(
                    stairs + 2 < lift - LIFT_W / 2,
                    "width {width}: stairs in the lift"
                );
            }
        }
        // Too narrow for a desk, stairs and a lift: no stairs, and no panic.
        assert_eq!(Plan::strip(MARGIN + POD_W + LIFT_W).stairs(), None);
        assert_eq!(Plan::strip(10).stairs(), None);
    }

    #[test]
    fn pods_keep_clear_of_each_other_and_the_walls() {
        for plan in [
            Plan::fit(140, 46),
            Plan::full(140, 7, 0),
            Plan::full(40, 3, 0),
        ] {
            for index in 0..plan.capacity() {
                let (x, y, w, h) = plan.pod(index).bounds();
                assert!(x >= 0 && x + w <= plan.width, "pod {index} is on the floor");
                assert!(
                    y >= plan.wall && y + h <= plan.depth,
                    "pod {index} clears the wall"
                );
                for other in index + 1..plan.capacity() {
                    let (ox, oy, ow, oh) = plan.pod(other).bounds();
                    let apart = x + w <= ox || ox + ow <= x || y + h <= oy || oy + oh <= y;
                    assert!(apart, "pods {index} and {other} overlap");
                }
            }
        }
    }

    #[test]
    fn agents_stand_beside_the_desk_inside_the_pod() {
        let plan = Plan::strip(120);
        let pod = plan.pod(2);
        let (px, py, w, h) = pod.furniture();
        let inside = |x: i32, y: i32| x >= px && x < px + w && y >= py && y < py + h;
        let (seat_x, seat_y) = pod.seat();
        assert!(inside(seat_x, seat_y));
        for n in 0..HUDDLE {
            let (x, y) = pod.agent(n);
            assert!(x > pod.cx() + DESK_W / 2, "agent {n} is right of the desk");
            assert!(
                inside(x + 1, y) && inside(x, y - 3),
                "agent {n} is inside the pod"
            );
        }
        // The rail runs above the desk, clear of the wall.
        let (from, to, rail_y) = pod.rail();
        assert!(from < to && inside(from, rail_y) && inside(to, rail_y));
        // Labels sit on whole rows below the chair.
        assert_eq!(pod.y % 2, 0);
        assert!(pod.label_row() * 2 > pod.seat().1);
    }
}
