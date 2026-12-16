//! Walking a route: a list of points the character follows, one after the
//! other, from where the game put it to where it should be.
//!
//! The route is walked after the character was put somewhere: at its
//! arrival in the world, after a return scroll, after a death. While it
//! is walked the behaviours below it do not act, so the character does
//! not stop to fight.
//!
//! A route is either given, point by point, and joined at the point
//! nearest to the character when that point is near enough; or found, by
//! a [`WayFinder`], from where the character stands to one place.
//!
//! The engine does not find ways itself: it has no map. A way-finder is
//! handed to it, as a link is.
//!
//! The distances and waits here are oBot's own choices.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::world::{Position, World};

/// How near the character must be to a point of a given route to join it.
pub const JOIN_WITHIN: f32 = 150.0;

/// How near a point of a given route counts as reached.
pub const REACHED: f32 = 8.0;

/// How far from the point asked the destination the server walks to may
/// be: the wire carries a destination's coordinates as whole units,
/// truncated, and OpenSRO's server walks to that (`server/internal/
/// session/destmove.go`: up to 1.42 away).
pub const SENT_OFF: f32 = 1.5;

/// How near a point of a found way counts as reached: where the server
/// walks to, for the point ([`SENT_OFF`]). A found way's next walk is free
/// from around the point (`obot_nav::find_path`), not from somewhere
/// farther short of it.
pub const FOUND_REACHED: f32 = SENT_OFF;

/// How near a point a character that stopped short of it, and comes no
/// nearer in five seconds, counts as there: OpenSRO's server takes no new
/// destination this near the one being walked to
/// (`server/internal/world/mover.go`, `NearDestination`), and a character
/// it stopped this near is as near as asking again brings it.
pub const STOPPED_SHORT: f32 = 5.0;

/// The longest walk asked at once; a longer one is asked in parts. The
/// server takes a walk only to a point in the character's own region or
/// one of the eight around it (OpenSRO's `server/internal/session/destmove.go`,
/// `regionsAdjacent`, as the game's client checks it), and a region is
/// 1920 units wide: a walk shorter than that crosses at most one region's
/// edge on either axis. The margin under 1920 is oBot's own.
pub const LONGEST_WALK: f32 = 1500.0;

/// How far above or below the height the server last had from the client a
/// walk may be asked, plus the ground distance from where it had it: OpenSRO's
/// server refuses any other walk (`server/internal/session/destmove.go`,
/// `claimHeight`; `server/internal/world/claim.go`, `HeightAllows`). It keeps
/// that height at the point a walk it took was asked to, even when the walk
/// is cut short of it (`server/internal/world/mover.go`).
pub const HEIGHT_BOUND: f32 = 100.0;

/// A margin under [`HEIGHT_BOUND`] for the whole units the wire carries.
/// oBot's own.
const HEIGHT_MARGIN: f32 = 2.0;

/// Whether the server takes a walk asked to `to`, at its height, when it
/// last had the height of `from` from the client, at that point. See
/// [`HEIGHT_BOUND`].
pub fn height_allows(from: Position, to: Position) -> bool {
    (to.y - from.y).abs() <= HEIGHT_BOUND - HEIGHT_MARGIN + (to.x - from.x).hypot(to.z - from.z)
}

/// How near the end of a part of a long walk the next part is asked, so
/// that the character does not stop between them. oBot's own.
const NEXT_PART_WITHIN: f32 = 150.0;

/// How long to wait before asking a walk again that the world does not
/// show.
const WALK_RETRY: Duration = Duration::from_secs(5);

/// How long the character may come no nearer to a point of a given route
/// before the route is given up.
pub const STUCK_AFTER: Duration = Duration::from_secs(30);

/// The same for a found way, after which another is looked for.
pub const FOUND_STUCK_AFTER: Duration = Duration::from_secs(12);

/// How many more ways are looked for after the character was stopped on
/// one.
pub const MORE_WAYS: u32 = 2;

/// How near the place a found route leads to the character is taken to
/// be there already.
pub const THERE: f32 = 10.0;

