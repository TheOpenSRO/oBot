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
//! points that a straight walk can skip are dropped. A way too far for
//! that search follows a corridor: the ground cells from the start's to
//! the goal's, found over the edges between cells that do not stop a
//! walker (see `corridor`), and walked by [`walk`] from crossing to
//! crossing.
//!
//! The crate does no I/O: the caller hands it the files' bytes through a
//! [`Source`].

mod corridor;
mod dungeon;
pub use dungeon::Dungeon;
mod geom;
mod mesh;
mod region;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use geom::{v2, V2, V3};
use region::ON_TERRAIN;

pub use mesh::{mesh_path, ObjectIndex, ObjectMesh};
pub use region::{Region, REGION_SPAN, TILE};

/// The most places the full tile search looks at before it gives up. oBot's choice.
pub const SEARCH_LIMIT: usize = 60_000;
/// How far beyond the box around the two ends a search may go, in tiles.
const MARGIN: i64 = 48;
/// How near the end a search tries the straight walk to it.
const END_NEAR: f64 = 60.0;
/// From how far apart the two ends of a way are, the way follows a
/// corridor first: half a region. oBot's choice.
const FAR: f64 = 960.0;
/// The most places the search over the tiles looks at on the way over one
/// crossing of a corridor. oBot's choice.
const LEG_LIMIT: usize = 6_000;
/// How many times a corridor is looked for again with a crossing left
/// out. oBot's choice.
const REPLANS: usize = 48;
/// Two heights at one place nearer than this are one place to the search.
const LEVEL: f64 = 3.0;
/// How near the goal a place the search reached may be, to be the end of
/// the way when no way reaches the goal itself: a point inside a tree, a
/// rock or a wall is gone to as near as the ground lets. oBot's choice.
pub const NEAR_GOAL: f64 = 80.0;
/// How far short of where a walk back is first stopped a way that would end
/// in a trap is made to end. oBot's choice.
const BACK_MARGIN: f64 = 20.0;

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

    /// The point of the zone at a point of a region in the region's own
    /// coordinates: the other way from [`Frame::locate`].
    pub(crate) fn zone_of(self, id: u16, at: V2) -> V2 {
        let half = REGION_SPAN / 2.0;
        let ky = f64::from(id & 0xff) - f64::from(self.y);
        let kx = f64::from(self.x) - f64::from(id >> 8);
        v2(
            at.x - half + ky * REGION_SPAN,
            kx * REGION_SPAN + half - at.y,
        )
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
    /// Access the same archive for resources outside field regions.
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }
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

/// The walks of the searches of one way, from the middle of a tile at a
/// level to the middle of a tile next to it, and where each ended: the
/// searches of the legs of a corridor go over the same tiles again.
type Steps = HashMap<(Key, (i64, i64)), WalkEnd>;

/// A place walked through: x, height, z.
type Place = (f64, f64, f64);

/// A quick pass for long trips. A corridor can lead into a dead end,
/// and searching every tile from the start may never get that far.
/// Try every second tile with a bias toward the goal first. These are
/// search choices only: each step still has to pass the full walk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Grid {
    Fine,
    Coarse,
}

impl Grid {
    // A step across a cliff can be free on the map but too high to ask
    // for. Match obot_core::route::height_allows (100 minus 2 for rounding)
    // on the coarse pass. The fine search still permits split climbs.
    fn allows(self, from: Place, end: &WalkEnd) -> bool {
        end.free()
            && (self == Grid::Fine
                || (end.y - from.1).abs() <= 98.0 + (end.x - from.0).hypot(end.z - from.2))
    }

    fn spacing(self) -> f64 {
        match self {
            Self::Fine => TILE,
            Self::Coarse => TILE * 2.0,
        }
    }

    fn tile(self, (x, z): (f64, f64)) -> (i64, i64) {
        let size = self.spacing();
        ((x / size).floor() as i64, (z / size).floor() as i64)
    }

    fn centre(self, tile: (i64, i64)) -> (f64, f64) {
        let size = self.spacing();
        ((tile.0 as f64 + 0.5) * size, (tile.1 as f64 + 0.5) * size)
    }
}

fn level(y: f64) -> i64 {
    (y / LEVEL).round() as i64
}

/// The whole-unit height to ask a walk to `(x, z)` of `frame` with, for the
/// walker to stand on the surface at height `y` there. OpenSRO's walk
/// request carries its height in whole units (`server/internal/proto/
/// movement.go`, `LocalY`, an int16), and the server stands a walker on the
/// surface nearest the height it has (`server/internal/navmesh/graph.go`,
/// `SurfaceAt`), so where a deck lies less than a unit above the ground,
/// the height rounded names the ground. The whole number nearest `y` that
/// names the same surface; `y` rounded when none within the reach of a
/// surface does, or the point's region is not known.
pub fn asked_height<R: Regions>(regions: &mut R, frame: Frame, x: f64, z: f64, y: f64) -> f64 {
    let rounded = y.round();
    let Some((id, lx, lz)) = frame.locate(x, z) else {
        return rounded;
    };
    let Some(region) = regions.region(id) else {
        return rounded;
    };
    let target = region.surface_at(lx, lz, y);
    let reach = region::SURFACE_REACH_UP.ceil() as i32;
    let mut whole: Vec<f64> = (-reach..=reach).map(|k| rounded + f64::from(k)).collect();
    whole.sort_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()));
    whole
        .into_iter()
        .find(|h| {
            let (height, on) = region.surface_at(lx, lz, *h);
            on == target.1 && (height - target.0).abs() < 1e-3
        })
        .unwrap_or(rounded)
}

