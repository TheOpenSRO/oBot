//! The corridor: the ground cells a way passes through, from the cell of
//! its start to the cell of its goal.
//!
//! oBot's own. The cells are the regions' own (see [`crate::Region`]):
//! rectangles of whole tiles. On the ground only the ground's edges that
//! stop a walker stop it, and they lie on the sides of cells, so a walker
//! goes from a cell into the next one wherever their common side is not
//! covered by such an edge, also over the side of a region, where it must
//! be open in both regions. A search from cell to cell through those
//! openings misses no passage of the ground, however narrow. The objects
//! that stand on the ground are in it only as bridges: a walker on an
//! object whose mesh does not collide with the ground crosses the ground's
//! edges, so such an object joins the ground cells under it. The way along
//! a corridor is walked by [`crate::walk`], and a crossing it could not
//! walk through is left out of the next corridor.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::geom::{closest_on_segment, segment_intersect, v2, V2};
use crate::region::{joined, Region, REGION_SPAN, TILE};
use crate::{Frame, Regions};

/// A ground cell: its region's id and its place in the region's list; or,
/// from [`OBJECT`] on, an object of the region that joins cells.
pub(crate) type Cell = (u16, usize);

/// Where the places of objects begin among the cells.
const OBJECT: usize = 1 << 24;

/// The middle of where two boxes overlap, or of the first when they do
/// not.
fn overlap((a0, a1): (V2, V2), (b0, b1): (V2, V2)) -> V2 {
    let low = v2(a0.x.max(b0.x), a0.y.max(b0.y));
    let high = v2(a1.x.min(b1.x), a1.y.min(b1.y));
    if low.x <= high.x && low.y <= high.y {
        low.add(high.sub(low).mul(0.5))
    } else {
        a0.add(a1.sub(a0).mul(0.5))
    }
}

/// An opening crossed: the cell it is crossed from, the cell beyond, and
/// one of its ends in tenths of the zone's units.
pub(crate) type Edge = (Cell, Cell, (i64, i64));

/// A crossing from one cell into the next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Crossing {
    /// Where the opening is crossed, an x and a z of the zone.
    pub point: (f64, f64),
    /// The two ends of the opening, each an x and a z of the zone.
    pub ends: ((f64, f64), (f64, f64)),
    /// The edge crossed.
    pub edge: Edge,
}

/// The most cells a search looks at. oBot's choice.
const CELL_LIMIT: usize = 400_000;
/// How far in from the ends of an edge it is crossed, at most a quarter
/// of its length. oBot's choice.
const INSET: f64 = 6.0;

struct Node {
    cell: Cell,
    point: (f64, f64),
    cost: f64,
    before: Option<(usize, Edge, (V2, V2))>,
    done: bool,
}