/// A point of a route, on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waypoint {
    /// Its x.
    pub x: f32,
    /// Its z.
    pub z: f32,
    /// The height of the surface a walk reaches it on, when a way-finder
    /// knows it. A walk to the point is asked at this height: OpenSRO's
    /// server ends a walk it does not stop at the height asked
    /// (`server/internal/world/mover.go`, `Mover.At`) and starts the next
    /// one from there, so a walk onto a bridge asked at the height of the
    /// ground below leaves the character, for the server, under it.
    pub y: Option<f32>,
}

/// How long a behaviour stands while its way is looked for, before it
/// walks straight until the way is found. oBot's own choice.
pub(crate) const WAY_PATIENCE: Duration = Duration::from_secs(5);

/// What a way-finder answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// The points to walk to, in order; the last is the place asked for.
    Way(Vec<Waypoint>),
    /// No way is known.
    NoWay,
    /// Still looking: the same question, asked again later, is answered
    /// once the way is known.
    Looking,
}

impl Found {
    /// The way, when one was found.
    pub fn into_way(self) -> Option<Vec<Waypoint>> {
        match self {
            Found::Way(points) => Some(points),
            Found::NoWay | Found::Looking => None,
        }
    }
}

impl From<Option<Vec<Waypoint>>> for Found {
    fn from(way: Option<Vec<Waypoint>>) -> Self {
        way.map_or(Found::NoWay, Found::Way)
    }
}

/// Something that finds ways over the game's map.
pub trait WayFinder {
    /// The way from `from` to `to`, in the zone whose frame the game tells
    /// as `frame`. A finder that looks in the background answers
    /// [`Found::Looking`] until it knows; the question is the frame and
    /// `to`, asked again from about the same place.
    fn way(&mut self, frame: &str, from: Position, to: Waypoint) -> Found;

    /// The way from `from` to `to` will be asked for soon: a finder that
    /// looks in the background may start now, so that the answer is known
    /// when it is asked. Nothing by default.
    fn ahead(&mut self, _frame: &str, _from: Position, _to: Waypoint) {}
}

/// A way-finder that several behaviours use.
#[derive(Clone)]
pub struct Finder(Rc<RefCell<dyn WayFinder>>);

impl Finder {
    /// Shares a way-finder.
    pub fn new(finder: impl WayFinder + 'static) -> Self {
        Finder(Rc::new(RefCell::new(finder)))
    }

    /// Asks for a way. See [`WayFinder::way`].
    pub fn way(&self, frame: &str, from: Position, to: Waypoint) -> Found {
        self.0.borrow_mut().way(frame, from, to)
    }

    /// Tells a way that will be asked for soon. See [`WayFinder::ahead`].
    pub fn ahead(&self, frame: &str, from: Position, to: Waypoint) {
        self.0.borrow_mut().ahead(frame, from, to);
    }
}

impl fmt::Debug for Finder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Finder")
    }
}

fn flat_distance(a: Position, to: Waypoint) -> f32 {
    ((a.x - to.x).powi(2) + (a.z - to.z).powi(2)).sqrt()
}

/// What a trip wants next.
#[derive(Debug, PartialEq)]
pub(crate) enum Leg {
    /// Ask this walk.
    Walk(Action),
    /// Nothing now: a walk is under way.
    Wait,
    /// The last point was reached.
    Done,
    /// The character came no nearer to a point for too long.
    Stuck,
}

/// A walk along points, one after the other.
#[derive(Debug)]
pub(crate) struct Trip {
    points: Vec<Waypoint>,
    next: usize,
    reached: f32,
    patience: Duration,
    asked_at: Option<Duration>,
    /// The nearest the character came to the point, and when.
    best: Option<(f32, Duration)>,
    /// The walk asked last: the point it leads to, its end (short of the
    /// point when the walk there is longer than [`LONGEST_WALK`]) and the
    /// height it was first asked with. The server keeps an asked
    /// destination's height as the client's own there and bounds the next
    /// one from it (OpenSRO's `server/internal/world/mover.go` and
    /// `claim.go`, `HeightAllows`): asked again, the walk is asked with the
    /// same height, or it is refused.
    part: Option<(usize, Waypoint, f32)>,
}

impl Trip {
    /// A trip along `points` from the point at `first`.
    pub(crate) fn new(
        points: Vec<Waypoint>,
        first: usize,
        reached: f32,
        patience: Duration,
    ) -> Self {
        Trip {
            points,
            next: first,
            reached,
            patience,
            asked_at: None,
            best: None,
            part: None,
        }
    }