/// The way, made to end where a walker can walk back from. The game's
/// navigation meshes have edges a walker crosses one way only (OpenSRO's
/// `docs/protocol/NAVMESH_MOVEMENT.md`, the object edges' two blocking
/// bits), and a way that ends past one leaves the character where no walk
/// gets it out, which OpenSRO's server was seen to do. So when the last leg
/// cannot be walked back, the way ends on that leg where it can,
/// [`BACK_MARGIN`] short of where the walk back is first stopped; when that
/// is not within [`NEAR_GOAL`] of `to`, there is no way.
fn leave_room<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: Place,
    mut way: Vec<(f32, f32)>,
    to: (f32, f32),
) -> Result<Vec<(f32, f32)>, NoPath> {
    let (mut before, mut at) = (start, start);
    for next in &way {
        before = at;
        let end = walk(regions, frame, at, (f64::from(next.0), f64::from(next.1)));
        at = (end.x, end.y, end.z);
    }
    if walk(regions, frame, at, (before.0, before.2)).free() {
        return Ok(way);
    }
    let leg = (at.0 - before.0, at.2 - before.2);
    let length = leg.0.hypot(leg.1).max(1e-9);
    let point = |t: f64| (before.0 + leg.0 * t, before.2 + leg.1 * t);
    // The farthest point of the leg walked to and back from, by halving.
    let (mut free, mut stopped) = (0.0, 1.0);
    for _ in 0..12 {
        let mid = (free + stopped) / 2.0;
        let there = walk(regions, frame, before, point(mid));
        let back = there.free()
            && walk(
                regions,
                frame,
                (there.x, there.y, there.z),
                (before.0, before.2),
            )
            .free();
        if back {
            free = mid;
        } else {
            stopped = mid;
        }
    }
    let t = (free - BACK_MARGIN / length).max(0.0);
    let end = point(t);
    if (end.0 - f64::from(to.0)).hypot(end.1 - f64::from(to.1)) > NEAR_GOAL {
        return Err(NoPath::NotFound);
    }
    way.pop();
    if t > 0.0 {
        way.push((end.0 as f32, end.1 as f32));
    }
    if way.is_empty() {
        way.push((start.0 as f32, start.2 as f32));
    }
    Ok(way)
}

/// How far from a point of a way a walker may stand when the point counts
/// as reached: under the trip's reach of a found point, 1 unit
/// (`obot_core::route::FOUND_REACHED`). The server stood a character
/// half a unit short of a point, and the straight walk on from there met a
/// wall the walk from the point itself passed by.
const SLACK: f64 = 0.75;

/// How far short of a point of a way, on the leg it comes to the point by,
/// a walker may turn onto the next leg: a trip asks the next leg when the
/// character is within 1 unit of the point (`obot_core::route::
/// FOUND_REACHED`), and against OpenSRO's server a character was seen to
/// ask it 1.1 units short, from where the server cut the leg at the end
/// of a wall the leg from the point itself passed by. The margin over the
/// 1.1 is oBot's own.
const TURNS_SHORT: [f64; 3] = [0.5, 1.0, 2.0];

/// Whether a straight walk from `from` reaches `to`, at the height the way
/// has there, from the point itself, from [`SLACK`] off it each way, and,
/// when the walker comes to it from `came`, from [`TURNS_SHORT`] short of
/// it on that leg.
fn walks_from_near<R: Regions>(
    regions: &mut R,
    frame: Frame,
    came: Option<Place>,
    from: Place,
    to: Place,
) -> bool {
    walks_from_around(regions, frame, came, from, to, true)
}

/// [`walks_from_near`], and with `sideways` false, without the points
/// [`SLACK`] off the point: for a walker brought to it along a line.
fn walks_from_around<R: Regions>(
    regions: &mut R,
    frame: Frame,
    came: Option<Place>,
    from: Place,
    to: Place,
    sideways: bool,
) -> bool {
    let mut starts = vec![(0.0, 0.0)];
    if sideways {
        starts.extend([(SLACK, 0.0), (-SLACK, 0.0), (0.0, SLACK), (0.0, -SLACK)]);
    }
    if let Some(came) = came {
        let (dx, dz) = (came.0 - from.0, came.2 - from.2);
        let length = dx.hypot(dz);
        if length > 0.0 {
            for back in TURNS_SHORT.iter().filter(|back| **back < length) {
                starts.push((dx / length * back, dz / length * back));
            }
        }
    }
    starts.iter().all(|(dx, dz)| {
        let end = walk(
            regions,
            frame,
            (from.0 + dx, from.1, from.2 + dz),
            (to.0, to.2),
        );
        end.free() && (end.y - to.1).abs() <= LEVEL
    })
}

