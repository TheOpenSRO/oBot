//! One region of the map: its ground, the objects that stand on it, and
//! the rule for one step of a walker.
//!
//! The file's layout and the rule are OpenSRO's, from its server code
//! (`server/internal/navmesh`): the rule is followed step for step, with
//! the server's own distances, so that a step judged here ends where the
//! server ends it. What is oBot's own is only how the edges and cells are
//! sorted into squares to be found quickly, which changes no answer.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::geom::{
    closest_in_triangle, plane_height, segment_hit, segment_intersect, sign, snapped,
    triangle_height, triangle_margin, v2, V2, V3,
};
use crate::mesh::{ObjectMesh, NO_CELL};
use crate::NavError;

/// The side of a region, in the map's units.
pub const REGION_SPAN: f64 = 1920.0;
/// The side of a tile of a region.
pub const TILE: f64 = 20.0;
const TILES: usize = 96;
const HEIGHTS: usize = 97;
const PLANES: usize = 6;

/// The footing of a walker on the ground itself.
pub(crate) const ON_TERRAIN: i32 = -1;

pub(crate) const SURFACE_REACH_UP: f64 = 12.0;
const BLOCKS_FROM_OUTSIDE: u8 = 0x01;
const BLOCKS_FROM_INSIDE: u8 = 0x02;
const IGNORED_FROM_OUTSIDE: u8 = 0x10;
const CONTACT_PUSH: f64 = 0.01;
const MAX_SUBSTEPS: usize = 8;
const CELL_EDGE_SLOTS_KEPT: usize = 4;
const CELL_EDGE_SLOTS: usize = 3;
const MAX_CELL_STEPS: usize = 512;
const LEVEL_REACH: f64 = 1.0;
const TERRAIN_BLOCK_NUDGE: f64 = 0.2;
/// How near a line an edge of the ground must lie to be taken to lie
/// along it.
const ON_LINE: f64 = 0.01;
/// The least opening between two cells taken to let a walker through.
/// oBot's choice.
const LEAST_OPENING: f64 = 0.5;

const MAGIC: &[u8; 12] = b"JMXVNVM 1000";

struct PlacedEdge {
    a: V2,
    b: V2,
    flags: u8,
    v0: usize,
    v1: usize,
    outline: bool,
    /// The middle of the cell the edge belongs to: the object's side.
    inside: V2,
    cell_from: Option<usize>,
    cell_to: Option<usize>,
}

/// An object's mesh where the region puts it.
struct Placed {
    vertices: Vec<V3>,
    cells: Vec<[usize; 3]>,
    edges: Vec<PlacedEdge>,
    cell_edges: Vec<Vec<usize>>,
    terrain_collide: bool,
    min: V2,
    max: V2,
    /// The cells whose box, a little widened, covers each square of the
    /// object's box; in the cells' order.
    squares: Vec<Vec<u32>>,
    square_cols: usize,
    square_rows: usize,
}

const SQUARE: f64 = 20.0;

impl Placed {
    fn new(mesh: &ObjectMesh, pos: V3, yaw: f64) -> Placed {
        let (cs, sn) = (yaw.cos(), yaw.sin());
        let mut min = v2(f64::INFINITY, f64::INFINITY);
        let mut max = v2(f64::NEG_INFINITY, f64::NEG_INFINITY);
        let vertices: Vec<V3> = mesh
            .vertices
            .iter()
            .map(|v| {
                let (x, y, z) = (f64::from(v[0]), f64::from(v[1]), f64::from(v[2]));
                let w = V3 {
                    x: x * cs - z * sn + pos.x,
                    y: y + pos.y,
                    z: x * sn + z * cs + pos.z,
                };
                min = v2(min.x.min(w.x), min.y.min(w.z));
                max = v2(max.x.max(w.x), max.y.max(w.z));
                w
            })
            .collect();
        let cells: Vec<[usize; 3]> = mesh
            .cells
            .iter()
            .map(|c| [usize::from(c[0]), usize::from(c[1]), usize::from(c[2])])
            .collect();
        let mut placed = Placed {
            cell_edges: vec![Vec::new(); cells.len()],
            vertices,
            cells,
            edges: Vec::new(),
            terrain_collide: mesh.terrain_collide,
            min,
            max,
            squares: Vec::new(),
            square_cols: 0,
            square_rows: 0,
        };
        let cell_count = placed.cells.len();
        let known =
            |cell: u16| Some(usize::from(cell)).filter(|c| cell != NO_CELL && *c < cell_count);
        for (outline, list) in [(true, &mesh.outline), (false, &mesh.internal)] {
            for e in list {
                let (v0, v1) = (usize::from(e.v0), usize::from(e.v1));
                if v0 >= placed.vertices.len() || v1 >= placed.vertices.len() {
                    continue;
                }
                let (cell_from, cell_to) = (known(e.cell_from), known(e.cell_to));
                let Some(owner) = cell_from.or(cell_to) else {
                    continue;
                };
                let index = placed.edges.len();
                let edge = PlacedEdge {
                    a: placed.vertices[v0].plan(),
                    b: placed.vertices[v1].plan(),
                    flags: e.flags,
                    v0,
                    v1,
                    outline,
                    inside: placed.centroid(owner),
                    cell_from,
                    cell_to,
                };
                placed.edges.push(edge);
                placed.slot(cell_from, index);
                if cell_to != cell_from {
                    placed.slot(cell_to, index);
                }
            }
        }
        placed.sort_into_squares();
        placed
    }

    fn slot(&mut self, cell: Option<usize>, edge: usize) {
        if let Some(cell) = cell {
            if self.cell_edges[cell].len() < CELL_EDGE_SLOTS_KEPT {
                self.cell_edges[cell].push(edge);
            }
        }
    }

    fn sort_into_squares(&mut self) {
        if self.min.x > self.max.x {
            return;
        }
        let cols = ((self.max.x - self.min.x) / SQUARE).floor() as usize + 1;
        let rows = ((self.max.y - self.min.y) / SQUARE).floor() as usize + 1;
        let mut squares = vec![Vec::new(); cols * rows];
        for cell in 0..self.cells.len() {
            let (a, b, c) = self.tri(cell);
            let low = v2(a.x.min(b.x).min(c.x) - 1.0, a.z.min(b.z).min(c.z) - 1.0);
            let high = v2(a.x.max(b.x).max(c.x) + 1.0, a.z.max(b.z).max(c.z) + 1.0);
            let col =
                |x: f64| (((x - self.min.x) / SQUARE).floor().max(0.0) as usize).min(cols - 1);
            let row =
                |z: f64| (((z - self.min.y) / SQUARE).floor().max(0.0) as usize).min(rows - 1);
            for r in row(low.y)..=row(high.y) {
                for k in col(low.x)..=col(high.x) {
                    squares[r * cols + k].push(cell as u32);
                }
            }
        }
        self.squares = squares;
        self.square_cols = cols;
        self.square_rows = rows;
    }

