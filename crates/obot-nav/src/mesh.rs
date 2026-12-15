//! The meshes of the objects that stand on the map: what a walker is
//! stopped by, and what it walks on. The layouts are OpenSRO's, from its
//! server code (`server/internal/navmesh`, `server/internal/objidx`).

use crate::NavError;

const MESH_MAGIC: &[u8; 12] = b"JMXVBMS 0110";
const PREAMBLE_END: usize = 0x48;
const SECTION_POINTER: usize = 0x28;
const SECTION_FLAGS: usize = 0x38;
const WIDE_EDGE: u32 = 0x1;
const WIDE_CELL: u32 = 0x2;
const HAS_EVENTS: u32 = 0x4;

/// The mark of "no cell" in an edge.
pub(crate) const NO_CELL: u16 = 0xFFFF;

/// An edge of an object's mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshEdge {
    pub v0: u16,
    pub v1: u16,
    pub cell_from: u16,
    pub cell_to: u16,
    pub flags: u8,
}

/// The walkable mesh of one kind of object, in the object's own
/// coordinates.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ObjectMesh {
    pub(crate) vertices: Vec<[f32; 3]>,
    pub(crate) cells: Vec<[u16; 3]>,
    pub(crate) outline: Vec<MeshEdge>,
    pub(crate) internal: Vec<MeshEdge>,
    /// A walker on the object is stopped by the ground's edges too.
    pub(crate) terrain_collide: bool,
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let b = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

struct Section<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Section<'a> {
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

    fn count(&mut self, what: &'static str) -> Result<usize, NavError> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    fn records(
        &mut self,
        size: usize,
        what: &'static str,
    ) -> Result<std::slice::ChunksExact<'a, u8>, NavError> {
        let n = self.count(what)?;
        let bytes = n.checked_mul(size).ok_or(NavError::Length { what })?;
        Ok(self.take(bytes, what)?.chunks_exact(size))
    }
}

impl ObjectMesh {
    /// Reads the walkable mesh out of an object's mesh file. `None` when
    /// the file is no mesh file or has no walkable mesh; an error when it
    /// has one that does not read to the file's end.
    pub fn parse(data: &[u8]) -> Result<Option<ObjectMesh>, NavError> {
        if data.len() < PREAMBLE_END || &data[..MESH_MAGIC.len()] != MESH_MAGIC {
            return Ok(None);
        }
        let start = u32_at(data, SECTION_POINTER).unwrap_or(0);
        if start == 0 {
            return Ok(None);
        }
        if start < PREAMBLE_END || start >= data.len() {
            return Err(NavError::Length {
                what: "an object's mesh pointer",
            });
        }
        let flags = u32_at(data, SECTION_FLAGS).unwrap_or(0) as u32;
        let cell_size = if flags & WIDE_CELL != 0 { 9 } else { 8 };
        let edge_size = if flags & WIDE_EDGE != 0 { 10 } else { 9 };
        let mut s = Section { data, at: start };
        let mut mesh = ObjectMesh::default();
        for v in s.records(13, "an object's vertices")? {
            let f = |at: usize| f32::from_le_bytes([v[at], v[at + 1], v[at + 2], v[at + 3]]);
            mesh.vertices.push([f(0), f(4), f(8)]);
        }
        for c in s.records(cell_size, "an object's cells")? {
            let cell = [u16_at(c, 0), u16_at(c, 2), u16_at(c, 4)];
            if cell.iter().any(|v| usize::from(*v) >= mesh.vertices.len()) {
                return Err(NavError::Length {
                    what: "an object's cell, which points past the vertices",
                });
            }
            mesh.cells.push(cell);
        }
        for list in 0..2 {
            let edges: Vec<MeshEdge> = s
                .records(edge_size, "an object's edges")?
                .map(|e| MeshEdge {
                    v0: u16_at(e, 0),
                    v1: u16_at(e, 2),
                    cell_from: u16_at(e, 4),
                    cell_to: u16_at(e, 6),
                    flags: e[8],
                })
                .collect();
            if list == 0 {
                mesh.outline = edges;
            } else {
                mesh.internal = edges;
            }
        }
        if flags & HAS_EVENTS != 0 {
            for _ in 0..s.count("an object's event count")? {
                let length = s.count("an object's event")?;
                let name = s.take(length, "an object's event")?;
                if name == b"event" || name == b"EVENT" {
                    mesh.terrain_collide = true;
                }
            }
        }
        let grid = s.take(20, "an object's grid")?;
        let (w, h, total) = (
            u32_at(grid, 8).unwrap_or(0),
            u32_at(grid, 12).unwrap_or(0),
            u32_at(grid, 16).unwrap_or(0),
        );
        if (w as u64) * (h as u64) != total as u64 {
            return Err(NavError::Length {
                what: "an object's grid",
            });
        }
        for _ in 0..total {
            let n = s.count("an object's grid")?;
            s.take(n.saturating_mul(2), "an object's grid")?;
        }
        if s.at != data.len() {
            return Err(NavError::Length {
                what: "the end of an object's mesh",
            });
        }
        Ok(Some(mesh))
    }
}