/// How far short of a point a walker is brought onto the line of the leg
/// on from it, when that leg is walked only from the point itself and no
/// other is found ([`lined_up`]). More than 5: OpenSRO's server refuses a
/// walk to within 5 of the point a walker is still walking to
/// (`server/internal/world/mover.go`, `NearDestination`), and a trip asks
/// the next point before the walker stands at the one before. The margin
/// over 5 is oBot's own.
const LINE_UP: f64 = 8.0;

/// A point [`LINE_UP`] short of `corner` on the line of the leg on to
/// `next`, for a walker coming from `came`: walked to before the corner, it
/// brings the walker to the corner along that line, so that where it turns
/// onto the leg is on the leg. `None` when a walk from `came` to it, or from
/// it to the corner, is not free, or the leg on is not free from the corner
/// and from short of it on that line.
fn lined_up<R: Regions>(
    regions: &mut R,
    frame: Frame,
    came: Place,
    corner: Place,
    next: Place,
) -> Option<Place> {
    let (dx, dz) = (next.0 - corner.0, next.2 - corner.2);
    let length = dx.hypot(dz);
    if length <= LINE_UP {
        return None;
    }
    let short = (
        corner.0 - dx / length * LINE_UP,
        corner.1,
        corner.2 - dz / length * LINE_UP,
    );
    let free = |regions: &mut R, from: Place, to: Place| {
        let end = walk(regions, frame, from, (to.0, to.2));
        end.free() && (end.y - to.1).abs() <= LEVEL
    };
    (free(regions, came, short)
        && free(regions, short, corner)
        && walks_from_around(regions, frame, Some(short), corner, next, false))
    .then_some(short)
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

/// The search over the middles of the tiles, in the box around the two
/// ends and [`MARGIN`] tiles beyond, each step judged by [`walk`], looking
/// at no more than `limit` places: the places walked through, from
/// `start` to where the walk to `goal` ends.
/// The way the search over the tiles found to the goal; or, when it found
/// none, the way to the place it reached nearest the goal within
/// [`NEAR_GOAL`] of it, if any.
fn search<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: Place,
    goal: (f64, f64),
    limit: usize,
) -> Result<Vec<Place>, Option<Vec<Place>>> {
    search_to(
        regions,
        frame,
        start,
        Aim::Point(goal),
        Grid::Fine,
        limit,
        &mut Steps::new(),
    )
}

/// Where a search over the tiles goes.
#[derive(Clone, Copy)]
enum Aim {
    /// To a point.
    Point((f64, f64)),
    /// Over an opening between two cells of a corridor, its two ends: the
    /// search ends at the first step that crosses it, anywhere along it.
    Across((f64, f64), (f64, f64)),
}

impl Aim {
    /// How far `p` is from where the search goes.
    fn off(self, p: (f64, f64)) -> f64 {
        match self {
            Aim::Point(goal) => (p.0 - goal.0).hypot(p.1 - goal.1),
            Aim::Across(a, b) => to_segment(p, a, b),
        }
    }

    /// The tiles at the two ends of where the search goes.
    fn tiles(self, grid: Grid) -> ((i64, i64), (i64, i64)) {
        match self {
            Aim::Point(goal) => (grid.tile(goal), grid.tile(goal)),
            Aim::Across(a, b) => (grid.tile(a), grid.tile(b)),
        }
    }
}

/// How far `p` is from the segment from `a` to `b`.
fn to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let length2 = dx * dx + dz * dz;
    let t = if length2 <= f64::EPSILON {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / length2).clamp(0.0, 1.0)
    };
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dz))
}

/// Whether the segment from `p` to `q` crosses the one from `a` to `b`.
fn crosses(p: (f64, f64), q: (f64, f64), a: (f64, f64), b: (f64, f64)) -> bool {
    let side = |o: (f64, f64), s: (f64, f64), t: (f64, f64)| {
        (s.0 - o.0) * (t.1 - o.1) - (s.1 - o.1) * (t.0 - o.0)
    };
    let (d1, d2) = (side(a, b, p), side(a, b, q));
    let (d3, d4) = (side(p, q, a), side(p, q, b));
    d1 * d2 < 0.0 && d3 * d4 <= 0.0
}