    /// The cells that can lie over or under a point.
    fn cells_near(&self, x: f64, z: f64) -> &[u32] {
        if self.squares.is_empty()
            || x < self.min.x - 1.0
            || x > self.max.x + 1.0
            || z < self.min.y - 1.0
            || z > self.max.y + 1.0
        {
            return &[];
        }
        let col = (((x - self.min.x) / SQUARE).floor().max(0.0) as usize).min(self.square_cols - 1);
        let row = (((z - self.min.y) / SQUARE).floor().max(0.0) as usize).min(self.square_rows - 1);
        &self.squares[row * self.square_cols + col]
    }

    fn tri(&self, cell: usize) -> (V3, V3, V3) {
        let c = self.cells[cell];
        (
            self.vertices[c[0]],
            self.vertices[c[1]],
            self.vertices[c[2]],
        )
    }

    fn centroid(&self, cell: usize) -> V2 {
        let (a, b, c) = self.tri(cell);
        v2((a.x + b.x + c.x) / 3.0, (a.z + b.z + c.z) / 3.0)
    }

    fn cell_height_at(&self, cell: usize, pt: V2) -> f64 {
        let (a, b, c) = self.tri(cell);
        plane_height(a, b, c, pt.x, pt.y)
    }

    fn in_cell(&self, cell: usize, pt: V2) -> bool {
        let (a, b, c) = self.tri(cell);
        !triangle_height(a, b, c, pt.x, pt.y).is_nan()
    }

    /// The object's surface at a point that is nearest in height to
    /// `ref_y`, or NaN where the object has none.
    fn surface_near(&self, x: f64, z: f64, ref_y: f64) -> f64 {
        let mut best = f64::NAN;
        for cell in self.cells_near(x, z) {
            let (a, b, c) = self.tri(*cell as usize);
            let h = triangle_height(a, b, c, x, z);
            if h.is_nan() {
                continue;
            }
            if best.is_nan() || (h - ref_y).abs() < (best - ref_y).abs() {
                best = h;
            }
        }
        best
    }

    fn edge_height_at(&self, edge: usize, at: V2) -> f64 {
        let e = &self.edges[edge];
        let (a, b) = (self.vertices[e.v0], self.vertices[e.v1]);
        let span = a.plan().dist(b.plan());
        if span < 1e-6 {
            return a.y;
        }
        let s = (a.plan().dist(at) / span).clamp(0.0, 1.0);
        a.y + s * (b.y - a.y)
    }

    /// The cells under a point, the nearest in height to `ref_y` first.
    fn cells_under(&self, x: f64, z: f64, ref_y: f64) -> Vec<usize> {
        let mut found: Vec<(f64, f64, usize)> = Vec::new();
        for cell in self.cells_near(x, z) {
            let cell = *cell as usize;
            let (a, b, c) = self.tri(cell);
            let h = triangle_height(a, b, c, x, z);
            if h.is_nan() {
                continue;
            }
            let gap = if ref_y.is_nan() {
                -h
            } else {
                (h - ref_y).abs()
            };
            found.push((snapped(gap, 0.01), -triangle_margin(a, b, c, x, z), cell));
        }
        found.sort_by(|p, q| {
            p.0.total_cmp(&q.0)
                .then(p.1.total_cmp(&q.1))
                .then(p.2.cmp(&q.2))
        });
        found.into_iter().map(|f| f.2).collect()
    }