    /// A trip along a found way.
    pub(crate) fn found(points: Vec<Waypoint>) -> Self {
        Trip::new(points, 0, FOUND_REACHED, FOUND_STUCK_AFTER)
    }

    /// How long the rest of the way is from `me`.
    pub(crate) fn left(&self, me: Position) -> f32 {
        let Some(next) = self.points.get(self.next) else {
            return 0.0;
        };
        flat_distance(me, *next)
            + self.points[self.next..]
                .windows(2)
                .map(|w| (w[1].x - w[0].x).hypot(w[1].z - w[0].z))
                .sum::<f32>()
    }

    pub(crate) fn step(&mut self, world: &World, me: Position, now: Duration) -> Leg {
        loop {
            let Some(point) = self.points.get(self.next).copied() else {
                return Leg::Done;
            };
            let distance = flat_distance(me, point);
            if distance <= self.reached {
                self.next += 1;
                self.asked_at = None;
                self.best = None;
                self.part = None;
                continue;
            }
            match self.best {
                Some((least, at)) if distance >= least - 1.0 => {
                    let still = now.saturating_sub(at);
                    if distance <= STOPPED_SHORT && still >= WALK_RETRY {
                        self.next += 1;
                        self.asked_at = None;
                        self.best = None;
                        self.part = None;
                        continue;
                    }
                    if still >= self.patience {
                        return Leg::Stuck;
                    }
                }
                _ => self.best = Some((distance, now)),
            }
            // The walk to ask: the point, or the part of the way there the
            // server takes, kept until the character nears its end.
            let part = match self.part {
                Some((i, end, _))
                    if i == self.next && flat_distance(me, end) > NEXT_PART_WITHIN =>
                {
                    end
                }
                _ if distance > LONGEST_WALK => {
                    let k = LONGEST_WALK / distance;
                    Waypoint {
                        x: me.x + (point.x - me.x) * k,
                        z: me.z + (point.z - me.z) * k,
                        y: None,
                    }
                }
                _ => point,
            };
            let height = match self.part {
                Some((i, end, y)) if i == self.next && end == part => y,
                _ if part == point => point.y.unwrap_or(me.y),
                _ => me.y,
            };
            let new_part = self
                .part
                .is_none_or(|(i, end, _)| i != self.next || end != part);
            self.part = Some((self.next, part, height));
            let shown = world
                .destination()
                .is_some_and(|d| flat_distance(d, part) <= SENT_OFF);
            let due = new_part
                || self
                    .asked_at
                    .is_none_or(|at| !shown && now.saturating_sub(at) >= WALK_RETRY);
            if !due {
                return Leg::Wait;
            }
            self.asked_at = Some(now);
            return Leg::Walk(Action::MoveTo(Position {
                x: part.x,
                y: height,
                z: part.z,
            }));
        }
    }
}

/// What a trip is planned after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Placed,
    Stuck,
}

/// What planning a trip came to.
enum Next {
    Trip(Trip),
    Looking,
    Nothing,
}

#[derive(Debug)]
enum Plan {
    Given(Vec<Waypoint>),
    Found { to: Waypoint, finder: Finder },
}

/// The route behaviour. See the module text.
#[derive(Debug)]
pub struct Route {
    plan: Plan,
    /// The character was put somewhere and the route was not looked at
    /// since.
    placed: bool,
    trip: Option<Trip>,
    /// Ways looked for since the character was put somewhere, after the
    /// first.
    more: u32,
    walked: u32,
    given_up: u32,
    not_found: u32,
    /// The finder is looking for the way, and what it was asked after.
    looking: Option<After>,
}

impl Route {
    fn with(plan: Plan) -> Self {
        Route {
            plan,
            placed: false,
            trip: None,
            more: 0,
            walked: 0,
            given_up: 0,
            not_found: 0,
            looking: None,
        }
    }

    /// A route through these points, in this order.
    pub fn new(points: impl IntoIterator<Item = Waypoint>) -> Self {
        Route::with(Plan::Given(points.into_iter().collect()))
    }

    /// A route to one place, by whatever way the finder finds from where
    /// the character was put.
    pub fn to(place: Waypoint, finder: Finder) -> Self {
        Route::with(Plan::Found { to: place, finder })
    }

