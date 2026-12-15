//! Finding a way over the game's own navigation meshes.
//!
//! The formats and the rule of a walk are OpenSRO's, from its server code
//! (`server/internal/navmesh`, `server/internal/worldmap`): a region is
//! 1920 units square; its file has the ground's edges that stop a walker
//! and the objects that stand on it; an object's mesh has an outline that
//! stops a walker or lets it on, and cells it walks on. [`walk`] follows
//! the server's rule step for step, so a walk it calls free is one the
//! server lets through.
//!
//! [`find_path`] is oBot's own: a search over the middles of the 20-unit
//! tiles, each step between two of them judged by [`walk`], and then the
//! points that a straight walk can skip are dropped.
//!
//! The crate does no I/O: the caller hands it the files' bytes through a
//! [`Source`].

mod geom;
mod mesh;
mod region;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::rc::Rc;

use geom::{v2, V3};
use region::ON_TERRAIN;

pub use mesh::{mesh_path, ObjectIndex, ObjectMesh};
pub use region::{Region, REGION_SPAN, TILE};

/// The most places a search looks at before it gives up. oBot's choice.
pub const SEARCH_LIMIT: usize = 60_000;
/// How far beyond the box around the two ends a search may go, in tiles.
const MARGIN: i64 = 48;
/// How near the end a search tries the straight walk to it.
const END_NEAR: f64 = 60.0;
/// Two heights at one place nearer than this are one place to the search.
const LEVEL: f64 = 3.0;

/// Why a file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavError {
    /// The file does not start as a navigation mesh does.
    NotANavmesh,
    /// The file ends before what it announces, or goes on after it.
    Length {
        /// What was being read.
        what: &'static str,
    },
}

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NavError::NotANavmesh => f.write_str("not a navigation mesh"),
            NavError::Length { what } => {
                write!(f, "the navigation mesh has the wrong length at {what}")
            }
        }
    }
}

impl std::error::Error for NavError {}

/// The region at the middle of a zone's coordinates: the game's "frame",
/// told as `x/y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The region's x.
    pub x: u8,
    /// The region's y.
    pub y: u8,
}

impl Frame {
    /// Reads a frame as the game tells it, such as `97/168`.
    pub fn parse(text: &str) -> Option<Frame> {
        let (x, y) = text.split_once('/')?;
        Some(Frame {
            x: x.trim().parse().ok()?,
            y: y.trim().parse().ok()?,
        })
    }

    /// The region under a point of the zone and the point in the region's
    /// own coordinates; `None` off the map.
    fn locate(self, x: f64, z: f64) -> Option<(u16, f64, f64)> {
        let half = REGION_SPAN / 2.0;
        let ky = ((x + half) / REGION_SPAN).floor();
        let kx = ((z - half) / REGION_SPAN).ceil();
        let (rx, ry) = (f64::from(self.x) - kx, f64::from(self.y) + ky);
        if !(0.0..=255.0).contains(&rx) || !(0.0..=255.0).contains(&ry) {
            return None;
        }
        let id = ((rx as u16) << 8) | ry as u16;
        Some((id, x + half - ky * REGION_SPAN, kx * REGION_SPAN + half - z))
    }
}

/// Where regions come from.
pub trait Regions {
    /// The region of this id, when there is one.
    fn region(&mut self, id: u16) -> Option<Rc<Region>>;
}

/// Where the game's files come from.
pub trait Source {
    /// The bytes of a region's file, by the region's id.
    fn region(&mut self, id: u16) -> Option<Vec<u8>>;
    /// The bytes of the mesh file of an object kind, by the kind's id.
    fn mesh(&mut self, kind: u32) -> Option<Vec<u8>>;
}

/// Regions and object meshes, each read once from a [`Source`].
pub struct Cache<S: Source> {
    source: S,
    regions: HashMap<u16, Option<Rc<Region>>>,
    meshes: HashMap<u32, Option<Rc<ObjectMesh>>>,
}

impl<S: Source> Cache<S> {
    /// A cache over a source.
    pub fn new(source: S) -> Self {
        Cache {
            source,
            regions: HashMap::new(),
            meshes: HashMap::new(),
        }
    }

    /// How many regions were read.
    pub fn regions_read(&self) -> usize {
        self.regions.values().flatten().count()
    }

    /// How many object kinds with a walkable mesh were read.
    pub fn meshes_read(&self) -> usize {
        self.meshes.values().flatten().count()
    }
}

