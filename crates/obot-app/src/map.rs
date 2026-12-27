//! The game's map, read from the player's own archives for finding a
//! way: the regions' navigation meshes and the objects' meshes.
//!
//! Where the files are is OpenSRO's, from its exporter of the same data
//! (`server/cmd/export-navmesh`): a region's mesh is `navmesh\nv_` and
//! the region's id as four hexadecimal digits in `Data.pk2`; the list of
//! object kinds is `object.ifo` in `Map.pk2`, or `navmesh\object.ifo` in
//! `Data.pk2` without it; the objects' own files are in `Data.pk2`.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use obot_core::route::height_allows;
use obot_core::{Found, Position, WayFinder, Waypoint};
use obot_data::GameFiles;
use obot_nav::{find_path, mesh_path, walk, Cache, Frame, ObjectIndex, Source};
pub use obot_nav::{NoPath, WalkEnd};

/// The map's files. A file that cannot be read is one that is not there.
pub struct MapFiles {
    data: GameFiles,
    index: ObjectIndex,
    portals: Vec<obot_data::teleport::WalkIn>,
}

impl MapFiles {
    /// Opens the `Data.pk2` at `data` and, when given, the `Map.pk2` at
    /// `map`, each under the player's `packs`.
    pub fn open(data: &str, map: Option<&str>, packs: &[String]) -> Result<Self, String> {
        let data = GameFiles::open_with(data, packs).map_err(|e| e.to_string())?;
        let listed = match map {
            Some(map) => GameFiles::open_with(map, packs)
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
        Ok(MapFiles {
            data,
            index,
            portals: Vec::new(),
        })
    }

    /// Optional walk-in links from the player's game tables.
    pub fn load_portals(&mut self, media: &obot_data::Media) {
        self.portals.clear();
        if let (Ok(events), Ok(Some(objects)), Ok(table)) = (
            media.text_table("eventzonedata.txt"),
            self.data.file("navmesh\\objectstring.ifo"),
            media.teleports(),
        ) {
            self.portals = table.walk_ins(&events, &objects).unwrap_or_default();
        }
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
    dungeon: Option<(u16, Option<obot_nav::Dungeon>)>,
}

impl Pathfinder {
    /// A path-finder over these files.
    pub fn new(files: MapFiles) -> Self {
        Pathfinder {
            cache: Cache::new(files),
            dungeon: None,
        }
    }

    fn dungeon(&mut self, region: u16) -> Option<&obot_nav::Dungeon> {
        if self.dungeon.as_ref().map(|d| d.0) != Some(region) {
            let files = self.cache.source_mut();
            let mut loaded =
                obot_nav::Dungeon::load(region, |path| files.data.file(path).ok().flatten());
            if let Some(d) = &mut loaded {
                for link in files.portals.iter().filter(|l| l.region == region) {
                    d.add_portal(link.enter, link.exit);
                }
            }
            self.dungeon = Some((region, loaded));
        }
        self.dungeon.as_ref()?.1.as_ref()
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
        if let Some(id) = frame.strip_prefix("dungeon/") {
            let region = id.parse().map_err(|_| NoPath::UnknownRegion)?;
            let dun = self.dungeon(region).ok_or(NoPath::UnknownRegion)?;
            let y = height.unwrap_or_default();
            return Ok(dun
                .path([from.0, y, from.1], [to.0, y, to.1])?
                .into_iter()
                .map(|[x, _, z]| (x, z))
                .collect());
        }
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

impl Pathfinder {
    /// The way's points, a leg longer than a walk the server takes cut in
    /// parts, each with the height the walk from the one before reaches it
    /// at.
    fn on_the_ground(&mut self, frame: &str, from: Position, way: &[(f32, f32)]) -> Vec<Waypoint> {
        parts_on_the_ground(from, way, |at, height, to| {
            let end = self.walk(frame, at, height, to);
            let y = end.map(|e| e.y as f32).filter(|y| y.is_finite());
            // Asked in whole units, as the wire carries it.
            let asked = y.zip(Frame::parse(frame)).map(|(y, f)| {
                obot_nav::asked_height(
                    &mut self.cache,
                    f,
                    f64::from(to.0),
                    f64::from(to.1),
                    f64::from(y),
                ) as f32
            });
            (y, asked)
        })
    }
}

/// The points a found way is asked by, each with the height to ask it at:
/// each leg in parts no longer than [`PART`], and a part halved while the
/// server would refuse its height after the part before it
/// ([`height_allows`]: on a slope steeper than the server's rule), down to
/// [`SHORTEST_PART`]. `ground` tells, for a walk from a point at a height
/// toward another, the height it ends at and the height to ask it with.
fn parts_on_the_ground(
    from: Position,
    way: &[(f32, f32)],
    mut ground: impl FnMut(Xz, Option<f32>, Xz) -> Heights,
) -> Vec<Waypoint> {
    let mut points = Vec::with_capacity(way.len());
    let mut at = (from.x, from.z);
    let mut height = Some(from.y);
    // Where the server has the last height from: where the character stands
    // (the link gives it that height when it has another).
    let mut last = Some(from);
    for &(x, z) in way {
        let length = (x - at.0).hypot(z - at.1);
        let parts = (length / PART).ceil().max(1.0);
        // At most a few hundred parts: a leg is never longer than the map.
        let parts = parts.min(1000.0) as u32;
        let start = at;
        // The ends still to walk to, the next on top.
        let mut ends: Vec<(f32, f32)> = (1..=parts)
            .rev()
            .map(|k| {
                let f = k as f32 / parts as f32;
                (start.0 + (x - start.0) * f, start.1 + (z - start.1) * f)
            })
            .collect();
        while let Some(to) = ends.pop() {
            let (end_y, asked) = ground(at, height, to);
            if let (Some(last), Some(y)) = (last, asked) {
                let long = (to.0 - at.0).hypot(to.1 - at.1) > SHORTEST_PART;
                if long
                    && !height_allows(
                        last,
                        Position {
                            x: to.0,
                            y,
                            z: to.1,
                        },
                    )
                {
                    ends.push(to);
                    ends.push(((at.0 + to.0) / 2.0, (at.1 + to.1) / 2.0));
                    continue;
                }
            }
            points.push(Waypoint {
                x: to.0,
                z: to.1,
                y: asked,
            });
            last = asked.map(|y| Position {
                x: to.0,
                y,
                z: to.1,
            });
            height = end_y;
            at = to;
        }
    }
    points
}

/// A point on the ground: its x and z.
type Xz = (f32, f32);

/// The height a walk ends at, and the height to ask it with.
type Heights = (Option<f32>, Option<f32>);

/// The shortest a part is halved to for the server's height rule. oBot's
/// own.
const SHORTEST_PART: f32 = 10.0;

/// The longest leg of a found way: under the longest walk a trip asks at
/// once ([`obot_core::route::LONGEST_WALK`]), so each part is asked whole,
/// at the height of its end.
const PART: f32 = obot_core::route::LONGEST_WALK - 100.0;

impl WayFinder for Pathfinder {
    fn way(&mut self, frame: &str, from: Position, to: Waypoint) -> Found {
        if let Some(id) = frame.strip_prefix("dungeon/") {
            let Some(dun) = id.parse().ok().and_then(|id| self.dungeon(id)) else {
                return Found::NoWay;
            };
            let Ok(path) = dun.path(
                [from.x, from.y, from.z],
                [to.x, to.y.unwrap_or(from.y), to.z],
            ) else {
                return Found::NoWay;
            };
            let points = path.iter().map(|p| (p[0], p[2])).collect::<Vec<_>>();
            return Found::Way(parts_on_the_ground(from, &points, |_, height, (x, z)| {
                let y = dun.height([x, height.unwrap_or(from.y), z]);
                (y, y)
            }));
        }
        match self.find(frame, (from.x, from.z), Some(from.y), (to.x, to.z)) {
            Ok(way) => Found::Way(self.on_the_ground(frame, from, &way)),
            Err(_) => Found::NoWay,
        }
    }
}

/// How far from where a way was asked from the character may stand when
/// the answer is taken, in the map's units; farther, it is looked for
/// again from there. oBot's own choice.
pub const STALE: f32 = 30.0;

/// How near two places asked a way to may be for one answer to do for
/// both, in the map's units: the way found to one ends at the other. A
/// monster looked ahead to walks meanwhile. oBot's own choice.
pub const SAME_PLACE: f32 = 20.0;

/// How many answers not yet asked for are kept, the oldest dropped first.
/// oBot's own choice.
const KEPT: usize = 8;

/// One question to a way-finder: the frame and the place.
#[derive(Debug, Clone, PartialEq)]
struct Question {
    frame: String,
    to: Waypoint,
}

impl Question {
    /// Whether one answer does for this question and `other`.
    fn near(&self, other: &Question) -> bool {
        if self.frame.starts_with("dungeon/") {
            return self == other;
        }
        self.frame == other.frame
            && (self.to.x - other.to.x).hypot(self.to.z - other.to.z) <= SAME_PLACE
    }
}

fn moved(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

struct Ask {
    question: Question,
    from: Position,
}

struct Answer {
    question: Question,
    from: Position,
    way: Option<Vec<Waypoint>>,
}

/// A way-finder that looks on a thread of its own.
///
/// A search reads the map's regions and objects from the archive the first
/// time it crosses them, which takes up to seconds; on the caller's thread
/// it would hold the caller up, and the built-in bot's caller is a frame of
/// the game. Here the first ask of a way starts the search and is answered
/// [`Found::Looking`], and the same question asked again is answered with
/// the way once it is found, once. The finder is made on the thread and
/// stays there, with what it has read. Dropped, it waits for the search
/// under way to end.
pub struct Background {
    asks: Option<Sender<Ask>>,
    answers: Receiver<Answer>,
    thread: Option<JoinHandle<()>>,
    looking: Vec<Question>,
    answered: Vec<Answer>,
}

impl Background {
    /// Starts the thread and makes the finder on it with `make`.
    pub fn new<W, F>(make: F) -> std::io::Result<Self>
    where
        W: WayFinder,
        F: FnOnce() -> W + Send + 'static,
    {
        let (asks, asked) = mpsc::channel::<Ask>();
        let (answer, answers) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("obot-ways".to_owned())
            .spawn(move || {
                let mut finder = make();
                for ask in asked {
                    let way = finder
                        .way(&ask.question.frame, ask.from, ask.question.to)
                        .into_way();
                    let told = answer.send(Answer {
                        question: ask.question,
                        from: ask.from,
                        way,
                    });
                    if told.is_err() {
                        break;
                    }
                }
            })?;
        Ok(Background {
            asks: Some(asks),
            answers,
            thread: Some(thread),
            looking: Vec::new(),
            answered: Vec::new(),
        })
    }
}

impl Background {
    /// Takes in the answers the thread gave.
    fn take_answers(&mut self) {
        loop {
            match self.answers.try_recv() {
                Ok(answer) => {
                    self.looking.retain(|q| *q != answer.question);
                    self.answered.retain(|a| a.question != answer.question);
                    self.answered.push(answer);
                }
                Err(TryRecvError::Empty) => break,
                // The thread is gone: nothing more will be found.
                Err(TryRecvError::Disconnected) => {
                    self.looking.clear();
                    self.asks = None;
                    break;
                }
            }
        }
        if self.answered.len() > KEPT {
            let over = self.answered.len() - KEPT;
            self.answered.drain(..over);
        }
    }

    /// Sends `question` to the thread; whether it went.
    fn ask(&mut self, question: Question, from: Position) -> bool {
        let asked = self.asks.as_ref().is_some_and(|asks| {
            asks.send(Ask {
                question: question.clone(),
                from,
            })
            .is_ok()
        });
        if asked {
            self.looking.push(question);
        }
        asked
    }
}

impl WayFinder for Background {
    fn way(&mut self, frame: &str, from: Position, to: Waypoint) -> Found {
        self.take_answers();
        let question = Question {
            frame: frame.to_owned(),
            to,
        };
        if let Some(i) = self
            .answered
            .iter()
            .position(|a| a.question.near(&question))
        {
            let answer = self.answered.remove(i);
            if moved(answer.from, from) <= STALE {
                // A dungeon leg may end at a portal. Keep that endpoint
                // and the surface height selected by the room search.
                if frame.starts_with("dungeon/") {
                    return answer.way.into();
                }
                let mut way = answer.way;
                // Found to a place near the one asked: it ends there.
                if let Some(last) = way.as_mut().and_then(|w| w.last_mut()) {
                    *last = to;
                }
                return way.into();
            }
        }
        if self.looking.iter().any(|q| q.near(&question)) {
            return Found::Looking;
        }
        if self.ask(question, from) {
            Found::Looking
        } else {
            Found::NoWay
        }
    }

    fn ahead(&mut self, frame: &str, from: Position, to: Waypoint) {
        self.take_answers();
        let question = Question {
            frame: frame.to_owned(),
            to,
        };
        // An answer from elsewhere would not be taken: it is looked for
        // again from here.
        self.answered
            .retain(|a| !(a.question.near(&question) && moved(a.from, from) > STALE));
        let known = self.answered.iter().any(|a| a.question.near(&question))
            || self.looking.iter().any(|q| q.near(&question));
        if !known {
            self.ask(question, from);
        }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // Without a sender the thread's loop ends, after the search under
        // way.
        self.asks = None;
        if let Some(thread) = self.thread.take() {
            // A thread that panicked has nothing left to end.
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn here(x: f32, z: f32) -> Position {
        Position { x, y: 0.0, z }
    }

    /// Ground falling `slope` for each unit east, asked at its own height.
    fn falling(slope: f32) -> impl FnMut(Xz, Option<f32>, Xz) -> Heights {
        move |_, _, to| {
            let y = -slope * to.0;
            (Some(y), Some(y.round()))
        }
    }

    #[test]
    fn halves_a_part_whose_height_the_server_would_refuse() {
        // Flat: one part.
        let flat = parts_on_the_ground(here(0.0, 0.0), &[(1000.0, 0.0)], falling(0.0));
        assert_eq!(flat.len(), 1);
        // Falling 1.5 a unit: parts the rule lets through, one after the other.
        let steep = parts_on_the_ground(here(0.0, 0.0), &[(1000.0, 0.0)], falling(1.5));
        assert!(steep.len() > 1, "{steep:?}");
        let mut last = here(0.0, 0.0);
        for w in &steep {
            let next = Position {
                x: w.x,
                y: w.y.unwrap(),
                z: w.z,
            };
            assert!(height_allows(last, next), "{last:?} to {next:?}");
            last = next;
        }
        assert_eq!((last.x, last.z), (1000.0, 0.0));
        // A cliff no part gets down: halved only so far, and still asked.
        let cliff = parts_on_the_ground(here(0.0, 0.0), &[(1000.0, 0.0)], |_, _, to| {
            let y = if to.0 > 500.0 { -5000.0 } else { 0.0 };
            (Some(y), Some(y))
        });
        assert_eq!(cliff.last().map(|w| (w.x, w.z)), Some((1000.0, 0.0)));
        assert!(cliff.len() < 20, "{}", cliff.len());
    }

    /// Looks only when let through; finds a way from where it was asked
    /// to the place, or none to a place with a negative x.
    struct Gated(Receiver<()>);

    impl WayFinder for Gated {
        fn way(&mut self, _frame: &str, from: Position, to: Waypoint) -> Found {
            if self.0.recv().is_err() || to.x < 0.0 {
                return Found::NoWay;
            }
            Found::Way(vec![
                Waypoint {
                    x: from.x,
                    z: from.z,
                    y: None,
                },
                to,
            ])
        }
    }

    /// Asks until the answer is not "looking", for at most 5 seconds.
    fn answer(finder: &mut Background, from: Position, to: Waypoint) -> Found {
        for _ in 0..500 {
            match finder.way("1/2", from, to) {
                Found::Looking => thread::sleep(Duration::from_millis(10)),
                found => return found,
            }
        }
        Found::Looking
    }

    #[test]
    fn looks_on_a_thread_of_its_own() {
        let (go, gate) = mpsc::channel();
        let mut finder = Background::new(move || Gated(gate)).unwrap();
        let to = Waypoint {
            x: 10.0,
            z: 0.0,
            y: None,
        };
        let start = Waypoint {
            x: 0.0,
            z: 0.0,
            y: None,
        };
        assert_eq!(finder.way("1/2", here(0.0, 0.0), to), Found::Looking);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(finder.way("1/2", here(0.0, 0.0), to), Found::Looking);
        go.send(()).unwrap();
        assert_eq!(
            answer(&mut finder, here(0.0, 0.0), to),
            Found::Way(vec![start, to])
        );
        // An answer is taken once: asked again, it is looked for again.
        // The character went far meanwhile: that answer is dropped and the
        // way looked for from where it stands. (A third pass covers an
        // answer that came only after the far ask.)
        assert_eq!(finder.way("1/2", here(0.0, 0.0), to), Found::Looking);
        for _ in 0..3 {
            go.send(()).unwrap();
        }
        thread::sleep(Duration::from_millis(100));
        let far = here(100.0, 0.0);
        assert_eq!(
            answer(&mut finder, far, to),
            Found::Way(vec![
                Waypoint {
                    x: 100.0,
                    z: 0.0,
                    y: None
                },
                to
            ])
        );
        // No way is told as none.
        let nowhere = Waypoint {
            x: -5.0,
            z: 0.0,
            y: None,
        };
        go.send(()).unwrap();
        assert_eq!(answer(&mut finder, far, nowhere), Found::NoWay);
    }

    #[test]
    fn a_way_looked_for_ahead_is_known_when_asked() {
        let (go, gate) = mpsc::channel();
        let mut finder = Background::new(move || Gated(gate)).unwrap();
        let to = Waypoint {
            x: 10.0,
            z: 0.0,
            y: None,
        };
        finder.ahead("1/2", here(0.0, 0.0), to);
        go.send(()).unwrap();
        thread::sleep(Duration::from_millis(100));
        // Asked from near where it was looked for from, to a place near the
        // one told: the answer at once, ending at the place asked.
        let near = Waypoint {
            x: 12.0,
            z: 5.0,
            y: None,
        };
        assert_eq!(
            finder.way("1/2", here(3.0, 0.0), near),
            Found::Way(vec![
                Waypoint {
                    x: 0.0,
                    z: 0.0,
                    y: None
                },
                near
            ])
        );
        // Told twice, looked for once: one pass lets one search through.
        let other = Waypoint {
            x: 50.0,
            z: 0.0,
            y: None,
        };
        finder.ahead("1/2", here(0.0, 0.0), other);
        finder.ahead("1/2", here(0.0, 0.0), other);
        go.send(()).unwrap();
        assert!(matches!(
            answer(&mut finder, here(0.0, 0.0), other),
            Found::Way(_)
        ));
    }

    #[test]
    fn a_dungeon_answer_keeps_the_portal_and_its_height() {
        let mut finder = Background::new(|| Broken).unwrap();
        let from = here(0.0, 0.0);
        let to = Waypoint {
            x: 750.0,
            z: -55.0,
            y: None,
        };
        let gate = Waypoint {
            x: 42.0,
            z: 55.0,
            y: Some(-80.0),
        };
        let frame = "dungeon/32774";
        let question = Question {
            frame: frame.into(),
            to,
        };
        assert!(!question.near(&Question {
            to: Waypoint { x: 751.0, ..to },
            ..question.clone()
        }));
        finder.answered.push(Answer {
            question,
            from,
            way: Some(vec![gate]),
        });
        assert_eq!(finder.way(frame, from, to), Found::Way(vec![gate]));
    }

    /// Breaks on its first search.
    struct Broken;

    impl WayFinder for Broken {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            panic!("broken on purpose");
        }
    }

    #[test]
    fn a_finder_that_broke_finds_nothing() {
        let mut finder = Background::new(|| Broken).unwrap();
        let to = Waypoint {
            x: 10.0,
            z: 0.0,
            y: None,
        };
        assert_eq!(finder.way("1/2", here(0.0, 0.0), to), Found::Looking);
        assert_eq!(answer(&mut finder, here(0.0, 0.0), to), Found::NoWay);
        assert_eq!(finder.way("1/2", here(0.0, 0.0), to), Found::NoWay);
    }
}