    /// Whether the route is being walked.
    pub fn walking(&self) -> bool {
        self.trip.is_some()
    }

    /// How many times it was walked to its end.
    pub fn walked(&self) -> u32 {
        self.walked
    }

    /// How many times it was given up on the way.
    pub fn given_up(&self) -> u32 {
        self.given_up
    }

    /// How many times no way was found.
    pub fn not_found(&self) -> u32 {
        self.not_found
    }

    /// The trip from where the character stands, when there is one to
    /// make.
    fn plan_trip(&mut self, world: &World, me: Position) -> Next {
        match &self.plan {
            Plan::Given(points) => {
                // Join at the nearest point, the later one when two are as
                // near.
                let nearest = points
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (i, flat_distance(me, *p)))
                    .fold(None, |best: Option<(usize, f32)>, (i, d)| match best {
                        Some((_, least)) if d > least => best,
                        _ => Some((i, d)),
                    });
                nearest
                    .filter(|(_, distance)| *distance <= JOIN_WITHIN)
                    .map_or(Next::Nothing, |(i, _)| {
                        Next::Trip(Trip::new(points.clone(), i, REACHED, STUCK_AFTER))
                    })
            }
            Plan::Found { to, finder } => {
                if flat_distance(me, *to) <= THERE {
                    return Next::Nothing;
                }
                match finder.way(world.frame(), me, *to) {
                    Found::Way(points) => Next::Trip(Trip::found(points)),
                    Found::NoWay => {
                        self.not_found += 1;
                        Next::Nothing
                    }
                    Found::Looking => Next::Looking,
                }
            }
        }
    }

    /// Plans the trip from where the character stands, after `after`.
    fn plan(&mut self, world: &World, me: Position, after: After) {
        self.looking = None;
        self.trip = None;
        match self.plan_trip(world, me) {
            Next::Trip(trip) => self.trip = Some(trip),
            Next::Looking => self.looking = Some(after),
            Next::Nothing => {
                if after == After::Stuck {
                    self.given_up += 1;
                }
            }
        }
    }
}

impl Behaviour for Route {
    fn name(&self) -> &str {
        "route"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        25
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        if matches!(event, GameEvent::EnteredWorld { .. }) {
            self.placed = true;
            self.trip = None;
            self.looking = None;
        }
    }