impl<S: Source> Regions for Cache<S> {
    fn region(&mut self, id: u16) -> Option<Rc<Region>> {
        if let Some(known) = self.regions.get(&id) {
            return known.clone();
        }
        let (source, meshes) = (&mut self.source, &mut self.meshes);
        // A file that cannot be read is a region, or a mesh, that is not
        // known.
        let region = source.region(id).and_then(|bytes| {
            let mut mesh = |kind: u32| {
                if let Some(known) = meshes.get(&kind) {
                    return known.clone();
                }
                let read = source
                    .mesh(kind)
                    .and_then(|bytes| ObjectMesh::parse(&bytes).ok().flatten())
                    .map(Rc::new);
                meshes.insert(kind, read.clone());
                read
            };
            Region::parse(&bytes, &mut mesh).ok().map(Rc::new)
        });
        self.regions.insert(id, region.clone());
        region
    }
}

/// Where a walk ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkEnd {
    /// Its x.
    pub x: f64,
    /// Its height.
    pub y: f64,
    /// Its z.
    pub z: f64,
    /// The walk was stopped before its end.
    pub blocked: bool,
    /// Every region on the way was known. When not, the part in an
    /// unknown region was not judged.
    pub checked: bool,
}

impl WalkEnd {
    /// The walk reached its end over ground that was all known.
    pub fn free(&self) -> bool {
        self.checked && !self.blocked
    }
}

/// The server's unit of a walk.
const WALK_STEP: f64 = 1.0;
const REGION_EPS: f64 = 0.001;

/// Walks straight from a point of a zone toward another, as OpenSRO's
/// server walks a character, and says where the walk ends. `from` is x,
/// height and z; a height that is not a number means "wherever something
/// put there lands".
pub fn walk<R: Regions>(
    regions: &mut R,
    frame: Frame,
    from: (f64, f64, f64),
    to: (f64, f64),
) -> WalkEnd {
    let (tx, tz) = to;
    let (mut cx, mut cy, mut cz) = from;
    let mut end = WalkEnd {
        x: tx,
        y: cy,
        z: tz,
        blocked: false,
        checked: true,
    };
    let mut current: Option<(u16, Option<Rc<Region>>)> = None;
    let mut on = ON_TERRAIN;
    let limit = ((tx - cx).hypot(tz - cz) / WALK_STEP) as usize + 64;
    for _ in 0..limit {
        let (dx, dz) = (tx - cx, tz - cz);
        let dist = dx.hypot(dz);
        if dist <= 1e-5 {
            break;
        }
        let Some((id, lx, lz)) = frame.locate(cx, cz) else {
            // Off the map: nothing there is known.
            end.checked = false;
            end.blocked = true;
            break;
        };
        if current.as_ref().is_none_or(|(known, _)| *known != id) {
            let region = regions.region(id);
            if let Some(region) = &region {
                if cy.is_nan() {
                    cy = region.landing_height_at(lx, lz);
                }
                on = region.surface_at(lx, lz, cy).1;
            }
            current = Some((id, region));
        }
        let k = (WALK_STEP / dist).min(1.0);
        let (mut mx, mut mz) = (dx * k, -dz * k);
        let mut t: f64 = 1.0;
        if lx + mx < 0.0 {
            t = t.min((0.0 - lx) / mx);
        } else if lx + mx >= REGION_SPAN {
            t = t.min((REGION_SPAN - lx) / mx);
        }
        if lz + mz < 0.0 {
            t = t.min((0.0 - lz) / mz);
        } else if lz + mz >= REGION_SPAN {
            t = t.min((REGION_SPAN - lz) / mz);
        }
        if t < 1.0 {
            t = (t + REGION_EPS / mx.hypot(mz)).min(1.0);
        }
        mx *= t;
        mz *= t;
        let Some(region) = current.as_ref().and_then(|(_, region)| region.as_ref()) else {
            end.checked = false;
            cx += mx;
            cz -= mz;
            continue;
        };
        let from = V3 {
            x: lx,
            y: cy,
            z: lz,
        };
        let step = region.step(from, v2(mx, mz), on);
        cx += step.pos.x - lx;
        cz -= step.pos.z - lz;
        cy = step.pos.y;
        on = step.on;
        if step.blocked {
            end.blocked = true;
            break;
        }
    }
    end.x = cx;
    end.y = cy;
    end.z = cz;
    end
}

/// Why no way was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPath {
    /// An end lies where no region is known.
    UnknownRegion,
    /// There is no way, or none within what the search looks at.
    NotFound,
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