/// The search over the tiles of [`search`], to where `aim` says.
fn search_to<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: Place,
    aim: Aim,
    grid: Grid,
    limit: usize,
    steps: &mut Steps,
) -> Result<Vec<Place>, Option<Vec<Place>>> {
    let first = grid.tile((start.0, start.2));
    let weight = if grid == Grid::Coarse { 3.0 } else { 1.0 };
    let (one, other) = aim.tiles(grid);
    let low = (
        first.0.min(one.0).min(other.0) - MARGIN,
        first.1.min(one.1).min(other.1) - MARGIN,
    );
    let high = (
        first.0.max(one.0).max(other.0) + MARGIN,
        first.1.max(one.1).max(other.1) + MARGIN,
    );
    let to_goal = |p: (f64, f64, f64)| aim.off((p.0, p.2));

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
        f: weight * to_goal(start),
        node: 0,
    });
    let mut looked = 0usize;
    let mut arrived: Option<(usize, WalkEnd)> = None;
    let mut nearest: Option<(f64, usize)> = None;
    while let Some(Open { f, node: here }) = open.pop() {
        if arrived.is_some() {
            break;
        }
        if nodes[here].done || f > nodes[here].cost + weight * to_goal(nodes[here].pos) + 1e-6 {
            continue;
        }
        nodes[here].done = true;
        let (pos, so_far) = (nodes[here].pos, nodes[here].cost);
        let off = to_goal(pos);
        if off <= NEAR_GOAL && nearest.is_none_or(|(best, _)| off < best) {
            nearest = Some((off, here));
        }
        if let Aim::Point(goal) = aim {
            if off <= END_NEAR {
                let end = walk(regions, frame, pos, goal);
                if grid.allows(pos, &end) {
                    arrived = Some((here, end));
                    break;
                }
            }
        }
        looked += 1;
        if looked > limit {
            break;
        }
        let tile = grid.tile((pos.0, pos.2));
        'expand: for dx in -1..=1 {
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
                let target = grid.centre(next);
                let length = (target.0 - pos.0).hypot(target.1 - pos.2);
                if length <= 1e-5 {
                    continue;
                }
                let reached = so_far + length;
                let end = if grid == Grid::Fine && (pos.0, pos.2) == grid.centre(tile) {
                    *steps
                        .entry(((tile.0, tile.1, level(pos.1)), next))
                        .or_insert_with(|| walk(regions, frame, pos, target))
                } else {
                    walk(regions, frame, pos, target)
                };
                if !grid.allows(pos, &end) {
                    continue;
                }
                if let Aim::Across(a, b) = aim {
                    if crosses((pos.0, pos.2), (end.x, end.z), a, b) {
                        arrived = Some((here, end));
                        break 'expand;
                    }
                }
                let key = (next.0, next.1, level(end.y));
                let at = (end.x, end.y, end.z);
                let node = match index.get(&key) {
                    Some(known) => {
                        // A weighted search can keep reopening the same
                        // places. Save that work for the full search.
                        if (grid == Grid::Coarse && nodes[*known].done)
                            || nodes[*known].cost <= reached
                        {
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
                    f: reached + weight * to_goal(at),
                    node,
                });
            }
        }
    }
    let back = |last: usize, mut way: Vec<Place>| {
        let mut at = Some(last);
        while let Some(node) = at {
            way.push(nodes[node].pos);
            at = nodes[node].before;
        }
        way.reverse();
        way
    };
    match arrived {
        Some((last, end)) => Ok(back(last, vec![(end.x, end.y, end.z)])),
        None => Err(nearest.map(|(_, last)| back(last, Vec::new()))),
    }
}

/// The way along a corridor from `start` to `goal`: from each place, to
/// the farthest of the next crossings a straight walk reaches, or by the
/// search over the tiles over the next one's opening, anywhere along it:
/// its middle may be in an object the opening's sides are not. The
/// searches share the walks between tiles they make ([`Steps`]). When
/// none is reached, a crossing is left out and the rest of
/// the way is looked for again from where the walk is, [`REPLANS`] times
/// at most: the crossing ahead is left out, or, when the walk is held
/// where it was held before or nothing is ahead, the last one crossed, and
/// the walk goes back to before it.
fn route<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: Place,
    goal: (f64, f64),
) -> Option<Vec<Place>> {
    let mut left_out = HashSet::new();
    let mut steps = Steps::new();
    let mut held_at: Option<Place> = None;
    let mut way = vec![start];
    // The crossings crossed, and how long the way was before each.
    let mut crossed: Vec<(corridor::Edge, usize)> = Vec::new();
    'plan: for _ in 0..REPLANS {
        let from = *way.last()?;
        let crossings = corridor::corridor(regions, frame, (from.0, from.2), goal, &left_out)?;
        let n = crossings.len();
        // The crossings, and after them the goal.
        let target = |k: usize| if k < n { crossings[k].point } else { goal };
        let mut at = from;
        let mut next = 0;
        while next <= n {
            let mut reached = None;
            let mut tried = usize::MAX;
            for span in [32, 16, 8, 4, 2, 1] {
                let j = (next + span - 1).min(n);
                if j == tried {
                    continue;
                }
                tried = j;
                let end = walk(regions, frame, at, target(j));
                if end.free() {
                    reached = Some((j, vec![(end.x, end.y, end.z)]));
                    break;
                }
            }
            if reached.is_none() {
                let aim = if next < n {
                    Aim::Across(crossings[next].ends.0, crossings[next].ends.1)
                } else {
                    Aim::Point(goal)
                };
                reached = search_to(regions, frame, at, aim, Grid::Fine, LEG_LIMIT, &mut steps)
                    .ok()
                    .map(|leg| (next, leg[1..].to_vec()));
            }
            match reached {
                Some((j, leg)) => {
                    at = *leg.last().unwrap_or(&at);
                    if j < n {
                        crossed.push((crossings[j].edge, way.len()));
                    }
                    way.extend(leg);
                    next = j + 1;
                }
                None => {
                    let again = held_at.is_some_and(|h| (h.0 - at.0).hypot(h.2 - at.2) < 1.0);
                    held_at = Some(at);
                    // Held where it was held before, the walk goes back to
                    // before the last crossing crossed; with none crossed
                    // yet, the crossing ahead is left out again, and the
                    // way out of the start is looked for another side.
                    if n > 0 && (!again || crossed.is_empty()) {
                        left_out.insert(crossings[next.min(n - 1)].edge);
                    } else {
                        let (edge, before) = crossed.pop()?;
                        left_out.insert(edge);
                        way.truncate(before);
                    }
                    continue 'plan;
                }
            }
        }
        return Some(way);
    }
    None
}