    fn holds_lane(&self) -> bool {
        self.trip.is_some() || self.looking.is_some()
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let me = world.position()?;
        if world.health().is_some_and(|h| h.current == 0) {
            self.trip = None;
            self.looking = None;
            return None;
        }
        if self.placed {
            self.placed = false;
            self.more = 0;
            self.plan(world, me, After::Placed);
        } else if let Some(after) = self.looking {
            self.plan(world, me, after);
        }
        loop {
            match self.trip.as_mut()?.step(world, me, now) {
                Leg::Walk(action) => return Some(action),
                Leg::Wait => return None,
                Leg::Done => {
                    self.walked += 1;
                    self.trip = None;
                }
                Leg::Stuck => {
                    // Stopped on a found way: look for another from here.
                    let again = matches!(self.plan, Plan::Found { .. }) && self.more < MORE_WAYS;
                    self.trip = None;
                    if again {
                        self.more += 1;
                        self.plan(world, me, After::Stuck);
                    } else {
                        self.given_up += 1;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bounds_a_walks_height_as_the_server_does() {
        let at = |x, y, z| Position { x, y, z };
        assert!(height_allows(at(0.0, 0.0, 0.0), at(0.0, 90.0, 0.0)));
        assert!(!height_allows(at(0.0, 0.0, 0.0), at(0.0, 110.0, 0.0)));
        // Farther away, more: 100 and the distance.
        assert!(height_allows(at(0.0, 0.0, 0.0), at(300.0, -390.0, 0.0)));
        // A slope a character was caught on: 414 down over 298.
        assert!(!height_allows(
            at(-13185.0, 1597.0, 1480.0),
            at(-12900.0, 1183.0, 1566.0)
        ));
    }

    use super::*;
    use crate::world::Gauge;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 3.0, z }
    }

    fn entered(x: f32, z: f32) -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: "1/2".to_owned(),
            position: at(x, z),
        }
    }

    fn tell(world: &mut World, route: &mut Route, event: GameEvent) {
        world.apply(&event);
        route.on_event(world, &event);
    }

    fn moved(world: &mut World, route: &mut Route, x: f32, z: f32) {
        tell(world, route, GameEvent::SelfMoved { position: at(x, z) });
    }

    fn route() -> Route {
        Route::new([
            Waypoint {
                x: 0.0,
                z: 0.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 0.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 100.0,
                y: None,
            },
        ])
    }

    fn walk_to(x: f32, z: f32) -> Option<Action> {
        Some(Action::MoveTo(at(x, z)))
    }

    /// A finder that gives the ways it was told to, one after the other,
    /// and remembers what it was asked.
    struct Told {
        ways: Vec<Option<Vec<Waypoint>>>,
        asked: Rc<RefCell<Vec<(String, Position, Waypoint)>>>,
    }

    impl WayFinder for Told {
        fn way(&mut self, frame: &str, from: Position, to: Waypoint) -> Found {
            self.asked.borrow_mut().push((frame.to_owned(), from, to));
            if self.ways.is_empty() {
                Found::NoWay
            } else {
                self.ways.remove(0).into()
            }
        }
    }

    type Asked = Rc<RefCell<Vec<(String, Position, Waypoint)>>>;

    fn found(ways: Vec<Option<Vec<Waypoint>>>) -> (Route, Asked) {
        let asked = Asked::default();
        let finder = Finder::new(Told {
            ways,
            asked: Rc::clone(&asked),
        });
        (
            Route::to(
                Waypoint {
                    x: 100.0,
                    z: 100.0,
                    y: None,
                },
                finder,
            ),
            asked,
        )
    }

    #[test]
    fn walks_its_points_in_order_from_where_the_character_was_put() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(3.0, 4.0));
        // The first point is reached already: on to the second.
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
        assert!(route.holds_lane());
        // Asked once while nothing says otherwise for a while.
        assert_eq!(route.decide(&world, secs(1.0)), None);
        moved(&mut world, &mut route, 95.0, 0.0);
        assert_eq!(route.decide(&world, secs(2.0)), walk_to(100.0, 100.0));
        moved(&mut world, &mut route, 100.0, 97.0);
        assert_eq!(route.decide(&world, secs(3.0)), None);
        assert!(!route.holds_lane());
        assert_eq!(route.walked(), 1);
        // Walked: it stays out of the way until the character is put
        // somewhere again.
        assert_eq!(route.decide(&world, secs(4.0)), None);
    }

    #[test]
    fn joins_at_the_nearest_point() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(120.0, 20.0));
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
    }

    #[test]
    fn stays_out_of_the_way_far_from_the_route() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(900.0, 900.0));
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(!route.holds_lane());
    }

    #[test]
    fn asks_again_and_gives_up_when_the_character_comes_no_nearer() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(50.0, 0.0));
        // As near to the first point as to the second: the later one.
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(100.0, 0.0));
        assert_eq!(route.decide(&world, secs(4.9)), None);
        assert_eq!(route.decide(&world, secs(5.0)), walk_to(100.0, 0.0));
        assert_eq!(route.decide(&world, secs(29.0)), walk_to(100.0, 0.0));
        assert!(route.holds_lane());
        assert_eq!(route.decide(&world, secs(30.0)), None);
        assert!(!route.holds_lane());
        assert_eq!(route.given_up(), 1);
    }

    #[test]
    fn the_dead_do_not_walk() {
        let mut world = World::new();
        let mut route = route();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(0.0, 0.0));
        let dead = GameEvent::Health(Gauge {
            current: 0,
            max: 100,
        });
        tell(&mut world, &mut route, dead);
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(!route.holds_lane());
    }

    #[test]
    fn asks_a_long_walk_in_parts_the_server_takes() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0, 0.0));
        let mut trip = Trip::found(vec![Waypoint {
            x: 4000.0,
            z: 0.0,
            y: None,
        }]);
        let mut step = |world: &World, s: f32| trip.step(world, world.position().unwrap(), secs(s));
        // The first part: as far as the longest walk.
        assert_eq!(
            step(&world, 0.0),
            Leg::Walk(Action::MoveTo(at(LONGEST_WALK, 0.0)))
        );
        // On the way nothing more is asked.
        world.apply(&GameEvent::SelfMoved {
            position: at(800.0, 0.0),
        });
        assert_eq!(step(&world, 1.0), Leg::Wait);
        // Near its end, the next part, from where the character is.
        world.apply(&GameEvent::SelfMoved {
            position: at(1400.0, 0.0),
        });
        assert_eq!(
            step(&world, 2.0),
            Leg::Walk(Action::MoveTo(at(2900.0, 0.0)))
        );
        // The rest is short enough to ask whole.
        world.apply(&GameEvent::SelfMoved {
            position: at(2800.0, 0.0),
        });
        assert_eq!(
            step(&world, 3.0),
            Leg::Walk(Action::MoveTo(at(4000.0, 0.0)))
        );
        world.apply(&GameEvent::SelfMoved {
            position: at(4000.0, 0.0),
        });
        assert_eq!(step(&world, 4.0), Leg::Done);
    }

    #[test]
    fn goes_on_from_a_point_it_was_stopped_just_short_of() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0, 0.0));
        let mut trip = Trip::found(vec![
            Waypoint {
                x: 100.0,
                z: 0.0,
                y: None,
            },
            Waypoint {
                x: 200.0,
                z: 0.0,
                y: None,
            },
        ]);
        assert_eq!(trip.left(at(0.0, 0.0)), 200.0);
        assert_eq!(
            trip.step(&world, world.position().unwrap(), secs(0.0)),
            Leg::Walk(Action::MoveTo(at(100.0, 0.0)))
        );
        // Stopped a little over the wire's truncation short, and no
        // nearer: asked again, then, after the retry, the next point.
        let short = at(98.0, 0.9);
        world.apply(&GameEvent::SelfMoved { position: short });
        assert_eq!(trip.step(&world, short, secs(1.0)), Leg::Wait);
        assert_eq!(
            trip.step(&world, short, secs(1.0) + WALK_RETRY),
            Leg::Walk(Action::MoveTo(at(200.0, 0.0)))
        );
        // Farther short than the server's near rule: asked again, not
        // passed.
        let mut far = Trip::found(vec![Waypoint {
            x: 100.0,
            z: 0.0,
            y: None,
        }]);
        let farther = at(90.0, 0.0);
        let first = far.step(&world, farther, secs(0.0));
        assert_eq!(far.step(&world, farther, secs(0.0) + WALK_RETRY), first);
    }

    #[test]
    fn a_walk_asked_again_keeps_the_height_it_was_first_asked_with() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0, 0.0));
        let mut trip = Trip::found(vec![Waypoint {
            x: 1000.0,
            z: 0.0,
            y: None,
        }]);
        let first = trip.step(&world, world.position().unwrap(), secs(0.0));
        assert_eq!(first, Leg::Walk(Action::MoveTo(at(1000.0, 0.0))));
        // Uphill, and the world never shows the walk: asked again, as before.
        let higher = Position {
            x: 300.0,
            y: 250.0,
            z: 0.0,
        };
        world.apply(&GameEvent::SelfMoved { position: higher });
        let again = trip.step(&world, higher, secs(0.0) + WALK_RETRY);
        assert_eq!(again, first);
    }

    #[test]
    fn a_walk_to_a_found_point_is_asked_at_the_height_of_its_ground() {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&entered(0.0, 0.0));
        // Up onto a deck 110 high: asked at the deck's height, not the
        // ground's the character stands on.
        let mut trip = Trip::found(vec![Waypoint {
            x: 200.0,
            z: 0.0,
            y: Some(110.0),
        }]);
        assert_eq!(
            trip.step(&world, world.position().unwrap(), secs(0.0)),
            Leg::Walk(Action::MoveTo(Position {
                x: 200.0,
                y: 110.0,
                z: 0.0,
            }))
        );
        // A part of a long walk, short of the point, is asked at the height
        // the character is at: its ground is not known.
        let mut long = Trip::found(vec![Waypoint {
            x: 3000.0,
            z: 0.0,
            y: Some(110.0),
        }]);
        assert_eq!(
            long.step(&world, world.position().unwrap(), secs(0.0)),
            Leg::Walk(Action::MoveTo(at(LONGEST_WALK, 0.0)))
        );
    }

    #[test]
    fn walks_the_way_a_finder_finds() {
        let way = vec![
            Waypoint {
                x: 50.0,
                z: -20.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 100.0,
                y: None,
            },
        ];
        let (mut route, asked) = found(vec![Some(way)]);
        let mut world = World::new();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(0.0, 0.0));
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(50.0, -20.0));
        // Asked from where the character was put, in its zone's frame.
        assert_eq!(
            *asked.borrow(),
            [(
                "1/2".to_owned(),
                at(0.0, 0.0),
                Waypoint {
                    x: 100.0,
                    z: 100.0,
                    y: None
                }
            )]
        );
        // Near the point is not at it: the next walk waits for the point.
        moved(&mut world, &mut route, 46.0, -20.0);
        assert_eq!(route.decide(&world, secs(1.0)), None);
        moved(&mut world, &mut route, 50.0, -20.0);
        assert_eq!(route.decide(&world, secs(2.0)), walk_to(100.0, 100.0));
        moved(&mut world, &mut route, 100.0, 100.0);
        assert_eq!(route.decide(&world, secs(3.0)), None);
        assert_eq!((route.walked(), asked.borrow().len()), (1, 1));
        assert!(!route.holds_lane());
    }

    #[test]
    fn looks_for_another_way_when_stopped_on_one() {
        let first = vec![
            Waypoint {
                x: 50.0,
                z: 0.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 100.0,
                y: None,
            },
        ];
        let second = vec![
            Waypoint {
                x: 0.0,
                z: 60.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 100.0,
                y: None,
            },
        ];
        let (mut route, asked) = found(vec![Some(first), Some(second), None]);
        let mut world = World::new();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(0.0, 0.0));
        assert_eq!(route.decide(&world, secs(0.0)), walk_to(50.0, 0.0));
        // Stopped at 20: no nearer for the patience of a found way.
        moved(&mut world, &mut route, 20.0, 0.0);
        assert_eq!(route.decide(&world, secs(1.0)), None);
        assert_eq!(route.decide(&world, secs(13.0)), walk_to(0.0, 60.0));
        assert_eq!(asked.borrow().len(), 2);
        assert_eq!(asked.borrow()[1].1, at(20.0, 0.0));
        // Stopped again, and no way is found any more: given up.
        assert_eq!(route.decide(&world, secs(26.0)), None);
        assert_eq!(asked.borrow().len(), 3);
        assert_eq!((route.given_up(), route.not_found()), (1, 1));
        assert!(!route.holds_lane());
    }

    /// A finder that is still looking the first times it is asked.
    struct Slow(u32, Vec<Waypoint>);

    impl WayFinder for Slow {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            if self.0 > 0 {
                self.0 -= 1;
                Found::Looking
            } else {
                Found::Way(self.1.clone())
            }
        }
    }

    #[test]
    fn waits_for_a_finder_that_is_still_looking() {
        let mut world = World::new();
        let way = vec![
            Waypoint {
                x: 50.0,
                z: 0.0,
                y: None,
            },
            Waypoint {
                x: 100.0,
                z: 100.0,
                y: None,
            },
        ];
        let to = Waypoint {
            x: 100.0,
            z: 100.0,
            y: None,
        };
        let mut route = Route::to(to, Finder::new(Slow(2, way)));
        tell(&mut world, &mut route, entered(0.0, 0.0));
        // Nothing is walked, and nothing below walks, while it looks.
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(route.holds_lane());
        assert_eq!(route.decide(&world, secs(0.1)), None);
        assert_eq!(route.decide(&world, secs(0.2)), walk_to(50.0, 0.0));
        assert!(route.walking());
        assert_eq!((route.not_found(), route.given_up()), (0, 0));
    }

    #[test]
    fn a_found_route_stays_out_of_the_way_without_a_way_or_when_there() {
        let (mut route, asked) = found(vec![None]);
        let mut world = World::new();
        tell(&mut world, &mut route, GameEvent::Connected);
        tell(&mut world, &mut route, entered(0.0, 0.0));
        assert_eq!(route.decide(&world, secs(0.0)), None);
        assert!(!route.holds_lane());
        assert_eq!(route.not_found(), 1);
        // Put where it should be: nothing is asked.
        tell(&mut world, &mut route, entered(96.0, 104.0));
        assert_eq!(route.decide(&world, secs(1.0)), None);
        assert_eq!(asked.borrow().len(), 1);
    }
}
