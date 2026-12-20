//! Walkable dungeon rooms. File layout, transforms and door pairing follow
//! OpenSRO's DofReader, DungeonWorld and NavGraph._stitch_dungeon.
//! Coordinates here are world coordinates throughout (one Z reflection).
use crate::{mesh_path, NoPath, ObjectMesh, Open};
use std::collections::{BinaryHeap, HashMap};

type Point = [f32; 3];

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (v, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(v)
    }
    fn word(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn number(&mut self) -> Option<f32> {
        let v = f32::from_bits(self.word()?);
        v.is_finite().then_some(v)
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let n = self.word()? as usize;
        self.take(n)
    }
    fn list(&mut self) -> Option<&'a [u8]> {
        let n = self.word()? as usize;
        self.take(n.checked_mul(4)?)
    }
}

struct Room {
    path: String,
    pos: Point,
    angle: f32,
    neighbours: Vec<usize>,
}
fn rooms(bytes: &[u8]) -> Option<Vec<Room>> {
    let mut r = Reader(bytes);
    if r.take(12)? != b"JMXVDOF 0101" {
        return None;
    }
    let start = r.word()? as usize;
    r = Reader(bytes.get(start..)?);
    let count = r.word()?;
    if count > 10000 {
        return None;
    }
    let mut rooms = Vec::new();
    for _ in 0..count {
        let path = std::str::from_utf8(r.text()?).ok()?.to_owned();
        r.text()?;
        r.word()?;
        let pos = [r.number()?, r.number()?, r.number()?];
        let angle = r.number()?;
        r.take(4 + 24 + 20)?;
        for n in [16, 28] {
            if r.take(1)?[0] != 0 {
                r.take(n)?;
            }
        }
        r.text()?;
        r.take(8)?;
        let neighbours = r
            .list()?
            .chunks_exact(4)
            .map(|a| u32::from_le_bytes([a[0], a[1], a[2], a[3]]) as usize)
            .collect();
        r.list()?;
        let objects = r.word()?;
        r.word()?;
        for _ in 0..objects {
            r.text()?;
            r.text()?;
            r.take(36)?;
            let flags = r.word()?;
            r.take(if flags & 4 != 0 { 12 } else { 8 })?;
        }
        for _ in 0..r.word()? {
            r.text()?;
            r.take(60)?;
        }
        rooms.push(Room {
            path,
            pos,
            angle,
            neighbours,
        });
    }
    Some(rooms)
}

fn dof_path(info: &[u8], id: u16) -> Option<String> {
    let text = if let Some(b) = info.strip_prefix(&[255, 254]) {
        String::from_utf16_lossy(
            &b.chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(info).into_owned()
    };
    text.lines().find_map(|line| {
        let mut cols = line.split('\t').map(str::trim);
        let enabled = cols.next()?.parse::<u32>().ok()?;
        let rid = cols.next()?.parse::<u16>().ok()?;
        let path = cols.next()?.trim_matches('"');
        (enabled != 0 && rid < 0x8000 && id == rid | 0x8000).then(|| path.to_owned())
    })
}

fn dist(a: Point, b: Point) -> f64 {
    f64::from((a[0] - b[0]).hypot(a[2] - b[2]).hypot(a[1] - b[1]))
}
fn cross(a: Point, b: Point, c: Point) -> f32 {
    (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0])
}
#[derive(Clone, Copy)]
struct Gate {
    a: Point,
    b: Point,
    to: usize,
}
impl Gate {
    fn midpoint(self) -> Point {
        std::array::from_fn(|i| (self.a[i] + self.b[i]) * 0.5)
    }
    // Cross the portal away from its wall ends, in corridor order.
    fn crossing(self, p: Point, q: Point) -> Option<f32> {
        let x = cross(p, q, self.a);
        let y = cross(p, q, self.b);
        let u = x / (x - y);
        let margin = (2.0 / dist(self.a, self.b)).min(0.2) as f32;
        if !(margin..=1.0 - margin).contains(&u) {
            return None;
        }
        let a = cross(self.a, self.b, p);
        let b = cross(self.a, self.b, q);
        let t = a / (a - b);
        (-0.0001..=1.0001).contains(&t).then_some(t)
    }
}
struct Cell {
    points: [Point; 3],
    centre: Point,
    exits: Vec<Gate>,
}
impl Cell {
    fn height(&self, x: f32, z: f32) -> Option<f32> {
        let [a, b, c] = self.points;
        let p = [x, 0., z];
        let d = cross(a, b, c);
        if d.abs() < 0.0001 {
            return None;
        }
        let u = cross(p, b, c) / d;
        let v = cross(a, p, c) / d;
        let w = 1. - u - v;
        (u.min(v).min(w) >= -0.00001).then(|| u * a[1] + v * b[1] + w * c[1])
    }
}