/// How near a later point of a way must come to an earlier one for the
/// part between to be a loop ([`cut_loops`]): a tile. oBot's own.
const LOOP: f64 = 20.0;

/// Takes out of `way` each part that leads back to where it began: from a
/// point, to the last point within [`LOOP`] of it that `free` says a walk
/// from it reaches. The legs of a corridor are found one after another,
/// and one that went into a dead end comes back out the way it went in.
fn cut_loops(way: &mut Vec<Place>, mut free: impl FnMut(Place, Place) -> bool) {
    let mut i = 0;
    while i + 2 < way.len() {
        let back = (i + 2..way.len()).rev().find(|&j| {
            (way[j].0 - way[i].0).hypot(way[j].2 - way[i].2) <= LOOP && free(way[i], way[j])
        });
        if let Some(j) = back {
            way.drain(i + 1..j);
        }
        i += 1;
    }
}

/// Finds a way from `from` to `to`, both an x and a z in the coordinates
/// of the zone whose frame is `frame`. `height` is the height the walker
/// stands at, when it is known; without it the walker is taken to stand
/// on the highest surface there. The way is the points to walk to in
/// order, the last of them `to`; [`walk`] calls the walk from each to the
/// next free. When no way reaches `to` but the search over the tiles
/// reached a place within [`NEAR_GOAL`] of it, the way ends at the nearest
/// such place instead, short of `to`.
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
        return leave_room(regions, frame, start, vec![to], to);
    }

    // Near, the search over the tiles finds the way; far, or when that
    // search finds none in its box, the way follows a corridor.
    let distance = (start.0 - goal.0).hypot(start.2 - goal.1);
    if distance > REGION_SPAN {
        // Budget one corridor leg. Ignore a near miss: the finer search
        // may find a narrow passage or a better approach to the goal.
        if let Ok(way) = search_to(
            regions,
            frame,
            start,
            Aim::Point(goal),
            Grid::Coarse,
            LEG_LIMIT,
            &mut Steps::new(),
        ) {
            if let Ok(path) = finish(regions, frame, start, way, to, true) {
                return Ok(path);
            }
        }
    }
    let near = distance <= FAR;
    let mut nearest = None;
    let way = if near {
        match search(regions, frame, start, goal, SEARCH_LIMIT) {
            Ok(way) => Some(way),
            Err(short) => {
                nearest = short;
                route(regions, frame, start, goal)
            }
        }
    } else {
        route(regions, frame, start, goal).or_else(|| {
            match search(regions, frame, start, goal, SEARCH_LIMIT) {
                Ok(way) => Some(way),
                Err(short) => {
                    nearest = short;
                    None
                }
            }
        })
    };
    let (way, exact) = match (way, nearest) {
        (Some(way), _) => (way, true),
        (None, Some(short)) => (short, false),
        (None, None) => return Err(NoPath::NotFound),
    };
    finish(regions, frame, start, way, to, exact)
}

