//! The game's map, read from the player's own archives for finding a
//! way: the regions' navigation meshes and the objects' meshes.
//!
//! Where the files are is OpenSRO's, from its exporter of the same data
//! (`server/cmd/export-navmesh`): a region's mesh is `navmesh\nv_` and
//! the region's id as four hexadecimal digits in `Data.pk2`; the list of
//! object kinds is `object.ifo` in `Map.pk2`, or `navmesh\object.ifo` in
//! `Data.pk2` without it; the objects' own files are in `Data.pk2`.

use obot_core::{Position, WayFinder, Waypoint};
use obot_data::GameFiles;
use obot_nav::{find_path, mesh_path, walk, Cache, Frame, ObjectIndex, Source};
pub use obot_nav::{NoPath, WalkEnd};

/// The map's files. A file that cannot be read is one that is not there.
pub struct MapFiles {
    data: GameFiles,
    index: ObjectIndex,
}

impl MapFiles {
    /// Opens the `Data.pk2` at `data` and, when given, the `Map.pk2` at
    /// `map`.
    pub fn open(data: &str, map: Option<&str>) -> Result<Self, String> {
        let data = GameFiles::open(data).map_err(|e| e.to_string())?;
        let listed = match map {
            Some(map) => GameFiles::open(map)
                .and_then(|map| map.file("object.ifo"))
                .map_err(|e| e.to_string())?,
            None => data
                .file("navmesh\\object.ifo")
                .map_err(|e| e.to_string())?,
        };
        let index = listed
            .as_deref()
            .and_then(ObjectIndex::parse)
            .ok_or("your game files have no list of the map's objects that can be read")?;
        Ok(MapFiles { data, index })
    }

    /// How many object kinds the map's list has.
    pub fn object_kinds(&self) -> usize {
        self.index.len()
    }
}

impl Source for MapFiles {
    fn region(&mut self, id: u16) -> Option<Vec<u8>> {
        self.data
            .file(&format!("navmesh\\nv_{id:04x}.nvm"))
            .ok()
            .flatten()
    }

    fn mesh(&mut self, kind: u32) -> Option<Vec<u8>> {
        let data = &self.data;
        let mut read = |path: &str| data.file(path).ok().flatten();
        self.index.paths(kind).find_map(|path| {
            let mesh = mesh_path(path, &mut read)?;
            data.file(&mesh).ok().flatten()
        })
    }
}

/// Finds ways over the map, reading each region once.
pub struct Pathfinder {
    cache: Cache<MapFiles>,
}

impl Pathfinder {
    /// A path-finder over these files.
    pub fn new(files: MapFiles) -> Self {
        Pathfinder {
            cache: Cache::new(files),
        }
    }

    /// A way from `from` to `to`, each an x and a z, in the zone whose
    /// frame the game tells as `frame`; `height` is the walker's own when
    /// it is known. See [`obot_nav::find_path`].
    pub fn find(
        &mut self,
        frame: &str,
        from: (f32, f32),
        height: Option<f32>,
        to: (f32, f32),
    ) -> Result<Vec<(f32, f32)>, NoPath> {
        let frame = Frame::parse(frame).ok_or(NoPath::UnknownRegion)?;
        find_path(&mut self.cache, frame, from, height, to)
    }

    /// Where a straight walk from `from` toward `to` ends, by the server's
    /// rule. See [`obot_nav::walk`]. `None` when the frame is not one.
    pub fn walk(
        &mut self,
        frame: &str,
        from: (f32, f32),
        height: Option<f32>,
        to: (f32, f32),
    ) -> Option<WalkEnd> {
        let frame = Frame::parse(frame)?;
        let start = (
            f64::from(from.0),
            height.map_or(f64::NAN, f64::from),
            f64::from(from.1),
        );
        Some(walk(
            &mut self.cache,
            frame,
            start,
            (f64::from(to.0), f64::from(to.1)),
        ))
    }

    /// How many regions and how many object kinds with a walkable mesh
    /// were read so far.
    pub fn read(&self) -> (usize, usize) {
        (self.cache.regions_read(), self.cache.meshes_read())
    }
}

impl WayFinder for Pathfinder {
    fn way(&mut self, frame: &str, from: Position, to: Waypoint) -> Option<Vec<Waypoint>> {
        let way = self
            .find(frame, (from.x, from.z), Some(from.y), (to.x, to.z))
            .ok()?;
        Some(way.into_iter().map(|(x, z)| Waypoint { x, z }).collect())
    }
}