    fn nearest_cells(&self, pt: V2, ref_y: f64) -> Vec<usize> {
        let mut found: Vec<(f64, bool, usize)> = Vec::new();
        let mut any_level = false;
        for cell in 0..self.cells.len() {
            let (a, b, c) = self.tri(cell);
            let q = closest_in_triangle(a.plan(), b.plan(), c.plan(), pt);
            let h = plane_height(a, b, c, q.x, q.y);
            let at = ref_y.is_nan() || (h - ref_y).abs() <= SURFACE_REACH_UP;
            any_level = any_level || at;
            found.push((snapped(q.dist(pt), 0.001), at, cell));
        }
        found.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.2.cmp(&q.2)));
        found
            .into_iter()
            .filter(|f| !any_level || f.1)
            .map(|f| f.2)
            .take(CELL_EDGE_SLOTS)
            .collect()
    }

    fn start_cells(&self, from: V2, from_y: f64) -> Vec<usize> {
        let under = self.cells_under(from.x, from.y, from_y);
        if let Some(first) = under.first() {
            let best_y = self.cell_height_at(*first, from);
            if from_y.is_nan() || (best_y - from_y).abs() <= SURFACE_REACH_UP {
                return under
                    .into_iter()
                    .filter(|c| (self.cell_height_at(*c, from) - best_y).abs() <= LEVEL_REACH)
                    .collect();
            }
        }
        self.nearest_cells(from, from_y)
    }

    /// Walks from cell to cell along the line. An event when the line
    /// meets an edge that stops it or leads out, and the cell it ended in.
    fn walk_cells(&self, object: i32, mut cell: usize, from: V2, to: V2) -> (Option<Event>, usize) {
        let d = to.sub(from);
        let len2 = d.len2();
        let mut came_by = usize::MAX;
        let mut t_at = 0.0;
        for _ in 0..MAX_CELL_STEPS {
            let centre = self.centroid(cell);
            let mut best: Option<(usize, f64, V2)> = None;
            for e in self.cell_edges[cell].iter().take(CELL_EDGE_SLOTS) {
                if *e == came_by {
                    continue;
                }
                let edge = &self.edges[*e];
                let along = edge.b.sub(edge.a);
                if sign(along.cross(d)) == sign(along.cross(centre.sub(edge.a))) {
                    continue;
                }
                let Some(hit) = segment_hit(from, to, edge.a, edge.b) else {
                    continue;
                };
                let t = hit.sub(from).dot(d) / len2;
                if t < t_at - 1e-6 || best.is_some_and(|b| t >= b.1) {
                    continue;
                }
                best = Some((*e, t, hit));
            }
            let Some((e, t, point)) = best else {
                return (None, cell);
            };
            let edge = &self.edges[e];
            if edge.outline {
                let kind = if edge.flags & (BLOCKS_FROM_INSIDE | IGNORED_FROM_OUTSIDE) != 0 {
                    Kind::Block
                } else {
                    Kind::Exit
                };
                return (
                    Some(Event {
                        kind,
                        point,
                        object,
                        edge: Some(e),
                    }),
                    cell,
                );
            }
            let (cf, ct) = (edge.cell_from, edge.cell_to);
            if (edge.flags & BLOCKS_FROM_INSIDE != 0 && cf == Some(cell))
                || (edge.flags & BLOCKS_FROM_OUTSIDE != 0 && ct == Some(cell))
            {
                return (
                    Some(Event {
                        kind: Kind::Block,
                        point,
                        object,
                        edge: Some(e),
                    }),
                    cell,
                );
            }
            let next = if cf == Some(cell) { ct } else { cf };
            let Some(next) = next else {
                return (None, cell);
            };
            cell = next;
            came_by = e;
            t_at = t;
        }
        (None, cell)
    }

    fn object_walk(&self, object: i32, from: V2, to: V2, from_y: f64) -> Option<Event> {
        if to.sub(from).len2() <= 0.0 {
            return None;
        }
        let starts = self.start_cells(from, from_y);
        for cell in &starts {
            let (hit, end) = self.walk_cells(object, *cell, from, to);
            if hit.is_some() {
                return hit;
            }
            if self.in_cell(end, to) {
                return None;
            }
        }
        // No start cell leads to where the line ends: stopped where it is.
        starts.first().map(|_| Event {
            kind: Kind::Block,
            point: from,
            object,
            edge: None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Block,
    Enter,
    Exit,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    kind: Kind,
    point: V2,
    /// The object of the edge, or the ground.
    object: i32,
    edge: Option<usize>,
}

fn on_from_side(a: V2, b: V2, p: V2, inside: V2) -> bool {
    let dir = b.sub(a);
    let sp = dir.cross(p.sub(a));
    let si = dir.cross(inside.sub(a));
    if sp == 0.0 {
        return true;
    }
    (sp > 0.0) == (si > 0.0)
}

fn onward(rest: V2, dir: V2) -> V2 {
    if rest.dot(dir) > 0.0 {
        rest
    } else {
        V2::default()
    }
}

struct GroundCell {
    min: V2,
    max: V2,
    objects: Vec<u16>,
}

/// Where one step of a walker ended.
pub(crate) struct Step {
    pub pos: V3,
    pub on: i32,
    pub blocked: bool,
}

/// One region: its ground and the objects on it.
pub struct Region {
    cells: Vec<GroundCell>,
    tile_cell: Vec<i32>,
    heights: Vec<f32>,
    plane_types: Vec<u8>,
    plane_heights: Vec<f32>,
    /// The ground's edges that stop a walker.
    terrain: Vec<(V2, V2)>,
    /// For each tile, the edges of `terrain` whose box touches it.
    terrain_tiles: Vec<Vec<u32>>,
    /// For each cell, the openings into the cells next to it: the ends
    /// of each, and the cell beyond.
    openings: Vec<Vec<(V2, V2, usize)>>,
    /// For each object a walker on it crosses the ground's edges on: the
    /// ground cells under it. See [`Region::over`].
    over: BTreeMap<usize, Vec<usize>>,
    /// For each ground cell, the objects of `over` above it.
    under: Vec<Vec<usize>>,
    /// The region's objects by their place in its list; `None` for one
    /// with no walkable mesh.
    objects: Vec<Option<Placed>>,
    object_tiles: Vec<Vec<u32>>,
}

impl std::fmt::Debug for Region {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Region")
            .field("blocking_edges", &self.terrain.len())
            .field("objects", &self.placed_objects())
            .finish()
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], NavError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or(NavError::Length { what })?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u16(&mut self, what: &'static str) -> Result<usize, NavError> {
        let b = self.take(2, what)?;
        Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }

    fn u32(&mut self, what: &'static str) -> Result<usize, NavError> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn f64_at(b: &[u8], at: usize) -> f64 {
    f64::from(f32_at(b, at))
}

fn tile_index(x: f64) -> Option<usize> {
    let t = (x / TILE).floor();
    (t >= 0.0 && t < TILES as f64).then_some(t as usize)
}

/// The parts of a segment along x or along z, from `a` to `b`, that no edge
/// of `terrain` lying along it covers. A walker crosses the segment only
/// there: the rule of a step looks at no other edge of the ground.
fn open_parts(terrain: &[(V2, V2)], tiles: &[Vec<u32>], a: V2, b: V2) -> Vec<(V2, V2)> {
    let along_x = (a.y - b.y).abs() < ON_LINE;
    let line = if along_x { a.y } else { a.x };
    let (low, high) = if along_x {
        (a.x.min(b.x), a.x.max(b.x))
    } else {
        (a.y.min(b.y), a.y.max(b.y))
    };
    let mut covered = Vec::new();
    for row in tile_clamped(a.y.min(b.y) - 1.0)..=tile_clamped(a.y.max(b.y) + 1.0) {
        for col in tile_clamped(a.x.min(b.x) - 1.0)..=tile_clamped(a.x.max(b.x) + 1.0) {
            for index in &tiles[row * TILES + col] {
                let (p, q) = terrain[*index as usize];
                let (on, from, to) = if along_x {
                    (
                        (p.y - line).abs() < ON_LINE && (q.y - line).abs() < ON_LINE,
                        p.x,
                        q.x,
                    )
                } else {
                    (
                        (p.x - line).abs() < ON_LINE && (q.x - line).abs() < ON_LINE,
                        p.y,
                        q.y,
                    )
                };
                if on {
                    covered.push((from.min(to).max(low), from.max(to).min(high)));
                }
            }
        }
    }
    covered.retain(|(from, to)| to > from);
    covered.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut parts = Vec::new();
    let mut at = low;
    for (from, to) in covered {
        if from > at + LEAST_OPENING {
            parts.push((at, from));
        }
        at = at.max(to);
    }
    if high > at + LEAST_OPENING {
        parts.push((at, high));
    }
    parts
        .into_iter()
        .map(|(from, to)| {
            if along_x {
                (v2(from, line), v2(to, line))
            } else {
                (v2(line, from), v2(line, to))
            }
        })
        .collect()
}

/// Joins the parts that meet end to end, in order along their line.
pub(crate) fn joined(mut parts: Vec<(V2, V2)>) -> Vec<(V2, V2)> {
    parts.sort_by(|p, q| (p.0.x + p.0.y).total_cmp(&(q.0.x + q.0.y)));
    let mut out: Vec<(V2, V2)> = Vec::new();
    for (a, b) in parts {
        match out.last_mut() {
            Some(last) if last.1.dist(a) < ON_LINE => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    out
}

/// For each ground cell, its openings into the cells next to it: where a
/// side of one of its tiles is a side of another cell's tile and no edge
/// of the ground covers it. The cells are made of whole tiles.
fn openings(
    cells: &[GroundCell],
    tile_cell: &[i32],
    terrain: &[(V2, V2)],
    tiles: &[Vec<u32>],
) -> Vec<Vec<(V2, V2, usize)>> {
    let cell = |row: usize, col: usize| {
        usize::try_from(tile_cell[row * TILES + col])
            .ok()
            .filter(|c| *c < cells.len())
    };
    let mut between: BTreeMap<(usize, usize), Vec<(V2, V2)>> = BTreeMap::new();
    for row in 0..TILES {
        for col in 0..TILES {
            let Some(here) = cell(row, col) else {
                continue;
            };
            let (x, z) = (col as f64 * TILE, row as f64 * TILE);
            for (next, a, b) in [
                ((row, col + 1), v2(x + TILE, z), v2(x + TILE, z + TILE)),
                ((row + 1, col), v2(x, z + TILE), v2(x + TILE, z + TILE)),
            ] {
                if next.0 >= TILES || next.1 >= TILES {
                    continue;
                }
                let Some(there) = cell(next.0, next.1).filter(|c| *c != here) else {
                    continue;
                };
                let key = (here.min(there), here.max(there));
                between
                    .entry(key)
                    .or_default()
                    .extend(open_parts(terrain, tiles, a, b));
            }
        }
    }
    let mut out = vec![Vec::new(); cells.len()];
    for ((one, other), parts) in between {
        for (a, b) in joined(parts) {
            out[one].push((a, b, other));
            out[other].push((a, b, one));
        }
    }
    out
}

fn tile_clamped(x: f64) -> usize {
    ((x / TILE).floor().max(0.0) as usize).min(TILES - 1)
}

impl Region {
    /// Reads a region's file. `mesh` gives the walkable mesh of an object
    /// kind by its id, or `None` when it has none. The whole file is
    /// walked, so a file of another layout is refused and not half read.
    pub fn parse(
        data: &[u8],
        mesh: &mut dyn FnMut(u32) -> Option<Rc<ObjectMesh>>,
    ) -> Result<Region, NavError> {
        if data.len() < MAGIC.len() || &data[..MAGIC.len()] != MAGIC {
            return Err(NavError::NotANavmesh);
        }
        let mut c = Cursor {
            data,
            at: MAGIC.len(),
        };
        let mut objects = Vec::new();
        for _ in 0..c.u16("the object count")? {
            let o = c.take(30, "an object")?;
            let links = c.u16("an object's link count")?;
            c.take(links * 6, "an object's links")?;
            let kind = u32::from_le_bytes([o[0], o[1], o[2], o[3]]);
            let pos = V3 {
                x: f64_at(o, 4),
                y: f64_at(o, 8),
                z: f64_at(o, 12),
            };
            let yaw = f64_at(o, 18);
            objects.push(
                mesh(kind)
                    .filter(|m| !m.cells.is_empty())
                    .map(|m| Placed::new(&m, pos, yaw)),
            );
        }
        let cell_count = c.u32("the cell count")?;
        c.take(4, "the walkable cell count")?;
        let mut cells = Vec::new();
        for _ in 0..cell_count {
            let r = c.take(16, "a cell")?;
            let n = usize::from(c.take(1, "a cell's object count")?[0]);
            let list = c.take(n * 2, "a cell's objects")?;
            cells.push(GroundCell {
                min: v2(f64_at(r, 0), f64_at(r, 4)),
                max: v2(f64_at(r, 8), f64_at(r, 12)),
                objects: list
                    .chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect(),
            });
        }
        // The file has the edges between regions first; the walk looks at
        // the edges inside the region first.
        let mut lists: [Vec<(V2, V2)>; 2] = [Vec::new(), Vec::new()];
        for (list, size, what) in [(1, 27, "a global edge"), (0, 23, "an internal edge")] {
            for _ in 0..c.u32("an edge count")? {
                let e = c.take(size, what)?;
                if e[16] & 3 != 0 {
                    lists[list].push((
                        v2(f64_at(e, 0), f64_at(e, 4)),
                        v2(f64_at(e, 8), f64_at(e, 12)),
                    ));
                }
            }
        }
        let [mut terrain, global] = lists;
        terrain.extend(global);
        let tiles = c.take(TILES * TILES * 8, "the tile map")?;
        let tile_cell: Vec<i32> = tiles
            .chunks_exact(8)
            .map(|t| i32::from_le_bytes([t[0], t[1], t[2], t[3]]))
            .collect();
        let heights = c
            .take(HEIGHTS * HEIGHTS * 4, "the height map")?
            .chunks_exact(4)
            .map(|b| f32_at(b, 0))
            .collect();
        let plane_types = c.take(PLANES * PLANES, "the plane map")?.to_vec();
        let plane_heights = c
            .take(PLANES * PLANES * 4, "the plane map")?
            .chunks_exact(4)
            .map(|b| f32_at(b, 0))
            .collect();
        if c.at != data.len() {
            return Err(NavError::Length { what: "the end" });
        }

        let mut terrain_tiles = vec![Vec::new(); TILES * TILES];
        for (index, (a, b)) in terrain.iter().enumerate() {
            for row in tile_clamped(a.y.min(b.y))..=tile_clamped(a.y.max(b.y)) {
                for col in tile_clamped(a.x.min(b.x))..=tile_clamped(a.x.max(b.x)) {
                    terrain_tiles[row * TILES + col].push(index as u32);
                }
            }
        }
        let openings = openings(&cells, &tile_cell, &terrain, &terrain_tiles);
        let mut over = BTreeMap::new();
        let mut under = vec![Vec::new(); cells.len()];
        for (index, placed) in objects.iter().enumerate() {
            let Some(p) = placed.as_ref().filter(|p| !p.terrain_collide) else {
                continue;
            };
            let mut below: Vec<usize> = Vec::new();
            for cell in 0..p.cells.len() {
                let (a, b, c) = p.tri(cell);
                let (low, high) = (
                    v2(a.x.min(b.x).min(c.x), a.z.min(b.z).min(c.z)),
                    v2(a.x.max(b.x).max(c.x), a.z.max(b.z).max(c.z)),
                );
                if high.x < 0.0 || high.y < 0.0 || low.x >= REGION_SPAN || low.y >= REGION_SPAN {
                    continue;
                }
                for row in tile_clamped(low.y)..=tile_clamped(high.y) {
                    for col in tile_clamped(low.x)..=tile_clamped(high.x) {
                        let ground = usize::try_from(tile_cell[row * TILES + col])
                            .ok()
                            .filter(|g| *g < cells.len());
                        if let Some(g) = ground.filter(|g| !below.contains(g)) {
                            below.push(g);
                        }
                    }
                }
            }
            for g in &below {
                under[*g].push(index);
            }
            if !below.is_empty() {
                over.insert(index, below);
            }
        }
        let mut object_tiles = vec![Vec::new(); TILES * TILES];
        for (index, placed) in objects.iter().enumerate() {
            let Some(p) = placed.as_ref().filter(|p| p.min.x <= p.max.x) else {
                continue;
            };
            for row in tile_clamped(p.min.y)..=tile_clamped(p.max.y) {
                for col in tile_clamped(p.min.x)..=tile_clamped(p.max.x) {
                    object_tiles[row * TILES + col].push(index as u32);
                }
            }
        }
        Ok(Region {
            cells,
            tile_cell,
            heights,
            plane_types,
            plane_heights,
            terrain,
            terrain_tiles,
            openings,
            over,
            under,
            objects,
            object_tiles,
        })
    }

    /// The ground cell at a point of the region.
    pub(crate) fn cell_at(&self, x: f64, z: f64) -> Option<usize> {
        self.cell_index_at(x, z)
    }

    /// The least and greatest corners of a ground cell.
    pub(crate) fn cell_box(&self, cell: usize) -> (V2, V2) {
        (self.cells[cell].min, self.cells[cell].max)
    }

    /// The openings from a ground cell into the cells next to it in the
    /// region: the ends of each, and the cell beyond.
    pub(crate) fn openings(&self, cell: usize) -> &[(V2, V2, usize)] {
        self.openings.get(cell).map_or(&[], Vec::as_slice)
    }

    /// The ground cells under an object a walker on it crosses the
    /// ground's edges on, as OpenSRO's rule of a step lets it: one whose
    /// mesh does not collide with the ground, such as a bridge.
    pub(crate) fn over(&self, object: usize) -> &[usize] {
        self.over.get(&object).map_or(&[], Vec::as_slice)
    }

    /// The objects of [`Region::over`] above a ground cell.
    pub(crate) fn under(&self, cell: usize) -> &[usize] {
        self.under.get(cell).map_or(&[], Vec::as_slice)
    }

    /// The least and greatest corners of an object's box.
    pub(crate) fn object_box(&self, object: usize) -> Option<(V2, V2)> {
        self.objects.get(object)?.as_ref().map(|p| (p.min, p.max))
    }

    /// The parts of a segment along x or along z, from `a` to `b`, that no
    /// edge of the ground stopping a walker covers.
    pub(crate) fn open_parts(&self, a: V2, b: V2) -> Vec<(V2, V2)> {
        open_parts(&self.terrain, &self.terrain_tiles, a, b)
    }

    /// How many edges of the region's ground stop a walker.
    pub fn blocking_edges(&self) -> usize {
        self.terrain.len()
    }

    /// How many of the region's objects have a walkable mesh.
    pub fn placed_objects(&self) -> usize {
        self.objects.iter().flatten().count()
    }

    fn placed(&self, object: i32) -> Option<&Placed> {
        self.objects.get(usize::try_from(object).ok()?)?.as_ref()
    }

    fn cell_index_at(&self, x: f64, z: f64) -> Option<usize> {
        let (col, row) = (tile_index(x)?, tile_index(z)?);
        usize::try_from(self.tile_cell[row * TILES + col])
            .ok()
            .filter(|cell| *cell < self.cells.len())
    }

    /// The objects that may be met at a point, in the order the walk
    /// looks at them.
    fn objects_at(&self, x: f64, z: f64, out: &mut Vec<i32>) {
        if let Some(cell) = self.cell_index_at(x, z) {
            for o in &self.cells[cell].objects {
                let o = i32::from(*o);
                if self.placed(o).is_some() && !out.contains(&o) {
                    out.push(o);
                }
            }
        }
        if let (Some(col), Some(row)) = (tile_index(x), tile_index(z)) {
            for o in &self.object_tiles[row * TILES + col] {
                let o = *o as i32;
                if !out.contains(&o) {
                    out.push(o);
                }
            }
        }
    }

    fn sample_height(&self, x: f64, z: f64) -> f64 {
        let last = (HEIGHTS - 1) as f64;
        let (fx, fz) = ((x / TILE).clamp(0.0, last), (z / TILE).clamp(0.0, last));
        let (c0, r0) = (fx.floor() as usize, fz.floor() as usize);
        let (c1, r1) = ((c0 + 1).min(HEIGHTS - 1), (r0 + 1).min(HEIGHTS - 1));
        let (tx, tz) = (fx - c0 as f64, fz - r0 as f64);
        let h = |row: usize, col: usize| f64::from(self.heights[row * HEIGHTS + col]);
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        let a = lerp(h(r0, c0), h(r0, c1), tx);
        let b = lerp(h(r1, c0), h(r1, c1), tx);
        lerp(a, b, tz)
    }

    /// The height of the ground at a point: the height map, or the solid
    /// plane over it where there is one.
    pub(crate) fn terrain_height(&self, x: f64, z: f64) -> f64 {
        let h = self.sample_height(x, z);
        let i = (tile_clamped(z) >> 4) * PLANES + (tile_clamped(x) >> 4);
        if self.plane_types[i] & 2 != 0 {
            let plane = f64::from(self.plane_heights[i]);
            if plane > h {
                return plane;
            }
        }
        h
    }

    /// What is underfoot at a point for a walker at height `ref_y`: the
    /// footing, and its height.
    pub(crate) fn surface_at(&self, x: f64, z: f64, ref_y: f64) -> (f64, i32) {
        let mut best = (self.terrain_height(x, z), ON_TERRAIN);
        let mut gap = (best.0 - ref_y).abs();
        let mut found = false;
        let mut near = Vec::new();
        self.objects_at(x, z, &mut near);
        for o in near {
            let Some(p) = self.placed(o) else { continue };
            if x < p.min.x || x > p.max.x || z < p.min.y || z > p.max.y {
                continue;
            }
            for cell in p.cells_near(x, z) {
                let (a, b, c) = p.tri(*cell as usize);
                let h = triangle_height(a, b, c, x, z);
                if h.is_nan() || h > ref_y + SURFACE_REACH_UP {
                    continue;
                }
                let d = (h - ref_y).abs();
                if d < gap {
                    found = true;
                    gap = d;
                    best = (h, o);
                }
            }
        }
        if !found && best.0 > ref_y + SURFACE_REACH_UP {
            best.0 = best.0.min(ref_y);
        }
        best
    }

    /// The highest surface at a point: where something put there lands.
    pub(crate) fn landing_height_at(&self, x: f64, z: f64) -> f64 {
        let mut best = self.terrain_height(x, z);
        let mut near = Vec::new();
        self.objects_at(x, z, &mut near);
        for o in near {
            let Some(p) = self.placed(o) else { continue };
            if x < p.min.x || x > p.max.x || z < p.min.y || z > p.max.y {
                continue;
            }
            for cell in p.cells_near(x, z) {
                let (a, b, c) = p.tri(*cell as usize);
                let h = triangle_height(a, b, c, x, z);
                if !h.is_nan() && h > best {
                    best = h;
                }
            }
        }
        best
    }

    /// The nearest of the ground's edges the line crosses.
    fn first_crossing(&self, from: V2, to: V2) -> Option<usize> {
        let mut best: Option<(f64, usize)> = None;
        let rows = tile_clamped(from.y.min(to.y))..=tile_clamped(from.y.max(to.y));
        for row in rows {
            for col in tile_clamped(from.x.min(to.x))..=tile_clamped(from.x.max(to.x)) {
                for index in &self.terrain_tiles[row * TILES + col] {
                    let index = *index as usize;
                    let (a, b) = self.terrain[index];
                    let Some(hit) = segment_hit(from, to, a, b) else {
                        continue;
                    };
                    let d = from.dist2(hit);
                    // The nearest, and of two as near the first in the list.
                    if best.is_none_or(|(least, at)| d < least || (d == least && index < at)) {
                        best = Some((d, index));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    fn candidate_objects(&self, from: V2, to: V2) -> Vec<i32> {
        let mut out = Vec::new();
        let steps = ((from.dist(to) / TILE).ceil() as usize + 1).max(1);
        for s in 0..=steps {
            let p = from.add(to.sub(from).mul(s as f64 / steps as f64));
            self.objects_at(p.x, p.y, &mut out);
        }
        out
    }

    fn first_event(&self, from: V2, to: V2, on: i32, from_y: f64) -> Option<Event> {
        let mut best: Option<Event> = None;
        let mut best_d = f64::INFINITY;
        let current = self.placed(on).filter(|_| on != ON_TERRAIN);
        if current.is_none_or(|p| p.terrain_collide) {
            if let Some(index) = self.first_crossing(from, to) {
                let (a, b) = self.terrain[index];
                if let Some(hit) = segment_intersect(from, to, a, b) {
                    best_d = from.dist2(hit);
                    best = Some(Event {
                        kind: Kind::Block,
                        point: hit,
                        object: ON_TERRAIN,
                        edge: None,
                    });
                }
            }
            for o in self.candidate_objects(from, to) {
                if o == on {
                    continue;
                }
                let Some(p) = self.placed(o) else { continue };
                if from.x.max(to.x) < p.min.x || from.x.min(to.x) > p.max.x {
                    continue;
                }
                if from.y.max(to.y) < p.min.y || from.y.min(to.y) > p.max.y {
                    continue;
                }
                for (e, edge) in p.edges.iter().enumerate() {
                    if !edge.outline || edge.flags & IGNORED_FROM_OUTSIDE != 0 {
                        continue;
                    }
                    let Some(hit) = segment_hit(from, to, edge.a, edge.b) else {
                        continue;
                    };
                    let d = from.dist2(hit);
                    if d >= best_d {
                        continue;
                    }
                    // Already on the object's side of the edge: let out.
                    if on_from_side(edge.a, edge.b, from, edge.inside) {
                        continue;
                    }
                    best_d = d;
                    let kind = if edge.flags & BLOCKS_FROM_OUTSIDE != 0 {
                        Kind::Block
                    } else {
                        Kind::Enter
                    };
                    best = Some(Event {
                        kind,
                        point: hit,
                        object: o,
                        edge: Some(e),
                    });
                }
            }
        }
        if let Some(p) = current {
            if let Some(hit) = p.object_walk(on, from, to, from_y) {
                if from.dist2(hit.point) < best_d {
                    best = Some(hit);
                }
            }
        }
        best
    }

    fn meets_outline(&self, object: i32, a: V2, b: V2) -> bool {
        self.placed(object).is_some_and(|p| {
            p.edges.iter().any(|edge| {
                edge.outline
                    && edge.flags & IGNORED_FROM_OUTSIDE == 0
                    && segment_hit(a, b, edge.a, edge.b).is_some()
            })
        })
    }

    /// Where a walker on the ground stops at an edge of the ground: a
    /// little off the edge toward the middle of its ground cell, or, when
    /// an object's outline lies between, where it came into the cell.
    fn terrain_block_stop(&self, source: V2, contact: V2, dir: V2) -> V2 {
        let Some(k) = self.cell_index_at(contact.x - dir.x * 0.001, contact.y - dir.y * 0.001)
        else {
            return contact.sub(dir.mul(CONTACT_PUSH));
        };
        let cell = &self.cells[k];
        let centre = v2(
            (cell.min.x + cell.max.x) * 0.5,
            (cell.min.y + cell.max.y) * 0.5,
        );
        let toward = centre.sub(contact);
        let stop = if toward.len() <= TERRAIN_BLOCK_NUDGE {
            contact.add(toward)
        } else {
            contact.add(toward.norm().mul(TERRAIN_BLOCK_NUDGE))
        };
        let inside = source.x >= cell.min.x
            && source.x <= cell.max.x
            && source.y >= cell.min.y
            && source.y <= cell.max.y;
        let entry = if inside {
            source
        } else {
            let d = contact.sub(source);
            let mut t_in: f64 = 0.0;
            for (s0, dd, l, h) in [
                (source.x, d.x, cell.min.x, cell.max.x),
                (source.y, d.y, cell.min.y, cell.max.y),
            ] {
                if dd.abs() < 1e-9 {
                    continue;
                }
                let (t1, t2) = ((l - s0) / dd, (h - s0) / dd);
                t_in = t_in.max(t1.min(t2));
            }
            source.add(d.mul(t_in.clamp(0.0, 1.0)))
        };
        if cell
            .objects
            .iter()
            .any(|o| self.meets_outline(i32::from(*o), entry, stop))
        {
            return entry;
        }
        stop
    }

    fn seam_object_at(&self, x: f64, z: f64, y: f64, except: i32) -> i32 {
        let mut best = ON_TERRAIN;
        let mut best_gap = (self.terrain_height(x, z) - y).abs();
        let mut near = Vec::new();
        self.objects_at(x, z, &mut near);
        for o in near {
            if o == except {
                continue;
            }
            let Some(p) = self.placed(o) else { continue };
            let h = p.surface_near(x, z, y);
            if h.is_nan() {
                continue;
            }
            let gap = (h - y).abs();
            if gap <= SURFACE_REACH_UP && gap < best_gap {
                best = o;
                best_gap = gap;
            }
        }
        best
    }

    /// One step of a walker from `from`, standing on `on`, by `motion`,
    /// all in the region's own coordinates: where it ends, on what, and
    /// whether it was stopped.
    pub(crate) fn step(&self, from: V3, motion: V2, mut on: i32) -> Step {
        let mut pos = from;
        if on != ON_TERRAIN
            && self
                .placed(on)
                .is_none_or(|p| p.surface_near(pos.x, pos.z, pos.y).is_nan())
        {
            on = ON_TERRAIN;
        }
        let mut blocked = false;
        let mut remaining = motion;
        let mut source = pos.plan();
        for _ in 0..MAX_SUBSTEPS {
            if remaining.len2() <= 1e-10 {
                break;
            }
            let from2 = pos.plan();
            let to2 = from2.add(remaining);
            let Some(hit) = self.first_event(from2, to2, on, pos.y) else {
                pos.x = to2.x;
                pos.z = to2.y;
                break;
            };
            let dir = remaining.mul(1.0 / remaining.len());
            let contact = hit.point;
            let landed = contact.add(dir.mul(CONTACT_PUSH));
            match hit.kind {
                Kind::Enter => {
                    pos.x = landed.x;
                    pos.z = landed.y;
                    if let (Some(p), Some(edge)) = (self.placed(hit.object), hit.edge) {
                        let edge_h = p.edge_height_at(edge, contact);
                        let h = p.surface_near(pos.x, pos.z, pos.y);
                        pos.y = if h.is_nan() || (h - edge_h).abs() > LEVEL_REACH {
                            edge_h
                        } else {
                            h
                        };
                    }
                    on = hit.object;
                    source = landed;
                    remaining = onward(to2.sub(landed), dir);
                }
                Kind::Exit => {
                    let left = on;
                    pos.x = landed.x;
                    pos.z = landed.y;
                    on = self.seam_object_at(pos.x, pos.z, pos.y, left);
                    pos.y = match self.placed(on) {
                        Some(p) if on != ON_TERRAIN => p.surface_near(pos.x, pos.z, pos.y),
                        _ => self.terrain_height(pos.x, pos.z),
                    };
                    source = landed;
                    remaining = onward(to2.sub(landed), dir);
                }
                Kind::Block => {
                    blocked = true;
                    let short = (from2.dist(contact) - CONTACT_PUSH).max(0.0);
                    let mut stopped = from2.add(dir.mul(short));
                    if hit.object == ON_TERRAIN && on == ON_TERRAIN {
                        stopped = self.terrain_block_stop(source, contact, dir);
                    }
                    pos.x = stopped.x;
                    pos.z = stopped.y;
                    break;
                }
            }
        }
        if let Some(p) = self.placed(on).filter(|_| on != ON_TERRAIN) {
            let h = p.surface_near(pos.x, pos.z, pos.y);
            if h.is_nan() {
                on = ON_TERRAIN;
            } else {
                pos.y = h;
            }
        }
        if on == ON_TERRAIN {
            pos.y = self.terrain_height(pos.x, pos.z);
        }
        Step { pos, on, blocked }
    }
}

/// What a region of a test holds.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestRegion {
    /// Each object: its kind, x, y, z and yaw.
    pub objects: Vec<(u32, [f32; 3], f32)>,
    /// The ground's edges inside the region: ends and flags.
    pub edges: Vec<([f32; 4], u8)>,
    /// The ground's cells, each its least and greatest x and z, made of
    /// whole tiles; none is one cell over the whole region.
    pub cells: Vec<[f32; 4]>,
    /// The ground's height everywhere.
    pub height: f32,
}

/// A region file for tests: one ground cell over the whole region, which
/// lists every object.
#[cfg(test)]
pub(crate) fn region_bytes(region: &TestRegion) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(region.objects.len() as u16).to_le_bytes());
    for (kind, pos, yaw) in &region.objects {
        let mut o = [0u8; 30];
        o[0..4].copy_from_slice(&kind.to_le_bytes());
        for (i, n) in pos.iter().enumerate() {
            o[4 + i * 4..8 + i * 4].copy_from_slice(&n.to_le_bytes());
        }
        o[18..22].copy_from_slice(&yaw.to_le_bytes());
        out.extend_from_slice(&o);
        // One link, to show that links are stepped over.
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 6]);
    }
    let cells = if region.cells.is_empty() {
        vec![[0.0f32, 0.0, 1920.0, 1920.0]]
    } else {
        region.cells.clone()
    };
    out.extend_from_slice(&(cells.len() as u32).to_le_bytes());
    out.extend_from_slice(&(cells.len() as u32).to_le_bytes());
    for cell in &cells {
        for n in cell {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.push(region.objects.len() as u8);
        for i in 0..region.objects.len() as u16 {
            out.extend_from_slice(&i.to_le_bytes());
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(region.edges.len() as u32).to_le_bytes());
    for (ends, flags) in &region.edges {
        let mut edge = [0u8; 23];
        for (i, n) in ends.iter().enumerate() {
            edge[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
        }
        edge[16] = *flags;
        out.extend_from_slice(&edge);
    }
    for row in 0..TILES {
        for col in 0..TILES {
            let (x, z) = ((col as f32 + 0.5) * 20.0, (row as f32 + 0.5) * 20.0);
            let cell = cells
                .iter()
                .position(|c| x >= c[0] && x < c[2] && z >= c[1] && z < c[3])
                .map_or(-1, |i| i as i32);
            out.extend_from_slice(&cell.to_le_bytes());
            out.extend_from_slice(&[0u8; 4]);
        }
    }
    for _ in 0..HEIGHTS * HEIGHTS {
        out.extend_from_slice(&region.height.to_le_bytes());
    }
    out.extend(std::iter::repeat_n(0u8, PLANES * PLANES * 5));
    out
}

/// A square platform for tests, 100 wide, its surface 5 above its own
/// origin, of two cells. Its west side lets a walker on and off; the
/// other three sides stop it both ways.
#[cfg(test)]
pub(crate) fn platform_bytes() -> Vec<u8> {
    crate::mesh::mesh_bytes(
        &[
            [0.0, 5.0, 0.0],
            [100.0, 5.0, 0.0],
            [100.0, 5.0, 100.0],
            [0.0, 5.0, 100.0],
        ],
        &[[0, 1, 2], [0, 2, 3]],
        &[
            (0, 1, 0, NO_CELL, 3),
            (1, 2, 0, NO_CELL, 3),
            (2, 3, 1, NO_CELL, 3),
            (3, 0, 1, NO_CELL, 0),
        ],
        &[(0, 2, 0, 1, 0)],
        &[],
    )
}

/// The same platform, its west side flagged to stop a walker leaving the
/// object and not one stepping onto it: a walker gets on and cannot get
/// off.
#[cfg(test)]
pub(crate) fn trap_bytes() -> Vec<u8> {
    crate::mesh::mesh_bytes(
        &[
            [0.0, 5.0, 0.0],
            [100.0, 5.0, 0.0],
            [100.0, 5.0, 100.0],
            [0.0, 5.0, 100.0],
        ],
        &[[0, 1, 2], [0, 2, 3]],
        &[
            (0, 1, 0, NO_CELL, 3),
            (1, 2, 0, NO_CELL, 3),
            (2, 3, 1, NO_CELL, 3),
            (3, 0, 1, NO_CELL, BLOCKS_FROM_INSIDE),
        ],
        &[(0, 2, 0, 1, 0)],
        &[],
    )
}

#[cfg(test)]
fn platform() -> Rc<ObjectMesh> {
    Rc::new(ObjectMesh::parse(&platform_bytes()).unwrap().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(spec: &TestRegion) -> Region {
        Region::parse(&region_bytes(spec), &mut |kind| (kind == 7).then(platform)).unwrap()
    }

    fn at(x: f64, y: f64, z: f64) -> V3 {
        V3 { x, y, z }
    }

    #[test]
    fn reads_a_region_to_its_end() {
        let spec = TestRegion {
            objects: vec![(7, [500.0, 0.0, 500.0], 0.0), (8, [0.0; 3], 0.0)],
            edges: vec![
                ([0.0, 0.0, 10.0, 0.0], 0),
                ([0.0, 5.0, 10.0, 5.0], 1),
                ([0.0, 6.0, 10.0, 6.0], 2),
                ([0.0, 7.0, 10.0, 7.0], 4),
            ],
            height: 2.0,
            ..TestRegion::default()
        };
        let bytes = region_bytes(&spec);
        let read = region(&spec);
        assert_eq!(read.blocking_edges(), 2);
        // The object of a kind with no mesh is not placed.
        assert_eq!(read.placed_objects(), 1);
        assert_eq!(read.terrain_height(300.0, 300.0), 2.0);
        let mut none = |_| None;
        assert_eq!(
            Region::parse(b"JMXVNVM 0999", &mut none).err(),
            Some(NavError::NotANavmesh)
        );
        assert!(Region::parse(&bytes[..bytes.len() - 1], &mut none).is_err());
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(
            Region::parse(&longer, &mut none).err(),
            Some(NavError::Length { what: "the end" })
        );
    }

    #[test]
    fn an_edge_of_the_ground_stops_a_walker() {
        let r = region(&TestRegion {
            edges: vec![([300.0, 0.0, 300.0, 600.0], 1)],
            ..TestRegion::default()
        });
        let free = r.step(at(100.0, 0.0, 100.0), v2(50.0, 0.0), ON_TERRAIN);
        assert!(!free.blocked);
        assert_eq!((free.pos.x, free.pos.z), (150.0, 100.0));
        let stopped = r.step(at(250.0, 0.0, 100.0), v2(100.0, 0.0), ON_TERRAIN);
        assert!(stopped.blocked);
        // Stopped at the edge, moved a little toward the middle of the
        // ground cell, which lies beyond the edge here.
        assert!((stopped.pos.x - 300.0).abs() <= 0.2, "{}", stopped.pos.x);
        assert!((stopped.pos.z - 100.0).abs() <= 0.2);
        // Along the edge, and away from it, nothing stops.
        assert!(
            !r.step(at(250.0, 0.0, 100.0), v2(0.0, 300.0), ON_TERRAIN)
                .blocked
        );
    }

    #[test]
    fn a_walker_goes_onto_an_object_by_its_open_side_only() {
        let r = region(&TestRegion {
            objects: vec![(7, [500.0, 0.0, 500.0], 0.0)],
            ..TestRegion::default()
        });
        // From the west, the open side: onto the platform.
        let on = r.step(at(480.0, 0.0, 550.0), v2(40.0, 0.0), ON_TERRAIN);
        assert!(!on.blocked);
        assert_eq!(on.on, 0);
        assert_eq!(on.pos.y, 5.0);
        assert!((on.pos.x - 520.0).abs() < 1e-9);
        // From the north: stopped at the outline, still on the ground.
        let stopped = r.step(at(550.0, 0.0, 480.0), v2(0.0, 40.0), ON_TERRAIN);
        assert!(stopped.blocked);
        assert_eq!(stopped.on, ON_TERRAIN);
        assert!((stopped.pos.z - 499.99).abs() < 1e-6, "{}", stopped.pos.z);
        // On the platform: across the inner edge freely, stopped at the
        // east side, and off by the west side onto the ground.
        let across = r.step(on.pos, v2(50.0, -30.0), on.on);
        assert!(!across.blocked);
        assert_eq!((across.on, across.pos.y), (0, 5.0));
        let east = r.step(across.pos, v2(60.0, 0.0), 0);
        assert!(east.blocked);
        assert_eq!(east.on, 0);
        assert!((east.pos.x - 599.99).abs() < 1e-6, "{}", east.pos.x);
        let off = r.step(on.pos, v2(-40.0, 0.0), 0);
        assert!(!off.blocked);
        assert_eq!((off.on, off.pos.y), (ON_TERRAIN, 0.0));
        assert!((off.pos.x - 480.0).abs() < 1e-9);
    }

    #[test]
    fn what_is_underfoot_goes_by_the_height() {
        let r = region(&TestRegion {
            objects: vec![(7, [500.0, 0.0, 500.0], 0.0)],
            ..TestRegion::default()
        });
        assert_eq!(r.surface_at(550.0, 550.0, 5.0), (5.0, 0));
        assert_eq!(r.surface_at(550.0, 550.0, 4.0), (5.0, 0));
        assert_eq!(r.surface_at(550.0, 550.0, 1.0), (0.0, ON_TERRAIN));
        assert_eq!(r.surface_at(450.0, 550.0, 5.0), (0.0, ON_TERRAIN));
        // The platform is out of reach from far below it.
        assert_eq!(r.surface_at(550.0, 550.0, -20.0), (-20.0, ON_TERRAIN));
        assert_eq!(r.landing_height_at(550.0, 550.0), 5.0);
        assert_eq!(r.landing_height_at(450.0, 550.0), 0.0);
    }

    #[test]
    fn an_object_is_turned_where_it_stands() {
        // A quarter turn: the open west side now looks north.
        let r = region(&TestRegion {
            objects: vec![(7, [500.0, 0.0, 500.0], std::f32::consts::FRAC_PI_2)],
            ..TestRegion::default()
        });
        // The platform now covers x 400 to 500, z 500 to 600.
        assert_eq!(r.landing_height_at(450.0, 550.0), 5.0);
        assert_eq!(r.landing_height_at(550.0, 550.0), 0.0);
        let on = r.step(at(450.0, 0.0, 480.0), v2(0.0, 40.0), ON_TERRAIN);
        assert!(!on.blocked);
        assert_eq!(on.on, 0);
        let stopped = r.step(at(380.0, 0.0, 550.0), v2(40.0, 0.0), ON_TERRAIN);
        assert!(stopped.blocked);
    }
}