/// Shorten and verify a candidate from either grid or the corridor.
fn finish<R: Regions>(
    regions: &mut R,
    frame: Frame,
    start: Place,
    mut way: Vec<Place>,
    to: (f32, f32),
    exact: bool,
) -> Result<Vec<(f32, f32)>, NoPath> {
    cut_loops(&mut way, |a, b| {
        let end = walk(regions, frame, a, (b.0, b.2));
        end.free() && (end.y - b.1).abs() <= LOOP
    });
    if way.len() < 2 {
        // The walker already stands as near as the ground lets.
        return Ok(vec![(start.0 as f32, start.2 as f32)]);
    }
    let point = |i: usize| {
        if i == way.len() - 1 && exact {
            to
        } else {
            (way[i].0 as f32, way[i].2 as f32)
        }
    };

    // Drop the points a straight walk can skip: from each point kept, go
    // on to the farthest of a few points ahead that a walk reaches, at
    // the height the way has there, from anywhere the walker may stand
    // when the point counts as reached ([`walks_from_near`]).
    let mut kept: Vec<(f32, f32)> = Vec::new();
    let mut i = 0;
    // Where the walker comes to the point walked from.
    let mut came: Option<Place> = None;
    while i + 1 < way.len() {
        let mut next = i + 1;
        let mut tried = usize::MAX;
        for span in [64, 32, 16, 8, 4, 2] {
            let j = (i + span).min(way.len() - 1);
            if j <= i + 1 || j == tried {
                continue;
            }
            tried = j;
            if walks_from_near(regions, frame, came, way[i], way[j]) {
                next = j;
                break;
            }
        }
        // The next point, taken because none farther is: when the leg to it
        // is walked only from the point itself, the walker is brought onto
        // its line first.
        let mut turn_from = way[i];
        if next == i + 1 && !walks_from_near(regions, frame, came, way[i], way[next]) {
            if let Some(short) = came.and_then(|c| lined_up(regions, frame, c, way[i], way[next])) {
                let corner = kept.pop();
                kept.push((short.0 as f32, short.2 as f32));
                kept.extend(corner);
                turn_from = short;
            }
        }
        kept.push(point(next));
        came = Some(turn_from);
        i = next;
    }
    // The way is given only when walking it, point after point, is free.
    if walks(regions, frame, start, &kept) {
        return leave_room(regions, frame, start, kept, to);
    }
    let every: Vec<(f32, f32)> = (1..way.len()).map(point).collect();
    if walks(regions, frame, start, &every) {
        return leave_room(regions, frame, start, every, to);
    }
    Err(NoPath::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use region::{platform_bytes, region_bytes, TestRegion};

    #[test]
    fn tells_a_step_over_an_opening_and_how_far_a_place_is_from_it() {
        let (a, b) = ((0.0, 0.0), (0.0, 100.0));
        // Over it, anywhere along it.
        assert!(crosses((-10.0, 50.0), (10.0, 50.0), a, b));
        assert!(crosses((-10.0, 95.0), (10.0, 90.0), a, b));
        // Beside it, short of it, or only up to it.
        assert!(!crosses((-10.0, 150.0), (10.0, 150.0), a, b));
        assert!(!crosses((-20.0, 50.0), (-10.0, 50.0), a, b));
        assert!(!crosses((-10.0, 50.0), (0.0, 50.0), a, b));
        assert_eq!(to_segment((30.0, 50.0), a, b), 30.0);
        assert_eq!(to_segment((0.0, 140.0), a, b), 40.0);
        assert_eq!(to_segment((-3.0, -4.0), a, b), 5.0);
    }

    #[test]
    fn cuts_a_way_out_into_a_dead_end_and_back() {
        let p = |x: f64, z: f64| (x, 0.0, z);
        let mut way = vec![
            p(0.0, 0.0),
            p(100.0, 0.0),
            p(200.0, 0.0),
            p(200.0, 300.0),
            p(205.0, 5.0),
            p(100.0, 10.0),
            p(100.0, 200.0),
            p(0.0, 400.0),
        ];
        cut_loops(&mut way, |_, _| true);
        assert_eq!(
            way,
            vec![
                p(0.0, 0.0),
                p(100.0, 0.0),
                p(100.0, 10.0),
                p(100.0, 200.0),
                p(0.0, 400.0)
            ]
        );
        // A way back that no walk takes is kept.
        let mut kept = vec![
            p(0.0, 0.0),
            p(100.0, 0.0),
            p(100.0, 50.0),
            p(0.0, 10.0),
            p(0.0, 90.0),
        ];
        let whole = kept.clone();
        cut_loops(&mut kept, |_, _| false);
        assert_eq!(kept, whole);
    }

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
            match kind {
                7 => Some(platform_bytes()),
                8 => Some(region::trap_bytes()),
                _ => None,
            }
        }
    }

    fn cache(spec: &TestRegion) -> Cache<One> {
        Cache::new(One {
            bytes: region_bytes(spec),
            asked: Vec::new(),
        })
    }

    /// A wall across the region at its own x 960, with gaps, each from
    /// one z of the region to another; on each side of it a cell.
    fn walled(gaps: &[(f32, f32)], more: Vec<([f32; 4], u8)>) -> TestRegion {
        let mut edges = more;
        let mut from = 0.0;
        for (a, b) in gaps {
            edges.push(([960.0, from, 960.0, *a], 1));
            from = *b;
        }
        edges.push(([960.0, from, 960.0, 1920.0], 1));
        TestRegion {
            cells: vec![[0.0, 0.0, 960.0, 1920.0], [960.0, 0.0, 1920.0, 1920.0]],
            edges,
            ..TestRegion::default()
        }
    }

    #[test]
    fn a_long_trip_can_use_a_wide_gap_or_fall_back_for_a_narrow_one() {
        struct Pair(TestRegion);
        impl Source for Pair {
            fn region(&mut self, id: u16) -> Option<Vec<u8>> {
                if id == HOME {
                    Some(region_bytes(&self.0))
                } else if id == HOME + 1 {
                    Some(region_bytes(&TestRegion::default()))
                } else {
                    None
                }
            }
            fn mesh(&mut self, _: u32) -> Option<Vec<u8>> {
                None
            }
        }
        let start = (-700.0, 0.0, 0.0);
        let goal = (1600.0, 0.0);
        for (gap, quick) in [((400.0, 600.0), true), ((402.0, 408.0), false)] {
            let mut regions = Cache::new(Pair(walled(&[gap], Vec::new())));
            let fast = search_to(
                &mut regions,
                FRAME,
                start,
                Aim::Point(goal),
                Grid::Coarse,
                LEG_LIMIT,
                &mut Steps::new(),
            );
            assert_eq!(fast.is_ok(), quick);
            let way = find_path(&mut regions, FRAME, (-700.0, 0.0), None, (1600.0, 0.0)).unwrap();
            assert_eq!(way.last(), Some(&(1600.0, 0.0)));
            assert!(walks(&mut regions, FRAME, start, &way));
        }
    }

    #[test]
    fn the_coarse_search_rejects_a_step_up_a_cliff() {
        let end = WalkEnd {
            x: 40.0,
            z: 0.0,
            y: 200.0,
            checked: true,
            blocked: false,
        };
        assert!(!Grid::Coarse.allows((0.0, 0.0, 0.0), &end));
        assert!(Grid::Coarse.allows((0.0, 100.0, 0.0), &end));
    }

    #[test]
    fn goes_through_a_narrow_gap_far_out_of_the_way() {
        // From the region's own (400, 200) to its (1500, 200), through a
        // gap 16 wide at its z 1800.
        let mut cache = cache(&walled(&[(1800.0, 1816.0)], Vec::new()));
        let way = find_path(&mut cache, FRAME, (-560.0, 760.0), None, (540.0, 760.0)).unwrap();
        assert_eq!(way.last(), Some(&(540.0, 760.0)));
        // The gap is the zone's x 0, z 960 - 1808.
        assert!(
            way.iter()
                .any(|p| p.0.abs() < 1.0 && (p.1 + 848.0).abs() < 8.0),
            "{way:?}"
        );
    }

    #[test]
    fn leaves_out_a_gap_it_cannot_walk_through_and_takes_another() {
        // The nearer gap, at the region's own z 1800 to 1840, is shut on
        // its far side; the other is at its z 100 to 140.
        let shut = vec![
            ([960.0, 1780.0, 1000.0, 1780.0], 1),
            ([1000.0, 1780.0, 1000.0, 1860.0], 1),
            ([1000.0, 1860.0, 960.0, 1860.0], 1),
        ];
        let mut cache = cache(&walled(&[(100.0, 140.0), (1800.0, 1840.0)], shut));
        // From the region's own (400, 1700) to its (1500, 1700).
        let way = find_path(&mut cache, FRAME, (-560.0, -740.0), None, (540.0, -740.0)).unwrap();
        assert_eq!(way.last(), Some(&(540.0, -740.0)));
        // Through the far gap: the zone's x 0, z 960 - 100 to 960 - 140.
        assert!(
            way.iter()
                .any(|p| p.0.abs() < 1.0 && (820.0..=860.0).contains(&p.1)),
            "{way:?}"
        );
    }

    #[test]
    fn turns_a_point_of_a_region_back_into_the_zones() {
        for (x, z) in [
            (0.0, 0.0),
            (970.0, 0.0),
            (0.0, 970.0),
            (-100.0, -200.0),
            (-5000.0, 3000.0),
        ] {
            let (id, lx, lz) = FRAME.locate(x, z).unwrap();
            let back = FRAME.zone_of(id, v2(lx, lz));
            assert!(
                (back.x - x).abs() < 1e-6 && (back.y - z).abs() < 1e-6,
                "{x} {z}"
            );
        }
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
    fn looks_for_the_way_out_of_the_start_on_another_side() {
        // Three gaps in the wall: the two nearest are shut on the start's
        // side, the third, at the region's own z 100 to 140, is open.
        let pocket = |a: f32, b: f32| {
            vec![
                ([960.0, a - 20.0, 920.0, a - 20.0], 1),
                ([920.0, a - 20.0, 920.0, b + 20.0], 1),
                ([920.0, b + 20.0, 960.0, b + 20.0], 1),
            ]
        };
        let mut shut = pocket(1700.0, 1740.0);
        shut.extend(pocket(1800.0, 1840.0));
        let mut cache = cache(&walled(
            &[(100.0, 140.0), (1700.0, 1740.0), (1800.0, 1840.0)],
            shut,
        ));
        // From the region's own (400, 1760) to its (1500, 1760).
        let way = find_path(&mut cache, FRAME, (-560.0, -800.0), None, (540.0, -800.0)).unwrap();
        assert_eq!(way.last(), Some(&(540.0, -800.0)));
        assert!(
            way.iter()
                .any(|p| p.0.abs() < 1.0 && (820.0..=860.0).contains(&p.1)),
            "{way:?}"
        );
    }

    #[test]
    fn goes_as_near_as_the_ground_lets_to_a_point_inside_walls() {
        // A box of walls 100 on a side around the end: the end is 50 from
        // the nearest place outside it.
        let (l, h) = (1000.0, 1100.0);
        let walls = [[l, l, h, l], [h, l, h, h], [h, h, l, h], [l, h, l, l]];
        let mut cache = cache(&TestRegion {
            edges: walls.iter().map(|w| (*w, 3)).collect(),
            ..TestRegion::default()
        });
        let way = find_path(&mut cache, FRAME, (-300.0, 0.0), None, (90.0, -90.0)).unwrap();
        let end = *way.last().unwrap();
        let off = (end.0 - 90.0).hypot(end.1 + 90.0);
        assert!(off > 49.0 && off <= NEAR_GOAL as f32, "{way:?}");
        assert!(walks(&mut cache, FRAME, (-300.0, 0.0, 0.0), &way));
        // Asked again from there, the way is to where the walker stands.
        let again = find_path(&mut cache, FRAME, end, None, (90.0, -90.0)).unwrap();
        assert_eq!(again, vec![end]);
    }

    #[test]
    fn keeps_no_leg_that_only_grazes_the_end_of_a_wall() {
        // A wall at the zone's x -660, from z 360 to 960: its end at z 360.
        let mut walled = cache(&TestRegion {
            edges: vec![([300.0, 0.0, 300.0, 600.0], 1)],
            ..TestRegion::default()
        });
        // Half a unit past the wall's end the walk is free, but not from a
        // little to its side: on a long leg the walk from there still
        // meets the wall.
        let (from, to) = ((-670.0, 0.0, 359.5), (-500.0, 0.0, 359.5));
        assert!(walk(&mut walled, FRAME, from, (to.0, to.2)).free());
        assert!(!walks_from_near(&mut walled, FRAME, None, from, to));
        // Ten units past it, from anywhere near.
        assert!(walks_from_near(
            &mut walled,
            FRAME,
            None,
            (-670.0, 0.0, 350.0),
            (-500.0, 0.0, 350.0)
        ));
    }

    #[test]
    fn keeps_no_leg_that_meets_a_wall_from_where_the_walker_turns() {
        // The wall at the zone's x -660, from z 360 to 960.
        let mut walled = cache(&TestRegion {
            edges: vec![([300.0, 0.0, 300.0, 600.0], 1)],
            ..TestRegion::default()
        });
        // A leg that passes the wall's end a unit south of it: free from the
        // point and from near it.
        let (corner, to) = ((-670.0, 0.0, 359.0), (-500.0, 0.0, 359.9));
        assert!(walks_from_near(&mut walled, FRAME, None, corner, to));
        // Come to from the north, the walker turns onto it a little short
        // of the point, and from there it meets the wall.
        let north = (-690.0, 0.0, 400.0);
        assert!(!walks_from_near(
            &mut walled,
            FRAME,
            Some(north),
            corner,
            to
        ));
        // Come to from the west, along it, it does not.
        let west = (-700.0, 0.0, 358.0);
        assert!(walks_from_near(&mut walled, FRAME, Some(west), corner, to));
        // From the north, the walker is brought onto the leg's line first,
        // eight units short of the point, and from there it turns on the leg.
        let short = lined_up(&mut walled, FRAME, north, corner, to).unwrap();
        assert!(
            (short.0 + 678.0).abs() < 0.01 && (short.2 - 358.96).abs() < 0.01,
            "{short:?}"
        );
        assert!(walks_from_around(
            &mut walled,
            FRAME,
            Some(short),
            corner,
            to,
            false
        ));
    }

    #[test]
    fn asks_a_height_that_names_the_surface_meant() {
        // The ground at 4.8 and a platform's deck 0.5 above it, at 5.3.
        let mut decked = cache(&TestRegion {
            objects: vec![(7, [1000.0, 0.3, 1000.0], 0.0)],
            height: 4.8,
            ..TestRegion::default()
        });
        // 5.3 rounded is 5, which is nearer the ground: 6 names the deck.
        assert_eq!(asked_height(&mut decked, FRAME, 90.0, -90.0, 5.3), 6.0);
        // The ground's own 4.8 rounds to 5, which names the ground.
        assert_eq!(asked_height(&mut decked, FRAME, 90.0, -90.0, 4.8), 5.0);
        // Off the platform there is only the ground.
        assert_eq!(asked_height(&mut decked, FRAME, -500.0, -500.0, 4.8), 5.0);
    }

    #[test]
    fn does_not_lead_onto_what_a_walker_cannot_walk_off() {
        // The trap at the region's 1000..1100 both ways: the zone's x 40 to
        // 140, z -40 to -140, gone onto by its west side only and left by
        // none.
        let mut trap = cache(&TestRegion {
            objects: vec![(8, [1000.0, 0.0, 1000.0], 0.0)],
            ..TestRegion::default()
        });
        // The straight walk onto it is free, and the walk back is not.
        let on = walk(&mut trap, FRAME, (-100.0, 0.0, -90.0), (90.0, -90.0));
        assert!(on.free() && on.y == 5.0, "{on:?}");
        assert!(!walk(&mut trap, FRAME, (on.x, on.y, on.z), (-100.0, -90.0)).free());
        // The way ends short of its west side, as near as the ground lets.
        let way = find_path(&mut trap, FRAME, (-100.0, -90.0), Some(0.0), (90.0, -90.0)).unwrap();
        let end = *way.last().unwrap();
        assert!(end.0 < 40.0 && end.0 > 0.0, "{way:?}");
        assert!((end.0 - 90.0).abs() <= NEAR_GOAL as f32, "{way:?}");
        // Farther in than the near distance, there is no way at all.
        let mut wide = cache(&TestRegion {
            objects: vec![(8, [1000.0, 0.0, 1000.0], 0.0)],
            ..TestRegion::default()
        });
        assert_eq!(
            find_path(&mut wide, FRAME, (-100.0, -90.0), Some(0.0), (139.0, -90.0)),
            Err(NoPath::NotFound)
        );
    }

    #[test]
    fn says_so_when_there_is_no_way() {
        // A box of walls around the end, too wide for any place outside it
        // to be near the end.
        let (l, h) = (900.0, 1300.0);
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