#[derive(PartialEq)]
struct Open {
    f: f64,
    node: usize,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        // The least f first.
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The ground cell under a point of the zone.
/// The openings from a cell over a side of its region into the cells of
/// the next region: the ends of each in this region's coordinates, and the
/// cell beyond.
fn across<R: Regions>(
    regions: &mut R,
    id: u16,
    region: &Region,
    cell: usize,
) -> Vec<(V2, V2, Cell)> {
    let (low, high) = region.cell_box(cell);
    let (rx, ry) = (id >> 8, id & 0xff);
    let mut out = Vec::new();
    // Each side the cell lies on: the region beyond, whether the side runs
    // along z, where it is here and there.
    let sides = [
        (
            high.x >= REGION_SPAN,
            ry < 255,
            (rx << 8) | (ry + 1),
            false,
            REGION_SPAN,
            0.0,
        ),
        (
            low.x <= 0.0,
            ry > 0,
            (rx << 8) | ry.wrapping_sub(1),
            false,
            0.0,
            REGION_SPAN,
        ),
        (
            high.y >= REGION_SPAN,
            rx < 255,
            (rx.wrapping_add(1) << 8) | ry,
            true,
            REGION_SPAN,
            0.0,
        ),
        (
            low.y <= 0.0,
            rx > 0,
            (rx.wrapping_sub(1) << 8) | ry,
            true,
            0.0,
            REGION_SPAN,
        ),
    ];
    for (on_side, exists, next, along_x, here, there) in sides {
        if !on_side || !exists {
            continue;
        }
        let Some(beyond) = regions.region(next) else {
            continue;
        };
        let (from, to) = if along_x {
            (low.x, high.x)
        } else {
            (low.y, high.y)
        };
        let mut parts: Vec<(usize, (V2, V2))> = Vec::new();
        let mut at = from;
        while at < to - 1e-6 {
            let end = (at + TILE).min(to);
            let middle = (at + end) / 2.0;
            let point = |line: f64, s: f64| if along_x { v2(s, line) } else { v2(line, s) };
            // The tile just over the side, in the next region.
            let inside = if there == 0.0 {
                TILE / 2.0
            } else {
                REGION_SPAN - TILE / 2.0
            };
            let probe = point(inside, middle);
            if let Some(other) = beyond.cell_at(probe.x, probe.y) {
                let mine = region.open_parts(point(here, at), point(here, end));
                let theirs = beyond.open_parts(point(there, at), point(there, end));
                for (a, b) in &mine {
                    for (c, d) in &theirs {
                        let key = |p: &V2| if along_x { p.x } else { p.y };
                        let (s, e) = (key(a).max(key(c)), key(b).min(key(d)));
                        if e > s {
                            parts.push((other, (point(here, s), point(here, e))));
                        }
                    }
                }
            }
            at = end;
        }
        let mut by_cell: std::collections::BTreeMap<usize, Vec<(V2, V2)>> = Default::default();
        for (other, part) in parts {
            by_cell.entry(other).or_default().push(part);
        }
        for (other, parts) in by_cell {
            for (a, b) in joined(parts) {
                out.push((a, b, (next, other)));
            }
        }
    }
    out
}

fn cell_of<R: Regions>(regions: &mut R, frame: Frame, x: f64, z: f64) -> Option<Cell> {
    let (id, lx, lz) = frame.locate(x, z)?;
    Some((id, regions.region(id)?.cell_at(lx, lz)?))
}

/// Where a way from `from` to `goal` crosses the edge from `a` to `b`: of
/// a few points of the edge, a little in from its ends, the one that
/// makes the way the shortest.
fn crossing_point(a: V2, b: V2, from: V2, goal: V2) -> V2 {
    let length = a.dist(b);
    let (a, b) = if length > 1e-9 {
        let inset = b.sub(a).mul(INSET.min(length / 4.0) / length);
        (a.add(inset), b.sub(inset))
    } else {
        (a, b)
    };
    let mut points = vec![
        a,
        b,
        a.add(b.sub(a).mul(0.5)),
        closest_on_segment(from, a, b),
        closest_on_segment(goal, a, b),
    ];
    points.extend(segment_intersect(from, goal, a, b));
    let through = |p: &V2| from.dist(*p) + p.dist(goal);
    points
        .into_iter()
        .min_by(|p, q| through(p).total_cmp(&through(q)))
        .unwrap_or(a)
}

/// The crossings of a corridor from `from` to `to`, each an x and a z of
/// the zone, leaving out the edges in `left_out`; none when both are in
/// one cell. `None` when no corridor joins them, when an end is in no
/// known cell, or when the search looked at too many cells.
pub(crate) fn corridor<R: Regions>(
    regions: &mut R,
    frame: Frame,
    from: (f64, f64),
    to: (f64, f64),
    left_out: &HashSet<Edge>,
) -> Option<Vec<Crossing>> {
    let first = cell_of(regions, frame, from.0, from.1)?;
    let last = cell_of(regions, frame, to.0, to.1)?;
    let goal = v2(to.0, to.1);
    let to_goal = |p: (f64, f64)| (p.0 - to.0).hypot(p.1 - to.1);
    let mut nodes = vec![Node {
        cell: first,
        point: from,
        cost: 0.0,
        before: None,
        done: false,
    }];
    let mut index: HashMap<Cell, usize> = HashMap::from([(first, 0)]);
    let mut open = BinaryHeap::from([Open {
        f: to_goal(from),
        node: 0,
    }]);
    let mut looked = 0usize;
    while let Some(Open { f, node: here }) = open.pop() {
        if nodes[here].done || f > nodes[here].cost + to_goal(nodes[here].point) + 1e-6 {
            continue;
        }
        nodes[here].done = true;
        let cell = nodes[here].cell;
        if cell == last {
            let mut out = Vec::new();
            let mut at = here;
            while let Some((before, edge, (a, b))) = nodes[at].before {
                out.push(Crossing {
                    point: nodes[at].point,
                    ends: ((a.x, a.y), (b.x, b.y)),
                    edge,
                });
                at = before;
            }
            out.reverse();
            return Some(out);
        }
        looked += 1;
        if looked > CELL_LIMIT {
            return None;
        }
        let Some(region) = regions.region(cell.0) else {
            continue;
        };
        let (point, cost) = (nodes[here].point, nodes[here].cost);
        let mut ways: Vec<(V2, V2, Cell)> = Vec::new();
        if let Some(object) = cell.1.checked_sub(OBJECT) {
            // Off a bridge onto the ground under it.
            if let Some(over) = region.object_box(object) {
                for ground in region.over(object) {
                    let p = overlap(region.cell_box(*ground), over);
                    ways.push((p, p, (cell.0, *ground)));
                }
            }
        } else {
            ways.extend(
                region
                    .openings(cell.1)
                    .iter()
                    .map(|(a, b, other)| (*a, *b, (cell.0, *other))),
            );
            ways.extend(across(regions, cell.0, &region, cell.1));
            for object in region.under(cell.1) {
                if let Some(over) = region.object_box(*object) {
                    let p = overlap(region.cell_box(cell.1), over);
                    ways.push((p, p, (cell.0, OBJECT + object)));
                }
            }
        }
        for (a, b, next) in ways {
            let (a, b) = (frame.zone_of(cell.0, a), frame.zone_of(cell.0, b));
            let edge = (
                cell,
                next,
                ((a.x * 10.0).round() as i64, (a.y * 10.0).round() as i64),
            );
            if left_out.contains(&edge) {
                continue;
            }
            let p = crossing_point(a, b, v2(point.0, point.1), goal);
            let p = (p.x, p.y);
            let reached = cost + (p.0 - point.0).hypot(p.1 - point.1);
            let fresh = Node {
                cell: next,
                point: p,
                cost: reached,
                before: Some((here, edge, (a, b))),
                done: false,
            };
            let node = match index.get(&next) {
                Some(&known) => {
                    if nodes[known].cost <= reached {
                        continue;
                    }
                    nodes[known] = fresh;
                    known
                }
                None => {
                    nodes.push(fresh);
                    index.insert(next, nodes.len() - 1);
                    nodes.len() - 1
                }
            };
            open.push(Open {
                f: reached + to_goal(p),
                node,
            });
        }
    }
    None
}