/// One dungeon region, with its room triangles joined at the declared doors.
pub struct Dungeon {
    cells: Vec<Cell>,
    portals: HashMap<usize, Vec<(usize, Point)>>,
}
impl Dungeon {
    /// Read the enabled region from the player's data archive.
    pub fn load(id: u16, mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<Self> {
        let path = dof_path(&read("Dungeon\\dungeoninfo.txt")?, id)?;
        let rooms = rooms(&read(&path)?)?;
        let mut meshes = HashMap::new();
        let mut cells = Vec::new();
        let mut doors = vec![Vec::new(); rooms.len()];
        for (index, room) in rooms.iter().enumerate() {
            let mesh = meshes.entry(&room.path).or_insert_with(|| {
                let file = mesh_path(&room.path, &mut read)?;
                ObjectMesh::parse(&read(&file)?).ok().flatten()
            });
            let Some(mesh) = mesh else { continue };
            let (s, c) = room.angle.sin_cos();
            let vertex = |v: u16| {
                let [x, y, z] = mesh.vertices[usize::from(v)];
                [
                    room.pos[0] + x * c - z * s,
                    room.pos[1] + y,
                    -(room.pos[2] + x * s + z * c),
                ]
            };
            let start = cells.len();
            if start.checked_add(mesh.cells.len())? > 2_000_000 {
                return None;
            }
            for t in &mesh.cells {
                let points = t.map(vertex);
                let centre =
                    std::array::from_fn(|i| (points[0][i] + points[1][i] + points[2][i]) / 3.);
                if !centre.iter().all(|n| n.is_finite()) {
                    return None;
                }
                cells.push(Cell {
                    points,
                    centre,
                    exits: vec![],
                });
            }
            for e in mesh.internal.iter().chain(&mesh.outline) {
                if usize::from(e.v0) >= mesh.vertices.len()
                    || usize::from(e.v1) >= mesh.vertices.len()
                {
                    return None;
                }
                let a = vertex(e.v0);
                let b = vertex(e.v1);
                let cell = |id: u16| {
                    (usize::from(id) < mesh.cells.len()).then_some(start + usize::from(id))
                };
                match (cell(e.cell_from), cell(e.cell_to)) {
                    (Some(f), Some(t)) => {
                        if e.flags & 2 == 0 {
                            cells[f].exits.push(Gate { a, b, to: t });
                        }
                        if e.flags & 1 == 0 {
                            cells[t].exits.push(Gate { a, b, to: f });
                        }
                    }
                    (Some(to), None) | (None, Some(to)) if e.flags & 8 != 0 => {
                        doors[index].push(Gate { a, b, to })
                    }
                    _ => {}
                }
            }
        }
        for (i, room) in rooms.iter().enumerate() {
            for door in &doors[i] {
                if let Some(other) = room
                    .neighbours
                    .iter()
                    .filter_map(|n| doors.get(*n))
                    .flatten()
                    .find(|g| {
                        (dist(door.a, g.a) < 5. && dist(door.b, g.b) < 5.)
                            || (dist(door.b, g.a) < 5. && dist(door.a, g.b) < 5.)
                    })
                {
                    cells[door.to].exits.push(Gate {
                        to: other.to,
                        ..*door
                    });
                }
            }
        }
        (!cells.is_empty()).then_some(Self {
            cells,
            portals: HashMap::new(),
        })
    }

    fn locate(&self, p: Point) -> Option<(usize, f32)> {
        self.cells
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.height(p[0], p[2]).map(|y| (i, y)))
            .min_by(|a, b| (p[1] - a.1).abs().total_cmp(&(p[1] - b.1).abs()))
    }

    /// Walkable height nearest the previous height.
    pub fn height(&self, p: Point) -> Option<f32> {
        Some(self.locate(p)?.1)
    }

    /// A server-triggered transition, only when both endpoints are on the mesh.
    pub fn add_portal(&mut self, enter: Point, exit: Point) {
        if let (Some((a, ay)), Some((b, by))) = (self.locate(enter), self.locate(exit)) {
            if a != b && (ay - enter[1]).abs() <= 40. && (by - exit[1]).abs() <= 40. {
                self.portals.entry(a).or_default().push((b, enter));
            }
        }
    }