fn counted_text(data: &[u8], at: usize, most: usize) -> Option<String> {
    let n = u32_at(data, at)?;
    if at == 0 || n == 0 || n > most {
        return None;
    }
    let bytes = data.get(at + 4..(at + 4).checked_add(n)?)?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// The mesh file an object's resource file names for walking.
fn mesh_of_resource(data: &[u8]) -> Option<String> {
    counted_text(data, u32_at(data, 0x28)?, 1024)
}

/// The resource file a compound file names for walking.
fn resource_of_compound(data: &[u8]) -> Option<String> {
    if data.len() < 0x10 || &data[..7] != b"JMXVCPD" {
        return None;
    }
    counted_text(data, u32_at(data, 0x0C)?, 512)
}

/// The path of the mesh file that holds the walkable mesh of the object
/// whose file is `path`, reading other files through `read`. The file's
/// kind is told by the last letter of its name: a mesh is itself, a
/// resource names its mesh, a compound names a resource.
pub fn mesh_path(path: &str, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Option<String> {
    let mut path = path.to_owned();
    // A compound names a resource, a resource a mesh: two hops at most.
    for _ in 0..3 {
        match path.as_bytes().last().map(u8::to_ascii_lowercase) {
            Some(b's') => return Some(path),
            Some(b'r') => return mesh_of_resource(&read(&path)?),
            Some(b'd') => path = resource_of_compound(&read(&path)?)?,
            _ => return None,
        }
    }
    None
}

/// The game's list of object kinds: for each id, the object's file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ObjectIndex {
    entries: Vec<(u32, String)>,
}

impl ObjectIndex {
    /// Reads the list: a heading line, a count line, then a line for each
    /// object of an id, flags and the file's path in quotes.
    pub fn parse(data: &[u8]) -> Option<ObjectIndex> {
        let text = String::from_utf8_lossy(data);
        let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
        if lines.next()? != "JMXVOBJI1000" {
            return None;
        }
        let count: usize = lines.next()?.trim().parse().ok()?;
        let mut entries = Vec::with_capacity(count.min(1 << 16));
        for _ in 0..count {
            let line = lines.next()?;
            let (id, rest) = line.split_once(' ')?;
            let (flags, path) = rest.split_once(' ')?;
            u32::from_str_radix(flags.strip_prefix("0x")?, 16).ok()?;
            let path = path.trim().strip_prefix('"')?.strip_suffix('"')?;
            entries.push((id.parse().ok()?, path.to_owned()));
        }
        Some(ObjectIndex { entries })
    }

    /// The files of the objects of this id, in the list's order.
    pub fn paths(&self, id: u32) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(move |(known, _)| *known == id)
            .map(|(_, path)| path.as_str())
    }

    /// How many objects the list has.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the list has no object.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A mesh file's bytes, for tests: these vertices, cells and edges, each
/// edge `(v0, v1, cell_from, cell_to, flags)`.
#[cfg(test)]
pub(crate) fn mesh_bytes(
    vertices: &[[f32; 3]],
    cells: &[[u16; 3]],
    outline: &[(u16, u16, u16, u16, u8)],
    internal: &[(u16, u16, u16, u16, u8)],
    events: &[&str],
) -> Vec<u8> {
    let mut out = MESH_MAGIC.to_vec();
    out.resize(PREAMBLE_END, 0);
    out[SECTION_POINTER..SECTION_POINTER + 4].copy_from_slice(&(PREAMBLE_END as u32).to_le_bytes());
    let flags: u32 = if events.is_empty() { 0 } else { HAS_EVENTS };
    out[SECTION_FLAGS..SECTION_FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(vertices.len() as u32).to_le_bytes());
    for v in vertices {
        for n in v {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.push(0);
    }
    out.extend_from_slice(&(cells.len() as u32).to_le_bytes());
    for c in cells {
        for n in c {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    for list in [outline, internal] {
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        for (v0, v1, from, to, flags) in list {
            for n in [v0, v1, from, to] {
                out.extend_from_slice(&n.to_le_bytes());
            }
            out.push(*flags);
        }
    }
    if !events.is_empty() {
        out.extend_from_slice(&(events.len() as u32).to_le_bytes());
        for name in events {
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
    }
    // A grid of one square holding nothing.
    out.extend_from_slice(&[0u8; 8]);
    for n in [1u32, 1, 1, 0] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_mesh_to_its_end() {
        let bytes = mesh_bytes(
            &[[0.0, 1.0, 0.0], [10.0, 1.0, 0.0], [0.0, 1.0, 10.0]],
            &[[0, 1, 2]],
            &[(0, 1, 0, NO_CELL, 1), (1, 2, 0, NO_CELL, 0)],
            &[(2, 0, 0, NO_CELL, 2)],
            &["EVENT"],
        );
        let mesh = ObjectMesh::parse(&bytes).unwrap().unwrap();
        assert_eq!(mesh.vertices.len(), 3);
        assert_eq!(mesh.cells, [[0, 1, 2]]);
        assert_eq!(mesh.outline.len(), 2);
        assert_eq!(mesh.outline[0].flags, 1);
        assert_eq!(mesh.internal[0].cell_to, NO_CELL);
        assert!(mesh.terrain_collide);
        // Not a mesh file, and a mesh file with no walkable mesh.
        assert_eq!(ObjectMesh::parse(b"something else"), Ok(None));
        let mut none = bytes.clone();
        none[SECTION_POINTER..SECTION_POINTER + 4].copy_from_slice(&[0; 4]);
        assert_eq!(ObjectMesh::parse(&none), Ok(None));
        // Cut short, grown, and a cell past the vertices.
        assert!(ObjectMesh::parse(&bytes[..bytes.len() - 1]).is_err());
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(ObjectMesh::parse(&longer).is_err());
        let bad = mesh_bytes(&[[0.0; 3]], &[[0, 0, 1]], &[], &[], &[]);
        assert!(ObjectMesh::parse(&bad).is_err());
    }

    fn with_text(mut head: Vec<u8>, pointer_at: usize, text: &str) -> Vec<u8> {
        let at = head.len() as u32;
        head[pointer_at..pointer_at + 4].copy_from_slice(&at.to_le_bytes());
        head.extend_from_slice(&(text.len() as u32).to_le_bytes());
        head.extend_from_slice(text.as_bytes());
        head
    }

    #[test]
    fn follows_an_object_file_to_its_mesh() {
        let resource = with_text(vec![0u8; 0x30], 0x28, "a\\wall.bms");
        let mut compound = b"JMXVCPD".to_vec();
        compound.resize(0x20, 0);
        let compound = with_text(compound, 0x0C, "a\\wall.bsr");
        let mut read = |path: &str| match path {
            "a\\wall.bsr" => Some(resource.clone()),
            "a\\wall.cpd" => Some(compound.clone()),
            _ => None,
        };
        assert_eq!(mesh_path("x.BMS", &mut read).as_deref(), Some("x.BMS"));
        assert_eq!(
            mesh_path("a\\wall.bsr", &mut read).as_deref(),
            Some("a\\wall.bms")
        );
        assert_eq!(
            mesh_path("a\\wall.cpd", &mut read).as_deref(),
            Some("a\\wall.bms")
        );
        assert_eq!(mesh_path("a\\gone.bsr", &mut read), None);
        assert_eq!(mesh_path("a\\wall.txt", &mut read), None);
    }

    #[test]
    fn reads_the_object_list() {
        let text = "JMXVOBJI1000\r\n2\r\n00000 0x00000000 \"a\\wall.bsr\"\r\n00007 0x00000001 \"b\\gate.cpd\"\r\n";
        let index = ObjectIndex::parse(text.as_bytes()).unwrap();
        assert_eq!(index.len(), 2);
        assert!(!index.is_empty());
        assert_eq!(index.paths(7).collect::<Vec<_>>(), ["b\\gate.cpd"]);
        assert_eq!(index.paths(3).count(), 0);
        assert_eq!(ObjectIndex::parse(b"JMXVOBJI0999\n0\n"), None);
        assert_eq!(
            ObjectIndex::parse(b"JMXVOBJI1000\n2\n00000 0x0 \"a\"\n"),
            None
        );
    }
}