struct Node {
    pos: (f64, f64, f64),
    cost: f64,
    before: Option<usize>,
    done: bool,
}

type Key = (i64, i64, i64);

fn tile_of(x: f64) -> i64 {
    (x / TILE).floor() as i64
}

fn centre(tile: (i64, i64)) -> (f64, f64) {
    ((tile.0 as f64 + 0.5) * TILE, (tile.1 as f64 + 0.5) * TILE)
}

fn level(y: f64) -> i64 {
    (y / LEVEL).round() as i64
}

/// Whether walking the points one after the other, from `start`, is free
/// all the way.
fn walks<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: (f64, f64, f64),
    way: &[(f32, f32)],
) -> bool {
    let mut at = start;
    way.iter().all(|next| {
        let end = walk(regions, frame, at, (f64::from(next.0), f64::from(next.1)));
        at = (end.x, end.y, end.z);
        end.free()
    })
}

/// Finds a way from `from` to `to`, both an x and a z in the coordinates
/// of the zone whose frame is `frame`. `height` is the height the walker
/// stands at, when it is known; without it the walker is taken to stand
/// on the highest surface there. The way is the points to walk to in
/// order, the last of them `to`; [`walk`] calls the walk from each to the
/// next free.
pub fn find_path<R: Regions>(
    regions: &mut R,
    frame: Frame,
    from: (f32, f32),
    height: Option<f32>,
    to: (f32, f32),
) -> Result<Vec<(f32, f32)>, NoPath> {
    let goal = (f64::from(to.0), f64::from(to.1));
    let mut known = |x: f64, z: f64| {
        let (id, lx, lz) = frame.locate(x, z)?;
        Some((regions.region(id)?, lx, lz))
    };
    let (sx, sz) = (f64::from(from.0), f64::from(from.1));
    let (Some((region, lx, lz)), Some(_)) = (known(sx, sz), known(goal.0, goal.1)) else {
        return Err(NoPath::UnknownRegion);
    };
    // The walker stands on the surface nearest the height it was told,
    // which is where OpenSRO's server stands an arrival; a height told
    // from elsewhere, such as a return point's, need not be a surface.
    let stands = match height {
        Some(told) => region.surface_at(lx, lz, f64::from(told)).0,
        None => region.landing_height_at(lx, lz),
    };
    let start = (sx, stands, sz);
    if walk(regions, frame, start, goal).free() {
        return Ok(vec![to]);
    }

    let (first, last) = (
        (tile_of(start.0), tile_of(start.2)),
        (tile_of(goal.0), tile_of(goal.1)),
    );
    let low = (first.0.min(last.0) - MARGIN, first.1.min(last.1) - MARGIN);
    let high = (first.0.max(last.0) + MARGIN, first.1.max(last.1) + MARGIN);
    let to_goal = |p: (f64, f64, f64)| (p.0 - goal.0).hypot(p.2 - goal.1);

    let mut nodes: Vec<Node> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    let mut open = BinaryHeap::new();
    // The walker's own place is the first node; it has no key, so that
    // nothing leads back to it.
    nodes.push(Node {
        pos: start,
        cost: 0.0,
        before: None,
        done: false,
    });
    open.push(Open {
        f: to_goal(start),
        node: 0,
    });
    let mut looked = 0usize;
    let mut arrived: Option<(usize, WalkEnd)> = None;
    while let Some(Open { f, node: here }) = open.pop() {
        if nodes[here].done || f > nodes[here].cost + to_goal(nodes[here].pos) + 1e-6 {
            continue;
        }
        nodes[here].done = true;
        let (pos, so_far) = (nodes[here].pos, nodes[here].cost);
        if to_goal(pos) <= END_NEAR {
            let end = walk(regions, frame, pos, goal);
            if end.free() {
                arrived = Some((here, end));
                break;
            }
        }
        looked += 1;
        if looked > SEARCH_LIMIT {
            break;
        }
        let tile = (tile_of(pos.0), tile_of(pos.2));
        for dx in -1..=1 {
            for dz in -1..=1 {
                let next = (tile.0 + dx, tile.1 + dz);
                // Only from the walker's own place is the middle of the
                // tile it is in a step.
                if (dx, dz) == (0, 0) && here != 0 {
                    continue;
                }
                if next.0 < low.0 || next.1 < low.1 || next.0 > high.0 || next.1 > high.1 {
                    continue;
                }
                let target = centre(next);
                let length = (target.0 - pos.0).hypot(target.1 - pos.2);
                if length <= 1e-5 {
                    continue;
                }
                let reached = so_far + length;
                let end = walk(regions, frame, pos, target);
                if !end.free() {
                    continue;
                }
                let key = (next.0, next.1, level(end.y));
                let at = (end.x, end.y, end.z);
                let node = match index.get(&key) {
                    Some(known) => {
                        if nodes[*known].cost <= reached {
                            continue;
                        }
                        nodes[*known].pos = at;
                        nodes[*known].cost = reached;
                        nodes[*known].before = Some(here);
                        nodes[*known].done = false;
                        *known
                    }
                    None => {
                        nodes.push(Node {
                            pos: at,
                            cost: reached,
                            before: Some(here),
                            done: false,
                        });
                        index.insert(key, nodes.len() - 1);
                        nodes.len() - 1
                    }
                };
                open.push(Open {
                    f: reached + to_goal(at),
                    node,
                });
            }
        }
    }
    let Some((last_node, end)) = arrived else {
        return Err(NoPath::NotFound);
    };
    let mut way = vec![(end.x, end.y, end.z)];
    let mut at = Some(last_node);
    while let Some(node) = at {
        way.push(nodes[node].pos);
        at = nodes[node].before;
    }
    way.reverse();
    let point = |i: usize| {
        if i == way.len() - 1 {
            to
        } else {
            (way[i].0 as f32, way[i].2 as f32)
        }
    };

    // Drop the points a straight walk can skip: from each point kept, go
    // on to the farthest of a few points ahead that a walk reaches, at
    // the height the way has there.
    let mut kept: Vec<(f32, f32)> = Vec::new();
    let mut i = 0;
    while i + 1 < way.len() {
        let mut next = i + 1;
        let mut tried = usize::MAX;
        for span in [64, 32, 16, 8, 4, 2] {
            let j = (i + span).min(way.len() - 1);
            if j <= i + 1 || j == tried {
                continue;
            }
            tried = j;
            let end = walk(regions, frame, way[i], (way[j].0, way[j].2));
            if end.free() && (end.y - way[j].1).abs() <= LEVEL {
                next = j;
                break;
            }
        }
        kept.push(point(next));
        i = next;
    }
    // The way is given only when walking it, point after point, is free.
    if walks(regions, frame, start, &kept) {
        return Ok(kept);
    }
    let every: Vec<(f32, f32)> = (1..way.len()).map(point).collect();
    if walks(regions, frame, start, &every) {
        return Ok(every);
    }
    Err(NoPath::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use region::{platform_bytes, region_bytes, TestRegion};

    const FRAME: Frame = Frame { x: 97, y: 168 };
    const HOME: u16 = (97 << 8) | 168;

    /// The frame's own region from a test's description, and nothing else.
    struct One {
        bytes: Vec<u8>,
        asked: Vec<u16>,
    }

    impl Source for One {
        fn region(&mut self, id: u16) -> Option<Vec<u8>> {
            self.asked.push(id);
            (id == HOME).then(|| self.bytes.clone())
        }

        fn mesh(&mut self, kind: u32) -> Option<Vec<u8>> {
            (kind == 7).then(platform_bytes)
        }
    }

    fn cache(spec: &TestRegion) -> Cache<One> {
        Cache::new(One {
            bytes: region_bytes(spec),
            asked: Vec::new(),
        })
    }

    #[test]
    fn reads_a_frame_and_finds_the_region_of_a_point() {
        assert_eq!(Frame::parse("97/168"), Some(FRAME));
        assert_eq!(Frame::parse("97"), None);
        assert_eq!(Frame::parse("300/1"), None);
        // The zone's middle is the middle of the frame's region.
        assert_eq!(FRAME.locate(0.0, 0.0), Some((HOME, 960.0, 960.0)));
        // East is the next region y; north, a greater z, the region x
        // before; and a region's own z runs against the zone's.
        assert_eq!(FRAME.locate(970.0, 0.0), Some((HOME + 1, 10.0, 960.0)));
        assert_eq!(FRAME.locate(0.0, 970.0), Some((HOME - 256, 960.0, 1910.0)));
        assert_eq!(FRAME.locate(-100.0, -200.0), Some((HOME, 860.0, 1160.0)));
        assert_eq!(Frame { x: 0, y: 0 }.locate(-2000.0, 0.0), None);
    }

    #[test]
    fn a_free_walk_ends_where_it_was_going() {
        let mut cache = cache(&TestRegion::default());
        let end = walk(&mut cache, FRAME, (-100.0, f64::NAN, 50.0), (300.0, -200.0));
        assert!(end.free());
        assert!((end.x - 300.0).abs() < 1e-6 && (end.z + 200.0).abs() < 1e-6);
        assert_eq!(end.y, 0.0);
        assert_eq!(
            find_path(&mut cache, FRAME, (-100.0, 50.0), None, (300.0, -200.0)),
            Ok(vec![(300.0, -200.0)])
        );
        // Each region is read once.
        assert_eq!(cache.regions_read(), 1);
        assert_eq!(cache.source.asked, [HOME]);
    }

    #[test]
    fn a_walk_into_an_unknown_region_is_not_judged() {
        let mut cache = cache(&TestRegion::default());
        let end = walk(&mut cache, FRAME, (900.0, 0.0, 0.0), (1100.0, 0.0));
        assert!(!end.checked);
        assert!(!end.free());
        assert_eq!(
            find_path(&mut cache, FRAME, (0.0, 0.0), None, (5000.0, 0.0)),
            Err(NoPath::UnknownRegion)
        );
    }

    #[test]
    fn goes_round_a_wall() {
        // A wall across the way: the zone's x 0, z from 200 to -200, is
        // the region's x 960, z 760 to 1160.
        let mut cache = cache(&TestRegion {
            edges: vec![([960.0, 760.0, 960.0, 1160.0], 1)],
            ..TestRegion::default()
        });
        let end = walk(&mut cache, FRAME, (-100.0, 0.0, 0.0), (100.0, 0.0));
        assert!(end.blocked);
        assert!(end.x.abs() <= 0.25, "{end:?}");
        let way = find_path(&mut cache, FRAME, (-100.0, 0.0), None, (100.0, 0.0)).unwrap();
        assert!(way.len() >= 2, "{way:?}");
        assert_eq!(way.last(), Some(&(100.0, 0.0)));
        assert!(way.iter().any(|p| p.1.abs() > 200.0), "{way:?}");
        assert!(walks(&mut cache, FRAME, (-100.0, 0.0, 0.0), &way));
    }

    #[test]
    fn goes_onto_an_object_by_its_open_side() {
        // The platform at the region's 1000..1100 both ways: the zone's x
        // 40 to 140, z -40 to -140. Its open side is its west.
        let mut cache = cache(&TestRegion {
            objects: vec![(7, [1000.0, 0.0, 1000.0], 0.0)],
            ..TestRegion::default()
        });
        // From the east the straight walk is stopped at the outline.
        let end = walk(&mut cache, FRAME, (300.0, 0.0, -90.0), (90.0, -90.0));
        assert!(end.blocked);
        assert!((end.x - 140.01).abs() < 1e-6, "{end:?}");
        let way = find_path(&mut cache, FRAME, (300.0, -90.0), Some(0.0), (90.0, -90.0)).unwrap();
        assert!(way.len() >= 2, "{way:?}");
        assert!(way.iter().any(|p| p.0 < 40.0), "{way:?}");
        // Walking the way ends on the platform, 5 above the ground.
        let mut at = (300.0, 0.0, -90.0);
        for next in &way {
            let end = walk(
                &mut cache,
                FRAME,
                at,
                (f64::from(next.0), f64::from(next.1)),
            );
            assert!(end.free(), "{at:?} {next:?}");
            at = (end.x, end.y, end.z);
        }
        assert_eq!(at.1, 5.0);
        assert_eq!(cache.meshes_read(), 1);
        // A walker told a height that is no surface stands on the nearest
        // one: from the platform, told 9 or told nothing, the same way off.
        let off = |cache: &mut Cache<One>, told| {
            find_path(cache, FRAME, (90.0, -90.0), told, (300.0, -90.0)).unwrap()
        };
        let way = off(&mut cache, Some(5.0));
        assert!(way.iter().any(|p| p.0 < 40.0), "{way:?}");
        assert_eq!(off(&mut cache, Some(9.0)), way);
        assert_eq!(off(&mut cache, None), way);
    }

    #[test]
    fn says_so_when_there_is_no_way() {
        // A box of walls around the end.
        let (l, h) = (1000.0, 1100.0);
        let walls = [[l, l, h, l], [h, l, h, h], [h, h, l, h], [l, h, l, l]];
        let mut cache = cache(&TestRegion {
            edges: walls.iter().map(|w| (*w, 3)).collect(),
            ..TestRegion::default()
        });
        assert_eq!(
            find_path(&mut cache, FRAME, (-300.0, 0.0), None, (90.0, -90.0)),
            Err(NoPath::NotFound)
        );
    }
}