    /// A* over triangles (Dijkstra with walk-ins), then discard a turn only if the straight walk
    /// crosses every intervening doorway and internal edge in order.
    /// Return only the walk to the first portal. The next route starts at
    /// the actual arrival, never at an assumed teleport destination.
    pub fn path(&self, from: Point, mut to: Point) -> Result<Vec<Point>, NoPath> {
        let (start, _) = self.locate(from).ok_or(NoPath::NotFound)?;
        let (end, y) = self.locate(to).ok_or(NoPath::NotFound)?;
        to[1] = y;
        let mut queue = BinaryHeap::from([Open { f: 0., node: start }]);
        let mut cost = vec![f64::INFINITY; self.cells.len()];
        let mut via = vec![None; self.cells.len()];
        let mut closed = vec![false; self.cells.len()];
        cost[start] = 0.;
        while let Some(Open { node, .. }) = queue.pop() {
            if node == end {
                break;
            }
            if std::mem::replace(&mut closed[node], true) {
                continue;
            }
            let here = &self.cells[node];
            if let Some(links) = self.portals.get(&node) {
                for &(next, enter) in links {
                    let g = cost[node] + dist(here.centre, enter) + 1000.;
                    if g < cost[next] {
                        cost[next] = g;
                        via[next] = Some((node, None, enter));
                        queue.push(Open { node: next, f: g });
                    }
                }
            }
            for gate in &here.exits {
                let next = gate.to;
                let point = self.cells[next].centre;
                let g = cost[node] + dist(here.centre, point);
                if g < cost[next] {
                    cost[next] = g;
                    via[next] = Some((node, Some(*gate), point));
                    queue.push(Open {
                        node: next,
                        f: if self.portals.is_empty() {
                            g + dist(point, self.cells[end].centre)
                        } else {
                            g
                        },
                    });
                }
            }
        }
        let mut corridor = Vec::new();
        let mut node = end;
        while node != start {
            let (parent, g, entrance) = via[node].ok_or(NoPath::NotFound)?;
            if let Some(g) = g {
                corridor.push(g);
            } else {
                corridor.clear();
                to = entrance;
            }
            node = parent;
        }
        corridor.reverse();
        let mut result = Vec::new();
        let mut at = from;
        let mut i = 0;
        while i < corridor.len() {
            let mut best = i;
            for j in i + 1..=corridor.len().min(i + 128) {
                let q = corridor.get(j).map_or(to, |g| g.midpoint());
                let mut last = 0.;
                if corridor[i..j].iter().all(|gate| {
                    let Some(t) = gate.crossing(at, q) else {
                        return false;
                    };
                    if t + 0.0001 < last {
                        return false;
                    }
                    last = t;
                    true
                }) {
                    best = j;
                }
            }
            if best == corridor.len() {
                break;
            }
            at = corridor[best].midpoint();
            result.push(at);
            i = best + 1;
        }
        result.push(to);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{mesh_bytes, NO_CELL};
    fn synthetic(neighbours: bool, offset: f32) -> Dungeon {
        let mut dof = b"JMXVDOF 0101".to_vec();
        let add = |bytes: &mut Vec<u8>, n: u32| bytes.extend_from_slice(&n.to_le_bytes());
        add(&mut dof, 16);
        add(&mut dof, 2);
        for room in 0..2 {
            add(&mut dof, 5);
            dof.extend_from_slice(b"a.bms");
            add(&mut dof, 0);
            add(&mut dof, 0);
            add(&mut dof, (room as f32 * offset).to_bits());
            dof.extend_from_slice(&[0; 12 + 4 + 24 + 20 + 2 + 4 + 8]);
            add(&mut dof, u32::from(neighbours));
            if neighbours {
                add(&mut dof, 1 - room);
            }
            dof.extend_from_slice(&[0; 16]);
        }
        let mesh = mesh_bytes(
            &[
                [0., 0., 0.],
                [100., 0., 0.],
                [100., 0., 100.],
                [0., 0., 100.],
            ],
            &[[0, 1, 2], [0, 2, 3]],
            &[(1, 2, 0, NO_CELL, 8), (3, 0, 1, NO_CELL, 8)],
            &[(0, 2, 0, 1, 0)],
            &[],
        );
        Dungeon::load(0x8001, |name| match name {
            "Dungeon\\dungeoninfo.txt" => Some(b"1\t1\t\"a.dof\"".to_vec()),
            "a.dof" => Some(dof.clone()),
            "a.bms" => Some(mesh.clone()),
            _ => None,
        })
        .unwrap()
    }
    #[test]
    fn only_linked_neighbours_with_matching_ends_join() {
        let from = [30., 0., -25.];
        let to = [165., 0., -35.];
        let d = synthetic(true, 100.);
        assert_eq!(d.path(from, to).unwrap().last(), Some(&to));
        assert_eq!(d.height([30., 0., 25.]), None);
        assert_eq!(synthetic(false, 100.).path(from, to), Err(NoPath::NotFound));
        assert_eq!(synthetic(true, 106.).path(from, to), Err(NoPath::NotFound));
    }
    #[test]
    fn stop_at_the_trigger_and_wait_for_the_new_position() {
        let from = [10., 0., -20.];
        let to = [265., 0., -35.];
        let mut d = synthetic(false, 200.);
        let entry = [70., 0., -25.];
        let exit = [220., 0., -25.];
        d.add_portal(entry, exit);
        assert_eq!(d.path(from, to).unwrap().last(), Some(&entry));
        assert_eq!(d.path(exit, to).unwrap().last(), Some(&to));
        assert_eq!(d.path(to, from), Err(NoPath::NotFound));
    }
    #[test]
    fn damaged_blocks_return_no_route() {
        assert!(rooms(b"JMXVDOF 0101\xff\xff\xff\xff").is_none());
        assert!(rooms(b"JMXVDOF 0101\x10\0\0\0\x01\0\0\0\xff\xff\xff\xff").is_none());
        assert_eq!(dof_path(b"0\t1\tbad.dof", 0x8001), None);
    }
}
